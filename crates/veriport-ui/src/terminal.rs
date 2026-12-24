//! “终端”页。正在进行的运行：这里就是 Claude Code 自己的界面，能看它分派各个角色，也能打字。
//! 已经结束的、从命令行启动的运行，以及安装过程：逐行显示记录，只读。

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui::{list, AnyElement, ClipboardItem, FollowMode, ListAlignment, ListState};
use veriport_core::transcript::{Follower, Kind, Line};

use crate::screen::Screen;
use crate::*;

pub const SCREEN: u32 = 0x10161d;
pub const SCREEN_TEXT: u32 = 0xe6edf3;
const SCREEN_MUTED: u32 = 0x8b949e;
const SCREEN_GREEN: u32 = 0x7ee787;
const SCREEN_RED: u32 = 0xff7b72;
const SCREEN_AMBER: u32 = 0xe3b341;
const SCREEN_BLUE: u32 = 0x79c0ff;

/// 正在看什么。
#[derive(Clone, PartialEq, Eq)]
pub enum Target {
    /// 一次运行，按编号。
    Run(String),
    /// 安装过程。
    Setup,
}

pub struct Terminal {
    pub target: Option<Target>,
    follower: Follower,
    lines: Rc<RefCell<Vec<Line>>>,
    list: ListState,
    /// 正在进行的带界面的运行。
    screen: Option<Entity<Screen>>,
    /// 出场过的角色，以及现在在干活的。
    seen: BTreeSet<String>,
    working: BTreeSet<String>,
}

impl Terminal {
    pub fn new() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        Self { target: None, follower: Follower::default(), lines: Default::default(), list, screen: None, seen: Default::default(), working: Default::default() }
    }

    /// 换一个来看，从头读起。
    pub fn show(&mut self, target: Target, runs: &[(Run, State, Progress)]) {
        let crew = match &target {
            // 带界面的运行，会话记录里没有各角色自己的消息，出场过谁要另外问。
            Target::Run(id) => runs.iter().find(|(run, ..)| &run.id == id).map(|(run, ..)| run.crew()).unwrap_or_default(),
            Target::Setup => Default::default(),
        };
        let log = match &target {
            Target::Run(id) => runs.iter().find(|(run, ..)| &run.id == id).and_then(|(run, ..)| run.transcript()),
            Target::Setup => None,
        };
        *self = Self::new();
        self.follower = log.map(|log| Follower::new(&log)).unwrap_or_default();
        self.seen = crew.into_keys().collect();
        self.target = Some(target);
    }

    fn push(&mut self, new: Vec<Line>) {
        let count = self.lines.borrow().len();
        self.list.splice(count..count, new.len());
        for line in new.iter().filter(|line| !line.who.is_empty()) {
            self.seen.insert(line.who.clone());
            self.working = BTreeSet::from([line.who.clone()]);
        }
        self.lines.borrow_mut().extend(new);
    }

    fn row(line: &Line, dialogue: bool) -> AnyElement {
        let persona = (!line.who.is_empty()).then(|| cast::persona(&line.who));
        let color = match line.kind {
            Kind::Say => SCREEN_TEXT,
            Kind::Call => SCREEN_GREEN,
            Kind::Output => SCREEN_MUTED,
            Kind::Failure => SCREEN_RED,
            Kind::Denied => SCREEN_AMBER,
            Kind::Note => SCREEN_BLUE,
        };
        // 只在每条消息的第一行写时间和是谁，后面的行对齐空着；工具的输出不重复写。
        let lead = !line.at.is_empty() && !matches!(line.kind, Kind::Output | Kind::Failure);
        let name = persona.filter(|_| lead).map(|persona| (persona.name(), cast::tint(persona.color, 0.55)));
        let row = div().w_full().flex().gap_3().px_4();
        let text = div().flex_1().min_w_0().text_color(rgb(color)).child(if line.text.is_empty() { " ".to_string() } else { line.text.clone() });
        if !dialogue {
            // 安装过程没有“谁”和时间，不留那两栏。
            return row.child(text).into_any_element();
        }
        row.when(lead, |this| this.pt_1())
            .child(div().flex_none().w(px(62.)).text_color(rgb(SCREEN_MUTED)).child(if lead { line.at.clone() } else { String::new() }))
            .child(
                div()
                    .flex_none()
                    .w(px(104.))
                    .truncate()
                    .text_color(rgb(name.map_or(SCREEN_MUTED, |(_, color)| color)))
                    .child(name.map_or("", |(name, _)| name)),
            )
            .child(text)
            .into_any_element()
    }
}

impl Dashboard {
    pub fn show_terminal(&mut self, target: Target, cx: &mut Context<Self>) {
        self.terminal.show(target, &self.runs);
        self.tab = Tab::Terminal;
        self.follow(cx);
    }

    /// 带界面的运行正在进行时接上它的画面，结束后改看记录。返回空表示不是这种运行。
    fn follow_screen(&mut self, cx: &mut Context<Self>) -> Option<bool> {
        let Some(Target::Run(id)) = &self.terminal.target else { return None };
        let (run, state, _) = self.runs.iter().find(|(run, ..)| &run.id == id)?;
        let session = run.session.as_ref()?;
        if *state != State::Running {
            if self.terminal.screen.is_some() {
                self.terminal.show(Target::Run(run.id.clone()), &self.runs);
            }
            return None;
        }
        let (paths, crew) = ((session.screen.clone(), session.keys.clone()), run.crew());
        let first = self.terminal.screen.is_none();
        let screen = self.terminal.screen.get_or_insert_with(|| cx.new(|cx| Screen::new(paths.0, paths.1, cx)));
        let mut working: BTreeSet<String> = crew.iter().filter(|(_, working)| **working).map(|(role, _)| role.clone()).collect();
        if !screen.read(cx).waiting() {
            working.insert("main".to_string());
        }
        let mut seen: BTreeSet<String> = crew.into_keys().collect();
        seen.insert("main".to_string());
        let changed = first || seen != self.terminal.seen || working != self.terminal.working;
        (self.terminal.seen, self.terminal.working) = (seen, working);
        Some(changed)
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
            self.terminal.show(target, &self.runs);
        }
        if let Some(changed) = self.follow_screen(cx) {
            return changed;
        }
        match self.terminal.target {
            Some(Target::Setup) => {
                let Some(job) = &self.job else { return false };
                let seen = self.terminal.lines.borrow().len();
                let new: Vec<Line> = job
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
                        Line { kind, who: String::new(), at: String::new(), text }
                    })
                    .collect();
                let changed = !new.is_empty();
                self.terminal.push(new);
                changed
            }
            _ => {
                let (new, more) = self.terminal.follower.poll();
                let changed = !new.is_empty();
                self.terminal.push(new);
                changed || more
            }
        }
    }

    /// 这次运行的班子：谁用什么模型，谁出场过，现在是谁在干活。
    fn crew(&self, run: &Run, running: bool) -> Div {
        let mut strip = panel().flex_row().p(px(6.)).gap(px(4.));
        for role in std::iter::once("main").chain(launch::ROLES) {
            let persona = cast::persona(role);
            let model = if role == "main" { &run.config.model } else { run.config.model_of(role) };
            let model = if model.is_empty() { t!("default", "默认") } else { model.rsplit('/').next().unwrap_or(model) };
            let working = running && self.terminal.working.contains(role);
            strip = strip.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(3.))
                    .py(px(7.))
                    .px_1()
                    .rounded(px(7.))
                    .map(|this| match (working, self.terminal.seen.contains(role)) {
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

    pub fn terminal_page(&self, cx: &mut Context<Self>) -> Div {
        let target = &self.terminal.target;
        let current = match target {
            Some(Target::Run(id)) => self.runs.iter().find(|(run, ..)| &run.id == id),
            _ => None,
        };
        let mut choices = Vec::new();
        for (index, (run, state, _)) in self.runs.iter().enumerate() {
            let this_one = Target::Run(run.id.clone());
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
                t!("Terminal", "终端"),
                match self.terminal.screen {
                    Some(_) => t!("This is Claude Code itself. Watch it direct the agents, or click it and type.", "这就是 Claude Code 本身：看它怎么分派各个角色，点一下就能打字。"),
                    None => t!("What Claude Code did, line by line.", "逐行看 Claude Code 做了什么。"),
                },
            ))
            .children(several.then(|| segmented(choices)));

        let mut status = div().flex_none().flex().items_center().gap_3();
        let mut crew = None;
        let live = self.terminal.screen.as_ref().map(|screen| (screen.read(cx).waiting(), screen.read(cx).question()));
        if let Some((run, state, _)) = current {
            let running = *state == State::Running;
            crew = Some(self.crew(run, running));
            status = status
                .child(match live {
                    Some((_, Some(_)) | (true, _)) => badge(t!("waiting for you", "等你操作").to_string(), AMBER),
                    _ => badge(state.label(), run_color(*state)),
                })
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(run.config.request.clone()))
                .children(running.then(|| self.quiet(run)).flatten())
                .child(muted(run.elapsed_text()).flex_none())
                .children(running.then(|| self.stop_button("term-stop", run.clone(), cx)));
        } else if let (Some(Target::Setup), Some(job)) = (target, &self.job) {
            status = status.child(self.job_progress(job, cx));
        }

        let mut screen = div().flex_1().min_h_0().flex().flex_col().rounded(px(10.)).bg(rgb(SCREEN)).text_color(rgb(SCREEN_TEXT)).text_xs().line_height(gpui::relative(1.6)).font_family(MONO);
        if let Some(live) = &self.terminal.screen {
            screen = screen.p_3().child(live.clone());
        } else if self.terminal.list.item_count() == 0 {
            screen = screen.child(div().p_4().text_color(rgb(SCREEN_MUTED)).child(match (target, current) {
                (Some(_), Some((_, State::Running, _))) => t!("Waiting for Claude Code's first message…", "等待 Claude Code 的第一条消息…"),
                (Some(_), Some(_)) => t!("This run left no output.", "这次运行没有留下输出。"),
                (Some(Target::Setup), _) => t!("Starting…", "正在开始…"),
                _ => t!("Nothing to show yet. Start a port on the Run page and follow it here.", "还没有内容。在“运行”页启动一次移植，就能在这里看着它做。"),
            }));
        } else {
            let copied = self.terminal.lines.clone();
            let tool = |id: &'static str, label: &'static str| {
                div().id(id).px_2().py(px(2.)).rounded(px(5.)).text_color(rgb(SCREEN_MUTED)).cursor_pointer().hover(|this| this.text_color(rgb(SCREEN_TEXT)).bg(rgb(0x232c36))).child(label)
            };
            let lines = self.terminal.lines.clone();
            let dialogue = *target != Some(Target::Setup);
            screen = screen
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .justify_end()
                        .gap_1()
                        .px_2()
                        .py(px(6.))
                        .border_b_1()
                        .border_color(rgb(0x232c36))
                        .child(tool("term-copy", t!("Copy all", "复制全部")).on_click(move |_, _, cx| {
                            let text = copied.borrow().iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n");
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }))
                        .child(tool("term-end", t!("Jump to latest", "回到最新")).on_click(cx.listener(|this, _, _, cx| {
                            this.terminal.list.set_follow_mode(FollowMode::Tail);
                            this.terminal.list.scroll_to_end();
                            cx.notify();
                        }))),
                )
                .child(list(self.terminal.list.clone(), move |index, _, _| Terminal::row(&lines.borrow()[index], dialogue)).flex_1().w_full().py_2());
        }
        if let Some((_, State::Failed(_) | State::Lost, progress)) = current {
            if !progress.errors.is_empty() {
                screen = screen.child(div().flex_none().px_4().py_2().text_color(rgb(SCREEN_RED)).child(progress.errors.clone()));
            }
        }
        div().flex_1().min_h_0().flex().flex_col().gap_3().child(head).child(status).children(crew).children(live.and_then(|(_, question)| question).map(|text| note(text, AMBER).flex_none())).child(screen)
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
