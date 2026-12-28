//! 左侧的导航：按第一次用时的先后排，每一项右边是它现在的状态。

use crate::*;

/// 标志：一个勾，前半段是旧的灰色，后半段是铁锈色。应用图标也从这里画，改了要运行 `icon/make.py`。
const LOGO: [&str; 12] = [
    "............",
    "..........o.",
    ".........oo.",
    "........ooo.",
    ".......ooo..",
    ".m....ooo...",
    ".mm..ooo....",
    ".mmmooo.....",
    "..mmoo......",
    "...mo.......",
    "............",
    "............",
];
const RUST: u32 = 0xe8743b;

const SETUP: [&str; 9] = ["...oo....", "ooooooooo", "...oo....", ".........", "......oo.", "ooooooooo", "......oo.", ".........", "........."];
const MODELS: [&str; 9] = ["..o.o.o..", ".ooooooo.", "oo.....oo", ".o.ooo.o.", "oo.ooo.oo", ".o.ooo.o.", "oo.....oo", ".ooooooo.", "..o.o.o.."];
const RUN: [&str; 9] = [".oo......", ".oooo....", ".oooooo..", ".oooooooo", ".oooooooo", ".oooooo..", ".oooo....", ".oo......", "........."];
const SCREEN: [&str; 9] = [".........", "ooooooooo", "o.......o", "o.o.....o", "o..o....o", "o.o..oo.o", "o.......o", "ooooooooo", "........."];
const DECIDE: [&str; 9] = ["........o", ".......oo", "oooooooo.", "o....oo..", "o.oooo.o.", "o..oo..o.", "o......o.", "oooooooo.", "........."];
const PAPER: [&str; 9] = [".oooooo..", ".o....oo.", ".o.oo..o.", ".o.....o.", ".o.ooo.o.", ".o.....o.", ".o.ooo.o.", ".o.....o.", ".ooooooo."];
const BARS: [&str; 9] = [".........", "......oo.", "......oo.", "...oo.oo.", "...oo.oo.", "oo.oo.oo.", "oo.oo.oo.", "oo.oo.oo.", "........."];
const STEPS: [&str; 9] = ["oo.......", "oo.oooooo", ".........", "oo.......", "oo.oooo..", ".........", "oo.......", "oo.oooooo", "........."];
const CLOCK: [&str; 9] = ["..oooo...", ".o....o..", "o..o...o.", "o..o...o.", "o..ooo.o.", "o......o.", ".o....o..", "..oooo...", "........."];

/// 导航项右边的状态。
enum Hint {
    None,
    Ok,
    Todo,
    Pending,
    Count(usize, u32),
}

impl Dashboard {
    /// 环境是不是都装好了；还在检测时不知道。
    pub fn environment_ready(&self) -> Option<bool> {
        if self.routing.view.is_err() {return Some(false)}
        if self.routing.hosted() {return None}
        self.detection.as_ref().map(|found| found.agent(&self.config.agent).path.is_some() && found.too_old(&self.config.agent).is_none()
            && (!self.routing.local_build() || (found.cargo.path.is_some() && found.linker)) && found.git.path.is_some()
            && (!self.routing.local_evaluator() || cfg!(windows) || found.evaluator.is_some()) && found.veriport.path.is_some() && found.plugin.is_some())
    }

    /// 模型能不能用了。
    pub fn models_ready(&self) -> Option<bool> {
        let found = self.detection.as_ref()?;
        Some(if self.own_login { self.logged_in != Some(false) } else { found.gateway.reachable && !self.config.model.is_empty() })
    }

    pub fn go(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Terminal {
            self.follow(cx);
        }
        self.read_history(true, cx);
        self.read_documents(cx);
        cx.notify();
    }

    pub fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let running = self.runs.iter().filter(|(_, state, ..)| *state == State::Running).count();
        let todo = |ready: Option<bool>| match ready {
            Some(true) => Hint::Ok,
            Some(false) => Hint::Todo,
            None => Hint::None,
        };
        let activity = if self.terminal.needs_attention(cx) { Hint::Pending } else { Hint::None };
        let busy = if running > 0 { Hint::Count(running, BLUE) } else { Hint::None };
        let waiting = match self.desk.waiting() {
            0 => Hint::None,
            count => Hint::Count(count, AMBER),
        };
        let events = if self.events.is_empty() { Hint::None } else { Hint::Count(self.events.len(), GRAY) };
        let group = |text: &'static str| div().px_3().pt(px(14.)).pb_1().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(rgb(MUTED)).child(text);
        let other = match lang::current() {
            Lang::En => Lang::Zh,
            Lang::Zh => Lang::En,
        };
        div()
            .flex_none()
            .w(px(196.))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(10.))
            .pb_3()
            // macOS 的窗口按钮画在侧栏上面。
            .pt(px(if cfg!(target_os = "macos") { 46. } else { 18. }))
            .bg(rgb(SIDEBAR))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .pb_1()
                    .child(div().flex_none().p(px(3.)).rounded(px(7.)).bg(rgb(TEXT)).child(cast::pixels(&LOGO, RUST, 24.)))
                    .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).child("VeriPort"))
                    .child(muted(concat!("v", env!("CARGO_PKG_VERSION"))).pt(px(3.))),
            )
            .child(group(t!("Get ready", "准备")))
            .child(self.nav("nav-setup", &SETUP, t!("Setup", "环境"), Tab::Setup, todo(self.environment_ready()), cx))
            .child(self.nav("nav-models", &MODELS, t!("Models", "模型"), Tab::Models, todo(self.models_ready()), cx))
            .child(group(t!("Work", "工作")))
            .child(self.nav("nav-run", &RUN, t!("Tasks", "任务管理"), Tab::Launch, busy, cx))
            .child(self.nav("nav-terminal", &SCREEN, t!("Agent activity", "Agent 活动"), Tab::Terminal, activity, cx))
            .child(self.nav("nav-decide", &DECIDE, t!("Decisions", "决定"), Tab::Decide, waiting, cx))
            .child(self.nav("nav-documents", &PAPER, t!("Documents", "文档"), Tab::Documents, if self.library.unsaved() { Hint::Todo } else { Hint::None }, cx))
            .child(group(t!("Results", "结果")))
            .child(self.nav("nav-overview", &BARS, t!("Overview", "总览"), Tab::Overview, Hint::None, cx))
            .child(self.nav("nav-timeline", &STEPS, t!("Timeline", "时间线"), Tab::Timeline, events, cx))
            .child(self.nav("nav-history", &CLOCK, t!("History", "历史"), Tab::History, Hint::None, cx))
            .child(div().flex_1())
            // 语言开关：上面写的是点了之后换成的语言。
            .child(
                div()
                    .id("lang")
                    .px_3()
                    .py(px(5.))
                    .rounded(px(7.))
                    .text_color(rgb(MUTED))
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(BORDER)))
                    .child(other.name())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_lang(other, cx))),
            )
    }

    fn nav(&self, id: &'static str, icon: &'static [&'static str; 9], label: &'static str, target: Tab, hint: Hint, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = self.tab == target;
        let hint = match hint {
            Hint::None => None,
            Hint::Pending => Some(note(t!("Review", "待确认"), AMBER)),
            Hint::Ok => Some(note("✓", GREEN)),
            Hint::Todo => Some(div().flex_none().size(px(7.)).rounded_full().bg(rgb(0xe0a030))),
            Hint::Count(count, color) => Some(note(count.to_string(), color).font_weight(FontWeight::SEMIBOLD)),
        };
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(10.))
            .px_3()
            .py(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .map(|this| {
                if active {
                    this.bg(rgb(CARD)).shadow_xs().font_weight(FontWeight::SEMIBOLD)
                } else {
                    this.hover(|this| this.bg(rgb(BORDER)))
                }
            })
            .child(cast::pixels(icon, if active { TEXT } else { 0x7b8797 }, 18.))
            .child(div().flex_1().child(label))
            .children(hint)
            .on_click(cx.listener(move |this, _, _, cx| this.go(target, cx)))
    }
}
