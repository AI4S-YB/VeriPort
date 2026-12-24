//! Windows 原生后台托管。交互运行用 ConPTY，无界面运行直接收集 stream-json。
//! 两种模式都在创建进程时就加入同一个 Job Object。托管程序意外退出也会收掉整棵进程树。

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::{Console::*, JobObjects::*, Pipes::*, Threading::*};

use super::{Job, Message, Modes, SCREEN_LIMIT};

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// 仅接收下方 Win32 创建/打开函数返回的新句柄。
unsafe fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub(crate) fn created(process: &impl AsRawHandle) -> io::Result<u64> {
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: 进程句柄在调用期间有效，四个输出指针指向独立的 FILETIME。
    unsafe { check(GetProcessTimes(process.as_raw_handle(), &mut start, &mut end, &mut kernel, &mut user))? };
    Ok(u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime))
}

pub(crate) fn alive(pid: u32, start: u64) -> bool {
    // SAFETY: 只申请查询和等待权限。PID 重用或旧版记录缺少创建时间时一律视为失联。
    unsafe {
        let Ok(process) = owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid)) else { return false };
        created(&process).ok() == Some(start) && WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT
    }
}

fn stop_name(pid: u32, start: u64) -> Vec<u16> {
    wide(&format!(r"Local\VeriPort-stop-{pid}-{start}"))
}

pub(crate) fn stop(pid: u32, start: u64) -> Result<()> {
    let name = stop_name(pid, start);
    // 刚点启动时托管进程可能还没建好事件。只向它发通知，绝不根据记录里的 PID 杀进程。
    for _ in 0..50 {
        // SAFETY: 名字以 NUL 结尾，事件句柄只用于发信号。
        unsafe {
            if let Ok(event) = owned(OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr())) {
                return Ok(check(SetEvent(event.as_raw_handle()))?);
            }
        }
        if !alive(pid, start) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    bail!("{}", t!("cannot contact the run host", "无法联系托管进程"))
}

fn pipe_name(token: &str) -> String {
    format!(r"\\.\pipe\VeriPort-{token}")
}

pub(super) fn connect(keys: &Path) -> Option<File> {
    let token = fs::read_to_string(keys).ok()?;
    if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    File::options().write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(pipe_name(&token)).ok()
}

fn listen(keys: &Path, tx: mpsc::Sender<Message>) -> Result<()> {
    let token = format!("{:016x}{:016x}", getrandom::u64()?, getrandom::u64()?);
    let name = wide(&pipe_name(&token));
    // SAFETY: 同步字节管道，拒绝远程客户端，默认使用当前进程的访问控制。
    let create = move |flags| unsafe {
        owned(CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_INBOUND | flags, PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 0, 65536, 0, null()))
    };
    let mut pipe = create(FILE_FLAG_FIRST_PIPE_INSTANCE)?;
    fs::write(keys, token)?;
    thread::spawn(move || loop {
        // SAFETY: pipe 独占这个同步句柄。客户端可能在 ConnectNamedPipe 之前就连上了。
        if unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) } == 0 {
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => {}
                ERROR_NO_DATA => {
                    // 窗口曾在服务端开始等连接之前就关掉了。
                    let Ok(next) = create(0) else { break };
                    pipe = next;
                    continue;
                }
                _ => break,
            }
        }
        let Ok(next) = create(0) else { break };
        let client = File::from(std::mem::replace(&mut pipe, next));
        let tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(client).lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str(&line) {
                    if tx.send(message).is_err() {
                        break;
                    }
                }
            }
        });
    });
    Ok(())
}

struct Console(HPCON);

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: 只关闭一次，读线程仍在排空输出。
        unsafe { ClosePseudoConsole(self.0) }
    }
}

const INITIAL: COORD = COORD { X: 120, Y: 36 };

impl Console {
    fn open(input: &io::PipeReader, output: &io::PipeWriter) -> Result<Self> {
        let mut console = 0;
        // SAFETY: 两端均为同步管道，系统在返回前复制所需句柄。
        let hr = unsafe { CreatePseudoConsole(INITIAL, input.as_raw_handle(), output.as_raw_handle(), 0, &mut console) };
        ensure!(hr >= 0, "CreatePseudoConsole: {hr:#x}");
        Ok(Self(console))
    }

    fn resize(&self, size: COORD) -> Result<()> {
        // SAFETY: 此线程拥有控制台，尺寸已经检查。
        let hr = unsafe { ResizePseudoConsole(self.0, size) };
        ensure!(hr >= 0, "ResizePseudoConsole: {hr:#x}");
        Ok(())
    }
}

// CreateProcessW 接受单个可写字符串，按 Windows argv 规则保护双引号及其前面的反斜杠。
// 不经过 cmd.exe，任务里的 %, &, | 等字符没有特殊含义。
fn quote(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        out.extend(std::iter::repeat_n('\\', if c == '"' { slashes * 2 + 1 } else { slashes }));
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: 列表已初始化，底层存储的生存期覆盖这个对象。
        unsafe { DeleteProcThreadAttributeList(self.0) }
    }
}

fn spawn(job: &Job, console: Option<&Console>, output: &io::PipeWriter) -> Result<(OwnedHandle, OwnedHandle)> {
    let program = job.command.first().context("empty command")?;
    ensure!(!job.command.iter().any(|arg| arg.contains('\0')), "NUL in argument");
    let exe = wide(program);
    let mut line = wide(&job.command.iter().map(|arg| quote(arg)).collect::<Vec<_>>().join(" "));
    let mut info = PROCESS_INFORMATION::default();
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    // ConPTY 要显式指定三个空句柄，否则子进程会继续读写托管程序的 NUL 和错误日志。
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    let stdin = File::open("NUL")?;
    let handles = [stdin.as_raw_handle(), output.as_raw_handle(), io::stderr().as_raw_handle()];
    // SAFETY: 列表大小由系统给出，所有属性和句柄保留到 CreateProcessW 返回。
    // 只有无界面模式继承明确列出的三个标准句柄，Job Object 本身不可继承。
    unsafe {
        let tree = owned(CreateJobObjectW(null(), null()))?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        check(SetInformationJobObject(
            tree.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let ptr = storage.as_mut_ptr().cast();
        check(InitializeProcThreadAttributeList(ptr, 2, 0, &mut bytes))?;
        let attrs = Attributes(ptr);
        startup.lpAttributeList = attrs.0;
        let raw = tree.as_raw_handle();
        check(UpdateProcThreadAttribute(
            ptr,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            (&raw const raw).cast(),
            size_of::<HANDLE>(),
            null_mut(),
            null(),
        ))?;
        let mut flags = EXTENDED_STARTUPINFO_PRESENT;
        if let Some(console) = console {
            check(UpdateProcThreadAttribute(
                ptr,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console.0 as _,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            ))?;
        } else {
            for handle in handles {
                check(SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT))?;
            }
            check(UpdateProcThreadAttribute(
                ptr,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(&handles),
                null_mut(),
                null(),
            ))?;
            [startup.StartupInfo.hStdInput, startup.StartupInfo.hStdOutput, startup.StartupInfo.hStdError] = handles;
            flags |= CREATE_NO_WINDOW;
        }
        check(CreateProcessW(
            exe.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            console.is_none() as i32,
            flags,
            null(),
            null(),
            &startup.StartupInfo,
            &mut info,
        ))
        .context(t!("cannot start Claude Code", "无法启动 Claude Code"))?;
        CloseHandle(info.hThread);
        Ok((tree, owned(info.hProcess)?))
    }
}

fn record(input: io::PipeReader, mut file: File, path: &Path, tx: Option<mpsc::Sender<Message>>) -> Result<()> {
    let Some(tx) = tx else {
        let mut reader = BufReader::new(input);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line)? != 0 {
            if !String::from_utf8_lossy(&line).contains(r#""subtype":"thinking_tokens""#) {
                file.write_all(&line)?;
            }
            line.clear();
        }
        return Ok(());
    };
    let mut input = input;
    let mut modes = Modes::default();
    let mut written = 0;
    let mut buf = vec![0; 65536];
    loop {
        let count = input.read(&mut buf)?;
        if count == 0 {
            return Ok(());
        }
        modes.read(&buf[..count]);
        file.write_all(&buf[..count])?;
        written += count as u64;
        if written > SCREEN_LIMIT {
            let fresh = path.with_extension("new");
            let mut next = File::create(&fresh)?;
            next.write_all(modes.replay().as_bytes())?;
            fs::rename(&fresh, path)?;
            file = next;
            written = 0;
            // 零尺寸仅为托管进程内部的重画请求。
            let _ = tx.send(Message::Size { cols: 0, rows: 0 });
        }
    }
}

fn run(job: &Job) -> Result<i32> {
    let pid = std::process::id();
    // SAFETY: 打开当前进程取得与启动方相同的创建时间。事件仅供当前会话使用。
    let stop = unsafe {
        let host = owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?;
        owned(CreateEventW(null(), 1, 0, stop_name(pid, created(&host)?).as_ptr()))?
    };
    let (reader, output) = io::pipe()?;
    let (input, mut writer) = io::pipe()?;
    let (tx, rx) = mpsc::channel();
    let console = if job.keys.as_os_str().is_empty() {
        None
    } else {
        listen(&job.keys, tx.clone())?;
        Some(Console::open(&input, &output)?)
    };
    drop(input);
    let file = File::create(&job.screen)?;
    let (tree, child) = spawn(job, console.as_ref(), &output)?;
    drop(output);
    let path = job.screen.clone();
    let redraw = console.as_ref().map(|_| tx);
    let (failure, failed) = mpsc::channel();
    let drain = thread::spawn(move || {
        let result = record(reader, file, &path, redraw);
        if result.is_err() {
            let _ = failure.send(());
        }
        result
    });
    // 大段粘贴可能堵住写端。读、写、等待进程分别进行，停止和超时不受背压影响。
    let (send, keys) = mpsc::channel::<String>();
    thread::spawn(move || {
        for text in keys {
            if writer.write_all(text.as_bytes()).is_err() {
                break;
            }
        }
    });
    let start = Instant::now();
    let mut size = INITIAL;
    let mut restore = None;
    let handles = [child.as_raw_handle(), stop.as_raw_handle()];
    let tick = if console.is_some() { 16 } else { 150 };
    let code = loop {
        // SAFETY: 两个等待对象由本线程持有，循环结束前不会释放。
        let status = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, tick) };
        if status == WAIT_FAILED {
            return Err(io::Error::last_os_error().into());
        }
        if status == WAIT_OBJECT_0 {
            let mut code = 0;
            unsafe { check(GetExitCodeProcess(handles[0], &mut code))? };
            break code as i32;
        }
        let late = job.seconds != 0 && start.elapsed().as_secs() >= job.seconds;
        if late || status == WAIT_OBJECT_0 + 1 || failed.try_recv().is_ok() {
            if late {
                eprintln!("{}", t!("time limit reached, stopped", "到达时间上限，已停止"));
            }
            // SAFETY: 只停止本次启动时创建的进程树。
            unsafe { check(TerminateJobObject(tree.as_raw_handle(), 143))? };
            break 143;
        }
        if let Some(console) = &console {
            for message in rx.try_iter().take(256) {
                match message {
                    Message::Keys(text) => {
                        let _ = send.send(text);
                    }
                    Message::Size { cols: 0, rows: 0 } => {
                        console.resize(COORD { Y: size.Y - 1, ..size })?;
                        restore = Some(Instant::now() + Duration::from_millis(300));
                    }
                    Message::Size { cols, rows } if (2..=32767).contains(&rows) && (2..=32767).contains(&cols) => {
                        size = COORD { X: cols as i16, Y: rows as i16 };
                        console.resize(size)?;
                        restore = None;
                    }
                    _ => {}
                }
            }
            if restore.is_some_and(|at| Instant::now() >= at) {
                console.resize(size)?;
                restore = None;
            }
        }
    };
    drop(tree);
    drop(console);
    drop(send);
    drain.join().map_err(|_| anyhow::anyhow!("output thread panicked"))??;
    Ok(code)
}

pub fn host(job: &Job) -> Result<i32> {
    let result = run(job);
    let code = *result.as_ref().unwrap_or(&1);
    if !job.keys.as_os_str().is_empty() {
        let _ = fs::remove_file(&job.keys);
    }
    fs::write(&job.exit, format!("{code}\n"))?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_rotation_preserves_modes_and_the_end_of_the_stream() {
        let path = std::env::temp_dir().join(format!("veriport-{}.screen", std::process::id()));
        let file = File::create(&path).unwrap();
        let (input, mut output) = io::pipe().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::scope(|scope| {
            let recording = scope.spawn(|| record(input, file, &path, Some(tx)));
            output.write_all(b"\x1b[?1049h\x1b[?2004h").unwrap();
            let chunk = [b'x'; 65536];
            for _ in 0..=SCREEN_LIMIT / chunk.len() as u64 {
                output.write_all(&chunk).unwrap();
            }
            output.write_all(b"the-end").unwrap();
            drop(output);
            recording.join().unwrap().unwrap();
        });
        assert!(rx.try_recv().is_ok());
        let screen = fs::read(&path).unwrap();
        assert!(screen.len() < SCREEN_LIMIT as usize);
        assert!(screen.starts_with(b"\x1b[?1049h\x1b[?2004h") && screen.ends_with(b"the-end"));
        fs::remove_file(path).unwrap();
    }
}
