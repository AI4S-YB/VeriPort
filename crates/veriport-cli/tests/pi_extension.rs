//! pi 扩展里不依赖 pi 的三部分：循环检查（`pi/loops.ts`）、模型说明（`pi/models.ts`）和怎样再启动一个 pi（`pi/invocation.ts`）。
//! 用 node 直接运行 TypeScript，需要 22.18 及以上；没有就跳过。

use std::path::Path;
use std::process::Command;

#[test]
fn the_pi_extension_notices_loops_and_describes_models() {
    let version = Command::new("node").arg("--version").output().map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string()).unwrap_or_default();
    let mut numbers = version.trim_start_matches('v').split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    if (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)) < (22, 18) {
        eprintln!("skipped: node 22.18 or later not found ({version:?})");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("node").arg(root.join("tests/fixtures/pi_extension.mjs")).arg(root.join("../../pi")).output().unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}
