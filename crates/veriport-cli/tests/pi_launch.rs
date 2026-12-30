//! 用 pi 启动一次运行：参数、环境、运行记录和“接着做”。pi 由真的 `veriport drive` 经 RPC 驱动。
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use veriport_core::launch::{self, Config, Detection, Gateway, Run, State, Tool};

fn scratch(name: &str) -> PathBuf {
    // 不读真实的配置目录：那里可能存着用户自己的模型来源。
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::env::set_var("VERIPORT_HOME", std::env::temp_dir().join(format!("veriport-pi-launch-test-{}-home", std::process::id()))));
    let dir = std::env::temp_dir().join(format!("veriport-pi-launch-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn wait_for(run: &Run, done: impl Fn(State) -> bool) -> State {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = run.state();
        if done(state) || Instant::now() > deadline {
            return state;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 假的 pi：记下收到的参数、环境变量和任务，照 pi 的 RPC 方式吐几行。
fn fake_pi(dir: &Path) -> Detection {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(dir.join("pi")).unwrap();
    fs::write(dir.join("pi/veriport.ts"), "").unwrap();
    let script = r##"#!/bin/sh
printf '%s\n' "$@" > "DIR/args.txt"
env | grep -E '^(VERIPORT_|PI_)' | sort > "DIR/env.txt"
while IFS= read -r line; do
  case "$line" in
    *'"type":"get_state"'*)
      echo '{"type":"response","id":"veriport-state","command":"get_state","success":true,"data":{"sessionId":"01a2b076-24af-7627-ad7c-312fcdd4a4a3"}}' ;;
    *'"type":"prompt"'*)
      printf '%s\n' "$line" > "DIR/prompt.txt"
      echo '{"type":"response","id":"veriport-prompt","command":"prompt","success":true}'
      echo '{"type":"turn_start"}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"x"}}'
      echo '{"type":"tool_execution_start","toolCallId":"c1","toolName":"veriport_role","args":{"role":"profiler","description":"profile x","task":"t"}}'
      echo '{"type":"tool_execution_update","toolCallId":"c1","toolName":"veriport_role","args":{},"partialResult":{"content":[],"details":{"role":"profiler","call":"bash: x --help"}}}'
      echo '{"type":"tool_execution_update","toolCallId":"c2","toolName":"bash","args":{},"partialResult":{"content":[]}}'
      echo '{"type":"tool_execution_end","toolCallId":"c3","toolName":"write","result":{"content":[{"type":"text","text":"veriport: refused"}]},"isError":true}'
      echo '{"type":"agent_end","messages":[{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"not recommended"}]}]}'
      echo '{"type":"agent_settled","aborted":false}' ;;
  esac
done
"##
    .replace("DIR", &dir.display().to_string());
    let path = bin.join("pi");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    Detection {
        pi: Tool { path: Some(path), version: "fake".into() },
        veriport: Tool { path: Some(PathBuf::from(env!("CARGO_BIN_EXE_veriport"))), version: "test".into() },
        git: Tool { path: Some("/usr/bin/git".into()), version: "fake".into() },
        plugin: Some(dir.to_path_buf()),
        gateway: Gateway {
            url: "http://127.0.0.1:1".into(),
            reachable: true,
            models: vec![launch::Model { id: "kimi/k3".into(), reasoning: Some(true), reasoning_levels: vec!["low".into(), "high".into()], context: 1_048_576, output: 131_072, ..Default::default() }],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn pi_is_the_default_agent_and_runs_with_the_veriport_extension() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::En);
    let dir = scratch("pi");
    let detection = fake_pi(&dir);
    let work = dir.join("work");
    // 不要进度汇报：这里用的是真的 veriport，会去问本机真实的网关。
    let mut config = Config { request: "rewrite x in Rust".into(), model: "deepseek/deepseek-flash".into(), gateway: "http://127.0.0.1:3425/".into(), summary_model: launch::NO_SUMMARY.into(), ..Default::default() };
    assert_eq!(config.agent, "pi");
    config.role_models.insert("implementer".into(), "kimi/k3".into());
    config.tune("kimi/k3", "thinking", "low").unwrap();
    config.tune("kimi/k3", "context", "200k").unwrap();
    let run = launch::start(&work, &config, &detection).unwrap();
    assert_eq!(wait_for(&run, |state| state != State::Running), State::Finished);

    let args = fs::read_to_string(dir.join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    // 任务不在命令行上，经 RPC 送进去。
    assert!(!args.contains(&"-p") && !args.iter().any(|arg| arg.contains("rewrite x")), "{args:?}");
    assert!(fs::read_to_string(dir.join("prompt.txt")).unwrap().contains(r#""message":"/skill:port rewrite x in Rust""#));
    let after = |flag: &str| args[args.iter().position(|arg| *arg == flag).unwrap_or_else(|| panic!("no {flag} in {args:?}")) + 1];
    assert!(after("--extension").ends_with("pi/veriport.ts"));
    assert!(after("--skill").ends_with("skills/port"));
    assert!(after("--append-system-prompt").ends_with("pi/supervisor.md"));
    assert_eq!(after("--provider"), "veriport");
    assert_eq!(after("--model"), "deepseek/deepseek-flash");
    assert_eq!(after("--mode"), "rpc");
    assert!(after("--tools").contains("veriport_role"));
    // 用户平时的扩展、技能和项目配置不带进来；Claude Code 的参数一个都没有。
    for flag in ["--no-extensions", "--no-skills", "--no-approve"] {
        assert!(args.contains(&flag), "{flag} missing");
    }
    // 1.0.4 之前的 pi 不认识 --no-mcp，会直接退出；MCP 已经由 --no-extensions 关掉。
    assert!(!args.contains(&"--no-mcp"));
    assert!(!args.iter().any(|arg| arg.starts_with("--plugin-dir") || arg.starts_with("--permission-mode") || arg.starts_with("--output-format")));

    let env = fs::read_to_string(dir.join("env.txt")).unwrap();
    assert!(env.contains("VERIPORT_HOST_GUIDE=Authoring host: ") && env.contains("target/veriport-tmp"));
    assert!(env.contains("VERIPORT_PI_BASE_URL=http://127.0.0.1:3425\n"), "{env}");
    assert!(env.contains("VERIPORT_PI_ROLE_MODELS={") && env.contains("\"implementer\":\"kimi/k3\"") && env.contains("\"profiler\":\"deepseek/deepseek-flash\""), "{env}");
    // 这次用到的每一个模型都登记了，连同它会怎样运行；来源没列出的取保守值。
    let models = env.lines().find_map(|line| line.strip_prefix("VERIPORT_PI_MODELS=")).unwrap();
    let models: serde_json::Value = serde_json::from_str(models).unwrap();
    assert_eq!(
        models,
        serde_json::json!([
            {"id":"deepseek/deepseek-flash","reasoning":false,"levels":[],"thinking":"off","context":200000,"output":16384},
            {"id":"kimi/k3","reasoning":true,"levels":["low","high"],"thinking":"low","context":200000,"output":64000}
        ])
    );
    assert_eq!(after("--thinking"), "off");
    // 默认是试运行：扩展拦下命令。独立的 pi 配置目录在工作目录下面。
    assert!(env.contains("VERIPORT_PI_NO_COMMANDS=1\n"), "{env}");
    assert!(env.contains(&format!("PI_CODING_AGENT_DIR={}", work.canonicalize().unwrap().join(".veriport-runs/pi-config").display())), "{env}");
    assert!(!env.contains("VERIPORT_ROLE=") && !env.contains("VERIPORT_DRIVE_JOB"), "{env}");
    // 扩展据此把角色还没写完的话也送过来。
    assert!(env.contains("VERIPORT_PI_STREAM=1\n"), "{env}");
    assert!(env.contains("VERIPORT_PARALLEL=2\n"), "{env}");

    // 逐字增量和普通工具的输出片段不进记录；角色的每一步留着。
    let log = fs::read_to_string(&run.log).unwrap();
    assert!(!log.contains("message_update") && !log.contains("\"c2\""), "{log}");
    let progress = run.progress();
    assert_eq!(progress.who, ["main", "profiler", ""], "{:?}", progress.recent);
    assert!(progress.recent[0].contains("profiler: profile x"), "{:?}", progress.recent);
    assert!(progress.recent[1].contains("bash: x --help"), "{:?}", progress.recent);
    assert!(progress.recent[2].starts_with("not permitted  write"), "{:?}", progress.recent);
    assert_eq!(progress.result.as_deref(), Some("finished, 1 turns: not recommended"));

    // 界面要的“带终端”对 pi 不适用：照样无界面运行，活动从这份记录里读，角色是谁也从这里看。
    let from_ui = Config { terminal: true, ..config.clone() };
    assert_eq!(from_ui.problems(&detection), Vec::<String>::new());
    let run = launch::start(&work, &from_ui, &detection).unwrap();
    assert_eq!(wait_for(&run, |state| state != State::Running), State::Finished);
    assert!(run.session.is_none() && run.transcript() == Some(run.log.clone()));
    // 结束了的运行不再接收消息，也没有“正在写”的话。
    assert!(!run.listens() && run.live().is_empty() && run.tell("hello").is_err());
    assert!(!fs::read_to_string(&run.log).unwrap().contains("turn_start"));
    assert_eq!(run.crew().get("profiler"), Some(&false), "结束了的运行里没有人还在干活");
    let (lines, _) = veriport_core::transcript::Follower::new(&run.log).poll();
    let shown: Vec<(&str, &str)> = lines.iter().map(|line| (line.who.as_str(), line.text.as_str())).collect();
    assert_eq!(shown[..3], [("", "Session started: pi"), ("main", "→ profiler  profile x"), ("main", "t")], "{shown:?}");
    assert!(shown.contains(&("profiler", "bash: x --help")) && shown.contains(&("main", "veriport: refused")), "{shown:?}");

    // 接着做：载入 pi 的原会话，不再重发任务；同一条会话的几次运行算一个任务。
    assert_eq!(run.pi_session().as_deref(), Some("01a2b076-24af-7627-ad7c-312fcdd4a4a3"));
    assert!(run.resumable());
    let detection = Detection { gateway: Gateway { url: config.gateway.clone(), ..detection.gateway.clone() }, ..detection };
    let next = launch::resume(&work, &run, &detection).unwrap();
    assert_eq!(wait_for(&next, |state| state != State::Running), State::Finished);
    let args = fs::read_to_string(dir.join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert!(fs::read_to_string(dir.join("prompt.txt")).unwrap().contains(r#""message":"Continue the interrupted VeriPort task"#));
    assert_eq!(args[args.iter().position(|arg| *arg == "--session").unwrap() + 1], "01a2b076-24af-7627-ad7c-312fcdd4a4a3");
    assert!(launch::tasks(&work).iter().any(|(task, attempts)| task.id == next.id && *attempts >= 2));
    let error = launch::resume(&work, &run, &detection).unwrap_err().to_string();
    assert!(error.contains("newer run"), "{error}");

    // 真实运行不拦命令；用 pi 自己的登录时不设模型来源，也不换配置目录。
    let real = Config { permission_mode: "bypassPermissions".into(), gateway: String::new(), ..config.clone() };
    let run = launch::start(&work, &real, &detection).unwrap();
    assert_eq!(wait_for(&run, |state| state != State::Running), State::Finished);
    let env = fs::read_to_string(dir.join("env.txt")).unwrap();
    assert!(env.contains("VERIPORT_PI_NO_COMMANDS=0\n") && !env.contains("VERIPORT_PI_BASE_URL") && !env.contains("PI_CODING_AGENT_DIR"), "{env}");
    assert!(!fs::read_to_string(dir.join("args.txt")).unwrap().contains("--provider"));
}

/// Windows 上 npm 装的 pi 是 `pi.cmd`：换成 `node.exe <入口>` 启动，后面的参数和直接运行 pi 时一样。
/// 解析启动脚本不看系统，所以这里用一个叫 node.exe 的假程序就能走完整个启动过程。
#[test]
fn a_pi_that_is_a_windows_launcher_script_runs_through_node() {
    let dir = scratch("launcher");
    let mut detection = fake_pi(&dir);
    let npm = dir.join("npm 全局");
    let script = npm.join("node_modules/pi/cli.js");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(&script, "").unwrap();
    fs::rename(dir.join("bin/pi"), npm.join("node.exe")).unwrap();
    fs::write(npm.join("pi.cmd"), "@ECHO off\r\n\"%_prog%\"  \"%dp0%\\node_modules\\pi\\cli.js\" %*\r\n").unwrap();
    detection.pi.path = Some(npm.join("pi.cmd"));
    let request = "rewrite \"x\"\n第二行 100% %PATH% & more";
    let config = Config { request: request.into(), model: "kimi/k3".into(), gateway: String::new(), summary_model: launch::NO_SUMMARY.into(), ..Default::default() };
    let run = launch::start(&dir.join("work"), &config, &detection).unwrap();
    assert_eq!(wait_for(&run, |state| state != State::Running), State::Finished, "{:?}", fs::read_to_string(&run.errors));
    let args = fs::read_to_string(dir.join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[..2], [script.to_str().unwrap(), "--no-extensions"]);
    let prompt: serde_json::Value = serde_json::from_str(&fs::read_to_string(dir.join("prompt.txt")).unwrap()).unwrap();
    assert_eq!(prompt["message"], format!("/skill:port {request}"));

    // 启动脚本坏了：说明原因，不启动。
    fs::remove_file(&script).unwrap();
    let error = launch::start(&dir.join("work"), &config, &detection).unwrap_err().to_string();
    assert!(error.contains("pi.cmd"), "{error}");
}
