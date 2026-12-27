//! 替用户配好环境：安装 Claude Code 和 Rust、准备本机的评估方。界面的“环境”页用它。
//!
//! **从哪里下载**由现场测速决定，不查 IP 归属地：开着代理时 IP 说明不了哪个源快，
//! 而且查询本身要把用户的位置告诉第三方。每个源先取一小段量出速度，按“预计用时”排序，
//! 从最快的开始；中途失败或太慢就换下一个，字节相同的源之间接着已下载的部分继续。
//!
//! **下载的东西怎么确认没被改过**：
//! - npm 和它的国内镜像：元数据里有 npm 对“包名@版本:哈希”的签名，用内置的 npm 公钥验证，
//!   再核对文件的 SHA-512。所以不需要信任镜像。
//! - Anthropic 官方源：经 HTTPS 取得的清单里的 SHA-256。
//!
//! Claude Code 装在 VeriPort 自己的配置目录里，不需要管理员权限，不改 shell 配置，
//! 也不碰用户已经装好的那一份。

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256, Sha512};

use crate::attest::{self, config_dir};
use crate::launch::which;

/// npm 登记处当前的签名公钥（https://registry.npmjs.org/-/npm/v1/keys），P-256，SPKI DER 的 base64。
const NPM_KEY_ID: &str = "SHA256:DhQ8wR5APBvFHLF/+Tc+AYvPOdTpcIDqOhxsBHRwC7U";
const NPM_KEY: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEY6Ya7W++7aUPzvMTrezH6Ycx3c+HOKYCcNGybJZSCJq/fd7Qa8uuAKtdIkUQtQiEKERhAmE5lMMJhP8OkDOa2g==";

/// 测速时最多下载多少、最多花多久。
const PROBE_BYTES: u64 = 3_000_000;
const PROBE_SECONDS: &str = "6";
/// 持续这么多秒低于这个速度（字节每秒），就换下一个源。
const STALL_SECONDS: &str = "20";
const STALL_SPEED: &str = "20000";

// ───────────────────────── 安装任务 ─────────────────────────

/// 一次安装的进度，后台线程写，界面读。
#[derive(Debug, Default)]
pub struct Job {
    state: Arc<Mutex<JobState>>,
    cancel: AtomicBool,
}

#[derive(Debug, Clone, Default)]
pub struct JobState {
    /// 正在做的事，一句话。
    pub step: String,
    /// 逐行记录，终端页原样显示。
    pub lines: Vec<String>,
    /// 当前下载的字节数；`total` 为 0 表示现在没有下载。
    pub done: u64,
    pub total: u64,
    /// 字节每秒。
    pub speed: f64,
    /// 结束后才有：成功，或者失败的原因。
    pub outcome: Option<Result<(), String>>,
}

impl JobState {
    pub fn running(&self) -> bool {
        self.outcome.is_none()
    }

    /// “45.2 / 157.1 MB · 3.1 MB/s · 还要 36 秒”；没有下载时为空。
    pub fn download_text(&self) -> String {
        if self.total == 0 {
            return String::new();
        }
        let mb = |bytes: f64| bytes / 1e6;
        let size = format!("{:.1} / {:.1} MB", mb(self.done as f64), mb(self.total as f64));
        if self.speed < 1.0 {
            return size;
        }
        let left = self.total.saturating_sub(self.done) as f64 / self.speed;
        tf!("{size} · {:.1} MB/s · {} left", "{size} · {:.1} MB/s · 还要 {}", mb(self.speed), seconds_text(left))
    }

    pub fn fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.done as f32 / self.total as f32).clamp(0.0, 1.0) }
    }
}

fn seconds_text(seconds: f64) -> String {
    let seconds = seconds.ceil() as u64;
    if seconds >= 60 { tf!("{} min {} s", "{} 分 {} 秒", seconds / 60, seconds % 60) } else { tf!("{seconds} s", "{seconds} 秒") }
}

fn lock(state: &Mutex<JobState>) -> MutexGuard<'_, JobState> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Job {
    pub fn snapshot(&self) -> JobState {
        self.lock().clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancelled() {
            bail!("{}", t!("cancelled", "已取消"));
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, JobState> {
        lock(&self.state)
    }

    pub fn say(&self, line: impl Into<String>) {
        self.lock().lines.push(line.into());
    }

    fn step(&self, text: impl Into<String>) {
        let text = text.into();
        let mut state = self.lock();
        state.lines.push(format!("▸ {text}"));
        state.step = text;
        (state.done, state.total, state.speed) = (0, 0, 0.0);
    }

    fn transfer(&self, done: u64, total: u64, speed: f64) {
        let mut state = self.lock();
        (state.done, state.total, state.speed) = (done, total, speed);
    }

    /// 运行 `work`，把结果记下来。在后台线程里调用。
    pub fn run(&self, work: impl FnOnce(&Job) -> Result<()>) {
        let outcome = work(self).map_err(|error| format!("{error:#}"));
        let mut state = self.lock();
        state.lines.push(match &outcome {
            Ok(()) => t!("✓ Done", "✓ 完成").to_string(),
            Err(error) => format!("✗ {error}"),
        });
        (state.done, state.total, state.speed) = (0, 0, 0.0);
        state.outcome = Some(outcome);
    }
}

// ───────────────────────── 下载 ─────────────────────────

/// 没有设代理环境变量时，用 macOS 系统设置里的 HTTPS 代理：从 Finder 启动的程序拿不到终端里的变量。
fn system_proxy() -> Option<String> {
    let set = |name: &str| std::env::var(name).is_ok_and(|value| !value.trim().is_empty());
    if !cfg!(target_os = "macos") || ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"].into_iter().any(set) {
        return None;
    }
    let output = crate::background_command("/usr/sbin/scutil").arg("--proxy").stdin(Stdio::null()).output().ok()?;
    parse_system_proxy(&String::from_utf8_lossy(&output.stdout))
}

fn parse_system_proxy(text: &str) -> Option<String> {
    let value = |key: &str| {
        text.lines().find_map(|line| line.trim().strip_prefix(key)?.trim_start().strip_prefix(':').map(|value| value.trim().to_string()))
    };
    if value("HTTPSEnable")? != "1" {
        return None;
    }
    Some(format!("http://{}:{}", value("HTTPSProxy")?, value("HTTPSPort")?))
}

fn curl(args: &[&str]) -> Result<Command> {
    let program = which("curl").context(t!("curl not found", "没有找到 curl"))?;
    let mut command = crate::background_command(program);
    command.args(["-fsSL", "--connect-timeout", "8"]).args(args).stdin(Stdio::null());
    if let Some(proxy) = system_proxy() {
        command.args(["--proxy", &proxy]);
    }
    Ok(command)
}

fn fetch(url: &str) -> Result<Vec<u8>> {
    let output = curl(&["--max-time", "15", url])?.output()?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim().trim_start_matches("curl: ").to_string());
    }
    Ok(output.stdout)
}

fn fetch_text(url: &str) -> Result<String> {
    Ok(String::from_utf8_lossy(&fetch(url)?).trim().to_string())
}

/// 取文件开头一小段，返回速度（字节每秒）。到时间就停，已经收到的照样算数。
fn measure(url: &str) -> Result<f64> {
    let range = format!("0-{}", PROBE_BYTES - 1);
    let sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let output = curl(&["--max-time", PROBE_SECONDS, "-r", &range, "-o", sink, "-w", "%{speed_download}", url])?.output()?;
    let speed: f64 = String::from_utf8_lossy(&output.stdout).trim().parse().unwrap_or(0.0);
    // 28：到了时间上限，说明这个源慢，但量出来的速度有效。
    if speed < 1.0 || !(output.status.success() || output.status.code() == Some(28)) {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim().trim_start_matches("curl: ").to_string());
    }
    Ok(speed)
}

/// 下载到 `part`，接着已有的部分继续。内容经管道过来：本程序退出时 curl 随之结束，不会留下后台下载。
fn download(url: &str, part: &Path, total: u64, job: &Job) -> Result<()> {
    let mut done = fs::metadata(part).map(|meta| meta.len()).unwrap_or(0);
    if total > 0 && done > total {
        fs::remove_file(part)?;
        done = 0;
    }
    if total > 0 && done == total {
        return Ok(());
    }
    if done > 0 {
        job.say(tf!("  resuming at {:.1} MB", "  从 {:.1} MB 处继续", done as f64 / 1e6));
    }
    let offset = done.to_string();
    let mut args = vec!["--speed-limit", STALL_SPEED, "--speed-time", STALL_SECONDS];
    if done > 0 {
        args.extend(["-C", &offset]);
    }
    args.push(url);
    let mut child = curl(&args)?.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut body = child.stdout.take().context("curl stdout")?;
    let mut file = fs::OpenOptions::new().create(true).append(true).open(part)?;
    let mut buffer = vec![0u8; 256 * 1024];
    let (mut mark, mut mark_done, mut speed) = (Instant::now(), done, 0.0);
    job.transfer(done, total, 0.0);
    // 网络卡住时读取会一直等：取消由旁边的线程结束 curl，读取随之返回。
    let finished = AtomicBool::new(false);
    let copied: Result<()> = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !finished.load(Ordering::Relaxed) {
                if job.cancelled() {
                    let _ = child.kill();
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let result = (|| loop {
            let count = body.read(&mut buffer)?;
            if count == 0 {
                return Ok(());
            }
            file.write_all(&buffer[..count])?;
            done += count as u64;
            let elapsed = mark.elapsed();
            if elapsed >= Duration::from_millis(500) {
                let now = (done - mark_done) as f64 / elapsed.as_secs_f64();
                speed = if speed == 0.0 { now } else { speed * 0.7 + now * 0.3 };
                (mark, mark_done) = (Instant::now(), done);
                job.transfer(done, total, speed);
            }
        })();
        finished.store(true, Ordering::Relaxed);
        result
    });
    if copied.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        copied?;
    }
    let mut errors = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut errors);
    }
    let status = child.wait()?;
    job.check_cancel()?;
    if !status.success() {
        if status.code() == Some(33) {
            // 这个源不支持续传：丢掉已有的部分，调用方会再试。
            let _ = fs::remove_file(part);
        }
        bail!("{}", errors.trim().trim_start_matches("curl: ").to_string());
    }
    job.transfer(done, total, speed);
    Ok(())
}

fn hash_file<D: Digest>(path: &Path) -> Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut hasher = D::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hasher.finalize().to_vec());
        }
        hasher.update(&buffer[..count]);
    }
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0u32, 0);
    for byte in text.trim().trim_end_matches('=').bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

// ───────────────────────── Claude Code ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// npm 登记处或它的镜像：按平台分的包里就是可以直接运行的程序，不需要 Node。
    Npm,
    /// Anthropic 的发布地址：未压缩的程序。
    Official,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: &'static str,
    pub kind: Kind,
    pub base: String,
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self.id {
            "npmmirror" => t!("China mirror (npmmirror)", "国内镜像（npmmirror）"),
            "npm" => t!("npm registry", "npm 官方"),
            "anthropic" => t!("Anthropic", "Anthropic 官方"),
            "ustc" => t!("China mirror (USTC)", "国内镜像（中科大）"),
            "rsproxy" => t!("China mirror (rsproxy)", "国内镜像（rsproxy）"),
            "rust" => t!("Rust project", "Rust 官方"),
            _ => self.id,
        }
    }
}

pub fn claude_sources() -> Vec<Source> {
    [
        ("npmmirror", Kind::Npm, "https://registry.npmmirror.com"),
        ("npm", Kind::Npm, "https://registry.npmjs.org"),
        ("anthropic", Kind::Official, "https://downloads.claude.ai/claude-code-releases"),
    ]
    .map(|(id, kind, base)| Source { id, kind, base: base.to_string() })
    .to_vec()
}

/// 某个源上可以装的那一版：下载地址、大小和用来核对的哈希。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub size: u64,
    /// npm 是 SHA-512，官方源是 SHA-256。
    digest: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Measured {
    pub source: Source,
    pub release: Release,
    pub speed: f64,
}

impl Measured {
    pub fn seconds(&self) -> f64 {
        self.release.size as f64 / self.speed.max(1.0)
    }
}

/// Claude Code 发布物的平台名，例如 `darwin-arm64`。
pub fn platform() -> Result<String> {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => bail!("{}", tf!("no Claude Code build for {other}", "Claude Code 没有 {other} 的版本")),
    };
    match std::env::consts::OS {
        "macos" => Ok(format!("darwin-{arch}")),
        "windows" => Ok(format!("win32-{arch}")),
        "linux" => {
            let musl = ["x86_64", "aarch64"].iter().any(|arch| Path::new(&format!("/lib/libc.musl-{arch}.so.1")).exists());
            Ok(format!("linux-{arch}{}", if musl { "-musl" } else { "" }))
        }
        other => bail!("{}", tf!("installing Claude Code from here is not supported on {other}", "还不支持在 {other} 上从这里安装 Claude Code")),
    }
}

fn is_version(text: &str) -> bool {
    text.split(['.', '-']).take(3).filter(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())).count() == 3
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

/// 核对 npm 的签名，返回包的 SHA-512。镜像给的元数据只有通过这一步才算数。
fn verified_npm_digest(package: &str, meta: &serde_json::Value) -> Result<Vec<u8>> {
    use p256::ecdsa::signature::Verifier;
    use p256::pkcs8::DecodePublicKey;

    let text = |pointer: &str| meta.pointer(pointer).and_then(|value| value.as_str()).unwrap_or_default();
    let (version, integrity) = (text("/version"), text("/dist/integrity"));
    if meta.pointer("/name").and_then(|name| name.as_str()) != Some(package) || !is_version(version) {
        bail!("{}", t!("unexpected package metadata", "包的元数据不对"));
    }
    let key = base64_decode(NPM_KEY).and_then(|der| p256::ecdsa::VerifyingKey::from_public_key_der(&der).ok()).context("npm key")?;
    let message = format!("{package}@{version}:{integrity}");
    let signed = meta.pointer("/dist/signatures").and_then(|list| list.as_array()).into_iter().flatten().any(|entry| {
        entry.get("keyid").and_then(|id| id.as_str()) == Some(NPM_KEY_ID)
            && entry
                .get("sig")
                .and_then(|sig| base64_decode(sig.as_str()?))
                .and_then(|der| p256::ecdsa::Signature::from_der(&der).ok())
                .is_some_and(|signature| key.verify(message.as_bytes(), &signature).is_ok())
    });
    if !signed {
        bail!("{}", t!("npm's signature on the package does not verify", "包上的 npm 签名没有通过验证"));
    }
    integrity.strip_prefix("sha512-").and_then(base64_decode).filter(|digest| digest.len() == 64).context(t!("no SHA-512 in the metadata", "元数据里没有 SHA-512"))
}

/// 响应头里的文件大小（跟随跳转后的最后一个）。
fn remote_size(url: &str) -> Option<u64> {
    let output = curl(&["--max-time", "10", "-r", "0-0", "-D", "-", "-o", if cfg!(windows) { "NUL" } else { "/dev/null" }, url]).ok()?.output().ok()?;
    String::from_utf8_lossy(&output.stdout).lines().filter_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-range").then(|| value.rsplit('/').next()?.trim().parse().ok())?
    }).next_back()
}

fn release_on(source: &Source, platform: &str) -> Result<Release> {
    match source.kind {
        Kind::Npm => {
            let name = format!("claude-code-{platform}");
            let package = format!("@anthropic-ai/{name}");
            let meta: serde_json::Value = serde_json::from_slice(&fetch(&format!("{}/{package}/stable", source.base))?)
                .context(t!("the registry did not return JSON", "登记处返回的不是 JSON"))?;
            let digest = verified_npm_digest(&package, &meta)?;
            let version = meta["version"].as_str().unwrap_or_default().to_string();
            // 地址自己拼，不用元数据里的：那一项不在签名范围内。
            let url = format!("{}/{package}/-/{name}-{version}.tgz", source.base);
            let size = remote_size(&url).context(t!("the package is not there", "取不到安装包"))?;
            Ok(Release { version, url, size, digest })
        }
        Kind::Official => {
            let version = fetch_text(&format!("{}/stable", source.base))?;
            if !is_version(&version) {
                bail!("{}", t!("unexpected answer (the service may not be available in this region)", "返回的内容不对（这个地区可能不提供服务）"));
            }
            let manifest: serde_json::Value = serde_json::from_slice(&fetch(&format!("{}/{version}/manifest.json", source.base))?)?;
            let entry = &manifest["platforms"][platform];
            let checksum = entry["checksum"].as_str().unwrap_or_default();
            let digest = attest::from_hex::<32>(checksum).context(t!("no checksum in the manifest", "清单里没有校验和"))?.to_vec();
            let size = entry["size"].as_u64().context(t!("no size in the manifest", "清单里没有大小"))?;
            Ok(Release { url: format!("{}/{version}/{platform}/claude{}", source.base, std::env::consts::EXE_SUFFIX), version, size, digest })
        }
    }
}

/// 同时测各个源，按预计用时从短到长排列。测不通的写进记录。
pub fn rank(sources: &[Source], platform: &str, job: &Job) -> Vec<Measured> {
    let lang = crate::lang::current();
    let results: Vec<(Source, Result<Measured>)> = std::thread::scope(|scope| {
        let threads: Vec<_> = sources
            .iter()
            .map(|source| {
                scope.spawn(move || {
                    crate::lang::set_for_thread(lang);
                    let measured = release_on(source, platform).and_then(|release| {
                        let speed = measure(&release.url)?;
                        Ok(Measured { source: source.clone(), release, speed })
                    });
                    (source.clone(), measured)
                })
            })
            .collect();
        threads.into_iter().filter_map(|thread| thread.join().ok()).collect()
    });
    let mut ranked = Vec::new();
    for (source, result) in results {
        match result {
            Ok(measured) => {
                job.say(tf!(
                    "  {}: {:.1} MB/s, {:.0} MB, about {}",
                    "  {}：{:.1} MB/s，{:.0} MB，约 {}",
                    source.label(),
                    measured.speed / 1e6,
                    measured.release.size as f64 / 1e6,
                    seconds_text(measured.seconds())
                ));
                ranked.push(measured);
            }
            Err(error) => job.say(tf!("  {}: not usable ({error:#})", "  {}：不可用（{error:#}）", source.label())),
        }
    }
    ranked.sort_by(|a, b| a.seconds().total_cmp(&b.seconds()));
    ranked
}

fn tools_dir() -> PathBuf {
    config_dir().join("tools")
}

/// VeriPort 自己装的那一份 Claude Code。
pub fn managed_claude() -> PathBuf {
    tools_dir().join(if cfg!(windows) { "claude.exe" } else { "claude" })
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    Ok(fs::set_permissions(path, fs::Permissions::from_mode(0o755))?)
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<()> {
    Ok(())
}

/// 从 npm 包里取出程序本身。
fn extract_claude(tarball: &Path, target: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(tarball)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if entry.header().entry_type().is_file() && (path == Path::new("package/claude") || path == Path::new("package/claude.exe")) {
            std::io::copy(&mut entry, &mut fs::File::create(target)?)?;
            return Ok(());
        }
    }
    bail!("{}", t!("the package does not contain the claude program", "包里没有 claude 程序"))
}

/// 安装 Claude Code。`only` 指定源的编号，空表示自动选。
pub fn install_claude(sources: &[Source], only: Option<&str>, job: &Job) -> Result<()> {
    let platform = platform()?;
    job.step(t!("Measuring the download sources", "测试各个下载源的速度"));
    let chosen: Vec<Source> = sources.iter().filter(|source| only.is_none_or(|id| source.id == id)).cloned().collect();
    let ranked = rank(&chosen, &platform, job);
    job.check_cancel()?;
    if ranked.is_empty() {
        bail!("{}", t!("no download source is reachable; check the network or proxy", "所有下载源都连不上；检查网络或代理"));
    }
    let downloads = tools_dir().join("downloads");
    fs::create_dir_all(&downloads).with_context(|| tf!("cannot create {}", "无法创建 {}", downloads.display()))?;
    let mut last = None;
    for measured in &ranked {
        match install_from(measured, &downloads, job) {
            Ok(()) => return Ok(()),
            Err(error) => {
                job.check_cancel()?;
                job.say(tf!("  {} failed: {error:#}", "  {} 失败：{error:#}", measured.source.label()));
                last = Some(error);
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("")).context(t!("every source failed", "所有源都失败了")))
}

fn install_from(measured: &Measured, downloads: &Path, job: &Job) -> Result<()> {
    let Measured { source, release, .. } = measured;
    job.step(tf!("Downloading Claude Code {} from {}", "从{1}下载 Claude Code {0}", release.version, source.label()));
    // 文件名带哈希：npm 和镜像上是同一个文件，换源时接着下载；不同的文件不会混在一起。
    let part = downloads.join(format!("claude-{}-{}.part", release.version, &hex(&release.digest)[..16]));
    download(&release.url, &part, release.size, job)?;

    job.step(t!("Verifying the download", "校验下载的文件"));
    let digest = match source.kind {
        Kind::Npm => hash_file::<Sha512>(&part)?,
        Kind::Official => hash_file::<Sha256>(&part)?,
    };
    if digest != release.digest {
        fs::remove_file(&part)?;
        bail!("{}", t!("the checksum does not match; the file was discarded", "校验和不一致，文件已丢弃"));
    }
    job.say(match source.kind {
        Kind::Npm => t!("  signed by npm, SHA-512 matches", "  npm 签名有效，SHA-512 一致"),
        Kind::Official => t!("  SHA-256 matches Anthropic's manifest", "  SHA-256 与 Anthropic 的清单一致"),
    });

    job.step(t!("Installing", "安装"));
    let target = managed_claude();
    let staged = target.with_extension(if cfg!(windows) { "new.exe" } else { "new" });
    match source.kind {
        Kind::Npm => extract_claude(&part, &staged)?,
        Kind::Official => fs::copy(&part, &staged).map(|_| ())?,
    }
    make_executable(&staged)?;
    // 先确认它能运行，再换掉旧的那一份。
    let output = crate::background_command(&staged).arg("--version").stdin(Stdio::null()).output().context(t!("the installed program does not run", "装好的程序无法运行"))?;
    if !output.status.success() {
        let _ = fs::remove_file(&staged);
        bail!("{}", tf!("the installed program does not run: {}", "装好的程序无法运行：{}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    fs::rename(&staged, &target)?;
    fs::remove_file(&part)?;
    job.say(format!("  {}  {}", String::from_utf8_lossy(&output.stdout).trim(), target.display()));
    Ok(())
}

// ───────────────────────── Rust ─────────────────────────

pub fn rust_sources() -> Vec<Source> {
    [("ustc", "https://mirrors.ustc.edu.cn/rust-static"), ("rsproxy", "https://rsproxy.cn"), ("rust", "https://static.rust-lang.org")]
        .map(|(id, base)| Source { id, kind: Kind::Official, base: base.to_string() })
        .to_vec()
}

fn rust_target() -> Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        (os, arch) => bail!("{}", tf!("installing Rust from here is not supported on {os} {arch}", "还不支持在 {os} {arch} 上从这里安装 Rust")),
    })
}

/// 安装 Rust 工具链（经 rustup，装到它的标准位置 `~/.cargo` 和 `~/.rustup`，不改 shell 配置）。
pub fn install_rust(sources: &[Source], job: &Job) -> Result<()> {
    let target = rust_target()?;
    job.step(t!("Measuring the download sources for Rust", "测试 Rust 下载源的速度"));
    let lang = crate::lang::current();
    let mut ranked: Vec<(Source, f64)> = std::thread::scope(|scope| {
        let threads: Vec<_> = sources
            .iter()
            .map(|source| {
                scope.spawn(move || {
                    crate::lang::set_for_thread(lang);
                    // 工具链清单在，才说明这个镜像是完整的。
                    let speed = fetch(&format!("{}/dist/channel-rust-stable.toml.sha256", source.base))
                        .and_then(|_| measure(&format!("{}/rustup/dist/{target}/rustup-init{}", source.base, std::env::consts::EXE_SUFFIX)));
                    match &speed {
                        Ok(speed) => job.say(tf!("  {}: {:.1} MB/s", "  {}：{:.1} MB/s", source.label(), speed / 1e6)),
                        Err(error) => job.say(tf!("  {}: not usable ({error:#})", "  {}：不可用（{error:#}）", source.label())),
                    }
                    speed.ok().map(|speed| (source.clone(), speed))
                })
            })
            .collect();
        threads.into_iter().filter_map(|thread| thread.join().ok().flatten()).collect()
    });
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    job.check_cancel()?;
    if ranked.is_empty() {
        bail!("{}", t!("no download source is reachable; check the network or proxy", "所有下载源都连不上；检查网络或代理"));
    }
    let downloads = tools_dir().join("downloads");
    fs::create_dir_all(&downloads)?;
    let mut last = None;
    for (source, _) in &ranked {
        match rust_from(source, target, &downloads, job) {
            Ok(()) => return Ok(()),
            Err(error) => {
                job.check_cancel()?;
                job.say(tf!("  {} failed: {error:#}", "  {} 失败：{error:#}", source.label()));
                last = Some(error);
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("")).context(t!("every source failed", "所有源都失败了")))
}

fn rust_from(source: &Source, target: &str, downloads: &Path, job: &Job) -> Result<()> {
    job.step(tf!("Installing Rust from {}", "从{}安装 Rust", source.label()));
    let name = format!("rustup-init{}", std::env::consts::EXE_SUFFIX);
    let rel = format!("rustup/dist/{target}/{name}");
    let part = downloads.join(name);
    let _ = fs::remove_file(&part);
    let size = remote_size(&format!("{}/{rel}", source.base)).unwrap_or(0);
    download(&format!("{}/{rel}", source.base), &part, size, job)?;
    // 校验和优先用官方的；官方连不上时只能用镜像自己的，记录里写明。
    let official = fetch_text(&format!("https://static.rust-lang.org/{rel}.sha256"));
    let (sum, note) = match official {
        Ok(sum) => (sum, t!("  SHA-256 matches the Rust project's", "  SHA-256 与 Rust 官方的一致")),
        Err(_) => (
            fetch_text(&format!("{}/{rel}.sha256", source.base))?,
            t!("  SHA-256 matches the mirror's own (the Rust project's site is unreachable)", "  SHA-256 与镜像自己给的一致（Rust 官方站连不上）"),
        ),
    };
    let expected = sum.split_whitespace().next().unwrap_or_default().to_string();
    if hex(&hash_file::<Sha256>(&part)?) != expected {
        fs::remove_file(&part)?;
        bail!("{}", t!("the checksum does not match; the file was discarded", "校验和不一致，文件已丢弃"));
    }
    job.say(note);
    make_executable(&part)?;
    let mut command = crate::background_command(&part);
    command
        .args(["-y", "--no-modify-path", "--profile", "minimal", "-c", "rustfmt", "-c", "clippy"])
        .env("RUSTUP_DIST_SERVER", &source.base)
        .env("RUSTUP_UPDATE_ROOT", format!("{}/rustup", source.base));
    if let Some(proxy) = system_proxy() {
        command.env("HTTPS_PROXY", proxy);
    }
    stream(command, job)?;
    fs::remove_file(&part)?;
    Ok(())
}

/// 运行一个命令，把它的输出逐行写进记录；取消时结束它。
fn stream(mut command: Command, job: &Job) -> Result<()> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let outputs: [Option<Box<dyn Read + Send>>; 2] =
        [child.stdout.take().map(|pipe| Box::new(pipe) as _), child.stderr.take().map(|pipe| Box::new(pipe) as _)];
    for output in outputs.into_iter().flatten() {
        let state = job.state.clone();
        // 不等这两个线程：命令可能留下仍握着管道的子进程（例如它打开的浏览器）。
        std::thread::spawn(move || {
            for line in std::io::BufRead::lines(std::io::BufReader::new(output)).map_while(Result::ok) {
                let line = strip_ansi(&line);
                if !line.trim().is_empty() {
                    lock(&state).lines.push(format!("  {}", line.trim_end()));
                }
            }
        });
    }
    loop {
        if job.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return job.check_cancel();
        }
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                bail!("{}", tf!("exited with {status}", "以 {status} 退出"));
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// pi 在 npm 上的包名。
pub const PI_PACKAGE: &str = "@earendil-works/pi-coding-agent";

/// 用 npm 安装 pi。pi 是 Node.js 程序：没有 npm 就说明要先装什么，不替用户装 Node.js。
pub fn install_pi(job: &Job) -> Result<()> {
    job.say(t!("▸ Installing pi with npm", "▸ 用 npm 安装 pi").to_string());
    let npm = crate::shim::find("npm").with_context(|| tf!(
        "npm was not found. pi needs Node.js 22.19 or later: install Node.js, then run `npm install -g --ignore-scripts {PI_PACKAGE}`, or choose Claude Code on New task",
        "没有找到 npm。pi 需要 Node.js 22.19 以上：先安装 Node.js，再运行 `npm install -g --ignore-scripts {PI_PACKAGE}`；或者在“新建任务”里改用 Claude Code"
    ))?;
    let mut command = crate::shim::command(&npm)?;
    // 不运行包里的安装脚本。
    command.args(["install", "-g", "--ignore-scripts", PI_PACKAGE]);
    stream(command, job)?;
    job.say(t!("✓ pi installed", "✓ pi 已安装").to_string());
    Ok(())
}

/// 用浏览器登录 Claude 账号：运行 `claude auth login`，它打开浏览器并等登录完成。VeriPort 不经手任何凭据。
pub fn login(claude: &Path, job: &Job) -> Result<()> {
    job.step(t!("Waiting for you to sign in in the browser", "等你在浏览器里完成登录"));
    let mut command = crate::background_command(claude);
    command.args(["auth", "login"]);
    stream(command, job)
}

/// 去掉终端控制序列（颜色、光标移动）；回车之前的内容是被覆盖的旧进度，也去掉。
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if chars.peek().is_some_and(|next| *next != '\n') => {
                let line = out.rfind('\n').map_or(0, |at| at + 1);
                out.truncate(line);
            }
            '\t' => out.push_str("    "),
            c if c.is_control() && c != '\n' => {}
            c => out.push(c),
        }
    }
    out
}

// ───────────────────────── 其他几项 ─────────────────────────

/// 有没有能用的 C 链接器。macOS 上 `/usr/bin/cc` 总是在，没装命令行工具时它只会弹窗，所以问 xcode-select。
pub fn has_linker() -> bool {
    #[cfg(windows)]
    {
        // 从资源管理器启动时 MSVC 通常不在 PATH，由 Visual Studio Installer 查找。
        let vswhere = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from)
            .map(|dir| dir.join("Microsoft Visual Studio/Installer/vswhere.exe"));
        which("cl").is_some() || vswhere.is_some_and(|path| {
            crate::background_command(path)
                .args(["-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath"])
                .output().is_ok_and(|output| output.status.success() && !output.stdout.is_empty())
        })
    }
    #[cfg(not(windows))]
    if cfg!(target_os = "macos") {
        crate::background_command("/usr/bin/xcode-select").arg("-p").stdin(Stdio::null()).output().is_ok_and(|output| output.status.success())
    } else {
        ["cc", "gcc", "clang"].iter().any(|name| which(name).is_some())
    }
}

/// Linux 上装编译工具（和下载要用的 curl、存快照要用的 git）的命令，按这台机器的包管理器给出。要管理员密码，所以由用户自己运行。
pub fn compiler_command() -> Option<&'static str> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    [
        ("apt-get", "sudo apt-get update && sudo apt-get install -y build-essential curl git"),
        ("dnf", "sudo dnf install -y gcc gcc-c++ make curl git"),
        ("yum", "sudo yum install -y gcc gcc-c++ make curl git"),
        ("pacman", "sudo pacman -S --needed base-devel curl git"),
        ("zypper", "sudo zypper install -y gcc gcc-c++ make curl git"),
        ("apk", "sudo apk add build-base curl git"),
    ]
    .into_iter()
    .find_map(|(manager, command)| which(manager).map(|_| command))
}

/// 请 macOS 弹出它自己的“安装命令行开发者工具”窗口。安装由系统完成，用户在窗口里确认。
pub fn request_command_line_tools() -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("{}", t!("install a C compiler with the system's package manager (it needs administrator rights)", "用系统的包管理器安装 C 编译器（需要管理员权限）"));
    }
    let output = crate::background_command("/usr/bin/xcode-select").arg("--install").stdin(Stdio::null()).output()?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

/// 用户级的默认评估方配置。
pub fn evaluator_path() -> PathBuf {
    config_dir().join("evaluator.yaml")
}

/// 评估方配置好了没有：有受信任的公钥和目录。返回评估方的位置。
pub fn evaluator_ready() -> Option<String> {
    let text = fs::read_to_string(evaluator_path()).ok()?;
    let config: attest::EvaluatorConfig = serde_yaml_ng::from_str(&text).ok()?;
    if config.public_keys.is_empty() || config.remote.is_empty() {
        return None;
    }
    Some(if config.ssh.is_empty() { config.remote } else { format!("{}:{}", config.ssh, config.remote) })
}

/// 把本机的另一个目录设为评估方：没有密钥就生成，写好默认配置。已有的密钥和配置都不覆盖。
pub fn setup_local_evaluator(home: &Path) -> Result<()> {
    let config = evaluator_path();
    if config.exists() {
        if evaluator_ready().is_some() {
            return Ok(());
        }
        bail!("{}", tf!("{} exists but is incomplete; it was left as it is", "{} 已存在但不完整，没有改动它", config.display()));
    }
    let key = attest::default_key_path();
    let public = if key.exists() { attest::public_key(&key)? } else { attest::keygen(&key)? };
    fs::create_dir_all(home).with_context(|| tf!("cannot create {}", "无法创建 {}", home.display()))?;
    let remote = serde_json::to_string(&home.join("{project}").to_string_lossy())?;
    fs::write(&config, format!("public_keys: [\"{public}\"]\nssh: \"\"\nremote: {remote}\n"))?;
    Ok(())
}

/// 默认的评估方目录：家目录下，在任何移植的工作目录之外。
pub fn default_evaluator_home() -> PathBuf {
    std::env::home_dir().unwrap_or_default().join("veriport-evaluator")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实的 npm 元数据（@anthropic-ai/claude-code-darwin-arm64 2.1.352），镜像和官方返回的签名相同。
    fn meta() -> serde_json::Value {
        serde_json::json!({
            "name": "@anthropic-ai/claude-code-darwin-arm64",
            "version": "2.1.352",
            "dist": {
                "integrity": "sha512-nFQT/8DKTi9isnACGbYzaaeokR9BlgUmVHGpw+f7XINBPtgTz4SBthcPH2wiHWDoTVOSIoC+NsBmTarVZvi2bA==",
                "signatures": [{
                    "sig": "MEUCIHloMIomDRIsXfNR2Dsy6oeHyqhQYEvGUuMvLkCos7haAiEAk7tjOBfdtnM0rqPtxKRsV/xxSDNBTOK24uryA726fzk=",
                    "keyid": NPM_KEY_ID
                }]
            }
        })
    }

    #[test]
    fn a_mirror_cannot_substitute_another_package() {
        let package = "@anthropic-ai/claude-code-darwin-arm64";
        assert_eq!(verified_npm_digest(package, &meta()).unwrap().len(), 64);
        // 换掉哈希、版本或包名，签名都不再成立；没有签名也不行。
        let mut changed = meta();
        changed["dist"]["integrity"] = format!("sha512-{}==", "A".repeat(86)).into();
        assert!(verified_npm_digest(package, &changed).is_err());
        let mut changed = meta();
        changed["version"] = "2.1.351".into();
        assert!(verified_npm_digest(package, &changed).is_err());
        assert!(verified_npm_digest("@anthropic-ai/claude-code-linux-x64", &meta()).is_err());
        let mut changed = meta();
        changed["dist"]["signatures"] = serde_json::json!([]);
        assert!(verified_npm_digest(package, &changed).is_err());
    }

    #[test]
    fn versions_are_checked_before_they_reach_a_url() {
        assert!(is_version("2.1.352") && is_version("2.1.352-beta.1"));
        for bad in ["", "<html>", "2.1", "2.1.3/../x", "stable"] {
            assert!(!is_version(bad), "{bad}");
        }
    }

    #[test]
    fn control_sequences_are_removed() {
        assert_eq!(strip_ansi("\u{1b}[1;32minfo\u{1b}[0m ok"), "info ok");
        assert_eq!(strip_ansi("10%\r50%\r100%"), "100%");
        assert_eq!(strip_ansi("a\r\nb"), "a\nb");
        assert_eq!(strip_ansi("\u{1b}]0;title\u{7}x\ty"), "x    y");
    }

    #[test]
    fn the_system_proxy_is_read_only_when_enabled() {
        let text = "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSPort : 7890\n  HTTPSProxy : 127.0.0.1\n}\n";
        assert_eq!(parse_system_proxy(text).as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parse_system_proxy(&text.replace("HTTPSEnable : 1", "HTTPSEnable : 0")), None);
        assert_eq!(parse_system_proxy("<dictionary> {\n}\n"), None);
    }
}
