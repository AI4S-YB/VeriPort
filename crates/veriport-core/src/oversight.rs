//! Operational oversight is separate from attestations and researcher decisions.
//! The scanner is deterministic. The independent agent can recommend more
//! probes but cannot change a verdict, waive a check, or mark a fix complete.
use crate::{
    attest, branches, checks, effort,
    eval::{validation, CheckResult, Layer, ReferenceRun},
    events,
    guard::AUDITOR,
    inputs, report, storage, Project,
};
use anyhow::{bail, Result};
use serde::Serialize;
use std::fs;

mod paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Repair,
    Pause,
    Research,
}

impl Action {
    fn event(self) -> &'static str {
        match self {
            Self::Pause => "oversight-pause",
            Self::Research => "oversight-research",
            Self::Repair => "oversight-repair",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Repair => t!("Automatic follow-up", "自动跟进"),
            Self::Pause => t!("Pause this step", "暂停本步骤"),
            Self::Research => t!("Researcher decision", "需要研究者判断"),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Signal {
    pub code: &'static str,
    pub action: Action,
    pub owner: &'static str,
    pub evidence: String,
    pub explanation: &'static str,
    pub next: &'static str,
    pub verify: &'static str,
}

impl Signal {
    pub fn describe(&self) -> String {
        let owner = events::actor_label(self.owner);
        tf!(
            "{} · {}\nEvidence — {}\n{} — {}\nRecheck — {}",
            "{} · {}\n证据 — {}\n{} — {}\n复查 — {}",
            self.action.label(),
            self.explanation,
            self.evidence,
            owner,
            self.next,
            self.verify
        )
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Inspection {
    pub milestone: Option<String>,
    pub scanned_files: usize,
    pub current_evaluation: bool,
    pub signals: Vec<Signal>,
}

impl Inspection {
    pub fn describe(&self) -> String {
        let n = self.scanned_files;
        let mut parts = vec![tf!(
            "Independent oversight · {n} Rust files",
            "独立审计 · 已检查 {n} 个 Rust 文件"
        )];
        if !self.current_evaluation {
            parts.push(
                t!(
                    "No current evaluation. Run veriport eval on this snapshot.",
                    "没有适用于当前代码的评估，请运行 veriport eval。"
                )
                .into(),
            );
        }
        if self.signals.is_empty() {
            parts.push(
                t!(
                    "No rule triggered. This does not establish acceptance.",
                    "本次规则未发现异常，仍需按契约验收。"
                )
                .into(),
            );
        }
        parts.extend(self.signals.iter().map(Signal::describe));
        parts.join("\n\n")
    }
}

pub fn scan(project: &Project) -> Result<Inspection> {
    let spec = checks::candidate(&project.root)?;
    let files = attest::candidate_files(&project.root, &spec.sources)?;
    scan_files(project, &files)
}

fn scan_files(project: &Project, files: &[String]) -> Result<Inspection> {
    let mut result = Inspection {
        milestone: branches::mark(&project.root).map(|m| m.milestone),
        ..Default::default()
    };
    for path in files {
        if !path.ends_with(".rs")
            || path
                .split('/')
                .any(|p| matches!(p, "tests" | "vendor" | "benches" | "examples"))
        {
            continue;
        }
        inputs::source(path)?;
        let file = storage::check_path(&project.root, path)?;
        let source = fs::read(file)?;
        paths::inspect(path, &source, &mut result);
    }
    Ok(result)
}

pub fn require_portable_code(project: &Project) -> Result<()> {
    check_dependencies(project, scan(project)?)
}

pub(crate) fn check_submission(project: &Project, files: &[String]) -> Result<()> {
    check_dependencies(project, scan_files(project, files)?)
}

fn check_dependencies(project: &Project, inspected: Inspection) -> Result<()> {
    if let Some(signal) = inspected.signals.iter().find(|s| s.action == Action::Pause) {
        record(project, signal);
        bail!("{}", signal.describe());
    }
    Ok(())
}

fn diagnosis(failure: &CheckResult) -> Signal {
    let detail = failure.detail.to_ascii_lowercase();
    let place = [&failure.milestone, &failure.case, &failure.name]
        .into_iter()
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    if failure.inherited() {
        let ids = failure
            .science
            .as_ref()
            .map(|s| s.issues.join(", "))
            .unwrap_or_default();
        return Signal {
            code: "reference_discrepancy",
            action: Action::Research,
            owner: "researcher",
            evidence: if ids.is_empty() { place } else { format!("{place} · {ids}") },
            explanation: t!(
                "Both programs agree, but the independent scientific control disagrees.",
                "两个程序的结果相同，却都不符合独立的科学对照。"
            ),
            next: t!(
                "Check the cited basis and the impact of preserving the original behavior in Decisions.",
                "请在决定页核对原文依据和保留原行为的影响，再选择如何处理。"
            ),
            verify: t!(
                "Keep the original outputs and rerun the control under the recorded ruling.",
                "保留原输出，按研究者记录的决定复测科学对照。"
            ),
        };
    }
    if failure.layer == Layer::Metamorphic
        && (detail.contains("reference replay") || detail.contains("参考重放"))
    {
        return Signal {
            code: "reference_replay",
            action: Action::Pause,
            owner: "validator",
            evidence: place,
            explanation: t!(
                "A transformed comparison has no output or no replayable reference.",
                "变换后的对照缺少输出，或无法重放原版程序。"
            ),
            next: t!(
                "Check the output path, capture digest and VERIPORT_REFERENCE_DIR on the execution host.",
                "核对输出路径、采集指纹和执行机的 VERIPORT_REFERENCE_DIR。"
            ),
            verify: t!(
                "Replay the transformed input, then run validate and eval. Preserve sealed files.",
                "重放变换输入，再运行 validate 和 eval。保留已封存文件。"
            ),
        };
    }
    if [
        "exec format error",
        "os error 193",
        "not a valid win32",
        "cannot execute binary",
        "不是有效的 win32",
    ]
    .iter()
    .any(|needle| detail.contains(needle))
    {
        return Signal {
            code: "execution_host",
            action: Action::Pause,
            owner: "main",
            evidence: place,
            explanation: t!(
                "The host could not run the binary.",
                "当前执行机无法运行这个程序。"
            ),
            next: t!(
                "Check the build target and configured execution host. Keep the evidence unchanged.",
                "核对编译目标和已配置的执行机，保留原证据。"
            ),
            verify: t!(
                "Run a minimal input on the target before repeating the full check.",
                "在目标平台跑通最小输入后再全量复测。"
            ),
        };
    }
    let path_hint =
        (detail.contains("expected") || detail.contains("预期") || detail.contains("期望"))
            && ["/mnt/", "\\users\\", "/tmp/", "/home/", "/users/"]
                .iter()
                .any(|x| detail.contains(x));
    if path_hint {
        return Signal {
            code: "path_mismatch",
            action: Action::Repair,
            owner: "validator",
            evidence: place,
            explanation: t!(
                "A difference contains a host-specific path. Its cause is unconfirmed.",
                "差异中出现了机器路径，原因仍需核实。"
            ),
            next: t!(
                "Run both programs under the same name with identical relative paths in a clean directory.",
                "在干净目录给两个程序传入相同的命令名和相对路径。"
            ),
            verify: t!(
                "Compare raw output, diagnostics and exit status again. Never mask paths in the port.",
                "逐字节比较输出、诊断与退出码，禁止用实现代码拼接测试路径。"
            ),
        };
    }
    Signal {
        code: "check_failed",
        action: Action::Repair,
        owner: "triager",
        evidence: if failure.stage.is_empty() { place } else { format!("{place} · {}", failure.stage) },
        explanation: t!(
            "A check failed. The cause is not established.",
            "有检查未通过，原因尚未确定。"
        ),
        next: t!(
            "Isolate the first divergence and give the smallest reproducer to the responsible role.",
            "找出最早分歧，将最小复现交给对应角色修复。"
        ),
        verify: t!(
            "Rerun the reproducer and complete evaluation on the changed code.",
            "在修复后的代码上重跑最小复现和完整评估。"
        ),
    }
}

/// Do not forward actual output, private data or model-supplied logs to the agent.
pub fn checks_to_signals<'a>(
    build_ok: bool,
    failures: impl IntoIterator<Item = &'a CheckResult>,
) -> Vec<Signal> {
    let mut signals = vec![];
    if !build_ok {
        signals.push(Signal {
            code: "build_failed",
            action: Action::Repair,
            owner: "implementer",
            evidence: "veriport build".into(),
            explanation: t!(
                "The candidate did not build. Its behavior is still unknown.",
                "候选程序未能编译，尚无法判断运行结果。"
            ),
            next: t!(
                "Check the first compiler error, platform imports and target configuration.",
                "检查首个编译错误、平台专用导入和编译目标。"
            ),
            verify: t!(
                "Repeat a clean build and test on the contract platform, then run eval.",
                "在契约平台干净构建并测试，再运行 eval。"
            ),
        });
    }
    for f in failures
        .into_iter()
        .filter(|f| !f.passed && f.layer != Layer::Holdout && f.key() != crate::eval::BUILD_KEY)
    {
        let s = diagnosis(f);
        if !signals
            .iter()
            .any(|x| x.code == s.code && (x.action != Action::Research || x.evidence == s.evidence))
        {
            signals.push(s);
        }
    }
    signals
}

/// Summarize a run without copying outputs or untrusted command text to the timeline.
pub fn validation_signals(audit: &validation::Audit) -> Vec<Signal> {
    let mut signals = Vec::new();
    if !audit.conflicts.is_empty() {
        signals.push(Signal {
            code: "invalid_control",
            action: Action::Pause,
            owner: "validator",
            evidence: tf!(
                "veriport validate · {} conflicts",
                "veriport validate · {} 项冲突",
                audit.conflicts.len()
            ),
            explanation: t!(
                "The reference could not confirm the checks. The port cannot be judged by them yet.",
                "原版程序未能证实这些验收规则，暂时无法据此判断重写结果。"
            ),
            next: t!(
                "Inspect the first conflict. Check the input, the expected relation and the captured program.",
                "检查首项冲突，核对输入、预期关系和采集的程序。"
            ),
            verify: t!(
                "Repeat validation before sealing. Preserve the original captures.",
                "保留原采集结果，重新验证通过后再封存。"
            ),
        });
    }
    if !audit.reference_alerts.is_empty() {
        signals.push(Signal {
            code: "reference_alert",
            action: Action::Research,
            owner: "researcher",
            evidence: tf!(
                "veriport validate · {} reference alerts",
                "veriport validate · {} 项原版异常",
                audit.reference_alerts.len()
            ),
            explanation: t!(
                "The reference disagrees with a scientific control.",
                "原版结果与科学对照不符。"
            ),
            next: t!(
                "Review the quoted source and compare the expected values with the reference.",
                "核对引用的原文，比较预期值和原版结果，判断是否影响科学结论。"
            ),
            verify: t!(
                "Keep this evidence and repeat the control after checking its basis.",
                "保留这份证据，核实依据后复测该项对照。"
            ),
        });
    }
    signals
}

/// Inspect the recorded identity only. Executables may live on a different
/// host. Validation there is responsible for checking the actual bytes.
fn check_captures(project: &Project, out: &mut Inspection) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for case in checks::load_where(&project.root, |_| true)? {
        if case.is_holdout()
            || !case
                .metamorphic
                .iter()
                .any(|r| !r.reference_outputs.is_empty())
            || !seen.insert(case.reference_run.clone())
        {
            continue;
        }
        let path = &case.reference_run;
        let pinned = path.starts_with("tests/oracle/")
            && inputs::public(path).is_ok()
            && storage::check_path(&project.root, path)
                .ok()
                .and_then(|p| fs::read(p).ok())
                .and_then(|data| serde_json::from_slice::<ReferenceRun>(&data).ok())
                .is_some_and(|r| {
                    r.program_sha256.len() == 64
                        && r.program_sha256.bytes().all(|c| c.is_ascii_hexdigit())
                });
        if !pinned {
            out.signals.push(Signal {
                code: "unreplayable_capture",
                action: Action::Pause,
                owner: "validator",
                evidence: format!("{} · reference_outputs · RUN.json", case.id),
                explanation: t!(
                    "The transformed check has no public capture with a program fingerprint. Evaluation cannot replay it.",
                    "这项检查需要用变换后的输入重跑原版，但公开采集记录缺少程序指纹，评估时无法重放。"
                ),
                next: t!(
                    "Capture with --replayable in a new directory. Verify VERIPORT_REFERENCE_DIR on the execution host.",
                    "使用 --replayable 采集到新目录，核对执行机的 VERIPORT_REFERENCE_DIR。"
                ),
                verify: t!(
                    "Run validate before sealing, then eval. Keep sealed files intact.",
                    "封存前运行 validate，随后运行 eval，保留已有封存文件。"
                ),
            });
        }
    }
    Ok(())
}

pub fn inspect(project: &Project) -> Result<Inspection> {
    let mut out = scan(project)?;
    let declarations_ok = check_captures(project, &mut out).is_ok();
    if !declarations_ok {
        out.signals.push(Signal {
            code: "invalid_manifest",
            action: Action::Pause,
            owner: "validator",
            evidence: "tests/acceptance/cases".into(),
            explanation: t!(
                "The case declarations could not be read. Replayability is unknown.",
                "验收清单读取失败，暂时无法确认原版能否重放。"
            ),
            next: t!(
                "Run validate to locate the first invalid declaration. Keep sealed evidence intact.",
                "运行 validate 定位首个无效声明，保留已封存证据。"
            ),
            verify: t!(
                "Check the corrected manifest before sealing.",
                "封存前再次检查清单。"
            ),
        });
    }
    let summary = report::summarize(project)?;
    if let Some(ev) = summary
        .evaluation
        .filter(|e| declarations_ok && !e.stale && summary.check.intact())
    {
        out.current_evaluation = true;
        let later = branches::not_due(project);
        out.signals.extend(checks_to_signals(
            ev.outcome.build_ok,
            ev.judged
                .failed
                .iter()
                .filter(|f| !later.contains(&f.milestone)),
        ));
    }
    for (id, effort) in effort::all(&branches::home(project)) {
        if effort.idle >= effort::PATIENCE[0] && out.milestone.as_ref().is_none_or(|m| *m == id) {
            out.signals.push(Signal {
                code: "stalled",
                action: Action::Pause,
                owner: "triager",
                evidence: tf!(
                    "{id} · {} calls without progress", "{id} · 连续 {} 轮没有进展", effort.idle
                ),
                explanation: t!(
                    "Repeated attempts have not resolved the failure.",
                    "多次尝试仍未解决问题。"
                ),
                next: t!(
                    "Stop identical retries. Review the first failure and test one different approach.",
                    "停止相同重试，复核首个失败，改用一种不同的方法。"
                ),
                verify: t!(
                    "Check for measurable progress and respect the milestone's existing retry limit.",
                    "核实是否有可测量的进展，遵守里程碑原有重试上限。"
                ),
            });
        }
    }
    Ok(out)
}

pub fn record(project: &Project, signal: &Signal) {
    events::record_as(
        project,
        AUDITOR,
        signal.action.event(),
        format!("{} · {}", signal.action.label(), signal.explanation),
        signal
            .describe()
            .lines()
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n"),
        None,
    );
}

/// A model handoff belongs in the timeline only. Unrecognized and empty
/// responses must never be presented as a successful independent check.
pub fn record_review(project: &Project, note: &str) {
    let note = crate::transcript::report_only(note);
    let note = note.trim();
    let (tag, body) = note.split_once(char::is_whitespace).unwrap_or(("", ""));
    let (kind, title) = match tag {
        "[PAUSE]" => (Action::Pause.event(), Action::Pause.label()),
        "[RESEARCH]" => (Action::Research.event(), Action::Research.label()),
        "[REPAIR]" => (Action::Repair.event(), Action::Repair.label()),
        "[CLEAR]" => (
            "oversight-clear",
            t!("No new concern in this review", "本次审计未发现新的异常"),
        ),
        _ => (
            "oversight-incomplete",
            t!(
                "Review incomplete. Check the handoff before continuing.",
                "审计未完成，请先检查交接记录。"
            ),
        ),
    };
    let detail = if kind == "oversight-incomplete" {
        note
    } else {
        body.trim()
    };
    events::record_as(
        project,
        AUDITOR,
        kind,
        title,
        detail.chars().take(1800).collect::<String>(),
        None,
    );
}
