//! 内置的模板仓库。`template/` 目录在编译时嵌入，`veriport init` 把它展开到目标目录。

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use include_dir::{include_dir, Dir};

static TEMPLATE: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../template");

pub fn file_text(rel: &str) -> Option<&'static str> {
    TEMPLATE.get_file(rel)?.contents_utf8()
}

/// Whether the template has a top-level directory of this name.
pub(crate) fn has_dir(name: &str) -> bool {
    TEMPLATE.dirs().any(|dir| dir.path().to_string_lossy() == name)
}

fn files<'a>(dir: &'a Dir<'a>, out: &mut Vec<&'a include_dir::File<'a>>) {
    out.extend(dir.files());
    for sub in dir.dirs() {
        files(sub, out);
    }
}

/// 研究者放在 `~/.config/veriport/evaluator.yaml` 的默认评估方配置。
fn user_evaluator_config() -> Option<String> {
    fs::read_to_string(crate::attest::config_dir().join("evaluator.yaml")).ok()
}

/// 在 `dir` 中展开模板，返回新建的文件。已存在的文件一律不覆盖。
pub fn init(dir: &Path, request: &str) -> Result<Vec<String>> {
    if !dir.join(crate::project::GUARD).exists() {
        fs::create_dir_all(dir)?;
        crate::environment::seed(dir)?;
    }
    crate::environment::require_scheduler(dir)?;
    let mut all = Vec::new();
    files(&TEMPLATE, &mut all);
    all.sort_by_key(|file| file.path());

    let mut created = Vec::new();
    for file in all {
        let rel = file.path();
        let target = dir.join(rel);
        if target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).with_context(|| tf!("cannot create {}", "无法创建 {}", parent.display()))?;
        }
        let rel_text = rel.to_string_lossy().replace('\\', "/");
        if rel_text == crate::project::CONTRACT && !request.trim().is_empty() {
            let text = file.contents_utf8().context(t!("the contract template is not UTF-8", "契约模板不是 UTF-8"))?.replacen(
                "request: \"\"",
                &format!("request: {}", serde_json::to_string(request.trim())?),
                1,
            );
            fs::write(&target, text)?;
        } else if let Some(defaults) = (rel_text == crate::attest::EVALUATOR).then(user_evaluator_config).flatten() {
            fs::write(&target, defaults)?;
        } else {
            fs::write(&target, file.contents())?;
        }
        created.push(rel_text);
    }
    Ok(created)
}
