//! VeriPort 的桌面界面：
//!
//! - “环境”页：安装 Claude Code 和 Rust，配置评估方，不需要打开终端。
//! - “模型”页：接上模型服务，给监督者和七个角色各选一个模型。
//! - “运行”页：填要做什么，配置权限和时间上限，启动一次移植。
//!   与 `veriport doctor`、`veriport launch`、`veriport runs` 用的是同一套代码。
//! - “Agent 活动”页：逐行看各个角色在做什么，处理请求或打开终端。
//! - “决定”页：只能由研究者本人做的决定，以及契约的批准。
//! - “总览”和“时间线”页：只读的结果和过程。所有数字都来自 veriport-core，
//!   与 `veriport status`、`veriport report`、`veriport log` 完全一致。

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod cast;
mod decide;
mod history;
mod input;
mod models;
mod retro;
mod run;
mod screen;
mod setup;
mod sidebar;
mod style;
mod terminal;
mod tidy;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, rgb, size, App, Bounds, Context, Div, ElementId, Entity, FontWeight, PathPromptOptions, Stateful, TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use gpui_platform::application;
use veriport_core::findings::{Class, Finding};
use veriport_core::lock::{self, CheckReport};
use veriport_core::attest::Trust;
use veriport_core::eval::Layer;
use veriport_core::events::{self, EvalBrief, Event, Group};
use veriport_core::lang::{self, Lang};
use veriport_core::launch::{self, Detection, Progress, Run, State};
use veriport_core::prefs::{self, remember_workdir, short_path};
use veriport_core::report::{self, layer_note, percent, ratio, Summary, Verdict};
use veriport_core::{owners, t, tf, Project};

use input::{InputEvent, TextInput};
use models::providers;
use style::*;

/// 时间线最多显示最近多少条事件。
const TIMELINE_LIMIT: usize = 400;
/// 一次评估在时间线上直接列出多少项未通过的检查，其余的点开才显示。
const FAILED_SHOWN: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Setup,
    Models,
    Launch,
    Terminal,
    Decide,
    Overview,
    Timeline,
    History,
}

/// 活动页的快捷切换栏上限。任务管理页显示全部任务。
const RUNS_SHOWN: usize = 4;

/// 定时刷新的间隔。只重读小文件；哈希校验在启动时和点击“重新校验”时才做。
const REFRESH: Duration = Duration::from_secs(3);
/// 终端页读新内容的间隔。
const FOLLOW: Duration = Duration::from_millis(500);

struct Dashboard {
    /// 启动界面时给的目录：运行从这里启动，运行记录也在这里。
    workdir: PathBuf,
    /// 正在查看的项目。工作目录本身不是项目时，取它下面最近有动静的那个。
    dir: PathBuf,
    config: launch::Config,
    detection: Option<Detection>,
    detecting: bool,
    /// 检测还没回来时换了语言：回来之后再检测一次，出错说明才是新语言的。
    detect_again: bool,
    runs: Vec<(Run, State, Progress, usize)>,
    /// 每次运行（按编号）做的是哪个项目。
    projects: std::collections::BTreeMap<String, PathBuf>,
    /// 工作目录里能切换着看的项目。
    choices: Vec<PathBuf>,
    /// 已经跟着换过项目的那次运行，见 [`owners::to_follow`]。
    followed: String,
    new_task: bool,
    task_filter: Option<bool>,
    resume_error: Option<(String, String)>,
    /// 模型列表正在看哪个提供方（模型编号里斜杠前的部分）。
    provider: String,
    /// 正在给哪个角色选模型；空是主会话。
    picking: Option<&'static str>,
    request_input: Entity<TextInput>,
    url_input: Entity<TextInput>,
    key_input: Entity<TextInput>,
    model_input: Entity<TextInput>,
    /// “Agent 活动”页底部：写给正在运行的监督者的话。
    say_input: Entity<TextInput>,
    /// 存下的模型来源，见“环境”页。
    connection: launch::Connection,
    /// 用 Claude 账号登录，而不是 Base URL。
    own_login: bool,
    logged_in: Option<bool>,
    /// 连上之后又点了“更改”，要展开连接的表单。
    editing: bool,
    testing: bool,
    tested: Option<setup::Tested>,
    /// 从哪个源下载 Claude Code；空表示自动选。
    source: Option<&'static str>,
    /// 正在进行或刚结束的安装。
    job: Option<Arc<veriport_core::setup::Job>>,
    terminal: terminal::Terminal,
    desk: decide::Desk,
    past: history::Past,
    removal: tidy::Removal,
    reviews: retro::Reviews,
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
        let saved = launch::load_connection();
        // 没有项目可看时从“运行”页开始；还没有配置过模型来源，就从“环境”页开始。
        let first_time = saved.is_none() && launch::list(&workdir).is_empty();
        let tab = tab.unwrap_or(match dir {
            Some(_) => Tab::Overview,
            None if first_time => Tab::Setup,
            None => Tab::Launch,
        });
        // 界面里的任务在“Agent 活动”页进行：Claude Code 带着它的终端，pi 没有终端，活动从逐条记录里读。
        let config = launch::Config { terminal: true, ..launch::load_config(&workdir) };
        let own_login = !config.via_gateway();
        let connection = saved.unwrap_or_default();
        // 第一次用时地址留空：默认的本地网关多半不存在，连得上时检测完会填进来。
        let url = if first_time { String::new() } else { config.gateway.clone() };
        let request_input = cx.new(|cx| {
            TextInput::new(&config.request, false, || t!("One sentence, e.g. rewrite fastx_trimmer in Rust", "一句话，例如：用 Rust 重写 fastx_trimmer"), cx)
        });
        let url_input = cx.new(|cx| TextInput::new(&url, false, || "https://api.example.com/anthropic", cx));
        let key_input = cx.new(|cx| TextInput::new(&connection.api_key, true, || t!("Paste the key here", "把密钥粘贴到这里"), cx));
        let model_input = cx.new(|cx| TextInput::new(&config.model, false, || t!("Filter the list, or type a model name", "在这里筛选，或者直接写模型名"), cx));
        cx.subscribe(&request_input, |this, input, event, cx| {
            if let InputEvent::Edited = event {
                this.config.request = input.read(cx).text().to_string();
                cx.notify();
            }
        })
        .detach();
        for input in [&url_input, &key_input] {
            cx.subscribe(input, |this, _, event, cx| match event {
                InputEvent::Submitted => this.connect(cx),
                InputEvent::Edited => cx.notify(),
            })
            .detach();
        }
        cx.subscribe(&model_input, |this, input, event, cx| {
            let model = input.read(cx).text().trim().to_string();
            if matches!(event, InputEvent::Edited) || !model.is_empty() {
                this.pick_model(model, cx);
            }
        })
        .detach();
        let say_input = cx.new(|cx| TextInput::new("", false, || t!("Say something to the supervisor of this run…", "对这次运行的监督者说一句话…"), cx));
        cx.subscribe(&say_input, |this, _, event, cx| match event {
            InputEvent::Submitted => this.say(cx),
            InputEvent::Edited => cx.notify(),
        })
        .detach();
        let mut this = Self {
            dir: dir.unwrap_or_else(|| workdir.clone()),
            provider: config.model.split_once('/').map(|(provider, _)| provider.to_string()).unwrap_or_default(),
            config,
            detection: None,
            detecting: false,
            detect_again: false,
            runs: Vec::new(),
            projects: Default::default(),
            choices: Vec::new(),
            followed: String::new(),
            new_task: false,
            task_filter: None,
            resume_error: None,
            picking: None,
            request_input,
            url_input,
            key_input,
            model_input,
            say_input,
            connection,
            own_login,
            logged_in: None,
            editing: false,
            testing: false,
            tested: None,
            source: None,
            job: None,
            terminal: terminal::Terminal::new(),
            desk: decide::Desk::new(cx),
            past: Default::default(),
            removal: Default::default(),
            reviews: Default::default(),
            notice: String::new(),
            workdir,
            check: None,
            view: Err(t!("Loading", "正在读取").to_string()),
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
        if this.tab == Tab::Terminal {
            this.follow(cx);
        }
        this.read_history(true, cx);

        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(REFRESH).await;
            let alive = this.update(cx, |this, cx| {
                this.refresh(false);
                this.read_history(false, cx);
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        // 终端页要跟得紧一些；只读新增的部分，没有新内容时不重画。
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(FOLLOW).await;
            let alive = this.update(cx, |this, cx| {
                let changed = if this.tab == Tab::Terminal { this.follow(cx) } else { this.follow_requests(cx) };
                if changed {
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        this
    }

    /// 换工作目录：运行记录和项目都从新目录里读，模型来源不变。
    fn set_workdir(&mut self, workdir: PathBuf, cx: &mut Context<Self>) {
        remember_workdir(&workdir);
        let last = launch::load_config(&workdir);
        self.config.request = last.request;
        self.request_input.update(cx, |input, cx| input.set_text(&self.config.request, cx));
        self.dir = launch::projects(&workdir).into_iter().next().unwrap_or_else(|| workdir.clone());
        self.workdir = workdir;
        self.followed.clear();
        self.task_filter = None;
        self.resume_error = None;
        self.config.after.clear();
        self.removal = Default::default();
        (self.check, self.terminal) = (None, terminal::Terminal::new());
        self.desk.clear();
        self.notice.clear();
        self.refresh(true);
        self.read_history(true, cx);
        cx.notify();
    }

    fn choose_workdir(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| this.set_workdir(path, cx));
                }
            }
        })
        .detach();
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
                if !providers(&detection).contains(&this.provider) {
                    this.provider = providers(&detection).into_iter().next().unwrap_or_default();
                }
                let gateway = &detection.gateway;
                if gateway.reachable && !this.own_login {
                    if this.url_input.read(cx).text().is_empty() {
                        // 本机正好有默认的网关：直接用它。
                        this.connection.base_url = gateway.url.clone();
                        this.url_input.update(cx, |input, cx| input.set_text(&gateway.url, cx));
                    }
                    if this.connection.base_url == gateway.url && this.connection.auth != gateway.auth {
                        this.connection.auth = gateway.auth;
                        this.save_connection();
                    }
                }
                let first = this.detection.is_none();
                if first && detection.agent(&this.config.agent).path.is_none() && this.tab == Tab::Launch {
                    this.tab = Tab::Setup;
                }
                this.detection = Some(detection);
                this.detecting = false;
                if this.own_login {
                    this.check_login(cx);
                }
                if std::mem::take(&mut this.detect_again) {
                    this.detect(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 换一个项目看。没做完的选择、展开的事件都是上一个项目的，不带过去。
    fn set_project(&mut self, dir: PathBuf) {
        (self.dir, self.check) = (dir, None);
        self.desk.clear();
        self.expanded.clear();
    }

    fn show_project(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.set_project(dir);
        self.refresh(false);
        self.read_history(true, cx);
        cx.notify();
    }

    fn refresh(&mut self, full: bool) {
        self.runs = launch::tasks(&self.workdir)
            .into_iter()
            .map(|(run, attempts)| {
                let state = run.state();
                // 结束的交互任务只需错误信息，打开活动页后才读完整会话。
                let progress = if state == State::Running { run.progress() } else { launch::progress(&run.log, &run.errors) };
                (run, state, progress, attempts)
            })
            .collect();
        self.runs.sort_by_key(|(_, state, ..)| *state != State::Running);
        self.read_reviews();
        self.projects = owners::projects_of_runs(&self.workdir);
        self.choices = owners::choices(&self.workdir);
        // 新任务建出了项目就换过去看它。正在做决定或看历史时不换，免得点到另一个项目上；离开那一页再换。
        let settled = matches!(self.tab, Tab::Decide | Tab::History) && !self.refreshed_at.is_empty();
        let running = self.runs.iter().filter(|(_, state, ..)| *state == State::Running).map(|(run, ..)| run);
        if let Some((run, dir)) = owners::to_follow(running, &self.projects, &self.followed).filter(|_| !settled) {
            self.followed = run;
            if dir != self.dir {
                self.set_project(dir);
            }
        } else if Project::discover(&self.dir).is_err() {
            // 没有在进行的运行时，看最近有动静的那个。
            if let Some(dir) = launch::projects(&self.workdir).into_iter().next() {
                self.set_project(dir);
            }
        }
        self.view = self.load(full).map_err(|error| format!("{error:#}"));
        self.events = Project::discover(&self.dir).map(|project| events::load(&project)).unwrap_or_default();
        self.read_decisions();
        self.refreshed_at = chrono::Local::now().format("%H:%M:%S").to_string();
    }

    /// 换界面语言，记住这个选择，并把已经按旧语言生成的文字重新生成一遍。
    fn set_lang(&mut self, to: Lang, cx: &mut Context<Self>) {
        let other = other_provider();
        lang::set_default(to);
        prefs::remember_lang(to);
        // 没有提供方前缀的模型归在“其他”名下，这个名字跟着语言走。
        if self.provider == other {
            self.provider = other_provider().to_string();
        }
        // 上一次启动或停止的结果是按旧语言写的，没法重新生成。
        self.notice.clear();
        self.past.relabel();
        // 检测结果里的出错说明是核心库按当时的语言给的。
        if self.detecting {
            self.detect_again = true;
        } else {
            self.detect(cx);
        }
        // 运行的进度、总览的结论和各项说明：重新读一遍，核心库按新语言给出。
        self.refresh(false);
        self.terminal = terminal::Terminal::new();
        self.tested = None;
        self.follow(cx);
        cx.notify();
    }
}

/// 工作目录：命令行给的；没有给时是当前目录。当前目录是根目录或家目录（从 Finder、开始菜单启动就是这样）时，
/// 用上次在界面里选的，都没有就用家目录下的 VeriPort。
fn startup_workdir(given: Option<&String>) -> PathBuf {
    if let Some(dir) = given {
        return PathBuf::from(dir);
    }
    match std::env::current_dir() {
        Ok(dir) if dir.parent().is_some() && dir != prefs::home()
            && !(cfg!(windows) && std::env::current_exe().is_ok_and(|exe| exe.parent() == Some(dir.as_path()))) => PathBuf::from("."),
        _ => prefs::last_workdir(),
    }
}

/// 命令行上的 `--lang=en|zh` 或 `--lang en|zh`。
fn lang_flag(args: &[String]) -> Option<Lang> {
    args.iter().enumerate().find_map(|(index, arg)| match arg.strip_prefix("--lang=") {
        Some(value) => Lang::parse(value),
        None if arg == "--lang" => args.get(index + 1).and_then(|value| Lang::parse(value)),
        None => None,
    })
}

/// 命令行上的目录：第一个不是选项、也不是 `--lang` 的值的参数。
fn dir_arg(args: &[String]) -> Option<&String> {
    args.iter().enumerate().find(|(index, arg)| !arg.starts_with("--") && !(*index > 0 && args[index - 1] == "--lang")).map(|(_, arg)| arg)
}

/// 启动时的界面语言：命令行的 `--lang`，其次环境变量（写错了就当没有），其次上次在界面里选的，都没有就是英文。
fn startup_lang(args: &[String]) -> Lang {
    lang_flag(args)
        .or_else(|| lang::from_env().and_then(Result::ok))
        .or_else(prefs::lang)
        .unwrap_or(Lang::En)
}

/// 没有提供方前缀的模型归在这个名下。
fn other_provider() -> &'static str {
    t!("other", "其他")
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

fn run_color(state: State) -> u32 {
    match state {
        State::Running => BLUE,
        State::Finished => GREEN,
        State::Failed(143) | State::Failed(137) => GRAY,
        State::Failed(_) | State::Lost => RED,
    }
}

/// 历次评估的走势：每一列是一次评估，五个格子是五层。
fn trend(evals: &[&Event]) -> Div {
    let mut panel = card().child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(heading(tf!("Evaluations ({})", "历次评估（{} 次）", evals.len())))
            .child(muted(t!(
                "Each column is one evaluation, oldest on the left. Green: every check in the layer passed; red: a check failed; gray: the layer did not run.",
                "每一列是一次评估，从左到右按时间。绿：该层全部通过；红：有检查未通过；灰：该层没有运行。"
            )).flex_1().min_w_0()),
    );
    if evals.is_empty() {
        return panel.child(muted(t!("No evaluations yet. They appear here after veriport eval or veriport submit.", "还没有评估。运行 veriport eval 或 veriport submit 之后会出现在这里。")));
    }
    let cell = || div().flex_none().w(px(18.)).h(px(18.)).rounded_sm();
    let mut labels = div().flex_none().flex().flex_col().gap_1();
    for layer in Layer::ALL {
        labels = labels.child(div().h(px(18.)).text_xs().text_color(rgb(MUTED)).child(layer.label()));
    }
    labels = labels.child(div().h(px(18.)).text_xs().text_color(rgb(MUTED)).child(t!("env", "环境")));

    let mut columns = div().flex().gap_1();
    let shown = &evals[evals.len().saturating_sub(40)..];
    for event in shown {
        let Some(brief) = &event.eval else { continue };
        let mut column = div().flex_none().flex().flex_col().items_center().gap_1();
        for (passed, total) in &brief.layers {
            column = column.child(cell().bg(rgb(layer_color(*passed, *total))));
        }
        let (mark, color) = if brief.independent { (t!("I", "独"), GREEN) } else { (t!("L", "本"), MUTED) };
        columns = columns.child(column.child(div().h(px(18.)).text_xs().text_color(rgb(color)).child(mark)));
    }
    panel = panel.child(div().flex().gap_3().child(labels).child(columns));
    panel.child(muted(t!(
        "\"I\" is a result signed by the independent evaluation environment, \"L\" is a local evaluation on the development machine. Only the former counts toward the report.",
        "“独”是独立评估环境签名的结果，“本”是开发机上的本地评估。只有前者计入报告。"
    )))
}

fn eval_body(brief: &EvalBrief, previous: Option<&EvalBrief>) -> Div {
    let mut chips = div().flex().flex_wrap().items_center().gap_2();
    chips = chips.child(if brief.independent {
        badge(t!("Independent evaluation, signature valid", "独立评估，签名有效"), GREEN)
    } else {
        badge(t!("Local evaluation", "本地评估"), GRAY)
    });
    for (layer, (passed, total)) in Layer::ALL.into_iter().zip(&brief.layers) {
        let text = if *total == 0 { tf!("{}: no checks", "{} 无检查", layer.label()) } else { format!("{} {passed} / {total}", layer.label()) };
        chips = chips.child(badge(text, layer_color(*passed, *total)));
    }
    let mut body = div().flex().flex_col().gap_1().child(chips);
    if let Some(previous) = previous {
        let code = if previous.candidate == brief.candidate { t!("Same code as the previous evaluation", "代码与上一次评估相同") } else { t!("Code changed", "代码有改动") };
        let changes = brief.changes_since(previous);
        let text = if changes.is_empty() {
            tf!("{code}; layer results unchanged", "{code}；各层结果与上一次相同")
        } else {
            tf!("{code}; since the previous one: {}", "{code}；相比上一次：{}", changes.join(t!(", ", "，")))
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
        "merged" => BLUE,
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

/// 五个关键数字，并排放在一块里；颜色说明有没有达到契约的要求。
fn tiles(s: &Summary) -> Div {
    let a = &s.acceptance;
    let m = &s.metrics;
    let speed = match (m.time_ratio, m.memory_ratio) {
        (Some(time), Some(memory)) => Some(time <= a.time_ratio && memory <= a.memory_ratio),
        _ => None,
    };
    let numbers = [
        (t!("Holdout concordance", "留出数据一致率"), s.concordance_text(), tf!("required ≥ {}", "要求 ≥ {}", percent(a.holdout_concordance)), m.holdout_concordance.map(|v| v >= a.holdout_concordance)),
        (t!("Open bugs", "未解决的 bug"), s.open_bugs.to_string(), tf!("limit {}, fixed {}", "上限 {}，已修复 {}", a.max_open_bugs, s.fixed_bugs), Some(s.open_bugs <= a.max_open_bugs)),
        (t!("Untriaged differences", "未分类的差异"), s.untriaged.to_string(), tf!("limit {}", "上限 {}", a.max_untriaged), Some(s.untriaged <= a.max_untriaged)),
        (t!("Option coverage", "参数覆盖"), s.coverage_text(), t!("of the reference software's", "占参考软件全部参数").to_string(), None),
        (t!("Time / memory", "用时 / 内存"), format!("{} / {}", s.time_text(), s.memory_text()), tf!("limit {} / {}", "上限 {} / {}", ratio(a.time_ratio), ratio(a.memory_ratio)), speed),
    ];
    panel().flex_row().children(numbers.into_iter().enumerate().map(|(index, (name, value, requirement, ok))| {
        let color = match ok {
            Some(true) => GREEN,
            Some(false) => RED,
            None => TEXT,
        };
        div()
            .flex_1()
            .min_w_0()
            .p_4()
            .when(index > 0, |this| this.border_l_1().border_color(rgb(BORDER)))
            .child(muted(name))
            .child(div().text_size(px(20.)).font_weight(FontWeight::BOLD).text_color(rgb(color)).child(value))
            .child(muted(requirement))
    }))
}

/// 五层验证：每层通过的检查数，以及这次评估是在什么环境里做的。
fn layers(s: &Summary) -> Div {
    let Some(evaluation) = &s.evaluation else {
        return card()
            .child(heading(t!("Five-layer validation", "五层验证")))
            .child(muted(t!(
                "No evaluation results yet. Run veriport eval during development, veriport submit for an independent evaluation.",
                "还没有评估结果。开发中运行 veriport eval，独立评估运行 veriport submit。"
            )));
    };
    let outcome = &evaluation.outcome;
    let (kind_color, kind_label) = match (evaluation.stale, evaluation.trust) {
        (true, _) => (AMBER, t!("Stale: the code changed after the evaluation", "已过期：代码在评估之后有改动")),
        (false, Trust::Independent) => (GREEN, t!("Independent evaluation, signature valid", "独立评估，签名有效")),
        (false, Trust::Local) => (GRAY, t!("Local evaluation, not independent", "本地评估，不算独立")),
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
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().font_weight(FontWeight::MEDIUM).child(layer.label()))
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(if total == 0 { t!("no checks", "无检查").to_string() } else { format!("{passed} / {total}") }),
                )
                .child(muted(layer_note(layer))),
        );
    }
    let mut panel = card()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(cast::avatar("evaluator", 24.0))
                .child(heading(t!("Five-layer validation", "五层验证")))
                .child(badge(kind_label, kind_color))
                .child(muted(format!("{} · {}", evaluation.kind(), evaluation.evaluated_at))),
        )
        .child(row);
    let accepted = evaluation.judged.accepted.len();
    if accepted > 0 {
        panel = panel.child(muted(accepted_text(accepted)));
    }
    for result in evaluation.judged.failed.iter().take(8) {
        let mut line = div()
            .flex()
            .items_center()
            .gap_2()
            .child(badge(result.layer.label(), RED))
            .child(div().flex_none().text_color(rgb(MUTED)).child(result.case.clone()))
            .child(div().child(result.name.clone()));
        if !result.stage.is_empty() {
            line = line.child(badge(tf!("first diverging stage: {}", "首个分歧阶段：{}", result.stage), AMBER));
        }
        if result.total > 0 {
            line = line.child(muted(tf!("matched {} / {}", "一致 {} / {}", result.matched, result.total)));
        }
        panel = panel.child(line);
    }
    panel
}

fn accepted_text(count: usize) -> String {
    tf!("{count} checks did not pass but were accepted by the researcher; see the report", "{count} 项检查没有通过，但研究者已接受，见报告")
}

fn milestones(s: &Summary) -> Div {
    let mut list = card().flex_1().child(heading(tf!(
        "Milestones {} / {}",
        "里程碑 {} / {}",
        s.milestones_passed,
        s.milestones.len()
    )));
    if s.milestones.is_empty() {
        return list.child(muted(t!("None defined yet. They appear here once the contract is drafted.", "尚未定义。契约起草完成后会出现在这里。")));
    }
    for row in &s.milestones {
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(badge(row.label(), status_color(row.shown())))
                .child(div().flex_none().text_color(rgb(MUTED)).child(row.milestone.id.clone()))
                .child(div().flex_1().min_w_0().child(row.milestone.title.clone())),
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
        .child(div().flex_1().min_w_0().child(finding.title.clone()))
        .child(muted(finding.impact()));
    if !finding.problems.is_empty() {
        row = row.child(badge(t!("record not compliant", "记录不合规"), RED));
    }
    row
}

fn findings(s: &Summary) -> Div {
    let mut list = card().flex_1().child(heading(t!("Findings", "发现记录")));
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
                    tf!("{} ({} open)", "{} 条，未解决 {}", items.len(), open),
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
    let mut list = card().child(heading(t!("Reasons the contract is not met", "未达标的原因")));
    for blocker in &s.blockers {
        list = list.child(div().child(format!("· {blocker}")));
    }
    Some(list)
}

fn integrity(s: &Summary) -> Div {
    let approval = match &s.check.approved {
        Some((by, at)) => tf!("Contract approved by {by} at {at}", "契约由 {by} 于 {at} 批准"),
        None => t!("Contract not approved yet", "契约尚未批准").to_string(),
    };
    muted(tf!(
        "{approval} · {} acceptance files sealed · {} modified · {} deleted · {} not sealed · iteration {}",
        "{approval} · 已封存 {} 个验收文件 · 被修改 {} · 被删除 {} · 未封存 {} · 第 {} 轮迭代",
        s.check.sealed,
        s.check.modified.len(),
        s.check.missing.len(),
        s.check.unsealed.len(),
        s.iteration
    ))
}

impl Dashboard {
    fn filters(&self, cx: &mut Context<Self>) -> Div {
        let count = |group: Group| self.events.iter().filter(|event| event.group() == group).count();
        let groups = [
            ("filter-all", tf!("All {}", "全部 {}", self.events.len()), None),
            ("filter-eval", tf!("Evaluations {}", "评估 {}", count(Group::Eval)), Some(Group::Eval)),
            ("filter-denied", tf!("Blocked {}", "被拦下 {}", count(Group::Denied)), Some(Group::Denied)),
            ("filter-agent", tf!("Delegation {}", "角色调度 {}", count(Group::Agent)), Some(Group::Agent)),
            ("filter-progress", tf!("Other {}", "其他 {}", count(Group::Progress)), Some(Group::Progress)),
        ];
        let row = div().flex().items_center().gap_2().child(segmented(groups.map(|(id, label, target)| {
            segment(id, label, self.filter == target).on_click(cx.listener(move |this, _, _, cx| {
                this.filter = target;
                cx.notify();
            }))
        })));
        let order = if self.newest_first { t!("Newest first", "最新在上") } else { t!("Oldest first", "最早在上") };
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
                .child(div().flex_1().min_w_0().font_weight(FontWeight::MEDIUM).child(event.title.clone())),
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
                    line = line.child(badge(tf!("first diverging stage: {}", "首个分歧阶段：{}", failed.stage), AMBER));
                }
                if failed.total > 0 {
                    line = line.child(muted(tf!("matched {} / {}", "一致 {} / {}", failed.matched, failed.total)));
                }
                content = content.child(line);
            }
            if brief.failed.len() > FAILED_SHOWN {
                let label = if open { t!("Show less", "收起").to_string() } else { tf!("{} more failed", "还有 {} 项未通过", brief.failed.len() - FAILED_SHOWN) };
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
                t!(
                    "No events yet. Every veriport command and every hook block is recorded here automatically.",
                    "还没有事件。veriport 的每条命令和 hook 的每次拦截都会自动记到这里。"
                )
            } else {
                t!("No events of this kind yet.", "这一类还没有事件。")
            }));
        }
        if hidden > 0 {
            list = list.child(div().pb_3().child(muted(tf!("{hidden} earlier events are not shown; see all of them with veriport log.", "更早的 {hidden} 条没有显示，用 veriport log 查看全部。"))));
        }
        let mut section = (String::new(), u64::MAX);
        for index in indices {
            let event = &self.events[index];
            if section != (event.date().to_string(), event.iteration) {
                section = (event.date().to_string(), event.iteration);
                let round = if event.iteration == 0 { t!("Preparation", "准备阶段").to_string() } else { tf!("Iteration {}", "第 {} 轮", event.iteration) };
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
        let mut strip = div().grid().grid_cols(5).gap_2();
        for (index, persona) in cast::CAST.iter().enumerate() {
            let count = self.events.iter().filter(|event| cast::involves(event, persona.key)).count();
            // “某个角色”只在运行记录里用，时间线上的事件都有确定的角色。
            if matches!(persona.key, "agent" | launch::NARRATOR) {
                continue;
            }
            let selected = self.actor == Some(persona.key);
            let key = persona.key;
            strip = strip.child(
                div()
                    .id(("cast", index))
                    .min_w_0()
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
                            .child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(persona.name()))
                            .child(muted(tf!("{} · {count}", "{} · {count} 条", persona.nick())).truncate()),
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
                    .child(heading(t!("Roles", "角色")))
                    .child(muted(t!(
                        "Click a role to see only its events. The researcher's events are the decisions recorded by veriport decide; the evaluator appears on every independent evaluation.",
                        "点一个角色只看它的事件。研究者的事件是 veriport decide 记下的决定；评估方出现在每次独立评估上。"
                    )).flex_1().min_w_0()),
            )
            .child(strip)
    }
}

impl Render for Dashboard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 终端和“决定”页自己滚动，占满窗口剩下的高度；其他页整页滚动。每页各记各的滚动位置。
        let terminal = matches!(self.tab, Tab::Terminal | Tab::Decide);
        let content = div().w_full().max_w(px(1040.)).px(px(30.)).pt(px(34.)).pb(px(30.)).flex().flex_col().map(|this| if terminal { this.h_full() } else { this.flex_none() });
        let content = content.children(self.project_bar(cx)).child(match self.tab {
            Tab::Setup => self.setup_page(cx),
            Tab::Models => self.models_page(cx),
            Tab::Launch => self.run_page(cx),
            Tab::Terminal => self.terminal_page(cx),
            Tab::Decide => self.decide_page(cx),
            Tab::Overview | Tab::Timeline => self.results_page(cx),
            // 还没有项目时和“总览”一样，说怎么开始。
            Tab::History if self.view.is_err() => self.results_page(cx),
            Tab::History => self.history_page(cx),
        });
        let page = div()
            .id(("page", self.tab as usize))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .map(|this| if terminal { this.overflow_hidden() } else { this.overflow_y_scroll() })
            .child(content);
        div().size_full().flex().bg(rgb(BG)).text_color(rgb(TEXT)).text_size(px(13.)).line_height(gpui::relative(1.5)).child(self.sidebar(cx)).child(page)
    }
}

impl Dashboard {
    /// 正在看哪个项目，和切换到别的项目的按钮。这几页的内容和要做的决定都是它的。
    fn project_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !matches!(self.tab, Tab::Decide | Tab::Overview | Tab::Timeline | Tab::History) || self.choices.is_empty() {
            return None;
        }
        let busy = |dir: &PathBuf| self.runs.iter().any(|(run, state, ..)| *state == State::Running && self.projects.get(&run.id) == Some(dir));
        let several = self.choices.len() > 1;
        let names = self.choices.iter().enumerate().map(|(index, dir)| {
            let dot = busy(dir).then(|| div().flex_none().size(px(7.)).rounded_full().bg(rgb(BLUE)));
            let name = owners::name(dir);
            if !several {
                return div().id("project").flex().items_center().gap_2().font_weight(FontWeight::SEMIBOLD).children(dot).child(name);
            }
            let (shown, dir) = (*dir == self.dir, dir.clone());
            // 按钮先放名字，圆点要在它左边，所以倒着排。
            pill(("project", index), name, shown).flex().flex_row_reverse().items_center().gap_2().children(dot).when(!shown, |this| {
                this.on_click(cx.listener(move |this, _, _, cx| this.show_project(dir.clone(), cx)))
            })
        });
        let bar = div().flex_none().flex().flex_wrap().items_center().gap_2().mb_4().child(muted(t!("Project", "项目")).mr_1()).children(names.collect::<Vec<_>>());
        Some(bar.children(self.choices.iter().any(busy).then(|| muted(t!("Blue dot: a run is working on it", "蓝点：有运行正在做它")))))
    }

    /// “总览”和“时间线”：正在查看的项目的结果。
    fn results_page(&self, cx: &mut Context<Self>) -> Div {
        let page = div().flex().flex_col().gap_4();
        let s = match &self.view {
            Ok(summary) => summary,
            Err(message) => {
                let name = match self.tab {
                    Tab::Timeline => t!("Timeline", "时间线"),
                    Tab::History => t!("History", "历史"),
                    _ => t!("Overview", "总览"),
                };
                let crew = div().flex().gap_2().children(std::iter::once("main").chain(launch::ROLES).map(|role| cast::avatar(role, 36.)));
                return page.child(title(name, "")).child(
                    card()
                        .items_center()
                        .gap_4()
                        .py(px(56.))
                        .child(crew)
                        .child(heading(t!("Nobody has started working yet", "大家还没有开工")))
                        .child(div().text_color(rgb(MUTED)).child(t!("Start a port, and its results and history appear here.", "启动一次移植之后，结果和过程会显示在这里。")))
                        .child(primary("results-run", t!("Start a port", "启动移植"), true).on_click(cx.listener(|this, _, _, cx| this.go(Tab::Launch, cx))))
                        .child(muted(tf!("{}: {}", "{}：{}", short_path(&self.dir), message))),
                );
            }
        };
        let recheck = pill("recheck", t!("Recheck", "重新校验"), false).on_click(cx.listener(|this, _, _, cx| {
            this.refresh(true);
            cx.notify();
        }));
        let verdict = verdict_color(s.verdict);
        let page = page.child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_4()
                .child(title(format!("{} → Rust", s.reference), s.request.clone()).flex_1())
                .child(div().flex_none().flex().items_center().gap_3().child(muted(tf!("Updated {}", "{} 更新", self.refreshed_at))).child(recheck)),
        );
        if self.tab == Tab::Timeline {
            return page.child(self.timeline(cx));
        }
        // 结论是这一页最重要的一句话。
        let page = page.child(
            div()
                .px_4()
                .py_3()
                .rounded(px(10.))
                .bg(rgb(cast::tint(verdict, 0.12)))
                .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).text_color(rgb(verdict)).child(s.verdict.label()))
                .children(s.worth.as_ref().map(|worth| muted(tf!("Value of rewriting: {} ({}); {}", "值不值得重写：{}。{}；{}", worth.value().label(), worth.because(), s.gate.label())))),
        );
        page.child(tiles(s))
            .children(blockers(s))
            .child(layers(s))
            .child(
                div().flex().gap_4()
                .child(card().flex_1().min_w_0()
                    .child(heading(t!("Cross-check", "交叉检验")))
                    .child(muted(tf!("Inputs outside the acceptance list: {}", "清单之外的输入：{}", s.crosscheck_text()))))
                .child(card().flex_1().min_w_0()
                    .child(heading(t!("Thickness of the acceptance list", "验收清单的厚度")))
                    .child(muted(tf!(
                        "How thick a list was passed: {}; {} of the probes come from the probe library",
                        "通过的是一份多厚的清单：{}；其中 {} 个探测来自探测库",
                        s.thickness.brief(),
                        s.thickness.shared_probes
                    )))
                    .child(muted(tf!(
                        "Differences found only outside the five-layer validation: {}{}",
                        "五层验证之外才发现的差异：{}{}",
                        s.thickness.escaped_text(),
                        match s.thickness.shortfalls(&s.acceptance.thickness).len() {
                            0 => String::new(),
                            short => tf!("; {short} below the contract floor", "；低于契约下限 {short} 项"),
                        }
                    )))
                    .child(muted(tf!(
                        "Awaiting your decision: {} findings, {} pending decisions",
                        "等你决定：发现 {} 条，待裁决事项 {} 条",
                        s.awaiting_ruling().len(),
                        s.pending_decisions
                    )))),
            )
            .child(
                card()
                    .child(div().flex().items_center().gap_2().child(cast::avatar("researcher", 24.0)).child(heading(t!("Once the port agrees: for the researcher to decide", "一致之后：由研究者决定"))).child(div().flex_1())
                        .child(pill("to-decide", t!("Decide", "去决定"), false).on_click(cx.listener(|this, _, _, cx| this.go(Tab::Decide, cx)))))
                    .child(muted(tf!(
                        "Issues in the reference software itself (suspected bugs and assumptions reproduced as they are): {}",
                        "参考软件自身的问题（照原样复现的疑似 bug 和假设）：{}",
                        s.reference_issues_text()
                    )))
                    .child(muted(tf!(
                        "Advice after reproduction: {} pending decision, {} of them would change results",
                        "复现之后的建议：{} 条待决定，其中会改变结果的 {} 条",
                        s.advice.iter().filter(|advice| advice.open()).count(),
                        s.advice
                            .iter()
                            .filter(|advice| advice.open() && advice.effect != veriport_core::advice::Effect::Preserves)
                            .count()
                    )))
                    .child(muted(match &s.bench {
                        Some(evidence) => tf!(
                            "Performance evidence: {} benchmarks{}",
                            "性能证据：{} 条基准{}",
                            evidence.benches.len(),
                            if evidence.stale() { t!(", some from older code", "，部分是旧代码的结果") } else { "" }
                        ),
                        None => t!("Performance evidence: no benchmark records yet", "性能证据：还没有基准记录").to_string(),
                    })),
            )
            .child(div().flex().items_start().gap_4().child(milestones(s).min_w_0()).child(findings(s).min_w_0()))
            .child(integrity(s))
    }
}

fn main() {
    // 用法：veriport-ui [工作目录或项目目录] [--lang=en|zh] [--setup] [--models] [--launch] [--terminal] [--decide] [--history] [--timeline] [--only=eval|denied|agent] [--height=像素]
    // 界面语言：--lang（也可以写成 --lang en），其次环境变量 VERIPORT_LANG，其次上次在界面里选的，默认英文。
    // 核心库给出的文字（结论、角色名、未达标的原因）跟着同一个设置走。
    let args: Vec<String> = std::env::args().skip(1).collect();
    lang::set_default(startup_lang(&args));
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
    } else if args.iter().any(|arg| arg == "--setup") {
        Some(Tab::Setup)
    } else if args.iter().any(|arg| arg == "--models") {
        Some(Tab::Models)
    } else if args.iter().any(|arg| arg == "--decide") {
        Some(Tab::Decide)
    } else if args.iter().any(|arg| arg == "--history") {
        Some(Tab::History)
    } else if args.iter().any(|arg| arg == "--terminal") {
        Some(Tab::Terminal)
    } else {
        None
    };
    let dir = startup_workdir(dir_arg(&args));
    application().run(move |cx: &mut App| {
        input::bind_keys(cx);
        let height = args.iter().find_map(|arg| arg.strip_prefix("--height=")?.parse::<f32>().ok()).unwrap_or(820.);
        let bounds = Bounds::centered(None, size(px(1180.), px(height)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(if cfg!(windows) { t!("VeriPort · Windows (experimental)", "VeriPort · Windows（实验性）") } else { "VeriPort" }.into()),
                    // macOS：侧栏一直铺到窗口顶上，窗口按钮画在它上面。
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: cfg!(target_os = "macos").then(|| gpui::point(px(16.), px(16.))),
                }),
                window_min_size: Some(size(px(960.), px(600.))),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_flag_and_directory_argument() {
        let args = |line: &str| line.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(lang_flag(&args("proj --lang=zh")), Some(Lang::Zh));
        assert_eq!(lang_flag(&args("--lang en proj")), Some(Lang::En));
        assert_eq!(lang_flag(&args("--lang=fr proj")), None);
        assert_eq!(lang_flag(&args("proj --timeline")), None);
        assert_eq!(dir_arg(&args("--lang zh proj --launch")).map(String::as_str), Some("proj"));
        assert_eq!(dir_arg(&args("--lang zh")), None);
        assert_eq!(dir_arg(&args("zh --lang=en")).map(String::as_str), Some("zh"));
    }
}
