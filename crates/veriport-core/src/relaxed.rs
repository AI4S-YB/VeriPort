//! 契约里比 VeriPort 的默认值宽松的设置。
//!
//! 契约由 Agent 起草。能放松检查的设置，本身就可能成为绕过检查的办法，而且总能写出理由。
//! 工具不判断理由对不对，只保证它们不会悄悄过去：批准时和报告顶部都逐条列出。
//! `require_science` 另有规定，见 [`require_science`]。

use anyhow::{bail, Result};

use crate::project::{Acceptance, Project, CONTRACT};

#[derive(Debug, Clone, PartialEq)]
pub struct Relaxed {
    pub setting: &'static str,
    pub value: String,
    pub usual: String,
    /// 写在这一行后面的注释。空表示没有写，或者还是模板里的那句说明。
    pub reason: String,
}

impl Relaxed {
    pub fn text(&self) -> String {
        let reason = if self.reason.is_empty() { t!("no reason given", "没有写理由").to_string() } else { self.reason.clone() };
        tf!("{}: {} (default {}). {reason}", "{}：{}（默认 {}）。{reason}", self.setting, self.value, self.usual)
    }
}

/// `acceptance:` 下某个设置后面的注释，连同紧接着、缩进更深的注释行。
fn comment(contract: &str, setting: &str) -> Option<String> {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut lines = contract.lines().skip_while(|line| !line.starts_with("acceptance:")).skip(1).take_while(|line| line.is_empty() || line.starts_with([' ', '#'])).peekable();
    let line = lines.find(|line| line.trim_start().strip_prefix(setting).is_some_and(|rest| rest.trim_start().starts_with(':')))?;
    let mut text = vec![line.split_once('#').map_or("", |(_, text)| text.trim())];
    while let Some(next) = lines.next_if(|next| next.trim_start().starts_with('#') && indent(next) > indent(line)) {
        text.push(next.trim_start().trim_start_matches('#').trim());
    }
    Some(text.join(" ").trim().to_string())
}

pub fn list(project: &Project) -> Result<Vec<Relaxed>> {
    let text = project.read(CONTRACT)?;
    let contract = project.contract()?;
    let (now, usual) = (&contract.acceptance, Acceptance::default());
    let template = crate::template::file_text(CONTRACT).unwrap_or_default();
    let mut found = Vec::new();
    let mut add = |loose: bool, setting: &'static str, value: String, usual: String| {
        if loose {
            let written = comment(&text, setting);
            let value = if written.is_none() { t!("not set", "没有写").to_string() } else { value };
            // 模板里的说明不是理由，包括以前版本的模板。
            let explained = |reason: &String| Some(reason) == comment(template, setting).as_ref() || reason.starts_with("require at least one independent scientific check");
            let reason = written.filter(|reason| !explained(reason)).unwrap_or_default();
            found.push(Relaxed { setting, value, usual, reason });
        }
    };
    add(!now.require_science, "require_science", "false".into(), "true".into());
    add(!now.require_independent, "require_independent", "false".into(), "true".into());
    add(now.holdout_concordance < usual.holdout_concordance, "holdout_concordance", now.holdout_concordance.to_string(), usual.holdout_concordance.to_string());
    add(now.max_open_bugs > usual.max_open_bugs, "max_open_bugs", now.max_open_bugs.to_string(), usual.max_open_bugs.to_string());
    add(now.max_untriaged > usual.max_untriaged, "max_untriaged", now.max_untriaged.to_string(), usual.max_untriaged.to_string());
    add(now.time_ratio > usual.time_ratio, "time_ratio", now.time_ratio.to_string(), usual.time_ratio.to_string());
    add(now.memory_ratio > usual.memory_ratio, "memory_ratio", now.memory_ratio.to_string(), usual.memory_ratio.to_string());
    Ok(found)
}

/// 科学检验只有研究者能关：Agent 批准契约时必须开着。
///
/// 事件日志里的署名在这里不够用：一个记号只给一条命令署名，`veriport status; veriport approve`
/// 的后一条会署成终端。所以再看这条命令是不是从一次运行里发出来的，守卫还会在执行之前看整条命令。
/// 以前批准的契约不受影响，只会在报告里列出。
pub fn require_science(project: &Project, actor: &str) -> Result<()> {
    let agent = actor != "terminal" || std::env::var_os(crate::events::RUN_ENV).is_some_and(|run| !run.is_empty());
    if agent && science_is_off(project)? {
        bail!("{}", science_denied());
    }
    Ok(())
}

pub(crate) fn science_is_off(project: &Project) -> Result<bool> {
    Ok(!project.contract()?.acceptance.require_science)
}

pub(crate) fn science_denied() -> &'static str {
    t!(
        "acceptance.require_science is not true in the contract, and only the researcher may approve that. Set it to true. A reference software that fails a scientific check does not block the work, and when no document defines the quantities the report says that correctness is unknown. If it really has to be off, write the reason on that line, tell the researcher, and end your turn: they approve the contract in person, on the Decisions page of the app or with veriport approve --by <name> in a terminal",
        "契约里的 acceptance.require_science 不是 true，这样的契约只能由研究者批准。请改成 true：参考软件通不过科学检验不会挡住后面的工作；没有文档定义这些量时，报告会写明正确性未知。确实需要关掉时，把理由写在那一行，告诉研究者，然后结束这一轮：由研究者本人在界面的“决定”页批准，或在终端运行 veriport approve --by <姓名>"
    )
}
