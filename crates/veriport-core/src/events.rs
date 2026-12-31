//! 事件日志：谁在什么时候做了什么。命令行的每条命令和 hook 的每次拦截都往
//! `veriport/events.jsonl` 追加一行，界面的时间线和 `veriport log` 读它。
//!
//! 日志是给人回看流程用的，不是验收证据：报告的结论不读它，只读评估证明和发现记录。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::attest::{Attestation, Trust};
use crate::eval::Layer;
use crate::project::Project;

pub const EVENTS: &str = "veriport/events.jsonl";
/// 启动器交给一次运行的编号，这次运行里的每条 veriport 命令都继承它。
pub const RUN_ENV: &str = "VERIPORT_RUN_ID";
/// hook 放行一条 veriport 命令时留下的记号：是哪个角色在运行。命令行据此给事件署名。
pub const ACTOR_MARK: &str = "veriport/.actor";
/// 记号的有效期。命令在 hook 放行后立刻启动，几秒足够；过期的记号不能套到后来的命令上。
const ACTOR_MARK_SECONDS: u64 = 15;

/// 事件的大类，界面按它筛选和着色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// 本地评估和独立评估。
    Eval,
    /// 被 hook 拦下的操作，以及被评估方拒绝的提交。
    Denied,
    /// 监督者把工作交给角色 Agent，以及角色 Agent 返回。
    Agent,
    /// 其余：批准、封存、采集、里程碑、发现、报告。
    Progress,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FailedCheck {
    pub case: String,
    pub layer: String,
    pub name: String,
    pub stage: String,
    pub matched: u64,
    pub total: u64,
}

/// 一次评估的摘要，足够在时间线上画出五层结果和它相对上一次的变化。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EvalBrief {
    pub independent: bool,
    /// 被评估代码指纹的前 12 位。
    pub candidate: String,
    pub build_ok: bool,
    /// 五层各自的（通过数，检查数），顺序同 [`Layer::ALL`]。
    pub layers: Vec<(usize, usize)>,
    pub failed: Vec<FailedCheck>,
    pub dev_concordance: Option<f64>,
    pub holdout_concordance: Option<f64>,
    pub time_ratio: Option<f64>,
    pub memory_ratio: Option<f64>,
}

impl EvalBrief {
    pub fn from_attestation(attestation: &Attestation, trust: Trust) -> Result<Self> {
        let body = attestation.body()?;
        let outcome = &body.outcome;
        Ok(Self {
            independent: trust == Trust::Independent,
            candidate: body.candidate.chars().take(12).collect(),
            build_ok: outcome.build_ok,
            layers: Layer::ALL.into_iter().map(|layer| outcome.tally(layer)).collect(),
            failed: outcome
                .failed()
                .into_iter()
                .map(|result| FailedCheck {
                    case: result.case.clone(),
                    layer: result.layer.label().to_string(),
                    name: result.name.clone(),
                    stage: result.stage.clone(),
                    matched: result.matched,
                    total: result.total,
                })
                .collect(),
            dev_concordance: outcome.metrics.dev_concordance,
            holdout_concordance: outcome.metrics.holdout_concordance,
            time_ratio: outcome.metrics.time_ratio,
            memory_ratio: outcome.metrics.memory_ratio,
        })
    }

    pub fn passed(&self) -> bool {
        self.build_ok && self.failed.is_empty()
    }

    pub fn totals(&self) -> (usize, usize) {
        self.layers.iter().fold((0, 0), |(p, t), (passed, total)| (p + passed, t + total))
    }

    /// 相对上一次评估，哪些层的结果变了。
    pub fn changes_since(&self, previous: &EvalBrief) -> Vec<String> {
        Layer::ALL
            .into_iter()
            .zip(self.layers.iter().zip(&previous.layers))
            .filter(|(_, (now, before))| now != before)
            .map(|(layer, (now, before))| {
                format!("{} {} / {} → {} / {}", layer.label(), before.0, before.1, now.0, now.1)
            })
            .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Event {
    /// 本地时间，RFC 3339。
    pub time: String,
    /// init | edit | approve | relock | seal | capture | eval | submit | rejected | milestone |
    /// finding | tick | report | rollback | branch | review | merge | ask | denied | delegate | returned
    pub kind: String,
    /// 角色名（main、implementer、validator……），或 terminal（不经 Agent，直接在终端运行）。
    pub actor: String,
    pub title: String,
    pub detail: String,
    /// 事件发生时的迭代轮数。
    pub iteration: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval: Option<EvalBrief>,
    /// 哪一次运行里发生的（运行编号）；研究者自己在终端或界面里做的为空。删除任务时靠它认出任务做的是哪个项目。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub run: String,
}

impl Event {
    pub fn group(&self) -> Group {
        match self.kind.as_str() {
            "eval" | "submit" | "merge" => Group::Eval,
            "denied" | "rejected" => Group::Denied,
            "delegate" | "returned" => Group::Agent,
            kind if kind.starts_with("oversight-") => Group::Agent,
            _ => Group::Progress,
        }
    }

    /// `HH:MM:SS`。
    pub fn clock(&self) -> &str {
        self.time.get(11..19).unwrap_or(&self.time)
    }

    /// `YYYY-MM-DD`。
    pub fn date(&self) -> &str {
        self.time.get(..10).unwrap_or("")
    }
}

/// 角色名对应的中文称呼。
pub fn actor_label(actor: &str) -> String {
    match actor {
        "main" => t!("supervisor", "监督者").to_string(),
        "profiler" => t!("profiler", "画像 Agent").to_string(),
        "spec-writer" => t!("spec-writer", "规格 Agent").to_string(),
        "implementer" => t!("implementer", "实现 Agent").to_string(),
        "validator" => t!("validator", "验证 Agent").to_string(),
        "triager" => t!("triager", "分类 Agent").to_string(),
        "perf" => t!("perf agent", "性能 Agent").to_string(),
        "reviewer" => t!("reviewer", "审查 Agent").to_string(),
        "auditor" => t!("independent auditor", "独立审计员").to_string(),
        "researcher" => t!("researcher", "研究者").to_string(),
        crate::guard::INQUIRER => t!("agent answering a question", "回答追问的 Agent").to_string(),
        "terminal" | "" => t!("terminal", "终端").to_string(),
        // researcher、evaluator 等没有单独称呼的名字原样返回。
        other => other.to_string(),
    }
}

fn now_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// hook 放行一条 veriport 命令时调用，记下运行它的角色。
pub fn mark_actor(project: &Project, role: &str) {
    let _ = fs::write(project.path(ACTOR_MARK), format!("{} {role}\n", now_seconds()));
}

/// 当前这条命令是谁在运行：刚被 hook 放行的角色，否则是有人直接在终端运行。
///
/// 记号读过就删，一个记号只给一条命令署名；同一个进程里多次调用得到同一个答案。
pub fn current_actor(project: &Project) -> String {
    static ACTOR: OnceLock<String> = OnceLock::new();
    ACTOR
        .get_or_init(|| {
            let path = project.path(ACTOR_MARK);
            let text = fs::read_to_string(&path).unwrap_or_default();
            let _ = fs::remove_file(&path);
            let mut parts = text.split_whitespace();
            let (at, role) = (parts.next().and_then(|n| n.parse::<u64>().ok()), parts.next());
            match (at, role) {
                (Some(at), Some(role)) if now_seconds().saturating_sub(at) <= ACTOR_MARK_SECONDS => role.to_string(),
                _ => "terminal".to_string(),
            }
        })
        .clone()
}

/// 追加一条事件。时间和迭代轮数自动填写。
pub fn append(project: &Project, mut event: Event) -> Result<()> {
    event.run = std::env::var(RUN_ENV).unwrap_or_default();
    event.time = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    // 里程碑分支里发生的事记进主项目的日志：研究者只看一条时间线。
    let home = crate::branches::home(project);
    if let Some(mark) = crate::branches::mark(&project.root) {
        event.title = format!("[{}] {}", mark.milestone, event.title);
    }
    let project = &home;
    event.iteration = project.state().map(|state| state.iteration).unwrap_or(0);
    let mut line = serde_json::to_string(&event)?;
    line.push('\n');
    // 以追加方式一次写入整行，多个进程同时写也不会把行拆开。
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(project.path(EVENTS))
        .and_then(|mut file| file.write_all(line.as_bytes()))
        .with_context(|| tf!("cannot write {EVENTS}", "无法写入 {EVENTS}"))
}

/// 记一条事件，署名取当前角色。日志写不进去不应该让命令失败，所以错误只打印。
pub fn record(project: &Project, kind: &str, title: impl Into<String>, detail: impl Into<String>) {
    record_as(project, &current_actor(project), kind, title, detail, None);
}

pub fn record_as(
    project: &Project,
    actor: &str,
    kind: &str,
    title: impl Into<String>,
    detail: impl Into<String>,
    eval: Option<EvalBrief>,
) {
    let event = Event {
        kind: kind.to_string(),
        actor: actor.to_string(),
        title: title.into(),
        detail: detail.into(),
        eval,
        ..Default::default()
    };
    if let Err(error) = append(project, event) {
        eprintln!("{}", tf!("note: the event was not written to the log ({error:#})", "提示：事件没有记入日志（{error:#}）"));
    }
}

/// 读取全部事件，按写入顺序。无法解析的行跳过。
pub fn load(project: &Project) -> Vec<Event> {
    fs::read_to_string(crate::branches::home(project).path(EVENTS))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}
