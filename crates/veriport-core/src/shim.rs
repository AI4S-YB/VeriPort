//! Windows 上的 Node.js 程序（npm、pi）没有 `.exe`，只有一个 `.cmd` 启动脚本。这里找到它，
//! 读出它要运行的入口脚本，换成 `node.exe <入口>` 直接启动。
//!
//! 不经 `.cmd` 启动：那要过一遍 cmd.exe，任务文字里的换行、引号、百分号会被改写或截断，
//! 标准库也会拒绝其中一部分参数。取消时也只结束得了 cmd.exe，结束不了它启动的 node。
//!
//! 认得的写法：
//! - npm 生成的（cmd-shim，新旧两种；pnpm 的也一样）：`"%dp0%\node_modules\…\cli.js" %*`；
//! - npm 自己的 `npm.cmd`：入口先存进变量，再 `"%NODE_EXE%" "%NPM_CLI_JS%" %*`；
//! - pi 安装脚本的：`"%node%" "%~dp0pi-launcher.js" %*`。
//!
//! 别的写法（例如 Volta 的 `volta run`）读不出入口，当作没有找到。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::launch::{search_dirs, which};

/// pi 的安装脚本在没有 Node.js 时自己装的那一份，在 `%LOCALAPPDATA%` 下。
const PI_NODE: [&str; 2] = ["pi-node", "current"];

/// 找 npm 或 pi。先按 [`which`] 的规则找；Windows 上找不到 `.exe` 时再找 `.cmd`。
pub fn find(name: &str) -> Option<PathBuf> {
    which(name).or_else(|| if cfg!(windows) { find_in(name, &dirs()) } else { None })
}

/// 第一个读得出入口的 `<名字>.cmd`。
fn find_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|dir| dir.join(format!("{name}.cmd"))).find(|shim| resolve(shim, dirs).is_some())
}

/// PATH 之外再看 Node.js、npm 和 pi 的安装脚本默认用的目录：刚装好时，已经开着的程序拿不到新的 PATH。
fn dirs() -> Vec<PathBuf> {
    let mut dirs = search_dirs();
    let under = |name: &str, rest: &[&str]| std::env::var_os(name).map(|base| rest.iter().fold(PathBuf::from(base), |dir, part| dir.join(part)));
    dirs.extend(under("APPDATA", &["npm"]));
    dirs.extend(under("USERPROFILE", &[".pi", "agent", "bin"]));
    dirs.extend(under("LOCALAPPDATA", &PI_NODE));
    dirs.extend(under("ProgramFiles", &["nodejs"]));
    dirs
}

/// 启动这个程序的命令行开头：通常就是它自己，`.cmd` 启动脚本换成 `node.exe <入口>`。
pub fn command_line(program: &Path) -> Result<Vec<PathBuf>> {
    if !is_shim(program) {
        return Ok(vec![program.to_path_buf()]);
    }
    let (node, script) = resolve(program, &dirs())
        .with_context(|| tf!("cannot tell which Node.js program {} starts, or node.exe was not found", "看不出 {} 启动的是哪个 Node.js 程序，或者没有找到 node.exe", program.display()))?;
    Ok(vec![node, script])
}

/// 同 [`command_line`]，做成可以接着加参数的命令。
pub(crate) fn command(program: &Path) -> Result<Command> {
    let line = command_line(program)?;
    let mut command = crate::background_command(&line[0]);
    command.args(&line[1..]);
    Ok(command)
}

fn is_shim(program: &Path) -> bool {
    program.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("cmd"))
}

/// 启动脚本要用的 node 和入口，两个文件都在才算。
fn resolve(shim: &Path, dirs: &[PathBuf]) -> Option<(PathBuf, PathBuf)> {
    let text = String::from_utf8_lossy(&std::fs::read(shim).ok()?).into_owned();
    let here = shim.parent()?;
    let script = entry(&text).map(|parts| parts.iter().fold(here.to_path_buf(), |path, part| path.join(part))).filter(|path| path.is_file())?;
    // 和启动脚本自己的顺序一样：pi 安装脚本装的 node（写明了才用），同目录的，PATH 里的。
    let own = text.contains(r"%LOCALAPPDATA%\pi-node\current\node.exe");
    let own = dirs.iter().filter(|dir| own && dir.ends_with(PI_NODE.iter().collect::<PathBuf>()));
    let node = own.map(PathBuf::as_path).chain([here]).chain(dirs.iter().map(PathBuf::as_path)).map(|dir| dir.join("node.exe")).find(|path| path.is_file())?;
    Some((node, script))
}

/// 启动脚本运行的 `.js`，相对它所在的目录，按目录分开。
fn entry(text: &str) -> Option<Vec<&str>> {
    // `SET "名字=值"`，只记指向本目录的；同一个名字以第一次为准：npm.cmd 后面会改成另一份 npm，那一步要先运行 node 才知道。
    let mut set = BTreeMap::new();
    for (name, value) in quoted(text).filter_map(|part| part.split_once('=')) {
        if let Some(path) = beside(value) {
            set.entry(name).or_insert(path);
        }
    }
    let run = text.lines().filter(|line| line.trim_end().ends_with("%*"));
    let path = run.flat_map(quoted).find_map(|part| {
        let variable = part.strip_prefix('%').and_then(|part| part.strip_suffix('%'));
        let path = beside(part).or_else(|| set.get(variable?).copied())?;
        [".js", ".cjs", ".mjs"].iter().any(|end| path.ends_with(end)).then_some(path)
    })?;
    Some(path.split(['\\', '/']).filter(|part| !part.is_empty()).collect())
}

/// 各行里双引号括起来的部分。
fn quoted(text: &str) -> impl Iterator<Item = &str> {
    text.lines().flat_map(|line| line.split('"').skip(1).step_by(2))
}

/// 启动脚本所在目录下的路径，去掉表示这个目录的那一截。
fn beside(value: &str) -> Option<&str> {
    ["%~dp0", "%dp0%"].iter().find_map(|here| value.strip_prefix(here))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// npm 11 的 cmd-shim 生成的。
    const NPM_GLOBAL: &str = r#"@ECHO off
GOTO start
:find_dp0
SET dp0=%~dp0
EXIT /b
:start
SETLOCAL
CALL :find_dp0

IF EXIST "%dp0%\node.exe" (
  SET "_prog=%dp0%\node.exe"
) ELSE (
  SET "_prog=node"
  SET PATHEXT=%PATHEXT:;.JS;=;%
)

endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js" %*
"#;
    /// 旧的 cmd-shim 和 pnpm 的写法。
    const OLD: &str = r#"@IF EXIST "%~dp0\node.exe" (
  "%~dp0\node.exe"  "%~dp0\..\lib\pi\cli.js" %*
) ELSE (
  @SETLOCAL
  @SET PATHEXT=%PATHEXT:;.JS;=;%
  node  "%~dp0\..\lib\pi\cli.js" %*
)
"#;
    /// Node.js 自带的 npm.cmd 里起作用的几行。
    const NPM: &str = r#"@ECHO OFF
SETLOCAL
SET "NODE_EXE=%~dp0\node.exe"
IF NOT EXIST "%NODE_EXE%" (
  SET "NODE_EXE=node"
)
SET "NPM_PREFIX_JS=%~dp0\node_modules\npm\bin\npm-prefix.js"
SET "NPM_CLI_JS=%~dp0\node_modules\npm\bin\npm-cli.js"
FOR /F "delims=" %%F IN ('CALL "%NODE_EXE%" "%NPM_PREFIX_JS%"') DO (
  SET "NPM_PREFIX_NPM_CLI_JS=%%F\node_modules\npm\bin\npm-cli.js"
)
IF EXIST "%NPM_PREFIX_NPM_CLI_JS%" (
  SET "NPM_CLI_JS=%NPM_PREFIX_NPM_CLI_JS%"
)
"%NODE_EXE%" "%NPM_CLI_JS%" %*
"#;
    /// https://pi.dev/install.ps1 写的 pi.cmd，node 也是它装的。
    const PI_INSTALLER: &str = r#"@ECHO off
SETLOCAL
SET "node=node"
IF EXIST "%LOCALAPPDATA%\pi-node\current\node.exe" SET "node=%LOCALAPPDATA%\pi-node\current\node.exe"
"%node%" "%~dp0pi-launcher.js" %*
SET "pi_exit_code=%ERRORLEVEL%"
IF "%pi_exit_code%"=="9009" (
  IF "%node%"=="node" (
    "%SystemRoot%\System32\where.exe" /Q node
    IF ERRORLEVEL 1 GOTO node_missing
  ) ELSE IF NOT EXIST "%node%" GOTO node_missing
)
EXIT /B %pi_exit_code%
"#;
    const PI_ENTRY: &str = "node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js";

    #[test]
    fn the_script_behind_each_kind_of_launcher_is_read() {
        let entry = |text: &str| super::entry(text).map(|parts| parts.join("/"));
        assert_eq!(entry(NPM_GLOBAL).as_deref(), Some(PI_ENTRY));
        assert_eq!(entry(&NPM_GLOBAL.replace('\n', "\r\n")).as_deref(), Some(PI_ENTRY));
        assert_eq!(entry(OLD).as_deref(), Some("../lib/pi/cli.js"));
        assert_eq!(entry(NPM).as_deref(), Some("node_modules/npm/bin/npm-cli.js"));
        assert_eq!(entry(PI_INSTALLER).as_deref(), Some("pi-launcher.js"));
        // 不是 Node.js 程序的，或者看不出入口的，不猜。
        for other in ["", "@echo off\r\nvolta run %~n0 %*\r\n", "@\"%~dp0\\tool.exe\" %*\r\n", "\"%node%\" \"C:\\elsewhere\\cli.js\" %*\r\n"] {
            assert_eq!(entry(other), None, "{other}");
        }
    }

    fn touch(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_launcher_is_found_with_its_node_and_a_broken_one_is_skipped() {
        let root = std::env::temp_dir().join(format!("veriport 启动脚本 {}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let [broken, node, npm, pi, pi_node] = ["broken", "nodejs", "npm", ".pi/agent/bin", "pi-node/current"].map(|name| root.join(name));
        // 卸载后留下的启动脚本，入口已经不在。
        touch(&broken.join("pi.cmd"), NPM_GLOBAL);
        touch(&node.join("node.exe"), "");
        touch(&node.join("npm.cmd"), NPM);
        touch(&node.join("node_modules/npm/bin/npm-cli.js"), "");
        touch(&npm.join("pi.cmd"), NPM_GLOBAL);
        touch(&npm.join(PI_ENTRY), "");
        touch(&pi.join("pi.cmd"), PI_INSTALLER);
        touch(&pi.join("pi-launcher.js"), "");
        touch(&pi_node.join("node.exe"), "");
        let dirs = [&broken, &npm, &node, &pi, &pi_node].map(Clone::clone);

        assert_eq!(find_in("pi", &dirs), Some(npm.join("pi.cmd")));
        assert_eq!(resolve(&npm.join("pi.cmd"), &dirs), Some((node.join("node.exe"), npm.join(PI_ENTRY))));
        assert_eq!(find_in("npm", &dirs), Some(node.join("npm.cmd")));
        assert_eq!(resolve(&node.join("npm.cmd"), &dirs), Some((node.join("node.exe"), node.join("node_modules/npm/bin/npm-cli.js"))));
        // 安装脚本装的 pi 用它自己的 node，哪怕 PATH 里另一份在前；那一份不在时才用别的。
        assert_eq!(resolve(&pi.join("pi.cmd"), &dirs), Some((pi_node.join("node.exe"), pi.join("pi-launcher.js"))));
        fs::remove_file(pi_node.join("node.exe")).unwrap();
        assert_eq!(resolve(&pi.join("pi.cmd"), &dirs).unwrap().0, node.join("node.exe"));
        // 启动脚本旁边就有 node 时用旁边的。
        touch(&npm.join("node.exe"), "");
        assert_eq!(resolve(&npm.join("pi.cmd"), &dirs).unwrap().0, npm.join("node.exe"));
        // 没有 node 就等于没有找到。
        assert_eq!(find_in("pi", std::slice::from_ref(&pi)), None);

        // 普通程序原样启动；读不出入口的启动脚本说明原因，不交给 cmd.exe。
        assert_eq!(command_line(&npm.join("node.exe")).unwrap(), [npm.join("node.exe")]);
        assert_eq!(command_line(&npm.join("pi.cmd")).unwrap(), [npm.join("node.exe"), npm.join(PI_ENTRY)]);
        let error = command_line(&broken.join("pi.cmd")).unwrap_err().to_string();
        assert!(error.contains("pi.cmd"), "{error}");
        fs::remove_dir_all(&root).unwrap();
    }
}
