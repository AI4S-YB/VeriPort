//! VeriPort 的桌面界面，两块功能：
//!
//! - “运行”页：检测 Claude Code 和模型网关，配置模型、权限和时间上限，启动一次移植并看它在做什么。
//!   与 `veriport doctor`、`veriport launch`、`veriport runs` 用的是同一套代码。
//! - “总览”和“时间线”页：只读的结果和过程。所有数字都来自 veriport-core，
//!   与 `veriport status`、`veriport report`、`veriport log` 完全一致。

mod cast;

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, rgb, size, App, Bounds, Context, Div, ElementId, FocusHandle, FontWeight, KeyDownEvent,
    SharedString, Stateful, TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use gpui_platform::application;
use veriport_core::findings::{Class, Finding};
use veriport_core::lock::{self, CheckReport};
use veriport_core::attest::Trust;
use veriport_core::eval::Layer;
use veriport_core::events::{self, EvalBrief, Event, Group};
use veriport_core::launch::{self, Detection, Progress, Run, State};
use veriport_core::report::{self, layer_note, percent, ratio, status_label, Summary, Verdict};
use veriport_core::Project;

const BG: u32 = 0xf5f6f8;
const CARD: u32 = 0xffffff;
const BORDER: u32 = 0xdfe3e8;
const TEXT: u32 = 0x1f2328;
const MUTED: u32 = 0x6b7280;
const GREEN: u32 = 0x1a7f37;
const AMBER: u32 = 0x9a6700;
const RED: u32 = 0xcf222e;
const GRAY: u32 = 0x57606a;
const BLUE: u32 = 0x0969da;
const FAINT: u32 = 0xd0d7de;

/// 时间线最多显示最近多少条事件。
const TIMELINE_LIMIT: usize = 400;
/// 一次评估在时间线上直接列出多少项未通过的检查，其余的点开才显示。
const FAILED_SHOWN: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Launch,
    Overview,
    Timeline,
}

/// “运行”页里可以打字的两处。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Request,
    Gateway,
}

/// “运行”页最多列出几次运行。
const RUNS_SHOWN: usize = 4;

/// 定时刷新的间隔。只重读小文件；哈希校验在启动时和点击“重新校验”时才做。
const REFRESH: Duration = Duration::from_secs(3);

struct Dashboard {
    /// 启动界面时给的目录：运行从这里启动，运行记录也在这里。
    workdir: PathBuf,
    /// 正在查看的项目。工作目录本身不是项目时，取它下面最近有动静的那个。
    dir: PathBuf,
    config: launch::Config,
    detection: Option<Detection>,
    detecting: bool,
    runs: Vec<(Run, State, Progress)>,
    /// 模型列表正在看哪个提供方（模型编号里斜杠前的部分）。
    provider: String,
    /// 点模型时改的是角色 Agent 的模型，而不是主会话的。
    picking_subagent: bool,
    request_focus: FocusHandle,
    gateway_focus: FocusHandle,
    /// 上一次点“启动”或“停止”的结果。
    notice: String,
    check: Option<CheckReport>,
    view: Result<Summary, String>,
    refreshed_at: String,
    tab: Tab,
    events: Vec<Event>,
    /// 时间线只看哪一类事件；空表示全部。
    filter: Option<Group>,
    /// 时间线只看这个角色的事件（角色形象的名字，见 cast）。
    actor: Option<&'static str>,
    newest_first: bool,
    /// 展开了全部未通过检查的评估事件（按事件序号）。
    expanded: std::collections::HashSet<usize>,
}

impl Dashboard {
    fn new(workdir: PathBuf, tab: Option<Tab>, filter: Option<Group>, cx: &mut Context<Self>) -> Self {
        let dir = launch::projects(&workdir).into_iter().next();
        // 没有项目可看时从“运行”页开始。
        let tab = tab.unwrap_or(if dir.is_some() { Tab::Overview } else { Tab::Launch });
        let config = launch::load_config(&workdir);
        let mut this = Self {
            dir: dir.unwrap_or_else(|| workdir.clone()),
            provider: config.model.split_once('/').map(|(provider, _)| provider.to_string()).unwrap_or_default(),
            config,
            detection: None,
            detecting: false,
            runs: Vec::new(),
            picking_subagent: false,
            request_focus: cx.focus_handle(),
            gateway_focus: cx.focus_handle(),
            notice: String::new(),
            workdir,
            check: None,
            view: Err("正在读取".to_string()),
            refreshed_at: String::new(),
            tab,
            events: Vec::new(),
            filter,
            actor: None,
            newest_first: false,
            expanded: Default::default(),
        };
        this.refresh(true);
        this.detect(cx);

        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(REFRESH).await;
            let alive = this.update(cx, |this, cx| {
                this.refresh(false);
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        this
    }

    fn load(&mut self, full: bool) -> anyhow::Result<Summary> {
        let project = Project::discover(&self.dir)?;
        let check = match (&self.check, full) {
            (Some(check), false) => check.clone(),
            _ => lock::check(&project)?,
        };
        self.check = Some(check.clone());
        report::summarize_with(&project, check)
    }

    /// 检测要运行 `claude --version` 和查询网关，放到后台做。
    fn detect(&mut self, cx: &mut Context<Self>) {
        if self.detecting {
            return;
        }
        self.detecting = true;
        let gateway = match self.config.gateway.trim() {
            "" => launch::DEFAULT_GATEWAY.to_string(),
            url => url.to_string(),
        };
        cx.spawn(async move |this, cx| {
            let detection = cx.background_executor().spawn(async move { launch::detect(&gateway) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.provider.is_empty() {
                    this.provider = providers(&detection).into_iter().next().unwrap_or_default();
                }
                this.detection = Some(detection);
                this.detecting = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, full: bool) {
        self.runs = launch::list(&self.workdir)
            .into_iter()
            .take(RUNS_SHOWN)
            .map(|run| {
                let (state, progress) = (run.state(), run.progress());
                (run, state, progress)
            })
            .collect();
        // 还没有项目可看时，留意运行有没有把项目建出来。
        if Project::discover(&self.dir).is_err() {
            if let Some(dir) = launch::projects(&self.workdir).into_iter().next() {
                self.dir = dir;
            }
        }
        self.view = self.load(full).map_err(|error| format!("{error:#}"));
        self.events = Project::discover(&self.dir).map(|project| events::load(&project)).unwrap_or_default();
        self.refreshed_at = chrono::Local::now().format("%H:%M:%S").to_string();
    }
}

fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .bg(rgb(CARD))
        .border_1()
        .border_color(rgb(BORDER))
        .rounded_lg()
}

fn heading(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(rgb(MUTED)).child(text.into())
}

fn badge(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .flex_none()
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(color))
        .text_xs()
        .text_color(rgb(color))
        .child(text.into())
}

fn tile(label: &'static str, value: String, requirement: String, ok: Option<bool>) -> Div {
    let color = match ok {
        Some(true) => GREEN,
        Some(false) => RED,
        None => GRAY,
    };
    card()
        .flex_1()
        .gap_1()
        .child(muted(label))
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(color))
                .child(value),
        )
        .child(muted(requirement))
}

/// 可以点的小按钮：页签、筛选项。
fn pill(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    let (background, foreground, border) = if active { (TEXT, 0xffffff, TEXT) } else { (CARD, TEXT, BORDER) };
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(background))
        .text_color(rgb(foreground))
        .cursor_pointer()
        .child(label.into())
}

fn layer_color(passed: usize, total: usize) -> u32 {
    match total {
        0 => FAINT,
        _ if passed == total => GREEN,
        _ => RED,
    }
}

fn event_color(event: &Event) -> u32 {
    match (event.group(), &event.eval) {
        (Group::Eval, Some(brief)) if brief.passed() => GREEN,
        (Group::Eval, _) => RED,
        (Group::Denied, _) => AMBER,
        (Group::Agent, _) => BLUE,
        (Group::Progress, _) => GRAY,
    }
}

/// 历次评估的走势：每一列是一次评估，五个格子是五层。
fn trend(evals: &[&Event]) -> Div {
    let mut panel = card().child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(heading(format!("历次评估（{} 次）", evals.len())))
            .child(muted("每一列是一次评估，从左到右按时间。绿：该层全部通过；红：有检查未通过；灰：该层没有运行。")),
    );
    if evals.is_empty() {
        return panel.child(muted("还没有评估。运行 veriport eval 或 veriport submit 之后会出现在这里。"));
    }
    let cell = || div().flex_none().w(px(18.)).h(px(18.)).rounded_sm();
    let mut labels = div().flex_none().flex().flex_col().gap_1();
    for layer in Layer::ALL {
        labels = labels.child(div().h(px(18.)).text_xs().text_color(rgb(MUTED)).child(layer.label()));
    }
    labels = labels.child(div().h(px(18.)).text_xs().text_color(rgb(MUTED)).child("环境"));

    let mut columns = div().flex().gap_1();
    let shown = &evals[evals.len().saturating_sub(40)..];
    for event in shown {
        let Some(brief) = &event.eval else { continue };
        let mut column = div().flex_none().flex().flex_col().items_center().gap_1();
        for (passed, total) in &brief.layers {
            column = column.child(cell().bg(rgb(layer_color(*passed, *total))));
        }
        let (mark, color) = if brief.independent { ("独", GREEN) } else { ("本", MUTED) };
        columns = columns.child(column.child(div().h(px(18.)).text_xs().text_color(rgb(color)).child(mark)));
    }
    panel = panel.child(div().flex().gap_3().child(labels).child(columns));
    panel.child(muted("“独”是独立评估环境签名的结果，“本”是开发机上的本地评估。只有前者计入报告。"))
}

fn eval_body(brief: &EvalBrief, previous: Option<&EvalBrief>) -> Div {
    let mut chips = div().flex().flex_wrap().items_center().gap_2();
    chips = chips.child(if brief.independent {
        badge("独立评估，签名有效", GREEN)
    } else {
        badge("本地评估", GRAY)
    });
    for (layer, (passed, total)) in Layer::ALL.into_iter().zip(&brief.layers) {
        let text = if *total == 0 { format!("{} 无检查", layer.label()) } else { format!("{} {passed} / {total}", layer.label()) };
        chips = chips.child(badge(text, layer_color(*passed, *total)));
    }
    let mut body = div().flex().flex_col().gap_1().child(chips);
    if let Some(previous) = previous {
        let code = if previous.candidate == brief.candidate { "代码与上一次评估相同" } else { "代码有改动" };
        let changes = brief.changes_since(previous);
        let text = if changes.is_empty() {
            format!("{code}；各层结果与上一次相同")
        } else {
            format!("{code}；相比上一次：{}", changes.join("，"))
        };
        body = body.child(muted(text));
    }
    body
}

fn verdict_color(verdict: Verdict) -> u32 {
    match verdict {
        Verdict::MeetsContract => GREEN,
        Verdict::NotMet => AMBER,
        Verdict::Tampered => RED,
        Verdict::NotApproved => GRAY,
        Verdict::NotRecommended => AMBER,
        Verdict::Declined => GRAY,
    }
}

fn status_color(status: &str) -> u32 {
    match status {
        "passed" => GREEN,
        "in_progress" => AMBER,
        "blocked" => RED,
        _ => GRAY,
    }
}

fn class_color(class: Class, open: usize) -> u32 {
    match class {
        Class::Bug | Class::Untriaged if open > 0 => RED,
        Class::Optimization | Class::Uncovered if open > 0 => AMBER,
        _ => GRAY,
    }
}

fn tiles(s: &Summary) -> Div {
    let a = &s.acceptance;
    let m = &s.metrics;
    div()
        .flex()
        .gap_3()
        .child(tile(
            "留出数据一致率",
            s.concordance_text(),
            format!("要求 ≥ {}", percent(a.holdout_concordance)),
            m.holdout_concordance.map(|v| v >= a.holdout_concordance),
        ))
        .child(tile(
            "未解决的 bug",
            s.open_bugs.to_string(),
            format!("上限 {}，已修复 {}", a.max_open_bugs, s.fixed_bugs),
            Some(s.open_bugs <= a.max_open_bugs),
        ))
        .child(tile(
            "未分类的差异",
            s.untriaged.to_string(),
            format!("上限 {}", a.max_untriaged),
            Some(s.untriaged <= a.max_untriaged),
        ))
        .child(tile("参数覆盖", s.coverage_text(), "已支持 / 参考软件总数".to_string(), None))
        .child(tile(
            "用时 / 内存",
            format!("{} / {}", s.time_text(), s.memory_text()),
            format!("上限 {} / {}", ratio(a.time_ratio), ratio(a.memory_ratio)),
            match (m.time_ratio, m.memory_ratio) {
                (Some(t), Some(mem)) => Some(t <= a.time_ratio && mem <= a.memory_ratio),
                _ => None,
            },
        ))
}

/// 五层验证：每层通过的检查数，以及这次评估是在什么环境里做的。
fn layers(s: &Summary) -> Div {
    let Some(evaluation) = &s.evaluation else {
        return card()
            .child(heading("五层验证"))
            .child(muted("还没有评估结果。开发中运行 veriport eval，独立评估运行 veriport submit。"));
    };
    let outcome = &evaluation.outcome;
    let (kind_color, kind_label) = match (evaluation.stale, evaluation.trust) {
        (true, _) => (AMBER, "已过期：代码在评估之后有改动"),
        (false, Trust::Independent) => (GREEN, "独立评估，签名有效"),
        (false, Trust::Local) => (GRAY, "本地评估，不算独立"),
    };
    let mut row = div().flex().gap_3();
    for layer in Layer::ALL {
        let (passed, total) = outcome.tally(layer);
        let color = match (evaluation.stale, total) {
            (true, _) | (_, 0) => GRAY,
            _ if passed == total => GREEN,
            _ => RED,
        };
        row = row.child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().font_weight(FontWeight::MEDIUM).child(layer.label()))
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(if total == 0 { "无检查".to_string() } else { format!("{passed} / {total}") }),
                )
                .child(muted(layer_note(layer))),
        );
    }
    let mut panel = card()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(cast::avatar("evaluator", 24.0))
                .child(heading("五层验证"))
                .child(badge(kind_label, kind_color))
                .child(muted(format!("{} · {}", evaluation.kind(), evaluation.evaluated_at))),
        )
        .child(row);
    for result in outcome.failed().into_iter().take(8) {
        let mut line = div()
            .flex()
            .items_center()
            .gap_2()
            .child(badge(result.layer.label(), RED))
            .child(div().flex_none().text_color(rgb(MUTED)).child(result.case.clone()))
            .child(div().child(result.name.clone()));
        if !result.stage.is_empty() {
            line = line.child(badge(format!("首个分歧阶段：{}", result.stage), AMBER));
        }
        if result.total > 0 {
            line = line.child(muted(format!("一致 {} / {}", result.matched, result.total)));
        }
        panel = panel.child(line);
    }
    panel
}

fn milestones(s: &Summary) -> Div {
    let mut list = card().flex_1().child(heading(format!(
        "里程碑 {} / {}",
        s.milestones_passed,
        s.milestones.len()
    )));
    if s.milestones.is_empty() {
        return list.child(muted("尚未定义。契约起草完成后会出现在这里。"));
    }
    for row in &s.milestones {
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(badge(status_label(&row.status), status_color(&row.status)))
                .child(div().flex_none().text_color(rgb(MUTED)).child(row.milestone.id.clone()))
                .child(div().child(row.milestone.title.clone())),
        );
    }
    list
}

fn finding_row(finding: &Finding) -> Div {
    let mut row = div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().flex_none().text_color(rgb(MUTED)).child(finding.id.clone()))
        .child(badge(finding.severity.clone(), GRAY))
        .child(div().child(finding.title.clone()))
        .child(muted(finding.impact()));
    if !finding.problems.is_empty() {
        row = row.child(badge("记录不合规", RED));
    }
    row
}

fn findings(s: &Summary) -> Div {
    let mut list = card().flex_1().child(heading("发现记录"));
    for class in Class::ALL {
        let items = s.in_class(class);
        let open = s.open_in_class(class);
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pt_1()
                .child(div().font_weight(FontWeight::MEDIUM).child(class.label()))
                .child(badge(
                    format!("{} 条，未解决 {}", items.len(), open),
                    class_color(class, open),
                )),
        );
        for finding in items.into_iter().filter(|f| f.is_open()).take(8) {
            list = list.child(finding_row(finding));
        }
    }
    list
}

fn blockers(s: &Summary) -> Option<Div> {
    if s.blockers.is_empty() {
        return None;
    }
    let mut list = card().child(heading("未达标的原因"));
    for blocker in &s.blockers {
        list = list.child(div().child(format!("· {blocker}")));
    }
    Some(list)
}

fn integrity(s: &Summary) -> Div {
    let approval = match &s.check.approved {
        Some((by, at)) => format!("契约由 {by} 于 {at} 批准"),
        None => "契约尚未批准".to_string(),
    };
    muted(format!(
        "{approval} · 已封存 {} 个验收文件 · 被修改 {} · 被删除 {} · 未封存 {} · 第 {} 轮迭代",
        s.check.sealed,
        s.check.modified.len(),
        s.check.missing.len(),
        s.check.unsealed.len(),
        s.iteration
    ))
}

impl Dashboard {
    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let tab = |id: &'static str, label: String, target: Tab, cx: &mut Context<Self>| {
            pill(id, label, self.tab == target).on_click(cx.listener(move |this, _, _, cx| {
                this.tab = target;
                cx.notify();
            }))
        };
        let running = self.runs.iter().filter(|(_, state, _)| *state == State::Running).count();
        let launch = if running > 0 { format!("运行（{running} 个进行中）") } else { "运行".to_string() };
        div()
            .flex()
            .gap_2()
            .child(tab("tab-launch", launch, Tab::Launch, cx))
            .child(tab("tab-overview", "总览".to_string(), Tab::Overview, cx))
            .child(tab("tab-timeline", format!("时间线（{} 条事件）", self.events.len()), Tab::Timeline, cx))
    }

    fn filters(&self, cx: &mut Context<Self>) -> Div {
        let count = |group: Group| self.events.iter().filter(|event| event.group() == group).count();
        let mut row = div().flex().items_center().gap_2();
        for (id, label, target) in [
            ("filter-all", format!("全部 {}", self.events.len()), None),
            ("filter-eval", format!("评估 {}", count(Group::Eval)), Some(Group::Eval)),
            ("filter-denied", format!("被拦下 {}", count(Group::Denied)), Some(Group::Denied)),
            ("filter-agent", format!("角色调度 {}", count(Group::Agent)), Some(Group::Agent)),
            ("filter-progress", format!("其他 {}", count(Group::Progress)), Some(Group::Progress)),
        ] {
            row = row.child(pill(id, label, self.filter == target).on_click(cx.listener(move |this, _, _, cx| {
                this.filter = target;
                cx.notify();
            })));
        }
        let order = if self.newest_first { "最新在上" } else { "最早在上" };
        row.child(div().flex_1()).child(pill("order", order, false).on_click(cx.listener(|this, _, _, cx| {
            this.newest_first = !this.newest_first;
            cx.notify();
        })))
    }

    fn event_row(&self, index: usize, previous: Option<&EvalBrief>, cx: &mut Context<Self>) -> Div {
        let event = &self.events[index];
        let color = event_color(event);
        let mut content = div().flex_1().min_w_0().flex().flex_col().gap_1().pb_4().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(cast::chip(cast::of_event(event)))
                // 独立评估的数字是评估方测的，不是提交的那个角色。
                .children((event.kind == "submit").then(|| cast::chip(cast::persona("evaluator"))))
                .child(div().font_weight(FontWeight::MEDIUM).child(event.title.clone())),
        );
        if let Some(brief) = &event.eval {
            content = content.child(eval_body(brief, previous));
            let open = self.expanded.contains(&index);
            let shown = if open { brief.failed.len() } else { FAILED_SHOWN.min(brief.failed.len()) };
            for failed in &brief.failed[..shown] {
                let mut line = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(badge(failed.layer.clone(), RED))
                    .child(div().flex_none().text_color(rgb(MUTED)).child(failed.case.clone()))
                    .child(div().child(failed.name.clone()));
                if !failed.stage.is_empty() {
                    line = line.child(badge(format!("首个分歧阶段：{}", failed.stage), AMBER));
                }
                if failed.total > 0 {
                    line = line.child(muted(format!("一致 {} / {}", failed.matched, failed.total)));
                }
                content = content.child(line);
            }
            if brief.failed.len() > FAILED_SHOWN {
                let label = if open { "收起".to_string() } else { format!("还有 {} 项未通过", brief.failed.len() - FAILED_SHOWN) };
                content = content.child(div().flex().child(pill(("more", index), label, false).text_xs().on_click(
                    cx.listener(move |this, _, _, cx| {
                        if !this.expanded.remove(&index) {
                            this.expanded.insert(index);
                        }
                        cx.notify();
                    }),
                )));
            }
        }
        if !event.detail.is_empty() {
            content = content.child(muted(event.detail.clone()));
        }
        div()
            .flex()
            .gap_3()
            .child(div().flex_none().w(px(64.)).pt(px(2.)).text_xs().text_color(rgb(MUTED)).child(event.clock().to_string()))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(div().flex_none().mt(px(5.)).w(px(10.)).h(px(10.)).rounded_full().bg(rgb(color)))
                    .child(div().flex_1().w(px(1.)).bg(rgb(BORDER))),
            )
            .child(content)
    }

    fn timeline(&self, cx: &mut Context<Self>) -> Div {
        // 每条评估事件对应的“上一次评估”，按时间顺序算，与显示顺序和筛选无关。
        let mut previous: Vec<Option<usize>> = Vec::with_capacity(self.events.len());
        let mut last_eval = None;
        for (index, event) in self.events.iter().enumerate() {
            previous.push(last_eval);
            if event.eval.is_some() {
                last_eval = Some(index);
            }
        }
        let evals: Vec<&Event> = self.events.iter().filter(|event| event.eval.is_some()).collect();

        let mut indices: Vec<usize> = (0..self.events.len())
            .filter(|index| self.filter.is_none_or(|group| self.events[*index].group() == group))
            .filter(|index| self.actor.is_none_or(|key| cast::involves(&self.events[*index], key)))
            .collect();
        let hidden = indices.len().saturating_sub(TIMELINE_LIMIT);
        indices.drain(..hidden);
        if self.newest_first {
            indices.reverse();
        }

        let mut list = card().gap_0();
        if indices.is_empty() {
            list = list.child(muted(if self.events.is_empty() {
                "还没有事件。veriport 的每条命令和 hook 的每次拦截都会自动记到这里。"
            } else {
                "这一类还没有事件。"
            }));
        }
        if hidden > 0 {
            list = list.child(div().pb_3().child(muted(format!("更早的 {hidden} 条没有显示，用 veriport log 查看全部。"))));
        }
        let mut section = (String::new(), u64::MAX);
        for index in indices {
            let event = &self.events[index];
            if section != (event.date().to_string(), event.iteration) {
                section = (event.date().to_string(), event.iteration);
                let round = if event.iteration == 0 { "准备阶段".to_string() } else { format!("第 {} 轮", event.iteration) };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pb_3()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(round))
                        .child(muted(event.date().to_string()))
                        .child(div().flex_1().h(px(1.)).bg(rgb(BORDER))),
                );
            }
            let before = previous[index].and_then(|i| self.events[i].eval.as_ref());
            list = list.child(self.event_row(index, before, cx));
        }
        div().flex().flex_col().gap_4().child(self.cast_card(cx)).child(trend(&evals)).child(self.filters(cx)).child(list)
    }

    /// 出场的角色：头像、外号、职责和各自的事件数；点一个只看它的事件，再点一次取消。
    fn cast_card(&self, cx: &mut Context<Self>) -> Div {
        let mut strip = div().flex().flex_wrap().gap_2();
        for (index, persona) in cast::CAST.iter().enumerate() {
            let count = self.events.iter().filter(|event| cast::involves(event, persona.key)).count();
            // “某个角色”只在运行记录里用，时间线上的事件都有确定的角色。
            if persona.key == "agent" {
                continue;
            }
            let selected = self.actor == Some(persona.key);
            let key = persona.key;
            strip = strip.child(
                div()
                    .id(("cast", index))
                    .w(px(232.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if selected { persona.color } else { BORDER }))
                    .bg(rgb(if selected { cast::tint(persona.color, 0.08) } else { CARD }))
                    .when(count == 0, |this| this.opacity(0.45))
                    .cursor_pointer()
                    .child(cast::avatar(persona.key, 36.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(persona.name))
                                    .child(muted(format!("“{}”　{count} 条", persona.nick))),
                            )
                            .child(muted(persona.duty)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.actor = if this.actor == Some(key) { None } else { Some(key) };
                        cx.notify();
                    })),
            );
        }
        card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(heading("角色"))
                    .child(muted("点一个角色只看它的事件。研究者的事件是 veriport decide 记下的决定；评估方出现在每次独立评估上。")),
            )
            .child(strip)
    }
}

/// 模型编号里斜杠前的部分，按出现顺序去重。
fn providers(detection: &Detection) -> Vec<String> {
    let mut providers: Vec<String> = Vec::new();
    for model in &detection.gateway.models {
        let provider = model.id.split_once('/').map(|(provider, _)| provider).unwrap_or("其他").to_string();
        if !providers.contains(&provider) {
            providers.push(provider);
        }
    }
    providers
}

/// 路径太长会撑破卡片：家目录写成 ~，中间省略。
fn short_path(path: &std::path::Path) -> String {
    const MAX: usize = 72;
    let mut text = path.display().to_string();
    if let Some(home) = std::env::var_os("HOME").map(|home| home.to_string_lossy().into_owned()) {
        if !home.is_empty() && text.starts_with(&home) {
            text = format!("~{}", &text[home.len()..]);
        }
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX {
        return text;
    }
    let head: String = chars[..20].iter().collect();
    let tail: String = chars[chars.len() - (MAX - 21)..].iter().collect();
    format!("{head}…{tail}")
}

fn check_row(ok: bool, name: &str, detail: String) -> Div {
    let (mark, color) = if ok { ("✓", GREEN) } else { ("✗", RED) };
    div()
        .flex()
        .gap_2()
        .child(div().flex_none().w(px(16.)).text_color(rgb(color)).child(mark))
        .child(div().flex_none().w(px(110.)).child(name.to_string()))
        .child(div().flex_1().text_color(rgb(MUTED)).child(detail))
}

fn label(text: &'static str) -> Div {
    div().flex_none().w(px(110.)).pt_1().text_color(rgb(MUTED)).child(text)
}

fn row(name: &'static str, content: Div) -> Div {
    div().flex().items_start().gap_2().child(label(name)).child(content.flex_1())
}

impl Dashboard {
    fn field_text(&mut self, field: Field) -> &mut String {
        match field {
            Field::Request => &mut self.config.request,
            Field::Gateway => &mut self.config.gateway,
        }
    }

    /// 极简的单行输入：直接打字、退格、粘贴（⌘V / Ctrl+V）。输入法的候选窗不支持，中文请粘贴。
    fn type_key(&mut self, field: Field, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let command = key.modifiers.platform || key.modifiers.control;
        if command && key.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let line = text.lines().next().unwrap_or_default().trim().to_string();
                self.field_text(field).push_str(&line);
            }
        } else if key.key == "backspace" {
            let text = self.field_text(field);
            if command {
                text.clear();
            } else {
                text.pop();
            }
        } else if !command {
            if let Some(typed) = key.key_char.as_deref().filter(|typed| !typed.chars().any(char::is_control)) {
                self.field_text(field).push_str(typed);
            }
        }
        cx.notify();
    }

    fn input(&self, field: Field, placeholder: &'static str, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let (id, focus, text) = match field {
            Field::Request => ("field-request", &self.request_focus, &self.config.request),
            Field::Gateway => ("field-gateway", &self.gateway_focus, &self.config.gateway),
        };
        let focused = focus.is_focused(window);
        let shown = match (text.is_empty(), focused) {
            (true, false) => div().text_color(rgb(MUTED)).child(placeholder),
            (_, true) => div().child(format!("{text}▏")),
            (false, false) => div().child(text.clone()),
        };
        let target = focus.clone();
        div()
            .id(id)
            .track_focus(focus)
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(if focused { BLUE } else { BORDER }))
            .cursor_text()
            .child(shown)
            .on_click(cx.listener(move |_, _, window, cx| {
                window.focus(&target, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| this.type_key(field, event, cx)))
    }

    fn detection_card(&self, cx: &mut Context<Self>) -> Div {
        let redo = pill("detect", if self.detecting { "检测中…" } else { "重新检测" }, false).on_click(cx.listener(|this, _, _, cx| {
            this.detect(cx);
            cx.notify();
        }));
        let top = div().flex().items_center().justify_between().child(heading("检测")).child(redo);
        let Some(detection) = &self.detection else {
            return card().child(top).child(muted("正在检测 Claude Code、veriport 和模型网关…"));
        };
        let tool = |name: &str, tool: &launch::Tool, missing: &str| match &tool.path {
            Some(path) => check_row(true, name, format!("{}　{}", tool.version, short_path(path))),
            None => check_row(false, name, missing.to_string()),
        };
        let gateway = &detection.gateway;
        let via_gateway = self.config.via_gateway();
        card()
            .child(top)
            .child(tool("Claude Code", &detection.claude, "没有找到 claude 命令，先安装 Claude Code"))
            .child(tool("veriport 命令", &detection.veriport, "没有找到；插件的 hook 要调用它"))
            .child(match &detection.plugin {
                Some(dir) => check_row(true, "插件目录", short_path(dir)),
                None => check_row(false, "插件目录", "没有找到；用环境变量 VERIPORT_PLUGIN_DIR 指向 VeriPort 的源码目录".to_string()),
            })
            .child(if gateway.reachable {
                check_row(true, "模型网关", format!("{}　{} 个模型", gateway.url, gateway.models.len()))
            } else {
                check_row(
                    !via_gateway,
                    "模型网关",
                    format!("{} 连不上（{}）{}", gateway.url, gateway.problem, if via_gateway { "" } else { "；现在用的是自己的登录，不需要它" }),
                )
            })
            .children((!detection.blocked.is_empty()).then(|| muted(format!("已排除的模型：{}", detection.blocked.join("、")))))
    }

    fn model_rows(&self, detection: &Detection, cx: &mut Context<Self>) -> Div {
        let mut column = div().flex().flex_col().gap_2();
        let which = |id: &'static str, text: String, subagent: bool, cx: &mut Context<Self>| {
            pill(id, text, self.picking_subagent == subagent).on_click(cx.listener(move |this, _, _, cx| {
                this.picking_subagent = subagent;
                cx.notify();
            }))
        };
        let or = |model: &str, empty: &str| if model.is_empty() { empty.to_string() } else { model.to_string() };
        column = column.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(which("pick-main", format!("主会话：{}", or(&self.config.model, "未选")), false, cx))
                .child(which("pick-sub", format!("角色 Agent：{}", or(&self.config.subagent_model, "与主会话相同")), true, cx))
                .children((!self.config.subagent_model.is_empty()).then(|| {
                    pill("sub-same", "角色改回与主会话相同", false).on_click(cx.listener(|this, _, _, cx| {
                        this.config.subagent_model.clear();
                        cx.notify();
                    }))
                })),
        );
        if !self.config.via_gateway() {
            // 用自己的登录：Claude Code 自己的模型别名。
            let mut aliases = div().flex().flex_wrap().gap_2();
            for (id, alias, text) in [("alias-default", "", "默认"), ("alias-opus", "opus", "opus"), ("alias-sonnet", "sonnet", "sonnet"), ("alias-haiku", "haiku", "haiku")] {
                let current = if self.picking_subagent { &self.config.subagent_model } else { &self.config.model };
                aliases = aliases.child(pill(id, text, current == alias).on_click(cx.listener(move |this, _, _, cx| {
                    let slot = if this.picking_subagent { &mut this.config.subagent_model } else { &mut this.config.model };
                    *slot = alias.to_string();
                    cx.notify();
                })));
            }
            return column.child(aliases);
        }
        if !detection.gateway.reachable {
            return column.child(muted("网关连不上，拿不到模型列表。检查上面的地址，或者改用自己的登录。"));
        }
        let mut tabs = div().flex().flex_wrap().gap_2();
        for (index, provider) in providers(detection).into_iter().enumerate() {
            let count = detection.gateway.models.iter().filter(|model| model.id.starts_with(&format!("{provider}/"))).count();
            let target = provider.clone();
            tabs = tabs.child(pill(("provider", index), format!("{provider} {count}"), self.provider == provider).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.provider = target.clone();
                    cx.notify();
                },
            )));
        }
        let mut models = div().flex().flex_wrap().gap_2();
        let prefix = format!("{}/", self.provider);
        let current = if self.picking_subagent { &self.config.subagent_model } else { &self.config.model };
        for (index, model) in detection.gateway.models.iter().filter(|model| model.id.starts_with(&prefix)).enumerate() {
            let short = model.id.trim_start_matches(&prefix).to_string();
            if model.blocked {
                models = models.child(pill(("blocked", index), format!("{short}（已排除）"), false).opacity(0.45).cursor_default());
                continue;
            }
            let id = model.id.clone();
            models = models.child(pill(("model", index), short, current == &model.id).on_click(cx.listener(move |this, _, _, cx| {
                let slot = if this.picking_subagent { &mut this.config.subagent_model } else { &mut this.config.model };
                *slot = id.clone();
                cx.notify();
            })));
        }
        column.child(tabs).child(models)
    }

    fn config_card(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let via_gateway = self.config.via_gateway();
        let connection = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(pill("via-gateway", "经模型网关", via_gateway).on_click(cx.listener(|this, _, _, cx| {
                if !this.config.via_gateway() {
                    this.config.gateway = launch::DEFAULT_GATEWAY.to_string();
                    this.config.model.clear();
                    this.config.subagent_model.clear();
                    this.detect(cx);
                }
                cx.notify();
            })))
            .child(pill("via-login", "用自己的 Claude Code 登录", !via_gateway).on_click(cx.listener(|this, _, _, cx| {
                if this.config.via_gateway() {
                    this.config.gateway.clear();
                    this.config.model.clear();
                    this.config.subagent_model.clear();
                }
                cx.notify();
            })));
        let mut permission = div().flex().flex_wrap().items_center().gap_2();
        for (id, mode, text) in [("perm-edits", "acceptEdits", "试运行（不执行命令）"), ("perm-bypass", "bypassPermissions", "正式运行（允许运行命令）")] {
            permission = permission.child(pill(id, text, self.config.permission_mode == mode).on_click(cx.listener(move |this, _, _, cx| {
                this.config.permission_mode = mode.to_string();
                cx.notify();
            })));
        }
        let bypass = self.config.permission_mode == "bypassPermissions";
        let permission_note = if bypass {
            div().text_xs().text_color(rgb(RED)).child("模型可以不经确认运行任何命令。移植要构建和运行参考软件，需要这一档；请只在你愿意交给它的目录和机器上用。")
        } else {
            muted("命令不会被执行（无头模式下没有人确认），流程会停在第一步。只用来确认模型、网关和插件都通。")
        };
        let mut cap = div().flex().flex_wrap().gap_2();
        for (id, hours, text) in [("cap-1", 1.0, "1 小时"), ("cap-3", 3.0, "3 小时"), ("cap-8", 8.0, "8 小时"), ("cap-0", 0.0, "不限")] {
            cap = cap.child(pill(id, text, self.config.max_hours == hours).on_click(cx.listener(move |this, _, _, cx| {
                this.config.max_hours = hours;
                cx.notify();
            })));
        }
        let detection = self.detection.clone().unwrap_or_default();
        let problems = if self.detection.is_some() { self.config.problems(&detection) } else { vec!["正在检测".to_string()] };
        let ready = problems.is_empty();
        let start = div()
            .id("start")
            .flex_none()
            .px_4()
            .py_2()
            .rounded_md()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0xffffff))
            .bg(rgb(if ready { GREEN } else { FAINT }))
            .child("启动")
            .when(ready, |this| {
                this.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                    let detection = this.detection.clone().unwrap_or_default();
                    this.notice = match launch::start(&this.workdir, &this.config, &detection) {
                        Ok(run) => format!("已启动 {}（进程 {}），在后台运行；关掉这个窗口它也会继续。", run.id, run.pid),
                        Err(error) => format!("没有启动：{error:#}"),
                    };
                    this.refresh(false);
                    cx.notify();
                }))
            });
        card()
            .gap_3()
            .child(heading("配置"))
            .child(row(
                "要做什么",
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.input(Field::Request, "一句话，例如：用 Rust 重写 STAR", window, cx))
                    .child(muted("点一下再打字；中文请粘贴（⌘V）。启动后发给 Claude Code 的是 /veriport:port 加这句话。")),
            ))
            .child(row("工作目录", div().pt_1().child(short_path(&self.workdir))))
            .child(row("连接方式", connection))
            .children(via_gateway.then(|| row("网关地址", div().child(self.input(Field::Gateway, launch::DEFAULT_GATEWAY, window, cx)))))
            .child(row("模型", self.model_rows(&detection, cx)))
            .child(row("权限", div().flex().flex_col().gap_1().child(permission).child(permission_note)))
            .child(row("时间上限", cap))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(start)
                    .child(if ready {
                        muted("只对这一个进程设置模型和网关，不改你自己的 Claude Code 配置。")
                    } else {
                        div().text_xs().text_color(rgb(AMBER)).child(format!("还不能启动：{}", problems.join("；")))
                    }),
            )
            .children((!self.notice.is_empty()).then(|| div().child(self.notice.clone())))
    }

    fn runs_card(&self, cx: &mut Context<Self>) -> Div {
        let mut list = card().gap_3().child(heading("运行"));
        if self.runs.is_empty() {
            return list.child(muted("这个工作目录下还没有启动过运行。"));
        }
        for (index, (run, state, progress)) in self.runs.iter().enumerate() {
            let color = match state {
                State::Running => BLUE,
                State::Finished => GREEN,
                State::Failed(143) | State::Failed(137) => GRAY,
                State::Failed(_) | State::Lost => RED,
            };
            let model = if run.config.model.is_empty() { "默认模型".to_string() } else { run.config.model.clone() };
            let mut top = div()
                .flex()
                .items_center()
                .gap_2()
                .child(badge(state.label(), color))
                .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(run.config.request.clone()))
                .child(muted(format!("{model}　{}　{}", run.elapsed_text(), run.id)).flex_none())
                .child(div().flex_1());
            if *state == State::Running {
                let target = run.clone();
                top = top.child(pill(("stop", index), "停止", false).on_click(cx.listener(move |this, _, _, cx| {
                    this.notice = match target.stop() {
                        Ok(()) => format!("已停止 {}", target.id),
                        Err(error) => format!("没有停止：{error:#}"),
                    };
                    this.refresh(false);
                    cx.notify();
                })));
            }
            if let Some(project) = run.project() {
                top = top.child(pill(("open", index), "看结果", false).on_click(cx.listener(move |this, _, _, cx| {
                    this.dir = project.clone();
                    this.tab = Tab::Overview;
                    this.refresh(true);
                    cx.notify();
                })));
            }
            let mut body = div().flex().flex_col().gap_1().child(top);
            // 正在运行时，先说现在是谁在干活。
            if *state == State::Running {
                if let Some(key) = progress.who.iter().rev().find(|key| !key.is_empty()) {
                    let persona = cast::persona(key);
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(cast::avatar(persona.key, 36.0))
                            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(format!("现在：{}", persona.name)))
                            .child(muted(persona.duty)),
                    );
                }
            }
            for (line, key) in progress.recent.iter().zip(&progress.who) {
                // 行首的称呼由头像代替。
                let persona = (!key.is_empty()).then(|| cast::persona(key));
                let text = match persona {
                    Some(persona) => line.strip_prefix(persona.name).map(|rest| rest.trim_start_matches('　')).unwrap_or(line).to_string(),
                    None => line.clone(),
                };
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(match persona {
                            Some(persona) => cast::chip(persona),
                            None => div().flex_none(),
                        })
                        .child(div().flex_1().min_w_0().child(muted(text))),
                );
            }
            if let Some(result) = &progress.result {
                body = body.child(div().text_xs().child(result.clone()));
            }
            if matches!(state, State::Failed(_) | State::Lost) && !progress.errors.is_empty() {
                body = body.child(div().text_xs().text_color(rgb(RED)).child(progress.errors.clone()));
            }
            if run.config.permission_mode == "bypassPermissions" {
                body = body.child(muted("这次运行允许模型不经确认运行命令。"));
            }
            list = list.child(body);
        }
        list.child(muted(format!("逐条记录在 {}", short_path(&self.workdir.join(launch::RUNS_DIR)))))
    }

    fn launch_page(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        // 有运行时先看运行，配置放在后面；第一次用时配置在前。
        let page = div().flex().flex_col().gap_4().child(self.detection_card(cx));
        if self.runs.is_empty() {
            page.child(self.config_card(window, cx)).child(self.runs_card(cx))
        } else {
            page.child(self.runs_card(cx)).child(self.config_card(window, cx))
        }
    }
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recheck = div()
            .id("recheck")
            .flex_none()
            .px_3()
            .py_1()
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded_md()
            .cursor_pointer()
            .hover(|this| this.bg(rgb(BG)))
            .child("重新校验")
            .on_click(cx.listener(|this, _, _, cx| {
                this.refresh(true);
                cx.notify();
            }));

        let root = div()
            .id("root")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .text_sm()
            .p_6()
            .flex()
            .flex_col()
            .gap_4();

        let s = match &self.view {
            Ok(summary) => summary,
            Err(message) => {
                let root = root
                    .child(div().flex().justify_between().child(div().text_2xl().font_weight(FontWeight::BOLD).child("VeriPort")).child(recheck))
                    .child(self.tabs(cx));
                if self.tab == Tab::Launch {
                    return root.child(self.launch_page(window, cx));
                }
                return root.child(
                    card()
                        .child(heading("这里还没有项目"))
                        .child(div().child("到“运行”页启动一次移植；项目建出来之后，结果和时间线会显示在这里。"))
                        .child(muted(format!("目录：{}　{}", self.dir.display(), message))),
                );
            }
        };

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .child(format!("{} → Rust", s.reference)),
                    )
                    .children((!s.request.is_empty()).then(|| muted(s.request.clone())))
                    .children(s.worth.as_ref().map(|worth| {
                        muted(format!("值不值得重写：{}。{}；{}", worth.value().label(), worth.because(), s.gate.label()))
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(verdict_color(s.verdict)))
                            .text_color(rgb(0xffffff))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(s.verdict.label()),
                    )
                    .child(muted(format!("{} 更新", self.refreshed_at)))
                    .child(recheck),
            );

        let root = root.child(header).child(self.tabs(cx));
        if self.tab == Tab::Launch {
            return root.child(self.launch_page(window, cx));
        }
        if self.tab == Tab::Timeline {
            return root.child(self.timeline(cx));
        }
        root.child(tiles(s))
            .children(blockers(s))
            .child(layers(s))
            .child(
                card()
                    .child(heading("交叉检验"))
                    .child(muted(format!("清单之外的输入：{}", s.crosscheck_text()))),
            )
            .child(
                card()
                    .child(heading("验收清单的厚度"))
                    .child(muted(format!(
                        "通过的是一份多厚的清单：{}；其中 {} 个探测来自探测库",
                        s.thickness.brief(),
                        s.thickness.shared_probes
                    )))
                    .child(muted(format!(
                        "五层验证之外才发现的差异：{}{}",
                        s.thickness.escaped_text(),
                        match s.thickness.shortfalls(&s.acceptance.thickness).len() {
                            0 => String::new(),
                            short => format!("；低于契约下限 {short} 项"),
                        }
                    )))
                    .child(muted(format!(
                        "等研究者裁决：发现 {} 条，待裁决事项 {} 条（veriport decide）",
                        s.awaiting_ruling().len(),
                        s.pending_decisions
                    ))),
            )
            .child(
                card()
                    .child(div().flex().items_center().gap_2().child(cast::avatar("researcher", 24.0)).child(heading("一致之后：由研究者决定")))
                    .child(muted(format!("参考软件自身的问题（照原样复现的疑似 bug 和假设）：{}", s.reference_issues_text())))
                    .child(muted(format!(
                        "复现之后的建议：{} 条待决定，其中会改变结果的 {} 条",
                        s.advice.iter().filter(|advice| advice.open()).count(),
                        s.advice
                            .iter()
                            .filter(|advice| advice.open() && advice.effect != veriport_core::advice::Effect::Preserves)
                            .count()
                    )))
                    .child(muted(match &s.bench {
                        Some(evidence) => format!(
                            "性能证据：{} 条基准{}",
                            evidence.benches.len(),
                            if evidence.stale() { "，部分是旧代码的结果" } else { "" }
                        ),
                        None => "性能证据：还没有基准记录".to_string(),
                    })),
            )
            .child(div().flex().items_start().gap_3().child(milestones(s)).child(findings(s)))
            .child(integrity(s))
    }
}

fn main() {
    // 界面目前只有中文：核心库给出的文字（结论、角色名、未达标的原因）也用中文。
    veriport_core::lang::set_default(veriport_core::lang::Lang::Zh);
    // 用法：veriport-ui [工作目录或项目目录] [--launch] [--timeline] [--only=eval|denied|agent] [--height=像素]
    let args: Vec<String> = std::env::args().skip(1).collect();
    let filter = args.iter().find_map(|arg| match arg.as_str() {
        "--only=eval" => Some(Group::Eval),
        "--only=denied" => Some(Group::Denied),
        "--only=agent" => Some(Group::Agent),
        _ => None,
    });
    let timeline = filter.is_some() || args.iter().any(|arg| arg == "--timeline");
    let start = if timeline {
        Some(Tab::Timeline)
    } else if args.iter().any(|arg| arg == "--launch") {
        Some(Tab::Launch)
    } else {
        None
    };
    let dir = args.iter().find(|arg| !arg.starts_with("--")).map_or_else(|| PathBuf::from("."), PathBuf::from);
    application().run(move |cx: &mut App| {
        let height = args.iter().find_map(|arg| arg.strip_prefix("--height=")?.parse::<f32>().ok()).unwrap_or(780.);
        let bounds = Bounds::centered(None, size(px(1120.), px(height)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("VeriPort".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| Dashboard::new(dir, start, filter, cx)),
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
