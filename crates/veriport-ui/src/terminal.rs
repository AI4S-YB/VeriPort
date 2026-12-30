//! “Agent 活动”页：跟进主会话和各次派工，按角色查看记录。需要时切回交互终端。

mod activity;
mod approval;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::{list, AnyElement, ClipboardItem, FollowMode, ListAlignment, ListState};
use veriport_core::transcript::{Entry, Follower, Kind};

use crate::screen::Screen;
use crate::*;

pub const SCREEN: u32 = 0x10161d;
pub const SCREEN_TEXT: u32 = 0xe6edf3;
/// “正在写”的一段最多显示结尾这么多行。
const LIVE_LINES: usize = 8;

/// 正在看什么。
#[derive(Clone, PartialEq, Eq)]
pub enum Target {
    /// 一次运行，按编号。
    Run(String),
    /// 安装过程。
    Setup,
}

#[derive(Default)]
struct History {
    lines: Vec<Entry>,
    results: BTreeMap<usize, Entry>,
    pending: BTreeMap<(String, String), usize>,
    failed: BTreeMap<activity::RetryKey, Vec<(usize, usize)>>,
    retried: BTreeSet<usize>,
    expanded: BTreeSet<usize>,
    visible: Vec<usize>,
}

pub struct Terminal {
    pub target: Option<Target>,
    log: Option<PathBuf>,
    followers: BTreeMap<PathBuf, Follower>,
    history: Rc<RefCell<History>>,
    role: Option<&'static str>,
    raw: bool,
    list: ListState,
    /// 正在进行的带界面的运行。
    screen: Option<Entity<Screen>>,
    /// 出场过的角色，以及现在在干活的。
    seen: BTreeSet<String>,
    working: BTreeSet<String>,
    /// 监督者和各角色还没写完的话（只有 pi 的运行有）。
    live: Vec<veriport_core::drive::Live>,
    /// 独立的模型写的进度汇报。
    brief: Option<veriport_core::narrate::Brief>,
    /// 这次运行能收到研究者写的话。
    listens: bool,
    /// 上一句话没送出去的原因。
    say_error: Option<String>,
}

impl Terminal {
    pub fn new() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        Self { target: None, log: None, followers: BTreeMap::new(), history: Default::default(), role: None, raw: false, list, screen: None, seen: Default::default(), working: Default::default(), live: Vec::new(), brief: None, listens: false, say_error: None }
    }

    /// 换一个来看，从头读起。
    pub fn show(&mut self, target: Target) {
        if matches!(target, Target::Run(_)) && self.target.as_ref() == Some(&target) {
            return;
        }
        *self = Self::new();
        self.target = Some(target);
    }

    pub fn needs_attention(&self, cx: &App) -> bool {
        self.screen.as_ref().is_some_and(|screen| screen.read(cx).needs_attention())
    }

    pub fn show_raw(&mut self, cx: &mut Context<Dashboard>) {
        if let Some(screen) = &self.screen {
            screen.update(cx, |screen, _| screen.show_input());
            self.raw = true;
        }
    }

    fn show_activity(&mut self, cx: &mut Context<Dashboard>) {
        if self.raw {
            if let Some(screen) = &self.screen {
                screen.update(cx, |screen, _| screen.show_input());
            }
            self.raw = false;
        }
    }

    fn select(&mut self, role: Option<&'static str>) {
        self.raw = false;
        self.role = role;
        self.select_history();
    }

    fn select_history(&mut self) {
        let mut history = self.history.borrow_mut();
        history.visible = history.lines.iter().enumerate().filter(|(_, line)| self.role.is_none_or(|r| line.who == r)).map(|(i, _)| i).collect();
        let History { lines, visible, .. } = &mut *history;
        visible.sort_by_key(|&i| lines[i].timestamp);
        self.list.reset(visible.len());
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
    }

    fn push(&mut self, mut new: Vec<Entry>, merge: bool) {
        if new.is_empty() {
            return;
        }
        if merge {
            new.sort_by_key(|entry| entry.timestamp);
        }
        let mut history = self.history.borrow_mut();
        let before = history.visible.len();
        let mut reorder = false;
        for entry in new {
            if !entry.who.is_empty() && entry.who != "researcher" {
                self.seen.insert(entry.who.clone());
                if !merge {
                    self.working = BTreeSet::from([entry.who.clone()]);
                }
            }
            // 时序只用于显示。并行工具的返回顺序不限，不能用相邻两行推断归属。
            let index = history.lines.len();
            if let Some(key) = &entry.key {
                if entry.kind == Kind::Call {
                    history.pending.insert(key.clone(), index);
                } else if let Some(call) = history.pending.remove(key) {
                    let changed = history.record_result(call, entry);
                    for id in changed {
                        if let Some(row) = history.visible[..before].iter().position(|&i| i == id) {
                            self.list.splice(row..row + 1, 1);
                        }
                    }
                    continue;
                }
            }
            if self.role.is_none_or(|r| entry.who == r) {
                reorder |= merge && history.visible.last().is_some_and(|&i| history.lines[i].timestamp > entry.timestamp);
                history.visible.push(index);
            }
            history.lines.push(entry);
        }
        if reorder {
            // 新发现的子会话可能要插入中间。只排序索引，展开状态和已配对的结果不变。
            drop(history);
            self.select_history();
        } else {
            self.list.splice(before..before, history.visible.len() - before);
        }
    }

    fn poll_run(&mut self, run: &Run, running: bool, cx: &mut Context<Dashboard>) -> bool {
        let mut changed = false;
        let mut working = BTreeSet::new();
        if let Some(session) = run.session.as_ref().filter(|_| running) {
            changed = self.screen.is_none();
            let screen = self.screen.get_or_insert_with(|| cx.new(|cx| Screen::new(session.screen.clone(), session.keys.clone(), cx)));
            changed |= screen.update(cx, |screen, _| screen.follow_approval());
            if !screen.read(cx).waiting() {
                working.insert("main".to_string());
            }
            self.seen.insert("main".to_string());
        } else if self.screen.take().is_some() {
            self.raw = false;
            changed = true;
        }

        // 启动时 Claude Code 还没有创建主会话文件。找到后缓存路径，继续发现后续派工。
        if self.log.is_none() {
            self.log = run.transcript();
        }
        // 由 `veriport drive` 驱动的 pi：还没写完的话在一个小文件里，收件箱在就能对它说话。
        let (live, listens) = if running && run.session.is_none() {
            (veriport_core::drive::read_live(&run.log.with_extension("live")), run.log.with_extension("inbox").is_file())
        } else {
            (Vec::new(), false)
        };
        changed |= live != self.live || listens != self.listens;
        let brief = run.brief();
        changed |= brief != self.brief;
        self.brief = brief;
        self.live = live;
        self.listens = listens;
        self.poll_logs(run.session.is_some(), running, working) || changed
    }

    fn poll_logs(&mut self, interactive: bool, running: bool, mut working: BTreeSet<String>) -> bool {
        let mut changed = false;
        let mut new = Vec::new();
        if let Some(log) = &self.log {
            let main = self.followers.entry(log.clone()).or_insert_with(|| Follower::new(log));
            let (lines, more) = main.poll_entries();
            changed |= more;
            new.extend(lines);
            if interactive {
                for (role, path, busy) in Run::agent_logs(log) {
                    changed |= self.seen.insert(role.to_string());
                    if running && busy {
                        working.insert(role.to_string());
                    }
                    let follower = self.followers.entry(path.clone()).or_insert_with(|| Follower::agent(&path, role));
                    let (lines, more) = follower.poll_entries();
                    changed |= more;
                    new.extend(lines);
                }
            }
        }
        if interactive {
            changed |= working != self.working;
            self.working = working;
        }
        changed |= !new.is_empty();
        self.push(new, interactive);
        changed
    }
}

impl Dashboard {
    /// 离开活动页仍跟进当前任务的确认，但不加载隐藏的日志。
    pub fn follow_requests(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(Target::Run(id)) = &self.terminal.target else { return false };
        if !self.runs.iter().any(|(run, state, ..)| &run.id == id && *state == State::Running) {
            self.terminal.raw = false;
            return self.terminal.screen.take().is_some();
        }
        self.terminal.screen.as_ref().is_some_and(|s| s.update(cx, |screen, _| screen.follow_approval()))
    }

    /// 把输入框里的话交给正在运行的监督者。
    pub fn say(&mut self, cx: &mut Context<Self>) {
        let text = self.say_input.read(cx).text().trim().to_string();
        let Some(Target::Run(id)) = &self.terminal.target else { return };
        let Some((run, ..)) = self.runs.iter().find(|(run, ..)| &run.id == id) else { return };
        if text.is_empty() {
            return;
        }
        match run.tell(&text) {
            Ok(()) => {
                self.terminal.say_error = None;
                self.say_input.update(cx, |input, cx| input.set_text("", cx));
            }
            Err(error) => self.terminal.say_error = Some(format!("{error:#}")),
        }
        cx.notify();
    }

    pub fn show_terminal(&mut self, target: Target, cx: &mut Context<Self>) {
        self.terminal.show(target);
        self.tab = Tab::Terminal;
        self.follow(cx);
    }

    /// 读进新增的行；返回真表示有变化或还没读完。
    pub fn follow(&mut self, cx: &mut Context<Self>) -> bool {
        if self.terminal.target.is_none() {
            // 没有选过：安装正在进行就看安装，否则看最近一次运行。
            let target = match (&self.job, self.runs.first()) {
                (Some(job), _) if job.snapshot().running() => Target::Setup,
                (_, Some((run, ..))) => Target::Run(run.id.clone()),
                (Some(_), None) => Target::Setup,
                (None, None) => return false,
            };
            self.terminal.show(target);
        }
        match &self.terminal.target {
            Some(Target::Setup) => {
                let Some(job) = &self.job else { return false };
                let seen = self.terminal.history.borrow().lines.len();
                let new: Vec<Entry> = job
                    .snapshot()
                    .lines
                    .into_iter()
                    .skip(seen)
                    .map(|text| {
                        let kind = match text.chars().next() {
                            Some('▸') => Kind::Say,
                            Some('✓') => Kind::Call,
                            Some('✗') => Kind::Failure,
                            _ => Kind::Output,
                        };
                        Entry::note(kind, text)
                    })
                    .collect();
                let changed = !new.is_empty();
                self.terminal.push(new, false);
                changed
            }
            Some(Target::Run(id)) => {
                let Some((run, state, ..)) = self.runs.iter().find(|(run, ..)| &run.id == id) else { return false };
                self.terminal.poll_run(run, *state == State::Running, cx)
            }
            None => false,
        }
    }

    /// 这次运行的班子：谁用什么模型，谁出场过，现在是谁在干活。
    fn crew(&self, run: &Run, running: bool, cx: &mut Context<Self>) -> Div {
        let mut strip = panel().flex_row().p(px(6.)).gap(px(4.));
        for (index, role) in std::iter::once("main").chain(launch::ROLES).enumerate() {
            let persona = cast::persona(role);
            let model = if role == "main" { &run.config.model } else { run.config.model_of(role) };
            let model = if model.is_empty() { t!("default", "默认") } else { model.rsplit('/').next().unwrap_or(model) };
            // 正在写字的也算在干活。
            let working = running && (self.terminal.working.contains(role) || self.terminal.live.iter().any(|live| live.who == role));
            let selected = self.terminal.role == Some(role) && !self.terminal.raw;
            strip = strip.child(
                div()
                    .id(("activity-agent", index))
                    .cursor_pointer()
                    .border_1().border_color(rgb(if selected { persona.color } else { CARD }))
                    .hover(move |el| el.border_color(rgb(persona.color)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.terminal.show_activity(cx);
                        this.terminal.select((!selected).then_some(role));
                        cx.notify();
                    }))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(3.))
                    .py(px(7.))
                    .px_1()
                    .rounded(px(7.))
                    .map(|this| match (working || selected, self.terminal.seen.contains(role)) {
                        (true, _) => this.bg(rgb(cast::tint(persona.color, 0.18))),
                        (false, true) => this,
                        (false, false) => this.opacity(0.4),
                    })
                    .child(cast::avatar(role, 24.))
                    .child(div().max_w_full().truncate().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(persona.name()))
                    .child(div().max_w_full().truncate().text_size(px(10.)).font_family(MONO).text_color(rgb(MUTED)).child(model.to_string())),
            );
        }
        strip.flex_none()
    }

    /// 项目进展到哪了：独立的模型隔一段时间写的一小段话。
    fn progress_report(&self, run: &Run, running: bool) -> Option<Div> {
        run.config.narrator_model()?;
        let persona = cast::persona(launch::NARRATOR);
        let brief = self.terminal.brief.as_ref();
        let latest = brief.and_then(|brief| brief.reports.last());
        let problem = brief.map(|brief| brief.problem.as_str()).filter(|problem| !problem.is_empty());
        let mut body = div().flex_1().min_w_0().flex().flex_col().gap_1();
        body = match latest {
            Some(report) => body.child(div().child(report.text.clone())),
            None if problem.is_some() => body,
            None if running => body.child(muted(t!("The first progress report comes about 10 minutes into the run.", "运行约 10 分钟后给出第一次进度汇报。"))),
            None => return None,
        };
        body = body.children(problem.map(|problem| note(tf!("The latest report failed: {problem}", "最近一次汇报没有做成：{problem}"), AMBER)));
        Some(
            panel().flex_none().flex_row().items_start().gap_3().px_3().py_2()
                .child(cast::avatar(persona.key, 24.))
                .child(div().flex_none().pt(px(2.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(persona.name()))
                .child(body.pt(px(2.)))
                .children(latest.map(|report| muted(report.at.clone()).flex_none().pt(px(2.)))),
        )
    }

    pub fn terminal_page(&self, cx: &mut Context<Self>) -> Div {
        let target = &self.terminal.target;
        let current = match target {
            Some(Target::Run(id)) => self.runs.iter().find(|(run, ..)| &run.id == id),
            _ => None,
        };
        let mut choices = Vec::new();
        for (index, (run, state, ..)) in self.runs.iter().enumerate() {
            let this_one = Target::Run(run.id.clone());
            if index >= RUNS_SHOWN && target.as_ref() != Some(&this_one) {
                continue;
            }
            // 编号的前半是日期和时间（20261224-171731），够区分几次运行。
            let when = match (run.id.get(4..6), run.id.get(6..8), run.id.get(9..11), run.id.get(11..13)) {
                (Some(month), Some(day), Some(hour), Some(minute)) => format!("{month}-{day} {hour}:{minute}"),
                _ => run.id.clone(),
            };
            let label = if *state == State::Running { format!("● {when}") } else { when };
            let active = *target == Some(this_one.clone());
            choices.push(segment(("term-run", index), label, active).on_click(cx.listener(move |this, _, _, cx| {
                this.show_terminal(this_one.clone(), cx);
                cx.notify();
            })));
        }
        if self.job.is_some() {
            choices.push(segment("term-setup", t!("Installation", "安装过程"), *target == Some(Target::Setup)).on_click(cx.listener(|this, _, _, cx| {
                this.show_terminal(Target::Setup, cx);
                cx.notify();
            })));
        }
        let several = choices.len() > 1;
        let head = div()
            .flex_none()
            .flex()
            .items_start()
            .justify_between()
            .gap_4()
            .child(title(
                t!("Agent activity", "Agent 活动"),
                if *target == Some(Target::Setup) {
                    t!("Installation progress and output.", "查看安装进度和输出。")
                } else if self.terminal.screen.as_ref().is_some_and(|s| s.read(cx).approval.policy.mode != crate::screen::Mode::Manual) {
                    t!("Auto-approval stays on for this run across pages. Typing or switching tasks turns it off.", "自动同意仅用于当前运行，切换页面仍生效。在终端输入或切换任务会关闭。")
                } else if self.terminal.raw {
                    t!("Type in Claude Code or click an agent to see its activity.", "在终端中输入，或点击头像查看对应角色的记录。")
                } else {
                    t!("Click an agent to filter. Open any activity for details.", "点击头像筛选角色，点击活动查看命令和结果。")
                },
            ))
            .children(several.then(|| segmented(choices)));

        let mut status = div().flex_none().flex().items_center().gap_3();
        let mut crew = None;
        let request = self.terminal.screen.as_ref().and_then(|screen| self.request_card(screen, cx));
        let waiting = self.terminal.screen.as_ref().is_some_and(|screen| {
            let live = screen.read(cx);
            live.needs_attention() || live.waiting() && live.approval.prompt.is_none()
        });
        if let Some((run, state, ..)) = current {
            let running = *state == State::Running;
            crew = Some(self.crew(run, running, cx));
            status = status
                .child(if waiting { badge(t!("waiting for you", "等你操作").to_string(), AMBER) } else { badge(state.label(), run_color(*state)) })
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(run.config.request.clone()))
                .children(running.then(|| self.quiet(run)).flatten())
                .child(muted(run.elapsed_text()).flex_none())
                .children((!running && self.reviews.ready(&run.id)).then(|| {
                    pill("term-review", t!("Review and next round", "总结与下一轮"), false).on_click(cx.listener(|this, _, _, cx| {
                        this.new_task = false;
                        this.go(Tab::Launch, cx);
                    }))
                }))
                .children((!running && run.resumable()).then(|| self.resume_button(run, true, cx)))
                .children((running && self.terminal.screen.is_some()).then(|| {
                    segmented([("role-view", false, t!("Role activity", "角色活动")), ("term-view", true, t!("Live terminal", "实时终端"))].map(|(id, raw, label)| {
                        segment(id, label, self.terminal.raw == raw).on_click(cx.listener(move |this, _, _, cx| {
                            if raw {
                                this.terminal.show_raw(cx);
                            } else {
                                this.terminal.show_activity(cx);
                            }
                            cx.notify();
                        }))
                    }))
                }))
                .children(running.then(|| self.stop_button("term-stop", run.clone(), cx)));
        } else if let (Some(Target::Setup), Some(job)) = (target, &self.job) {
            status = status.child(self.job_progress(job, cx));
        }

        let running = current.is_some_and(|(_, state, ..)| *state == State::Running);
        let dialogue = *target != Some(Target::Setup);
        let mut screen = div().flex_1().min_h_0().flex().flex_col().rounded(px(10.)).overflow_hidden().text_xs().line_height(gpui::relative(1.6));
        if let Some(live) = self.terminal.screen.as_ref().filter(|_| self.terminal.raw) {
            screen = screen.bg(rgb(SCREEN)).text_color(rgb(SCREEN_TEXT)).font_family(MONO).p_3().child(live.clone());
        } else {
            let history = self.terminal.history.clone();
            let empty = self.terminal.list.item_count() == 0;
            let count = self.terminal.list.item_count();
            screen = screen.bg(rgb(CARD)).border_1().border_color(rgb(BORDER));
            let mut bar = div().flex_none().flex().items_center().gap_2().px_3().py_2().border_b_1().border_color(rgb(BORDER));
            if dialogue {
                bar = bar.child(pill("all-agents", t!("All", "全部"), self.terminal.role.is_none()).on_click(cx.listener(|this, _, _, cx| {
                    this.terminal.select(None);
                    cx.notify();
                })));
                if let Some(role) = self.terminal.role {
                    let persona = cast::persona(role);
                    bar = bar.child(note(persona.name(), persona.color).font_weight(FontWeight::SEMIBOLD));
                }
                bar = bar.child(muted(tf!("{count} activities", "{count} 条活动")));
            }
            if !empty {
                let copied = history.clone();
                bar = bar.child(div().flex_1())
                    .child(pill("term-copy", if self.terminal.role.is_some() { t!("Copy visible", "复制当前记录") } else { t!("Copy all", "复制全部") }, false)
                        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.borrow().copy_text()))))
                    .child(pill("term-end", t!("Jump to latest", "回到最新"), false).on_click(cx.listener(|this, _, _, cx| {
                        this.terminal.list.set_follow_mode(FollowMode::Tail);
                        this.terminal.list.scroll_to_end();
                        cx.notify();
                    })));
            }
            if !empty || current.is_some() {
                screen = screen.child(bar);
            }
            if empty {
                screen = screen.child(div().p_4().text_color(rgb(MUTED)).child(match (target, current) {
                    _ if self.terminal.role.is_some() => t!("No activity recorded for this agent yet.", "这个角色还没有操作记录。"),
                    _ if running && self.terminal.screen.is_none() => t!("Waiting for activity.", "等待首条记录。"),
                    _ if running => t!("Waiting for activity. Open Live terminal to type.", "等待首条记录。需要输入时可打开实时终端。"),
                    (Some(_), Some(_)) => t!("This run left no output.", "这次运行没有留下输出。"),
                    (Some(Target::Setup), _) => t!("Starting…", "正在开始…"),
                    _ => t!("Start a task on Tasks to see its activity here.", "在“任务管理”页启动任务后，这里会显示各角色的活动。"),
                }));
            } else {
                let dashboard = cx.entity().downgrade();
                screen = screen.child(list(self.terminal.list.clone(), move |index, _, _| {
                    let history = history.borrow();
                    if dialogue {
                        history.row(index, running, dashboard.clone())
                    } else {
                        let line = &history.lines[history.visible[index]];
                        let color = match line.kind { Kind::Failure => RED, Kind::Denied => AMBER, Kind::Call => GREEN, _ => TEXT };
                        mono(line.text.clone()).text_color(rgb(color)).px_3().into_any_element()
                    }
                }).flex_1().w_full());
            }
        }
        if dialogue && running && !self.terminal.raw {
            // 正在写的话：还没进记录，写完后由上面的一条活动代替。
            for live in self.terminal.live.iter().filter(|live| self.terminal.role.is_none_or(|role| live.who == role)) {
                let persona = cast::persona(&live.who);
                let lines: Vec<&str> = live.text.lines().collect();
                let tail = lines[lines.len().saturating_sub(LIVE_LINES)..].join("\n");
                screen = screen.child(
                    div().flex_none().flex().items_start().gap_2().px_3().py_2().border_t_1().border_color(rgb(BORDER)).bg(rgb(cast::tint(persona.color, 0.06)))
                        .child(mono("···").text_color(rgb(MUTED)).w(px(63.)).flex_none())
                        .child(div().w(px(98.)).truncate().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(persona.name()))
                        .child(badge(if live.thinking { t!("Thinking", "思考中") } else { t!("Writing", "正在写") }.to_owned(), if live.thinking { MUTED } else { BLUE }).flex_none())
                        .child(div().flex_1().min_w_0().text_color(rgb(if live.thinking { MUTED } else { TEXT })).child(tail)),
                );
            }
            if self.terminal.listens {
                let ready = !self.say_input.read(cx).text().trim().is_empty();
                screen = screen.child(
                    div().flex_none().flex().flex_col().gap_1().px_3().py_2().border_t_1().border_color(rgb(BORDER))
                        .child(div().flex().items_center().gap_2()
                            .child(cast::avatar("researcher", 20.))
                            .child(div().flex_1().min_w_0().text_size(px(13.)).child(self.say_input.clone()))
                            .child(primary("say-send", t!("Send", "发送"), ready).when(ready, |this| this.on_click(cx.listener(|this, _, _, cx| this.say(cx))))))
                        .child(match &self.terminal.say_error {
                            Some(error) => note(error.clone(), RED),
                            None => muted(t!(
                                "The supervisor reads it after its current step. While a role agent is working, that is when the agent reports back.",
                                "监督者做完当前这一步后看到。它正在等某个角色干活时，要等那个角色交回来。"
                            )),
                        }),
                );
            }
        }
        if let Some((_, State::Failed(_) | State::Lost, progress, ..)) = current {
            if !progress.errors.is_empty() {
                screen = screen.child(div().flex_none().px_4().py_2().text_color(rgb(RED)).child(progress.errors.clone()));
            }
        }
        div().flex_1().min_h_0().flex().flex_col().gap_3().child(head).child(status)
            .children(self.terminal.screen.as_ref().filter(|_| running).map(|s| self.approval_bar(s, cx)))
            .children(crew).children(current.and_then(|(run, ..)| self.progress_report(run, running))).children(current.and_then(|(run, ..)| self.resume_problem(run))).children(request).child(screen)
    }

    /// 运行中多久没有新消息了：超过一分钟才说。长时间的命令本来就没有输出，所以只陈述，不判断。
    fn quiet(&self, run: &Run) -> Option<Div> {
        if run.session.is_some() {
            // 画面自己会动，停下来等人时标题也会说。
            return None;
        }
        let silent = fs::metadata(&run.log).ok()?.modified().ok()?.elapsed().ok()?.as_secs() / 60;
        (silent >= 1).then(|| muted(tf!("no new message for {silent} min", "{silent} 分钟没有新消息")).flex_none())
    }

    pub fn stop_button(&self, id: impl Into<ElementId>, run: Run, cx: &mut Context<Self>) -> Stateful<Div> {
        pill(id, t!("Stop", "停止"), false).on_click(cx.listener(move |this, _, _, cx| {
            this.notice = match run.stop() {
                Ok(()) => tf!("Stopped {}", "已停止 {}", run.id),
                Err(error) => tf!("Not stopped: {error:#}", "没有停止：{error:#}"),
            };
            this.refresh(false);
            cx.notify();
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_calls_match_late_and_empty_results_only_within_the_same_log() {
        let mut view = Terminal::new();
        let entry = |file: &str, id: &str, kind, text: &str| {
            let mut e = Entry::note(kind, text.to_owned());
            e.key = Some((file.to_owned(), id.to_owned()));
            e.who = "profiler".into();
            e
        };
        view.push(vec![
            entry("one", "a", Kind::Call, "first"),
            entry("one", "b", Kind::Call, "second"),
            entry("two", "a", Kind::Call, "third"),
            entry("one", "b", Kind::Failure, "failure"),
        ], true);
        view.select(Some("profiler"));
        view.push(vec![entry("two", "a", Kind::Output, "other"), entry("one", "a", Kind::Output, "")], true);
        let history = view.history.borrow();
        assert_eq!(view.list.item_count(), 3);
        assert!(history.pending.is_empty());
        assert_eq!(history.results[&0].text, "");
        assert_eq!(history.results[&1].kind, Kind::Failure);
        assert_eq!(history.results[&2].text, "other");
    }

    #[test]
    fn agent_filters_merge_late_logs_and_keep_following_the_selected_role() {
        let root = std::env::temp_dir().join(format!("veriport-activity-{}", std::process::id()));
        let log = root.join("session.jsonl");
        let agents = root.join("session/subagents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(&log, r#"{"type":"assistant","timestamp":"2026-12-26T10:00:04Z","message":{"content":[{"type":"text","text":"lead"}]}}
"#).unwrap();
        let mut view = Terminal::new();
        view.log = Some(log);
        assert!(view.poll_logs(true, true, BTreeSet::new()));
        view.select(Some("profiler"));
        assert_eq!(view.list.item_count(), 0);
        for (id, finished) in [("one", false), ("two", true)] {
            fs::write(agents.join(format!("{id}.meta.json")), format!(r#"{{"agentType":"veriport:profiler","finished":{finished}}}"#)).unwrap();
        }
        fs::write(agents.join("one.jsonl"), r#"{"type":"assistant","timestamp":"2026-12-26T10:00:02Z","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"pwd"}}]}}
{"type":"user","timestamp":"2026-12-26T10:00:03Z","message":{"content":[{"type":"tool_result","content":"output"}]}}
"#).unwrap();
        assert!(view.poll_logs(true, true, BTreeSet::new()));
        assert!(view.working.contains("profiler"));
        assert_eq!(view.list.item_count(), 2);
        assert!(!view.poll_logs(true, true, BTreeSet::new()));
        fs::write(agents.join("two.jsonl"), r#"{"type":"assistant","timestamp":"2026-12-26T10:00:05Z","message":{"content":[{"type":"tool_use","name":"SubagentHandback","input":{"message":"finished"}}]}}
"#).unwrap();
        assert!(view.poll_logs(true, false, BTreeSet::new()));
        assert!(view.working.is_empty());
        assert_eq!(view.list.item_count(), 3);
        let visible = |view: &Terminal| {
            let h = view.history.borrow();
            h.visible.iter().map(|&i| h.lines[i].text.clone()).collect::<Vec<_>>()
        };
        let filtered = visible(&view);
        assert_eq!(filtered[0], "$ pwd");
        assert_eq!(filtered[1], "output");
        assert!(filtered[2].ends_with("finished"));
        view.select(Some("main"));
        assert_eq!(visible(&view), ["lead"]);
        view.select(None);
        assert_eq!(visible(&view)[2], "lead");
        assert_eq!(view.list.item_count(), 4);
        fs::remove_dir_all(root).unwrap();
    }
}
