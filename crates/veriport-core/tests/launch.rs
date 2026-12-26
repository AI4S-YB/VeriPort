//! 启动器：用一个假的 `claude` 脚本检查启动、查看、停止和时间上限。不调用任何模型。
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use veriport_core::launch::{self, Config, Detection, Gateway, Run, State, Tool};

fn scratch(name: &str) -> PathBuf {
    // 不读真实的配置目录：那里可能存着用户自己的模型来源。
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::env::set_var("VERIPORT_HOME", std::env::temp_dir().join(format!("veriport-launch-test-{}-home", std::process::id()))));
    let dir = std::env::temp_dir().join(format!("veriport-launch-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

/// 假的 claude：把收到的参数和环境记下来，输出两行 stream-json，然后按 `body` 行事。
fn fake_claude(dir: &Path, body: &str) -> Detection {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{0}/args.txt\"\nenv | grep -E '^(ANTHROPIC|CLAUDE|VERIPORT_RESEARCHER)' | sort > \"{0}/env.txt\"\n\
         echo '{{\"type\":\"system\",\"subtype\":\"thinking_tokens\",\"estimated_tokens\":1}}'\n\
         echo '{{\"type\":\"assistant\",\"parent_tool_use_id\":null,\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{{\"command\":\"veriport worth\"}}}}]}}}}'\n{body}\n",
        dir.display()
    );
    for name in ["claude", "veriport"] {
        let path = bin.join(name);
        fs::write(&path, &script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    Detection {
        claude: Tool { path: Some(bin.join("claude")), version: "fake".into() },
        veriport: Tool { path: Some(bin.join("veriport")), version: "fake".into() },
        git: Tool { path: Some("/usr/bin/git".into()), version: "fake".into() },
        plugin: Some(dir.to_path_buf()),
        gateway: Gateway { url: "http://127.0.0.1:1".into(), reachable: true, ..Default::default() },
        blocked: vec!["deepseek-v4-pro".into()],
        ..Default::default()
    }
}

/// 这些测试里跑的是 Claude Code；pi 的在文件末尾。
fn claude() -> Config {
    Config { agent: "claude".into(), ..Default::default() }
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

#[test]
fn a_run_starts_detached_reports_progress_and_finishes() {
    // 这些断言核对的是中文输出；英文输出另有测试。
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let dir = scratch("finish");
    let detection = fake_claude(
        &dir,
        "echo '{\"type\":\"result\",\"is_error\":false,\"num_turns\":3,\"duration_ms\":60000,\"result\":\"不建议重写\"}'",
    );
    let work = dir.join("work");
    let config = Config {
        request: "用 Rust 重写 STAR".into(),
        model: "deepseek/deepseek-flash".into(),
        subagent_model: "kimi/k3".into(),
        gateway: "http://127.0.0.1:3425/".into(),
        confirm_contract: true,
        ..claude()
    };
    let run = launch::start(&work, &config, &detection).unwrap();
    assert_eq!(wait_for(&run, |state| state != State::Running), State::Finished);

    // 命令行：从斜杠命令开始，加载插件，逐条输出。
    let args = fs::read_to_string(dir.join("args.txt")).unwrap();
    for expected in ["/veriport:port 用 Rust 重写 STAR", "--plugin-dir", "deepseek/deepseek-flash", "acceptEdits", "stream-json"] {
        assert!(args.contains(expected), "{expected}：{args}");
    }
    // 环境变量只给这一个进程：网关、模型、独立的配置目录。
    let env = fs::read_to_string(dir.join("env.txt")).unwrap();
    assert!(env.contains("ANTHROPIC_BASE_URL=http://127.0.0.1:3425\n"), "{env}");
    assert!(env.contains("ANTHROPIC_MODEL=deepseek/deepseek-flash"));
    assert!(env.contains("CLAUDE_CODE_SUBAGENT_MODEL=kimi/k3"));
    // hook 靠它拦下 Agent 的 veriport approve。
    assert!(env.contains("VERIPORT_RESEARCHER_APPROVES=1"), "{env}");
    assert!(env.contains(&format!("CLAUDE_CONFIG_DIR={}", work.canonicalize().unwrap().join(launch::RUNS_DIR).display())));

    let progress = run.progress();
    assert_eq!(progress.recent, ["监督者　Bash：veriport worth"]);
    assert_eq!(progress.who, ["main"]);
    // “思考进度”事件不进记录：它们占原始输出的九成。
    let log = fs::read_to_string(&run.log).unwrap();
    assert!(log.contains("\"type\":\"assistant\"") && !log.contains("thinking_tokens"), "{log}");
    assert!(progress.result.unwrap().contains("3 个回合"));

    // 记录留在工作目录里，重新打开也能列出来；上次的配置会带出来。
    let listed = launch::list(&work);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, run.id);
    assert_eq!(launch::load_config(&work).model, "deepseek/deepseek-flash");
    assert!(launch::load_config(&work).confirm_contract);
    assert!(run.stop().is_err(), "已经结束的运行不能再停");
}

#[test]
fn a_running_run_can_be_stopped_and_a_time_cap_ends_it() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let dir = scratch("stop");
    let detection = fake_claude(&dir, "sleep 300");
    let config = Config { request: "x".into(), model: "kimi/k3".into(), max_hours: 0.0, ..claude() };
    let run = launch::start(&dir.join("work"), &config, &detection).unwrap();
    // 等假的 claude 写出第一行，说明进程确实起来了。
    let deadline = Instant::now() + Duration::from_secs(20);
    while run.progress().recent.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(run.state(), State::Running);
    run.stop().unwrap();
    let state = wait_for(&run, |state| state != State::Running);
    assert_eq!(state.label(), "已停止", "{state:?}");

    // 时间上限：到点后进程被结束，状态不是“正常结束”。
    let capped = Config { max_hours: 1.0 / 3600.0, ..config };
    let run = launch::start(&dir.join("work2"), &capped, &detection).unwrap();
    let state = wait_for(&run, |state| state != State::Running);
    assert!(matches!(state, State::Failed(_)), "{state:?}");
    assert!(fs::read_to_string(&run.errors).unwrap().contains("到达时间上限"));
}

/// 真实运行里出现过：模型用 `pkill -f <任务里的词>` 清理自己的进程，顺带结束了计时的子进程，
/// 时间上限从此失效。上限不能依赖一个命令行里带着任务文字的旁路进程。
#[test]
fn the_time_cap_survives_a_pkill_that_matches_the_request() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let dir = scratch("cap-pkill");
    let marker = format!("capmarker{}", std::process::id());
    // 给计时留出启动的时间，再按任务里的词结束进程，然后一直运行下去。
    let detection = fake_claude(&dir, &format!("sleep 0.3\npkill -f {marker}\nsleep 300 &\nwait"));
    let config = Config { request: marker, model: "kimi/k3".into(), max_hours: 2.0 / 3600.0, ..claude() };
    let run = launch::start(&dir.join("work"), &config, &detection).unwrap();
    let state = wait_for(&run, |state| state != State::Running);
    assert_ne!(state, State::Running, "到了时间上限仍在运行");
}

#[test]
fn nothing_starts_when_the_setup_is_incomplete_or_the_model_is_excluded() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let dir = scratch("refuse");
    let detection = fake_claude(&dir, "true");
    let work = dir.join("work");
    let base = Config { request: "x".into(), model: "kimi/k3".into(), ..claude() };

    let excluded = Config { model: "deepseek/deepseek-v4-pro".into(), ..base.clone() };
    assert!(launch::start(&work, &excluded, &detection).unwrap_err().to_string().contains("已被排除"));
    let empty = Config { request: " ".into(), ..base.clone() };
    assert!(launch::start(&work, &empty, &detection).is_err());
    let odd = Config { permission_mode: "plan".into(), ..base.clone() };
    assert!(launch::start(&work, &odd, &detection).is_err());
    let missing = Detection { claude: Tool::default(), ..detection.clone() };
    assert!(launch::start(&work, &base, &missing).unwrap_err().to_string().contains("claude"));
    let offline = Detection { gateway: Gateway::default(), ..detection };
    assert!(launch::start(&work, &base, &offline).is_err());
    assert!(launch::list(&work).is_empty(), "被拒绝的启动不应留下运行记录");
}

#[test]
fn each_role_can_have_its_own_model() {
    let dir = scratch("roles");
    let detection = fake_claude(&dir, "true");
    let source = dir.join("agents");
    fs::create_dir_all(&source).unwrap();
    for role in launch::ROLES {
        fs::write(source.join(format!("{role}.md")), format!("---\nname: {role}\n---\n\nbody\n")).unwrap();
    }
    let work = dir.join("work");
    let mut config = Config { request: "port x".into(), model: "a/main".into(), gateway: "http://127.0.0.1:3425".into(), ..claude() };
    config.role_models = [("implementer", "b/code"), ("validator", "c/\"odd\": name")].map(|(role, model)| (role.to_string(), model.to_string())).into();
    let run = launch::start(&work, &config, &detection).unwrap();
    assert_eq!(wait_for(&run, |state| state != State::Running), State::Finished);

    let args = fs::read_to_string(dir.join("args.txt")).unwrap();
    let plugin = PathBuf::from(args.lines().skip_while(|line| *line != "--plugin-dir").nth(1).unwrap());
    let head = |role: &str| fs::read_to_string(plugin.join("agents").join(format!("{role}.md"))).unwrap();
    assert!(head("implementer").starts_with("---\nmodel: \"b/code\"\nname: implementer\n---\n"));
    assert!(head("validator").contains(r#"model: "c/\"odd\": name""#));
    // 没有单独选的沿用主会话的模型。
    assert!(head("perf").contains("model: \"a/main\""));
    // 那个对所有角色生效的变量不能在场，原来的插件不能被改动。
    assert!(!fs::read_to_string(dir.join("env.txt")).unwrap().contains("CLAUDE_CODE_SUBAGENT_MODEL"));
    assert!(!fs::read_to_string(source.join("implementer.md")).unwrap().contains("model:"));

    // 被排除的模型换到角色上也不行；角色名写错要说出来。
    config.role_models = [("perf".to_string(), "x/deepseek-v4-pro".to_string()), ("coder".to_string(), "b/code".to_string())].into();
    let problems = config.problems(&detection).join("\n");
    assert!(problems.contains("deepseek-v4-pro") && problems.contains("coder"), "{problems}");
}

/// 假的 pi：记下收到的参数和环境变量，照 pi 的 JSON 输出格式吐几行。
fn fake_pi(dir: &Path) -> Detection {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(dir.join("pi")).unwrap();
    fs::write(dir.join("pi/veriport.ts"), "").unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{0}/args.txt\"\nenv | grep -E '^(VERIPORT_|PI_)' | sort > \"{0}/env.txt\"\n\
         echo '{{\"type\":\"session\",\"version\":3,\"id\":\"01a2b076-24af-7627-ad7c-312fcdd4a4a3\",\"timestamp\":\"2026-12-26T03:47:42.384Z\"}}'\n\
         echo '{{\"type\":\"turn_start\"}}'\n\
         echo '{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"delta\":\"x\"}}}}'\n\
         echo '{{\"type\":\"tool_execution_start\",\"toolCallId\":\"c1\",\"toolName\":\"veriport_role\",\"args\":{{\"role\":\"profiler\",\"description\":\"profile x\",\"task\":\"t\"}}}}'\n\
         echo '{{\"type\":\"tool_execution_update\",\"toolCallId\":\"c1\",\"toolName\":\"veriport_role\",\"args\":{{}},\"partialResult\":{{\"content\":[],\"details\":{{\"role\":\"profiler\",\"call\":\"bash: x --help\",\"calls\":1}}}}}}'\n\
         echo '{{\"type\":\"tool_execution_update\",\"toolCallId\":\"c2\",\"toolName\":\"bash\",\"args\":{{}},\"partialResult\":{{\"content\":[]}}}}'\n\
         echo '{{\"type\":\"tool_execution_end\",\"toolCallId\":\"c3\",\"toolName\":\"write\",\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"veriport: refused\"}}]}},\"isError\":true}}'\n\
         echo '{{\"type\":\"agent_end\",\"messages\":[{{\"role\":\"assistant\",\"stopReason\":\"stop\",\"content\":[{{\"type\":\"text\",\"text\":\"not recommended\"}}]}}]}}'\n",
        dir.display()
    );
    for name in ["pi", "veriport"] {
        let path = bin.join(name);
        fs::write(&path, &script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    Detection {
        pi: Tool { path: Some(bin.join("pi")), version: "fake".into() },
        veriport: Tool { path: Some(bin.join("veriport")), version: "fake".into() },
        git: Tool { path: Some("/usr/bin/git".into()), version: "fake".into() },
        plugin: Some(dir.to_path_buf()),
        gateway: Gateway { url: "http://127.0.0.1:1".into(), reachable: true, ..Default::default() },
        ..Default::default()
    }
}

#[test]
fn pi_is_the_default_agent_and_runs_with_the_veriport_extension() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::En);
    let dir = scratch("pi");
    let detection = fake_pi(&dir);
    let work = dir.join("work");
    let mut config = Config { request: "rewrite x in Rust".into(), model: "deepseek/deepseek-flash".into(), gateway: "http://127.0.0.1:3425/".into(), ..Default::default() };
    assert_eq!(config.agent, "pi");
    config.role_models.insert("implementer".into(), "kimi/k3".into());
    let run = launch::start(&work, &config, &detection).unwrap();
    assert_eq!(wait_for(&run, |state| state != State::Running), State::Finished);

    let args = fs::read_to_string(dir.join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[..2], ["-p", "/skill:port rewrite x in Rust"]);
    let after = |flag: &str| args[args.iter().position(|arg| *arg == flag).unwrap_or_else(|| panic!("no {flag} in {args:?}")) + 1];
    assert!(after("--extension").ends_with("pi/veriport.ts"));
    assert!(after("--skill").ends_with("skills/port"));
    assert!(after("--append-system-prompt").ends_with("pi/supervisor.md"));
    assert_eq!(after("--provider"), "veriport");
    assert_eq!(after("--model"), "deepseek/deepseek-flash");
    assert_eq!(after("--mode"), "json");
    assert!(after("--tools").contains("veriport_role"));
    // 用户平时的扩展、技能和项目配置不带进来；Claude Code 的参数一个都没有。
    for flag in ["--no-extensions", "--no-skills", "--no-mcp", "--no-approve"] {
        assert!(args.contains(&flag), "{flag} missing");
    }
    assert!(!args.iter().any(|arg| arg.starts_with("--plugin-dir") || arg.starts_with("--permission-mode") || arg.starts_with("--output-format")));

    let env = fs::read_to_string(dir.join("env.txt")).unwrap();
    assert!(env.contains("VERIPORT_PI_BASE_URL=http://127.0.0.1:3425\n"), "{env}");
    assert!(env.contains("VERIPORT_PI_ROLE_MODELS={") && env.contains("\"implementer\":\"kimi/k3\"") && env.contains("\"profiler\":\"deepseek/deepseek-flash\""), "{env}");
    // 模型来源里登记了这次用到的每一个模型。
    assert!(env.contains("VERIPORT_PI_MODELS=[\"deepseek/deepseek-flash\",\"kimi/k3\"]\n"), "{env}");
    // 默认是试运行：扩展拦下命令。独立的 pi 配置目录在工作目录下面。
    assert!(env.contains("VERIPORT_PI_NO_COMMANDS=1\n"), "{env}");
    assert!(env.contains(&format!("PI_CODING_AGENT_DIR={}", work.canonicalize().unwrap().join(".veriport-runs/pi-config").display())), "{env}");
    assert!(!env.contains("VERIPORT_ROLE="), "{env}");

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
    assert!(args[1].starts_with("Continue the interrupted VeriPort task"), "{args:?}");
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

#[test]
fn pi_needs_its_program_and_extension_and_old_runs_are_claude_runs() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::En);
    let dir = scratch("pi-missing");
    let detection = fake_pi(&dir);
    let config = Config { request: "x".into(), model: "kimi/k3".into(), ..Default::default() };
    assert!(config.problems(&detection).is_empty());
    let no_pi = Detection { pi: Tool::default(), ..detection.clone() };
    assert!(config.problems(&no_pi).iter().any(|problem| problem.contains("pi command not found")));
    fs::remove_file(dir.join("pi/veriport.ts")).unwrap();
    assert!(config.problems(&detection).iter().any(|problem| problem.contains("pi/veriport.ts")));
    fs::write(dir.join("pi/veriport.ts"), "").unwrap();
    let odd = Config { agent: "codex".into(), ..config.clone() };
    assert!(odd.problems(&detection).iter().any(|problem| problem.contains("there is no agent codex")));
    // 没有写明 Agent 的记录来自加入 pi 之前：那是 Claude Code 跑的。
    let old: Config = serde_json::from_str(r#"{"request":"x","model":"m"}"#).unwrap();
    assert_eq!(old.agent, "claude");
}
