//! 界面记住的几样小事：工作目录、语言、研究者的名字。桌面界面和网页共用，放在配置目录里。

use std::fs;
use std::path::{Path, PathBuf};

use crate::attest::config_dir;
use crate::lang::Lang;

fn read(name: &str) -> Option<String> {
    let text = fs::read_to_string(config_dir().join(name)).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// 记不住也不影响使用，所以不报错。
fn write(name: &str, value: &str) {
    let _ = fs::create_dir_all(config_dir());
    let _ = fs::write(config_dir().join(name), format!("{value}\n"));
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

pub fn remember_workdir(dir: &Path) {
    write("ui-workdir", &dir.to_string_lossy());
}

/// 上次在界面里用的工作目录；没有或已经不在了，就用家目录下的 VeriPort。
pub fn last_workdir() -> PathBuf {
    read("ui-workdir").map(PathBuf::from).filter(|dir| dir.is_dir()).unwrap_or_else(|| home().join("VeriPort"))
}

pub fn remember_lang(lang: Lang) {
    write("ui-lang", lang.code());
}

pub fn lang() -> Option<Lang> {
    read("ui-lang").and_then(|text| Lang::parse(&text))
}

/// 只为下次不用再填；每个决定仍要由本人点了才记。
pub fn remember_researcher(name: &str) {
    write("ui-researcher", name);
}

pub fn researcher() -> String {
    read("ui-researcher").unwrap_or_default()
}

/// 路径太长会撑破版面：家目录写成 ~，中间省略。
pub fn short_path(path: &Path) -> String {
    const MAX: usize = 72;
    let mut text = path.display().to_string();
    let home = home().to_string_lossy().into_owned();
    if !home.is_empty() && text.starts_with(&home) {
        text = format!("~{}", &text[home.len()..]);
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX {
        return text;
    }
    let head: String = chars[..20].iter().collect();
    let tail: String = chars[chars.len() - (MAX - 21)..].iter().collect();
    format!("{head}…{tail}")
}
