//! 在后台托管一个带界面的 Claude Code，让“终端”页随时能连上去看和操作。
//!
//! 伪终端必须一直有人拿着，否则里面的程序会随之结束。所以拿着它的不是界面，而是一个独立的
//! `veriport tty-host` 进程：屏幕上出现的字节原样追加到一个文件，按键和窗口大小从一个命名管道进来。
//! 界面关掉再打开，把文件从头放一遍就回到同一个画面。

use std::path::{Path, PathBuf};

#[cfg(not(windows))]
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// 托管进程从这个环境变量里读自己要做什么。不写在命令行上：命令行里有任务文字的进程，
/// 会被模型一句 `pkill -f <任务里的词>` 误伤。
pub const JOB_ENV: &str = "VERIPORT_TTY_JOB";
/// 屏幕记录超过这么大就换一个新文件，由程序重画一遍。界面上的转圈动画每小时能写几十 MB。
const SCREEN_LIMIT: u64 = 24 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub command: Vec<String>,
    /// 屏幕记录。
    pub screen: PathBuf,
    /// 按键从这里进来。Windows 无界面运行时为空，screen 指向 stream-json 日志。
    pub keys: PathBuf,
    /// 结束时写下退出码的文件。
    pub exit: PathBuf,
    /// 时间上限，秒；0 表示不限。
    pub seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Message {
    Size { cols: u16, rows: u16 },
    Keys(String),
}

/// 界面这一头：把按键和窗口大小送给托管进程。
pub struct Link {
    sender: std::sync::mpsc::Sender<Message>,
}

impl Link {
    /// 托管进程不在时返回空。
    #[cfg(unix)]
    pub fn open(keys: &Path) -> Option<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
        // 非阻塞打开：另一头没有人读时立刻失败，而不是把界面卡住。
        let pipe = std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(keys).ok()?;
        if !pipe.metadata().ok()?.file_type().is_fifo() {
            return None;
        }
        // SAFETY: 描述符有效；只是换回阻塞方式，让长的粘贴能完整写进去。
        unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, 0) };
        Some(Self::writer(pipe))
    }

    #[cfg(windows)]
    pub fn open(keys: &Path) -> Option<Self> {
        windows::connect(keys).map(Self::writer)
    }

    fn writer(mut pipe: std::fs::File) -> Self {
        use std::io::Write;
        let (sender, messages) = std::sync::mpsc::channel::<Message>();
        // 写在单独的线程里：对方一时读不过来，界面也不停。
        std::thread::spawn(move || {
            for message in messages {
                let Ok(line) = serde_json::to_string(&message) else { continue };
                if pipe.write_all((line + "\n").as_bytes()).is_err() {
                    break;
                }
            }
        });
        Self { sender }
    }

    #[cfg(not(any(unix, windows)))]
    pub fn open(_: &Path) -> Option<Self> {
        None
    }

    /// 返回假表示托管进程已经不在了。
    pub fn send(&self, message: Message) -> bool {
        self.sender.send(message).is_ok()
    }
}

#[cfg(not(any(unix, windows)))]
pub fn host(_: &Job) -> Result<i32> {
    anyhow::bail!("{}", t!("the terminal is not available on this system", "这个系统上没有终端页"))
}

/// CreateProcessW 接受单个可写字符串，按 Windows argv 规则保护双引号及其前面的反斜杠。
/// 不经过 cmd.exe，任务里的 %, &, | 等字符没有特殊含义。
#[cfg(any(windows, test))]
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

#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub use windows::host;

/// 程序打开了哪些终端模式（备用屏幕、鼠标、括号粘贴等）。换新的屏幕记录时要先把它们写回去。
#[derive(Default)]
struct Modes {
    on: std::collections::BTreeMap<u16, bool>,
    /// 正读到一半的 `ESC [ ? …`。
    partial: Vec<u8>,
}

impl Modes {
    fn read(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match (self.partial.len(), byte) {
                (_, 0x1b) => self.partial = vec![byte],
                (1, b'[') | (2, b'?') => self.partial.push(byte),
                (3..=40, b'0'..=b'9' | b';') => self.partial.push(byte),
                (3..=41, b'h' | b'l') => {
                    for mode in String::from_utf8_lossy(&self.partial[3..]).split(';').filter_map(|mode| mode.parse().ok()) {
                        // 2026 是“这一帧还没画完”，不是持续的状态。
                        if mode != 2026 {
                            self.on.insert(mode, byte == b'h');
                        }
                    }
                    self.partial.clear();
                }
                _ => self.partial.clear(),
            }
        }
    }

    fn replay(&self) -> String {
        self.on.iter().map(|(mode, on)| format!("\x1b[?{mode}{}", if *on { 'h' } else { 'l' })).collect()
    }
}

#[cfg(unix)]
pub use unix::host;

#[cfg(unix)]
mod unix {
    use std::fs::{self, File};
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use anyhow::Context;

    use super::*;

    static STOP: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_term(_: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }

    fn open_pty(size: libc::winsize) -> Result<(File, OwnedFd)> {
        let (mut master, mut slave) = (0, 0);
        let mut size = size;
        // SAFETY: 两个描述符由系统填写，成功后所有权交给下面的 File 和 OwnedFd。
        unsafe {
            if libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) != 0 {
                return Err(std::io::Error::last_os_error()).context(t!("cannot open a terminal", "无法打开终端"));
            }
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
            // 非阻塞：写按键时对方可能正忙着输出，两边互相等就都停住了。
            libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK);
            Ok((File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)))
        }
    }

    fn set_size(master: &File, size: &libc::winsize) {
        // SAFETY: 描述符有效，参数是指向 winsize 的指针；系统随后通知里面的程序。
        unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, size) };
    }

    /// 运行到里面的程序结束、收到终止信号或到了时间上限，返回退出码（同时写进 `job.exit`）。
    pub fn host(job: &Job) -> Result<i32> {
        let result = run(job);
        let code = *result.as_ref().unwrap_or(&1);
        let _ = fs::remove_file(&job.keys);
        fs::write(&job.exit, format!("{code}\n"))?;
        result
    }

    fn run(job: &Job) -> Result<i32> {
        // SAFETY: 处理函数只写一个原子变量。
        unsafe { libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t) };
        let mut size = libc::winsize { ws_row: 36, ws_col: 120, ws_xpixel: 0, ws_ypixel: 0 };
        let (mut master, slave) = open_pty(size)?;
        let name = std::ffi::CString::new(job.keys.as_os_str().as_encoded_bytes())?;
        // SAFETY: 路径是有效的 C 字符串。只有用户自己能写。
        if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error()).with_context(|| job.keys.display().to_string());
        }
        // 自己也算一个写端，界面断开时不会读到文件尾。
        let mut keys = fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(&job.keys)?;
        let create = |path: &Path| fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path);
        let mut screen = create(&job.screen)?;

        let [program, arguments @ ..] = job.command.as_slice() else { anyhow::bail!("empty command") };
        let mut command = Command::new(program);
        command.args(arguments).env_remove(JOB_ENV).env("TERM", "xterm-256color").env("COLORTERM", "truecolor");
        if !["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|name| std::env::var(name).is_ok_and(|value| value.to_uppercase().contains("UTF"))) {
            // 从 Finder 启动的程序没有语言设置，中文会显示成乱码。
            command.env("LC_CTYPE", "UTF-8");
        }
        command.stdin(Stdio::from(slave.try_clone()?)).stdout(Stdio::from(slave.try_clone()?)).stderr(Stdio::from(slave));
        // SAFETY: 只调用可以在 fork 之后使用的系统调用：自成一个会话，并把这个终端作为控制终端。
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().context(t!("cannot start Claude Code", "无法启动 Claude Code"))?;
        // 命令对象还拿着终端的另一端；放掉之后，程序结束时这边才读得到结尾。
        drop(command);

        let deadline = (job.seconds > 0).then(|| Instant::now() + Duration::from_secs(job.seconds));
        let (mut stopped, mut redraw): (Option<Instant>, Option<Instant>) = (None, None);
        let mut modes = Modes::default();
        let (mut pending, mut typed) = (Vec::new(), Vec::new());
        let mut written = 0;
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let write = if pending.is_empty() { 0 } else { libc::POLLOUT };
            let mut ready = [
                libc::pollfd { fd: master.as_raw_fd(), events: libc::POLLIN | write, revents: 0 },
                libc::pollfd { fd: keys.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            ];
            // SAFETY: 数组和长度一致。被信号打断时直接进入下面的检查。
            unsafe { libc::poll(ready.as_mut_ptr(), ready.len() as libc::nfds_t, 200) };

            // 先看结束没有再读：结束之前写出的内容，下面这一轮一定读得到。
            let ended = child.try_wait()?;
            loop {
                match master.read(&mut buffer) {
                    Ok(count) if count > 0 => {
                        modes.read(&buffer[..count]);
                        screen.write_all(&buffer[..count])?;
                        written += count as u64;
                        if ended.is_none() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    _ => break,
                }
            }
            if let Some(status) = ended {
                return Ok(if stopped.is_some() { 143 } else { status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(1)) });
            }

            while let Ok(count @ 1..) = keys.read(&mut buffer) {
                typed.extend_from_slice(&buffer[..count]);
            }
            while let Some(end) = typed.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = typed.drain(..=end).collect();
                match serde_json::from_slice(&line) {
                    Ok(Message::Keys(text)) => pending.extend_from_slice(text.as_bytes()),
                    Ok(Message::Size { cols, rows }) if cols > 1 && rows > 1 => {
                        (size.ws_col, size.ws_row) = (cols, rows);
                        set_size(&master, &size);
                    }
                    _ => {}
                }
            }
            if !pending.is_empty() {
                if let Ok(count) = master.write(&pending) {
                    pending.drain(..count);
                }
            }

            if written > SCREEN_LIMIT {
                // 换成新文件而不是清空：界面靠文件的编号认出换过了，从头读起。
                let fresh = job.screen.with_extension("new");
                let _ = fs::remove_file(&fresh);
                let mut next = create(&fresh)?;
                next.write_all(modes.replay().as_bytes())?;
                fs::rename(&fresh, &job.screen)?;
                (screen, written) = (next, 0);
                // 窗口大小变一下再变回来，程序就会把整个画面重画一遍。
                set_size(&master, &libc::winsize { ws_row: size.ws_row - 1, ..size });
                redraw = Some(Instant::now() + Duration::from_millis(300));
            }
            if redraw.is_some_and(|at| Instant::now() >= at) {
                set_size(&master, &size);
                redraw = None;
            }

            let late = deadline.is_some_and(|deadline| Instant::now() >= deadline);
            let group = child.id() as libc::pid_t;
            match stopped {
                None if late || STOP.load(Ordering::Relaxed) => {
                    if late {
                        eprintln!("{}", t!("time limit reached, stopped", "到达时间上限，已停止"));
                    }
                    stopped = Some(Instant::now());
                    // SAFETY: 这个进程组是上面 setsid 新建的，组号就是它的 pid，而且还没有被回收。
                    unsafe { libc::killpg(group, libc::SIGTERM) };
                }
                // 给它几秒收拾自己启动的进程，还不走就强行结束。
                Some(at) if at.elapsed() > Duration::from_secs(4) => {
                    // SAFETY: 同上。
                    unsafe { libc::killpg(group, libc::SIGKILL) };
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{quote, Modes};

    #[test]
    fn modes_are_followed_even_when_a_sequence_is_split() {
        let mut modes = Modes::default();
        modes.read(b"\x1b[?1049h\x1b[?1000;1006h text \x1b[31m \x1b[?20");
        modes.read(b"04h\x1b[?1000l\x1b[?2026h");
        assert_eq!(modes.replay(), "\x1b[?1000l\x1b[?1006h\x1b[?1049h\x1b[?2004h");
    }

    /// 按微软文档里 C 运行时拆命令行的规则拆开，node.exe 就是这样读的：引号前的反斜杠两个算一个，
    /// 剩下一个时那个引号是普通字符。
    fn split(line: &str) -> Vec<String> {
        let (mut all, mut one, mut open, mut inside, mut slashes) = (Vec::new(), String::new(), false, false, 0);
        for c in line.chars() {
            if c == '\\' {
                (slashes, open) = (slashes + 1, true);
                continue;
            }
            let literal = c == '"' && slashes % 2 == 1;
            one.extend(std::iter::repeat_n('\\', if c == '"' { slashes / 2 } else { slashes }));
            slashes = 0;
            match c {
                '"' if !literal => (inside, open) = (!inside, true),
                ' ' | '\t' if !inside => {
                    if std::mem::take(&mut open) {
                        all.push(std::mem::take(&mut one));
                    }
                }
                _ => {
                    one.push(c);
                    open = true;
                }
            }
        }
        one.extend(std::iter::repeat_n('\\', slashes));
        if open {
            all.push(one);
        }
        all
    }

    #[test]
    fn a_task_survives_the_windows_command_line_unchanged() {
        let arguments = [
            r"C:\Program Files\nodejs\node.exe",
            "-p",
            "/skill:port 用 Rust 重写 \"fastx\"\n第二行：100% & %PATH% ^ | < > !x!\r\n\t结尾\\",
            r#"\\"quoted\\" C:\with space\"#,
            "",
            "'single' $(x) `y`",
        ];
        let line = arguments.map(quote).join(" ");
        assert_eq!(split(&line), arguments);
    }
}
