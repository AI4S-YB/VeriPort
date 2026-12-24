//! VeriPort 的核心逻辑：项目读取、锁定、写入防护、发现记录和验收报告。
//! 命令行程序和桌面界面都只是这个库的入口。

pub mod advice;
pub mod attest;
pub mod bench;
pub mod checks;
pub mod compare;
pub mod corpus;
pub mod crosscheck;
pub mod eval;
pub mod events;
pub mod findings;
pub mod guard;
pub mod launch;
pub mod lock;
pub mod project;
pub mod refissue;
pub mod rulings;
pub mod report;
pub mod sandbox;
pub mod shadow;
pub mod stages;
pub mod template;
pub mod thickness;
pub mod transform;
pub mod worth;

mod loose;

/// 让命令行在输出管道被关闭时（例如接了 `| head`）安静退出，而不是报错崩溃。
pub fn quiet_on_closed_pipe() {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

pub use project::Project;
