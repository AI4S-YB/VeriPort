//! 用本地夹具测试 pi 扩展，包括独立审计进程。无需安装 pi 或访问模型服务。
//! 用 node 直接运行 TypeScript，需要 22.18 及以上；没有就跳过。

use std::path::Path;
use std::process::Command;

fn run_fixture(name: &str) {
    let version = Command::new("node").arg("--version").output().map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string()).unwrap_or_default();
    let mut numbers = version.trim_start_matches('v').split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    if (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)) < (22, 18) {
        eprintln!("skipped: node 22.18 or later not found ({version:?})");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("node")
        .arg(root.join("tests/fixtures").join(name))
        .arg(root.join("../../pi"))
        .env("VERIPORT_BIN", env!("CARGO_BIN_EXE_veriport"))
        .output().unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}

#[test]
fn the_pi_extension_notices_loops_and_describes_models() {
    run_fixture("pi_extension.mjs");
}

#[test]
fn pi_runs_an_independent_read_only_auditor_at_worker_handoffs() {
    run_fixture("pi_auditor.mjs");
}
