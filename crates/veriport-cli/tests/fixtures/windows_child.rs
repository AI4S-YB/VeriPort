use std::io::{self, IsTerminal};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::time::Duration;

#[link(name = "kernel32")]
extern "system" {
    fn GetConsoleScreenBufferInfo(handle: std::os::windows::io::RawHandle, info: *mut [i16; 11]) -> i32;
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().unwrap() == "grandchild" {
        let _file = std::fs::File::options().create(true).write(true).share_mode(0).open("grandchild.lock").unwrap();
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let interactive = args.peek().unwrap() != "-p";
    if !interactive {
        args.next();
    }
    let request = args.next().unwrap();
    if request.contains("veriport/ledger.md") {
        let rest = args.collect::<Vec<_>>();
        assert!(!request.starts_with("/veriport:port"));
        assert!(!rest.iter().any(|s| s == "--session-id"));
        let id = &rest[rest.iter().position(|s| s == "--resume").unwrap() + 1];
        assert!(std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap()).join(format!("projects/test/{id}.jsonl")).exists());
        println!("resumed {id}");
        std::thread::sleep(Duration::from_secs(30));
        return;
    }
    let name = request.split_whitespace().nth(1).unwrap();
    assert_eq!(request, format!("/veriport:port {name} 中文 \"a & b\" C:\\with space\\"));
    assert_eq!(io::stdin().is_terminal(), interactive);
    assert_eq!(io::stdout().is_terminal(), interactive);
    assert!(std::env::var_os("VERIPORT_TTY_JOB").is_none());
    let rest = args.collect::<Vec<_>>();
    let guide = &rest[rest.iter().position(|s| s == "--append-system-prompt").unwrap() + 1];
    assert!(guide.contains("Authoring host: Windows") && guide.contains("target/veriport-tmp"));
    assert_eq!(rest.iter().any(|s| s == "--session-id"), interactive);
    assert_eq!(rest.iter().any(|s| s == "stream-json"), !interactive);
    match name {
        "resume" => {
            let id = &rest[rest.iter().position(|s| s == "--session-id").unwrap() + 1];
            let dir = std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap()).join("projects/test");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{id}.jsonl")), "{\"type\":\"assistant\"}\n").unwrap();
            println!("ready to stop");
            std::thread::sleep(Duration::from_secs(30));
        }
        "interactive" => {
            println!("is-a-terminal");
            let mut info = [0; 11];
            loop {
                // CONSOLE_SCREEN_BUFFER_INFO 由 11 个 16 位字段组成，前两个是宽、高。
                assert_ne!(unsafe { GetConsoleScreenBufferInfo(io::stdout().as_raw_handle(), &mut info) }, 0);
                if info[..2] == [91, 27] {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            println!("resized");
            let mut line = String::new();
            io::stdin().read_line(&mut line).unwrap();
            println!("got <{}>", line.trim());
            std::process::exit(3);
        }
        "headless" => {
            println!(r#"{{"subtype":"thinking_tokens"}}"#);
            println!(r#"{{"type":"result"}}"#);
            eprintln!("diagnostic");
        }
        _ => {
            std::process::Command::new(std::env::current_exe().unwrap()).arg("grandchild").status().unwrap();
        }
    }
}
