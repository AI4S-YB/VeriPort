//! 值不值得重写。
//!
//! 值得重写的是效率低的，或者没人维护的。一个工具在持续维护、性能本来就很高，或者已经有一份在维护的
//! 更快实现，就没有必要再写一份。这个判断在画像阶段做，是整个流程的第一道关口：
//!
//! - 画像 Agent 用 `veriport worth set` 记下事实（维护状况、效率、现成的更快实现，各带出处），
//!   存在 `veriport/worth.json`。结论由工具按事实推出，Agent 不能直接填“值得”。
//! - 结论是“不建议重写”时，`veriport approve` 拒绝批准契约，流程停下，报告的结论就是这一条。
//! - 要继续，由研究者本人运行 `veriport decide W --decision proceed`；决定不做则 `--decision stop`。
//!   任何 Agent 都不能运行 `veriport decide`。
//!
//! 文件在契约批准时随契约一起锁定。

use std::fs;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::lock;
use crate::project::Project;
use crate::rulings::{self, Ruling};

pub const FILE: &str = "veriport/worth.json";
/// 研究者对这道关口的决定在 `decisions/rulings.json` 里的编号。
pub const RULING_ID: &str = "W";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Maintenance {
    /// 持续维护：近期有发布或提交，issue 有人回应。
    Active,
    /// 很少更新：还能用，但长期没有发布，问题没人处理。
    Stale,
    /// 无人维护：作者已离开、仓库归档，或者已经无法在现在的系统上构建。
    Abandoned,
}

impl Maintenance {
    pub fn parse(text: &str) -> Result<Self> {
        Ok(match text.trim() {
            "active" => Self::Active,
            "stale" => Self::Stale,
            "abandoned" => Self::Abandoned,
            other => bail!(
                "{}",
                tf!(
                    "maintenance must be one of active | stale | abandoned, got {other}",
                    "维护状况只能是 active | stale | abandoned，收到的是 {other}"
                )
            ),
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Active => t!("actively maintained", "持续维护"),
            Self::Stale => t!("rarely updated", "很少更新"),
            Self::Abandoned => t!("unmaintained", "无人维护"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Efficiency {
    /// 效率低：解释执行、单线程、内存随输入线性增长，有成倍的余地。
    Low,
    /// 够用：不算快，但没有成倍的余地。
    Adequate,
    /// 已经很高：编译型语言、多线程、针对硬件优化过。
    High,
}

impl Efficiency {
    pub fn parse(text: &str) -> Result<Self> {
        Ok(match text.trim() {
            "low" => Self::Low,
            "adequate" => Self::Adequate,
            "high" => Self::High,
            other => bail!(
                "{}",
                tf!("efficiency must be one of low | adequate | high, got {other}", "效率只能是 low | adequate | high，收到的是 {other}")
            ),
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => t!("low", "效率低"),
            Self::Adequate => t!("adequate", "够用"),
            Self::High => t!("already high", "已经很高"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    /// 效率低，而且没人维护。
    Strong,
    /// 效率低，或者没人维护。
    Moderate,
    /// 既不慢也有人维护，或者已经有在维护的更快实现。
    Weak,
}

impl Value {
    pub fn key(self) -> &'static str {
        match self {
            Self::Strong => "strong",
            Self::Moderate => "moderate",
            Self::Weak => "weak",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Strong => t!("worth rewriting", "值得重写"),
            Self::Moderate => t!("may be rewritten", "可以重写"),
            Self::Weak => t!("not recommended", "不建议重写"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Worth {
    pub maintenance: Maintenance,
    /// 出处：最近一次发布或提交的日期、issue 有没有人回应、能否在现在的系统上构建。
    pub maintenance_evidence: String,
    pub efficiency: Efficiency,
    /// 出处：语言和实现方式、测量到的用时，或者公开的基准。
    pub efficiency_evidence: String,
    /// 已经在维护、更快、输出与参考软件一致的现成实现。
    #[serde(default)]
    pub alternatives: Vec<String>,
    #[serde(default)]
    pub note: String,
    /// 谁记下的（角色）。
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub at: String,
}

impl Worth {
    /// 重写的理由有几条：效率低算一条，没人维护算一条。
    fn reasons(&self) -> usize {
        usize::from(self.efficiency == Efficiency::Low) + usize::from(self.maintenance != Maintenance::Active)
    }

    /// 结论按事实推出，不由记录的人填写。
    pub fn value(&self) -> Value {
        if !self.alternatives.is_empty() {
            return Value::Weak;
        }
        match self.reasons() {
            0 => Value::Weak,
            1 => Value::Moderate,
            _ => Value::Strong,
        }
    }

    /// 一句话说明结论是怎么来的。
    pub fn because(&self) -> String {
        if !self.alternatives.is_empty() {
            return tf!(
                "a maintained, faster implementation already exists ({}), so there is no need to write another",
                "已经有在维护的更快实现（{}），没有必要再写一份",
                self.alternatives.join(t!("; ", "；"))
            );
        }
        let (maintenance, efficiency) = (self.maintenance.label(), self.efficiency.label());
        match (self.maintenance == Maintenance::Active, self.efficiency) {
            (true, Efficiency::High) => t!(
                "the reference software is actively maintained and its performance is already high, so a rewrite would gain little",
                "参考软件在持续维护，性能也已经很高，重写的收益有限"
            )
            .to_string(),
            (true, Efficiency::Adequate) => t!(
                "the reference software is actively maintained and its efficiency is adequate, so a rewrite would gain little",
                "参考软件在持续维护，效率也够用，重写的收益有限"
            )
            .to_string(),
            (true, Efficiency::Low) => tf!(
                "the efficiency of the reference software is {efficiency}, although it is still {maintenance}",
                "参考软件{efficiency}，虽然还在{maintenance}"
            ),
            (false, Efficiency::Low) => tf!(
                "the efficiency of the reference software is {efficiency}, and it is {maintenance}",
                "参考软件{efficiency}，而且{maintenance}"
            ),
            (false, _) => tf!(
                "the reference software is {maintenance}, although its efficiency is {efficiency}",
                "参考软件{maintenance}，虽然效率{efficiency}"
            ),
        }
    }
}

/// 这道关口现在的状态。
#[derive(Debug, Clone)]
pub enum Gate {
    /// 还没有评估。新项目在评估之前不能批准契约。
    NotAssessed,
    /// 值得或可以重写。
    Go,
    /// 不建议重写，研究者还没有决定。流程停在这里。
    Hold,
    /// 不建议重写，研究者决定仍然继续。
    Proceed(Ruling),
    /// 研究者决定不重写。
    Stopped(Ruling),
}

impl Gate {
    /// 流程是否停在这道关口。
    pub fn blocks(&self) -> bool {
        matches!(self, Gate::Hold | Gate::Stopped(_))
    }

    pub fn label(&self) -> String {
        match self {
            Gate::NotAssessed => t!("not yet assessed", "还没有评估").to_string(),
            Gate::Go => t!("continue", "继续").to_string(),
            Gate::Hold => {
                t!("stop, awaiting the researcher's decision on whether to continue", "停下，等研究者决定是否继续").to_string()
            }
            Gate::Proceed(ruling) => tf!("researcher {} decided to rewrite anyway", "研究者 {} 决定仍然重写", ruling.by),
            Gate::Stopped(ruling) => tf!("researcher {} decided not to rewrite", "研究者 {} 决定不重写", ruling.by),
        }
    }
}

pub fn load(project: &Project) -> Result<Option<Worth>> {
    let path = project.path(FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| tf!("cannot read {FILE}", "无法读取 {FILE}"))?;
    serde_json::from_str(&text).map(Some).with_context(|| tf!("{FILE} cannot be parsed", "{FILE} 无法解析"))
}

/// 记下评估。契约批准之后不能再改：那时它已经随契约锁定。
pub fn set(project: &Project, mut worth: Worth) -> Result<Worth> {
    if lock::is_locked(project) {
        bail!(
            "{}",
            t!(
                "the contract is approved; the assessment of whether the rewrite is worth doing is locked with it and can no longer be changed",
                "契约已批准，重写价值的评估随契约锁定，不能再改"
            )
        );
    }
    for (name, text) in [
        (t!("maintenance", "维护状况"), &worth.maintenance_evidence),
        (t!("efficiency", "效率"), &worth.efficiency_evidence),
    ] {
        if text.trim().is_empty() {
            bail!(
                "{}",
                tf!(
                    "{name} needs a source: state where it was seen or how it was measured, not an impression",
                    "{name}需要出处：写明是从哪里看到的、怎么量的，不凭印象"
                )
            );
        }
    }
    // 画像做完时就查：到批准契约才发现，规格已经照着没有核对过的公式写好了。
    crate::sources::require_collected(project)?;
    worth.alternatives.retain(|item| !item.trim().is_empty());
    worth.at = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    let path = project.path(FILE);
    fs::write(&path, serde_json::to_string_pretty(&worth)? + "\n").with_context(|| tf!("cannot write {FILE}", "无法写入 {FILE}"))?;
    Ok(worth)
}

/// 研究者的决定是否针对当前这份评估：评估重做之后，之前的决定不再算数。
fn applies(ruling: &Ruling, worth: &Worth) -> bool {
    let parse = |text: &str| chrono::DateTime::parse_from_rfc3339(text).ok();
    match (parse(&ruling.at), parse(&worth.at)) {
        (Some(ruled), Some(assessed)) => ruled >= assessed,
        _ => true,
    }
}

pub fn gate(project: &Project) -> Result<Gate> {
    let Some(worth) = load(project)? else {
        return Ok(Gate::NotAssessed);
    };
    let ruling = rulings::load(project).remove(RULING_ID).filter(|ruling| applies(ruling, &worth));
    Ok(match (ruling, worth.value()) {
        (Some(ruling), _) if ruling.decision == "stop" => Gate::Stopped(ruling),
        (Some(ruling), Value::Weak) if ruling.decision == "proceed" => Gate::Proceed(ruling),
        (_, Value::Weak) => Gate::Hold,
        _ => Gate::Go,
    })
}

/// 研究者怎样做决定，给报告和命令行的提示用。
pub fn how_to_decide() -> String {
    tf!(
        "To continue, the researcher decides on the Decisions page of the app, or personally runs `veriport decide {RULING_ID} --decision proceed --by <name>` in a terminal (--note can give the reason); to decide against the rewrite, `--decision stop`",
        "要继续，由研究者本人在界面的“决定”页选择，或在终端运行 `veriport decide {RULING_ID} --decision proceed --by 姓名`（可以用 --note 写明理由）；决定不做则 `--decision stop`"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worth(maintenance: Maintenance, efficiency: Efficiency, alternatives: &[&str]) -> Worth {
        Worth {
            maintenance,
            maintenance_evidence: "x".into(),
            efficiency,
            efficiency_evidence: "x".into(),
            alternatives: alternatives.iter().map(|s| s.to_string()).collect(),
            note: String::new(),
            by: String::new(),
            at: String::new(),
        }
    }

    #[test]
    fn value_follows_the_facts() {
        use Efficiency::*;
        use Maintenance::*;
        assert_eq!(worth(Active, High, &[]).value(), Value::Weak);
        assert_eq!(worth(Active, Adequate, &[]).value(), Value::Weak);
        assert_eq!(worth(Active, Low, &[]).value(), Value::Moderate);
        assert_eq!(worth(Stale, High, &[]).value(), Value::Moderate);
        assert_eq!(worth(Abandoned, Low, &[]).value(), Value::Strong);
        // 已经有人在维护一份更快、输出一致的实现：原软件再慢、再没人管，也不必再写一份。
        assert_eq!(worth(Abandoned, Low, &["bwa-mem2"]).value(), Value::Weak);
    }
}
