//! Length-delimited JSON followed by an optional byte stream over system SSH.
//! Only a fixed command string is interpreted by the remote login shell.
use crate::environment::{self, Host, PROTOCOL};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_HEADER: usize = 8 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Header {
    pub protocol: u32,
    pub action: String,
    pub data: Value,
    pub size: usize,
    pub digest: String,
}

#[derive(Debug)]
pub(crate) struct Packet {
    pub header: Header,
    pub bytes: Vec<u8>,
}

impl Packet {
    pub fn new(action: &str, data: impl Serialize, bytes: Vec<u8>) -> Result<Self> {
        ensure!(
            bytes.len() <= MAX_BYTES,
            "payload exceeds the 256 MiB limit"
        );
        Ok(Self {
            header: Header {
                protocol: PROTOCOL,
                action: action.to_string(),
                data: serde_json::to_value(data)?,
                size: bytes.len(),
                digest: crate::lock::hash_bytes(&bytes),
            },
            bytes,
        })
    }
    pub fn ok(data: impl Serialize) -> Result<Self> {
        Self::new("ok", data, Vec::new())
    }
    pub fn read(mut input: impl Read) -> Result<Self> {
        let mut length = [0; 4];
        input
            .read_exact(&mut length)
            .context("no VeriPort protocol reply")?;
        let len = u32::from_be_bytes(length) as usize;
        ensure!(
            len > 0 && len <= MAX_HEADER,
            "unexpected VeriPort header (check SSH command and login banners)"
        );
        let mut header = vec![0; len];
        input.read_exact(&mut header)?;
        let header: Header = serde_json::from_slice(&header)?;
        ensure!(
            header.protocol == PROTOCOL,
            "incompatible VeriPort protocol {} (wanted {PROTOCOL})",
            header.protocol
        );
        ensure!(
            header.size <= MAX_BYTES,
            "payload exceeds the 256 MiB limit"
        );
        let mut bytes = vec![0; header.size];
        input.read_exact(&mut bytes)?;
        ensure!(
            crate::lock::hash_bytes(&bytes) == header.digest,
            "damaged transmission"
        );
        Ok(Self { header, bytes })
    }
    pub fn write(&self, mut out: impl Write) -> Result<()> {
        let header = serde_json::to_vec(&self.header)?;
        ensure!(header.len() <= MAX_HEADER, "manifest too large");
        out.write_all(&(header.len() as u32).to_be_bytes())?;
        out.write_all(&header)?;
        out.write_all(&self.bytes)?;
        out.flush()?;
        Ok(())
    }
}

pub fn ssh(alias: &str) -> Result<Command> {
    environment::alias(alias)?;
    let mut command = crate::background_command("ssh");
    if let Some(path) = std::env::var_os("VERIPORT_SSH_CONFIG") {
        ensure!(
            std::path::Path::new(&path).is_absolute(),
            "VERIPORT_SSH_CONFIG must be absolute"
        );
        command.arg("-F").arg(path);
    }
    command.args([
        "-T",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=10",
        "-oServerAliveInterval=10",
        "-oServerAliveCountMax=2",
        "-oForwardAgent=no",
        "-oForwardX11=no",
        "-oPermitLocalCommand=no",
        "-oRequestTTY=no",
    ]);
    Ok(command)
}

pub(crate) fn call(host: &Host, packet: Packet) -> Result<Packet> {
    host.validate()?;
    let alias = &host.ssh;
    let timeout = if packet.header.action == "evaluate" {
        host.timeout_secs
    } else {
        120
    };
    let mut command = ssh(alias)?;
    command.args(["-oClearAllForwardings=yes", "--", alias, "veriport worker"]);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting system ssh for {alias}"))?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let writer = std::thread::spawn(move || packet.write(input));
    let reader = std::thread::spawn(move || Packet::read(output));
    let errors = std::thread::spawn(move || {
        let mut data = Vec::new();
        let _ = err.take(64 * 1024).read_to_end(&mut data);
        String::from_utf8_lossy(&data).trim().to_string()
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(timeout) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("SSH to {alias} timed out, status unknown");
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let stderr = errors.join().unwrap_or_default();
    ensure!(status.success(), "SSH {alias} ({status}): {stderr}");
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("SSH writer stopped"))??;
    let packet = reader
        .join()
        .map_err(|_| anyhow::anyhow!("SSH reader stopped"))?
        .with_context(|| format!("SSH {alias}: {stderr}"))?;
    if packet.header.action == "error" {
        return Err(WorkerError(format!(
            "{alias}: {}",
            packet.header.data.as_str().unwrap_or("worker failure")
        ))
        .into());
    }
    ensure!(packet.header.action == "ok", "invalid reply from {alias}");
    Ok(packet)
}

#[derive(Debug)]
pub(crate) struct WorkerError(pub String);
impl std::fmt::Display for WorkerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for WorkerError {}

pub fn serve() -> Result<()> {
    let reply = Packet::read(std::io::stdin().lock())
        .and_then(handle)
        .or_else(|error| Packet::new("error", format!("{error:#}"), Vec::new()))?;
    reply.write(std::io::stdout().lock())
}

fn handle(request: Packet) -> Result<Packet> {
    match request.header.action.as_str() {
        "check" => {
            let probe: environment::Probe = serde_json::from_value(request.header.data)?;
            Packet::ok(environment::capabilities(&probe)?)
        }
        "evaluate" => crate::proof::handle(request),
        "hosted" => crate::hosted::handle(request),
        "enqueue" | "status" | "cancel" => crate::jobs::handle(request),
        _ => anyhow::bail!("unsupported worker operation"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_damage_and_wrong_protocol() {
        let mut message = Packet::new("check", (), vec![17]).unwrap();
        let mut wire = Vec::new();
        message.write(&mut wire).unwrap();
        assert_eq!(Packet::read(wire.as_slice()).unwrap().bytes, [17]);
        *wire.last_mut().unwrap() = 19;
        assert!(Packet::read(wire.as_slice()).is_err());
        wire.clear();
        message.header.protocol += 1;
        message.write(&mut wire).unwrap();
        assert!(Packet::read(wire.as_slice()).is_err());
        assert!(Packet::read([255u8; 4].as_slice()).is_err());
    }
}
