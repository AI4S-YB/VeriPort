//! 把状态写成网页要的 JSON。文字都按当前语言给好，网页只负责排版；密钥从不写进去。

use serde_json::{json, Value};
use veriport_core::advice::Effect;
use veriport_core::attest::Trust;
use veriport_core::cast;
use veriport_core::decide::{Draft, Item};
use veriport_core::documents::{self, Access, Doc, Page};
use veriport_core::eval::Layer;
use veriport_core::events::{self, EvalBrief, Event, Group};
use veriport_core::findings::Class;
use veriport_core::launch::{self, Detection, Progress, Run, State, Tool};
use veriport_core::prefs::{self, short_path};
use veriport_core::report::{layer_note, percent, ratio, Summary, Verdict};
use veriport_core::setup::{self, Job};
use veriport_core::inquiry::{self, Inquiry};
use veriport_core::{lang, owners, retro, t, tf, tidy};

use super::app::{wsl, App};

/// 时间线最多给最近多少条事件。
const EVENTS: usize = 1000;

pub fn state(app: &App) -> Value {
    let found = app.detection.as_ref();
    let environment = veriport_core::panel::view(&app.dir);
    let scheduled = if super::app::server() {
        veriport_core::hosted::server_jobs().map(|jobs|jobs.iter().rev().take(12).map(veriport_core::panel::server_row).collect::<Vec<_>>())
    } else { Ok(vec![]) };
    // 要做什么是在网页里现填的，由网页自己检查；这里只说其他还缺什么。
    let problems = found.map(|found| launch::Config { request: "-".to_string(), ..app.config.clone() }.problems(found));
    json!({
        "lang": lang::current().code(),
        "firstTime": app.first_time,
        "langChosen": prefs::lang().is_some(),
        "version": env!("CARGO_PKG_VERSION"),
        "wsl": wsl(),
        "linux": cfg!(target_os = "linux"),
        "workdir": app.workdir,
        "workdirShort": short_path(&app.workdir),
        // WSL 里 Windows 磁盘上的目录读写慢很多。
        "workdirSlow": wsl() && app.workdir.starts_with("/mnt"),
        "dir": app.dir,
        "dirShort": short_path(&app.dir),
        "environment": environment.as_ref().ok(),
        "environmentError": environment.as_ref().err().map(|e|format!("{e:#}")),
        "server": super::app::server(),
        "scheduled": scheduled.as_ref().ok(),
        "scheduleError": scheduled.as_ref().err().map(|e| format!("{e:#}")),
        "projects": app.choices.iter().map(|dir| json!({
            "dir": dir,
            "name": owners::name(dir),
            "shown": *dir == app.dir,
            "running": app.running().any(|run| app.projects.get(&run.id) == Some(dir)),
        })).collect::<Vec<_>>(),
        "detecting": app.detecting,
        "detection": found.map(detection),
        "sources": setup::claude_sources().iter().map(|source| json!({"id": source.id, "label": source.label()})).collect::<Vec<_>>(),
        "aliases": launch::ALIASES,
        "connection": {
            "url": app.connection.base_url,
            "hasKey": !app.connection.api_key.is_empty(),
            "ownLogin": app.own_login,
            "loggedIn": app.logged_in,
        },
        "config": app.config,
        "models": models(&app.config),
        "tuning": found.filter(|found| found.gateway.reachable).map(|found| tuning(&app.config, found)),
        "problems": problems,
        "testing": app.testing,
        "tested": app.tested.as_ref().map(outcome),
        "job": app.job.as_ref().map(|job| self::job(job)),
        "runs": app.runs.iter().map(|one| run(one, app.projects.contains_key(&one.0.id), app.rounds.get(&one.0.id).copied().unwrap_or(1))).collect::<Vec<_>>(),
        "desk": {
            "items": app.items.iter().map(|one| item(one, app.asked.get(&one.id))).collect::<Vec<_>>(),
            "askProblem": inquiry::problem(&app.config, app.detection.as_ref()),
            "draft": app.draft.as_ref().map(draft),
            "drafting": app.drafting,
            "problem": app.desk_problem,
            "waiting": app.waiting(),
            "liveRun": app.live_run().map(|run| &run.id),
            "researcher": prefs::researcher(),
        },
        "docs": {
            "rows": app.docs.iter().map(doc).collect::<Vec<_>>(),
            "writing": app.writing,
        },
        "summary": app.view.as_ref().ok().map(summary),
        "summaryProblem": app.view.as_ref().err(),
        "eventCount": app.events.len(),
        // 最新的快照：变了，“历史”页就要重读。
        "snapshot": veriport_core::Project::discover(&app.dir).ok().and_then(|project| veriport_core::history::latest(&project)),
    })
}

fn doc(doc: &Doc) -> Value {
    json!({
        "rel": doc.rel,
        "title": doc.title,
        "group": doc.group.label(),
        "access": match doc.access {
            Access::Edit => "edit",
            Access::Locked { .. } => "locked",
            Access::Read => "read",
        },
        "note": doc.note(),
        "when": doc.when(),
        "modified": doc.modified,
    })
}

/// 打开的一份文档：排好版的和原文。
pub fn document(page: &Page) -> Value {
    json!({"doc": doc(&page.doc), "text": page.text, "version": page.version, "blocks": page.blocks(), "ask": documents::ask(&page.doc.rel)})
}

/// 各角色的形象，只随语言变。
pub fn personas() -> Value {
    let cast: Vec<Value> = cast::CAST
        .iter()
        .map(|persona| json!({"key": persona.key, "name": persona.name(), "nick": persona.nick(), "duty": persona.duty(), "color": hex(persona.color), "sprite": persona.sprite}))
        .collect();
    let paint: serde_json::Map<String, Value> = b"#wyrGsm".iter().filter_map(|cell| Some(((*cell as char).to_string(), json!(hex(cast::paint(*cell, 0)?))))).collect();
    json!({"cast": cast, "paint": paint, "roles": launch::ROLES, "narrator": launch::NARRATOR, "noSummary": launch::NO_SUMMARY, "layers": Layer::ALL.map(Layer::label)})
}

fn hex(color: u32) -> String {
    format!("#{color:06x}")
}

fn outcome(result: &Result<String, String>) -> Value {
    match result {
        Ok(text) => json!({"ok": true, "text": text}),
        Err(text) => json!({"ok": false, "text": text}),
    }
}

fn tool(tool: &Tool) -> Value {
    json!({"path": tool.path.as_deref().map(short_path), "version": tool.version})
}

fn detection(found: &Detection) -> Value {
    json!({
        "claude": tool(&found.claude),
        "pi": tool(&found.pi),
        "piTooOld": found.too_old("pi"),
        "cargo": tool(&found.cargo),
        "git": tool(&found.git),
        "hostTools": found.host.summary(),
        "gitInstall": veriport_core::history::how_to_install(),
        "linker": found.linker,
        "curl": launch::which("curl").is_some(),
        // 装编译工具要管理员密码，只能把命令给用户自己运行。
        "compilerCommand": setup::compiler_command(),
        "evaluator": found.evaluator.as_deref().map(|place| short_path(std::path::Path::new(place))),
        "evaluatorHome": short_path(&setup::default_evaluator_home()),
        "complete": found.veriport.path.is_some() && found.plugin.is_some(),
        "warnings": found.warnings(),
        "gateway": {
            "url": found.gateway.url,
            "reachable": found.gateway.reachable,
            "problem": found.gateway.problem,
            "models": found.gateway.models.iter().map(|model| json!({"id": model.id, "blocked": model.blocked})).collect::<Vec<_>>(),
        },
    })
}

/// 监督者和八个角色实际会用的模型。
fn models(config: &launch::Config) -> Value {
    let mut models: serde_json::Map<String, Value> = launch::ROLES.iter().map(|role| (role.to_string(), json!(config.model_of(role)))).collect();
    models.insert("main".to_string(), json!(config.model));
    models.insert(launch::NARRATOR.to_string(), json!(config.narrator_model().unwrap_or_default()));
    Value::Object(models)
}

/// 用到的每个模型怎样运行；不由我们设时为空。
fn tuning(config: &launch::Config, detection: &Detection) -> Value {
    let used = config.models_used().into_iter().filter(|_| config.tunable());
    Value::Object(
        used.map(|model| {
            let (rows, note) = config.tuning_rows(detection, model);
            (model.to_string(), json!({"text": config.effective(detection, model).text(), "rows": rows, "note": note}))
        })
        .collect(),
    )
}

fn job(job: &Job) -> Value {
    let state = job.snapshot();
    json!({
        "running": state.running(),
        "step": state.step,
        "download": state.download_text(),
        "fraction": (state.total > 0).then(|| state.fraction()),
        "outcome": state.outcome.map(|result| outcome(&result.map(|()| String::new()))),
    })
}

/// `has_project`：看得出它做的是哪个项目，可以“看结果”。
fn run((run, state, progress): &(Run, State, Progress), has_project: bool, round: usize) -> Value {
    let running = *state == State::Running;
    // 这一轮的总结，和下一轮的建议。
    let review = (!running).then(|| retro::Retro::of(run)).flatten().map(|retro| {
        json!({"ready": retro.ready(), "at": retro.at, "model": retro.model, "summary": retro.summary, "lessons": retro.lessons, "direction": retro.direction.label(),
            "why": retro.why, "prompt": retro.prompt, "later": retro.later, "problem": retro.problem})
    });
    let color = match state {
        State::Running => "blue",
        State::Finished => "green",
        State::Failed(143) | State::Failed(137) => "gray",
        State::Failed(_) | State::Lost => "red",
    };
    let recent: Vec<Value> = progress
        .recent
        .iter()
        .zip(&progress.who)
        .map(|(text, who)| {
            // 行首的称呼由头像代替。
            let text = text.strip_prefix(events::actor_label(who).as_str()).filter(|_| !who.is_empty()).map_or(text.as_str(), |rest| rest.trim_start_matches(['　', ' ']));
            json!({"who": who, "text": text})
        })
        .collect();
    json!({
        "id": run.id,
        "request": run.config.request,
        "running": running,
        "label": state.label(),
        "color": color,
        "elapsed": run.elapsed_text(),
        "project": has_project,
        "recent": if running { recent } else { Vec::new() },
        "result": progress.result,
        "errors": if matches!(state, State::Failed(_) | State::Lost) { progress.errors.as_str() } else { "" },
        "screen": running && run.session.is_some(),
        // 由 `veriport drive` 驱动的 pi：运行中可以对监督者说话。
        "listens": running && run.session.is_none() && run.log.with_extension("inbox").is_file(),
        // 独立的模型写的进度汇报；没有开的运行为空。
        "brief": run.config.narrator_model().map(|_| {
            let brief = run.brief().unwrap_or_default();
            json!({"text": brief.reports.last().map(|report| &report.text), "at": brief.reports.last().map(|report| &report.at), "problem": brief.problem})
        }),
        "round": round,
        "after": run.config.after,
        "review": review,
        "reviewing": !running && retro::writing(run),
        "reviewProblem": retro::problem(run),
        "agent": run.config.agent,
        "models": models(&run.config),
        "crew": run.crew(),
    })
}

/// 一个任务留下的东西，给删除面板用。
pub fn leftovers(plan: &tidy::Plan) -> Value {
    let name = |path: &std::path::Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    json!({
        "records": tidy::size_text(plan.records),
        "attempts": plan.attempts,
        "cache": if plan.cache() > 0 { tidy::size_text(plan.cache()) } else { String::new() },
        "projects": plan.ports.iter().map(|port| json!({
            "path": port.root,
            "name": name(&port.root),
            "short": short_path(&port.root),
            "size": tidy::size_text(port.bytes()),
            "parts": port.folders.iter().skip(1).map(|folder| tf!("{} ({}, {})", "{}（{}，{}）", name(&folder.path), folder.part.label(), tidy::size_text(folder.bytes))).collect::<Vec<_>>(),
            "others": port.others,
            "problem": port.problem(),
        })).collect::<Vec<_>>(),
    })
}

fn facts(facts: &[(&'static str, String)]) -> Vec<Value> {
    facts.iter().map(|(name, text)| json!([name, text])).collect()
}

fn item(item: &Item, asked: Option<&Inquiry>) -> Value {
    use veriport_core::rulings::Kind;
    let kind = match item.kind {
        Kind::Issue => "issue",
        Kind::Finding => "finding",
        Kind::Advice => "advice",
        Kind::Question => "question",
        Kind::Worth => "worth",
    };
    json!({
        "suggestions": inquiry::suggestions(item.kind),
        "busy": asked.is_some_and(|asked| asked.busy),
        "turns": asked.map(|asked| asked.turns.iter().map(|turn| json!({
            "at": turn.at, "question": turn.question, "blocks": turn.blocks(), "model": turn.model, "problem": turn.problem, "looked": turn.looked, "looking": turn.looking,
            "pass": inquiry::pass_on(&item.id, &turn.question),
        })).collect::<Vec<_>>()).unwrap_or_default(),
        "id": item.id,
        "revision": item.revision(),
        "kind": item.kind_label(),
        "type": kind,
        "evidenceIndex": item.evidence_index,
        // 只有待裁决事项可以不按选项、自己写答案。
        "open": item.kind == veriport_core::rulings::Kind::Question,
        "title": item.title,
        "facts": facts(&item.facts),
        "choices": item.choices.iter().map(|choice| json!({"key": choice.key, "label": choice.label, "means": choice.means})).collect::<Vec<_>>(),
        "decided": item.decided(),
        "ruling": item.ruling.as_ref().map(|ruling| json!({
            "decision": ruling.decision,
            "by": ruling.by,
            "at": ruling.at.get(..16).unwrap_or(&ruling.at).replace('T', " "),
            "note": ruling.note,
        })),
    })
}

fn draft(draft: &Draft) -> Value {
    json!({"reference": draft.reference, "facts": facts(&draft.facts)})
}

fn tally(passed: usize, total: usize) -> &'static str {
    match total {
        0 => "gray",
        _ if passed == total => "green",
        _ => "red",
    }
}

fn summary(s: &Summary) -> Value {
    let (a, m) = (&s.acceptance, &s.metrics);
    let good = |ok: Option<bool>| ok.map(|ok| if ok { "green" } else { "red" });
    let speed = m.time_ratio.zip(m.memory_ratio).map(|(time, memory)| time <= a.time_ratio && memory <= a.memory_ratio);
    let tile = |name: &str, value: String, note: String, ok: Option<bool>| json!({"name": name, "value": value, "note": note, "color": good(ok)});
    let tiles = [
        tile(
            t!("Holdout concordance", "留出数据一致率"),
            s.concordance_text(),
            tf!("required ≥ {}", "要求 ≥ {}", percent(a.holdout_concordance)),
            m.holdout_concordance.map(|value| value >= a.holdout_concordance),
        ),
        tile(
            t!("Open bugs", "未解决的 bug"),
            s.open_bugs.to_string(),
            tf!("limit {}, fixed {}", "上限 {}，已修复 {}", a.max_open_bugs, s.fixed_bugs),
            Some(s.open_bugs <= a.max_open_bugs),
        ),
        tile(t!("Untriaged differences", "未分类的差异"), s.untriaged.to_string(), tf!("limit {}", "上限 {}", a.max_untriaged), Some(s.untriaged <= a.max_untriaged)),
        tile(t!("Option coverage", "参数覆盖"), s.coverage_text(), t!("of the reference software's", "占参考软件全部参数").to_string(), None),
        tile(
            t!("Time / memory", "用时 / 内存"),
            format!("{} / {}", s.time_text(), s.memory_text()),
            tf!("limit {} / {}", "上限 {} / {}", ratio(a.time_ratio), ratio(a.memory_ratio)),
            speed,
        ),
    ];
    let verdict = match s.verdict {
        Verdict::MeetsContract => "green",
        Verdict::NotMet | Verdict::NotRecommended => "amber",
        Verdict::Tampered => "red",
        Verdict::NotApproved | Verdict::Declined => "gray",
    };
    let layers = s.evaluation.as_ref().map(|evaluation| {
        let (color, kind) = match (evaluation.stale, evaluation.trust) {
            (true, _) => ("amber", t!("Stale: the code changed after the evaluation", "已过期：代码在评估之后有改动")),
            (false, Trust::Independent) => ("green", t!("Independent evaluation, signature valid", "独立评估，签名有效")),
            (false, Trust::Local) => ("gray", t!("Local evaluation, not independent", "本地评估，不算独立")),
        };
        let rows: Vec<Value> = Layer::REQUIRED
            .into_iter()
            .map(|layer| {
                let (passed, total) = evaluation.outcome.tally(layer);
                json!({
                    "label": layer.label(),
                    "text": if total == 0 { t!("no checks", "无检查").to_string() } else { format!("{passed} / {total}") },
                    "color": if evaluation.stale { "gray" } else { tally(passed, total) },
                    "note": layer_note(layer),
                })
            })
            .collect();
        let failed: Vec<Value> = evaluation
            .judged
            .failed
            .iter()
            .take(8)
            .map(|result| failure(result.layer.label(), &result.case, &result.name, &result.stage, result.matched, result.total))
            .collect();
        json!({"kind": kind, "color": color, "note": format!("{} · {}", evaluation.kind(), evaluation.evaluated_at), "rows": rows, "failed": failed, "accepted": accepted_note(&evaluation.judged)})
    });
    let short = match s.thickness.shortfalls(&a.thickness).len() {
        0 => String::new(),
        short => tf!("; {short} below the contract floor", "；低于契约下限 {short} 项"),
    };
    let thickness = [
        tf!("How thick a list was passed: {}; {} of the probes come from the probe library", "通过的是一份多厚的清单：{}；其中 {} 个探测来自探测库", s.thickness.brief(), s.thickness.shared_probes),
        tf!("Differences found only outside the five-layer validation: {}{short}", "五层验证之外才发现的差异：{}{short}", s.thickness.escaped_text()),
        tf!("Awaiting your decision: {} findings, {} pending decisions", "等你决定：发现 {} 条，待裁决事项 {} 条", s.awaiting_ruling().len(), s.pending_decisions),
    ];
    let open_advice = || s.advice.iter().filter(|advice| advice.open());
    let after = [
        tf!("Issues in the reference software itself (suspected bugs and assumptions reproduced as they are): {}", "参考软件自身的问题（照原样复现的疑似 bug 和假设）：{}", s.reference_issues_text()),
        tf!(
            "Advice after reproduction: {} pending decision, {} of them would change results",
            "复现之后的建议：{} 条待决定，其中会改变结果的 {} 条",
            open_advice().count(),
            open_advice().filter(|advice| advice.effect != Effect::Preserves).count()
        ),
        match &s.bench {
            Some(evidence) => tf!("Performance evidence: {} benchmarks{}", "性能证据：{} 条基准{}", evidence.benches.len(), if evidence.stale() { t!(", some from older code", "，部分是旧代码的结果") } else { "" }),
            None => t!("Performance evidence: no benchmark records yet", "性能证据：还没有基准记录").to_string(),
        },
    ];
    let milestones: Vec<Value> = s
        .milestones
        .iter()
        .map(|row| {
            let color = match row.shown() {
                "passed" => "green",
                "in_progress" => "amber",
                "merged" => "blue",
                "blocked" => "red",
                _ => "gray",
            };
            json!({"status": row.label(), "color": color, "id": row.milestone.id, "title": row.milestone.title,
                // 还没开始的里程碑没有代码，检查当然过不了，不列。
                "checks": s.checks_of(&row.milestone.id).filter(|_| color != "gray").map(|(passed, total)| format!("{passed} / {total}"))})
        })
        .collect();
    // 同一件事的发现归成一组，见 [`veriport_core::findings::sections`]。
    let settled = s.findings.iter().filter(|finding| !finding.is_open()).count();
    let findings: Vec<Value> = veriport_core::findings::sections(&s.findings)
        .iter()
        .map(|section| {
            let color = match section.class {
                Class::Bug | Class::Untriaged if !section.waiting => "red",
                Class::Untriaged | Class::Optimization | Class::Uncovered => "amber",
                _ => "gray",
            };
            let groups: Vec<Value> = section
                .clusters
                .iter()
                .map(|cluster| {
                    let rows: Vec<Value> = cluster
                        .items
                        .iter()
                        .map(|finding| {
                            let place = finding.about().1;
                            json!({"id": finding.id, "severity": if finding.severity == "unknown" { "" } else { &finding.severity }, "serious": finding.severity_rank() < 2,
                                "place": if place.is_empty() { &finding.title } else { &place },
                                "affects": if finding.total > 0 { format!("{} / {}", finding.affected, finding.total) } else { String::new() },
                                // 只差研究者裁决的，这一类的说明里已经讲过。
                                "problems": if section.waiting { &[][..] } else { &finding.problems[..] }})
                        })
                        .collect();
                    json!({"what": cluster.what, "preview": cluster.preview(), "milestones": cluster.milestones().join(" "), "rows": rows})
                })
                .collect();
            json!({"key": format!("{}-{}", section.class.key(), section.waiting), "label": section.label(), "note": section.note(), "waiting": section.waiting, "count": section.count, "color": color, "groups": groups})
        })
        .collect();
    let approval = match &s.check.approved {
        Some((by, at)) => tf!("Contract approved by {by} at {at}", "契约由 {by} 于 {at} 批准"),
        None => t!("Contract not approved yet", "契约尚未批准").to_string(),
    };
    json!({
        "title": format!("{} → {}", s.short_reference(), s.target),
        "request": s.request,
        "verdict": s.verdict.label(),
        "science": s.science_text(),
        "color": verdict,
        "worth": s.worth.as_ref().map(|worth| tf!("Value of rewriting: {} ({}); {}", "值不值得重写：{}。{}；{}", worth.value().label(), worth.because(), s.gate.label())),
        "tiles": tiles,
        "blockers": s.blockers,
        "layers": layers,
        "crosscheck": tf!("Inputs outside the acceptance list: {}", "清单之外的输入：{}", s.crosscheck_text()),
        "thickness": thickness,
        "after": after,
        "milestonesTitle": tf!("Milestones {} / {}", "里程碑 {} / {}", s.milestones_passed, s.milestones.len()),
        "milestones": milestones,
        "findings": findings,
        "findingsNote": tf!("{} open, {settled} settled", "未解决 {}，已了结 {settled}", s.findings.len() - settled),
        "integrity": tf!(
            "{approval} · {} acceptance files sealed · {} modified · {} deleted · {} not sealed · iteration {}",
            "{approval} · 已封存 {} 个验收文件 · 被修改 {} · 被删除 {} · 未封存 {} · 第 {} 轮迭代",
            s.check.sealed,
            s.check.modified.len(),
            s.check.missing.len(),
            s.check.unsealed.len(),
            s.iteration
        ),
    })
}

/// 研究者接受的差异有几项；没有时为空。
fn accepted_note(judged: &veriport_core::accepted::Judged) -> String {
    match judged.accepted.len() {
        0 => String::new(),
        count => tf!("{count} checks did not pass but were accepted by the researcher; see the report", "{count} 项检查没有通过，但研究者已接受，见报告"),
    }
}

fn failure(layer: &str, case: &str, name: &str, stage: &str, matched: u64, total: u64) -> Value {
    json!({
        "layer": layer,
        "case": case,
        "name": name,
        "stage": (!stage.is_empty()).then(|| tf!("first diverging stage: {stage}", "首个分歧阶段：{stage}")),
        "matched": (total > 0).then(|| tf!("matched {matched} / {total}", "一致 {matched} / {total}")),
    })
}

/// 时间线：最近的事件，早的在前。
pub fn events(app: &App) -> Value {
    let hidden = app.events.len().saturating_sub(EVENTS);
    let mut previous: Option<&EvalBrief> = None;
    let mut rows = Vec::new();
    for (index, event) in app.events.iter().enumerate() {
        if index >= hidden {
            rows.push(self::event(index, event, previous));
        }
        previous = event.eval.as_ref().or(previous);
    }
    json!({"hidden": hidden, "rows": rows})
}

fn event(index: usize, event: &Event, previous: Option<&EvalBrief>) -> Value {
    let group = match event.group() {
        Group::Eval => "eval",
        Group::Denied => "denied",
        Group::Agent => "agent",
        Group::Progress => "progress",
    };
    let color = match (event.group(), &event.eval) {
        _ if matches!(event.kind.as_str(), "oversight-pause" | "oversight-incomplete") => "amber",
        _ if event.kind == "oversight-research" => "red",
        _ if event.kind == "oversight-clear" => "green",
        (Group::Eval, Some(brief)) if brief.passed() => "green",
        (Group::Eval, _) => "red",
        (Group::Denied, _) => "amber",
        (Group::Agent, _) => "blue",
        (Group::Progress, _) => "gray",
    };
    let eval = event.eval.as_ref().map(|brief| {
        let layers: Vec<Value> = Layer::ALL
            .into_iter()
            .zip(brief.layers.iter().chain(std::iter::repeat(&(0, 0))))
            .map(|(layer, (passed, total))| {
                let text = if *total == 0 { tf!("{}: no checks", "{} 无检查", layer.label()) } else { format!("{} {passed} / {total}", layer.label()) };
                json!({"text": text, "color": tally(*passed, *total)})
            })
            .collect();
        let since = previous.map(|previous| {
            let code = if previous.candidate == brief.candidate { t!("Same code as the previous evaluation", "代码与上一次评估相同") } else { t!("Code changed", "代码有改动") };
            let changes = brief.changes_since(previous);
            if changes.is_empty() {
                tf!("{code}; layer results unchanged", "{code}；各层结果与上一次相同")
            } else {
                tf!("{code}; since the previous one: {}", "{code}；相比上一次：{}", changes.join(t!(", ", "，")))
            }
        });
        let failed: Vec<Value> = brief.failed.iter().map(|failed| failure(&failed.layer, &failed.case, &failed.name, &failed.stage, failed.matched, failed.total)).collect();
        json!({"independent": brief.independent, "layers": layers, "since": since, "failed": failed})
    });
    json!({
        "index": index,
        "date": event.date(),
        "clock": event.clock(),
        "iteration": event.iteration,
        "who": cast::of_event(event).key,
        // 独立评估的数字是评估方测的，不是提交的那个角色。
        "evaluator": event.kind == "submit",
        "oversight": event.kind.strip_prefix("oversight-"),
        "title": event.title,
        "detail": event.detail,
        "group": group,
        "color": color,
        "eval": eval,
    })
}

#[test]
fn audit_events_are_filterable_and_separate_from_evaluation_verdicts() {
    for (status, color) in [("research","red"), ("pause","amber"), ("incomplete","amber"), ("repair","blue"), ("clear","green")] {
        let row = event(2, &Event {
            actor: "auditor".into(),
            kind: format!("oversight-{status}"),
            detail: "src/main.rs:3".into(),
            ..Default::default()
        }, None);
        assert_eq!(row["who"], "auditor");
        assert_eq!(row["group"], "agent");
        assert_eq!(row["oversight"], status);
        assert_eq!(row["color"], color);
        assert!(row["eval"].is_null());
        assert_eq!(row["detail"], "src/main.rs:3");
    }
}
