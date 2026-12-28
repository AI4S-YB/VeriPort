//! 网页背后的状态和动作。做的事和桌面界面一样，用的也是 veriport-core 里的同一套代码。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use veriport_core::decide::{self, Draft, Item};
use veriport_core::documents::{self, Doc};
use veriport_core::events::{self, Event};
use veriport_core::lang::{self, Lang};
use veriport_core::launch::{self, Config, Connection, Detection, Progress, Run, State};
use veriport_core::lock::{self, CheckReport};
use veriport_core::report::{self, Summary};
use veriport_core::setup::{self, Job};
use veriport_core::transcript::{Follower, Kind, Line};
use veriport_core::tty::{Link, Message};
use veriport_core::inquiry::{self, Inquiry};
use veriport_core::{history, owners, prefs, retro, t, tf, tidy, Project};

/// “运行”页最多列出几次运行。
const RUNS_SHOWN: usize = 6;
/// 两次请求隔得比这短，就不重读文件：开着几个标签页时也只读一遍。
const FRESH: Duration = Duration::from_millis(900);
/// 同时跟着读的运行记录数。
const LOGS: usize = 4;
/// 一次最多给网页多少行记录；第一次打开很长的记录时只给最后这么多行。
const LINES: usize = 4000;

pub struct App {
    pub workdir: PathBuf,
    pub dir: PathBuf,
    /// 还没有连过模型、也没有运行过：从“环境”页开始。
    pub first_time: bool,
    pub config: Config,
    pub detection: Option<Detection>,
    pub detecting: bool,
    detect_again: bool,
    pub connection: Connection,
    pub own_login: bool,
    pub logged_in: Option<bool>,
    pub testing: bool,
    pub tested: Option<Result<String, String>>,
    pub job: Option<Arc<Job>>,
    pub runs: Vec<(Run, State, Progress)>,
    /// 每次运行（按编号）做的是哪个项目。
    pub projects: BTreeMap<String, PathBuf>,
    /// 工作目录里能切换着看的项目。
    pub choices: Vec<PathBuf>,
    /// 已经跟着换过项目的那次运行，见 [`owners::to_follow`]。
    followed: String,
    /// 每次运行（按编号）是第几轮，见 [`retro`]。
    pub rounds: BTreeMap<String, usize>,
    check: Option<CheckReport>,
    pub view: Result<Summary, String>,
    pub events: Vec<Event>,
    pub items: Vec<Item>,
    /// 对等决定的事追问过什么（按编号）。
    pub asked: BTreeMap<String, Inquiry>,
    pub draft: Option<Draft>,
    pub drafting: bool,
    /// 规格 Agent 正在干活：文档先不让改，免得互相盖掉。
    pub writing: bool,
    pub docs: Vec<Doc>,
    pub desk_problem: String,
    refreshed: Option<Instant>,
}

struct Log {
    target: String,
    lang: Lang,
    follower: Follower,
    lines: Vec<Line>,
}

pub struct Shared {
    app: Mutex<App>,
    /// 单独放一份：看终端、送按键时不必等正在重读文件的那把锁。
    runs: RwLock<Vec<Run>>,
    links: Mutex<HashMap<String, Link>>,
    logs: Mutex<Vec<Log>>,
}

fn lock_of<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 运行在 Windows 的 WSL 里。
pub fn wsl() -> bool {
    std::fs::read_to_string("/proc/sys/kernel/osrelease").is_ok_and(|text| text.to_lowercase().contains("microsoft"))
}

/// 用户填的目录：可以用 ~；在 WSL 里也认 `C:\Users\…` 这种写法。
pub fn given_path(text: &str, wsl: bool) -> Result<PathBuf> {
    let text = text.trim();
    let bytes = text.as_bytes();
    if wsl && bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/') {
        return Ok(PathBuf::from(format!("/mnt/{}/{}", (bytes[0] as char).to_ascii_lowercase(), text[3..].replace('\\', "/"))));
    }
    let path = match text.strip_prefix('~') {
        Some("") => prefs::home(),
        Some(rest) if rest.starts_with('/') => prefs::home().join(rest.trim_start_matches('/')),
        _ => PathBuf::from(text),
    };
    if !path.is_absolute() {
        bail!("{}", t!("write the full path, starting with / or ~", "请写完整的路径，以 / 或 ~ 开头"));
    }
    Ok(path)
}

pub fn server() -> bool {
    std::env::var("VERIPORT_SERVICE").as_deref() == Ok("scheduler")
}

impl App {
    fn new(workdir: PathBuf) -> Self {
        let saved = launch::load_connection();
        let first_time = saved.is_none() && launch::list(&workdir).is_empty();
        // 网页里的任务在“终端”页进行：Claude Code 带着它的终端，pi 没有终端，活动从逐条记录里读。
        let mut config = Config { terminal: true, ..launch::load_config(&workdir) };
        let own_login = !config.via_gateway();
        if first_time {
            config.model.clear();
        }
        Self {
            dir: if server() {workdir.clone()} else {launch::projects(&workdir).into_iter().next().unwrap_or_else(|| workdir.clone())},
            workdir,
            first_time,
            config,
            detection: None,
            detecting: false,
            detect_again: false,
            connection: saved.unwrap_or_default(),
            own_login,
            logged_in: None,
            testing: false,
            tested: None,
            job: None,
            runs: Vec::new(),
            projects: BTreeMap::new(),
            choices: Vec::new(),
            followed: String::new(),
            rounds: BTreeMap::new(),
            check: None,
            view: Err(String::new()),
            events: Vec::new(),
            items: Vec::new(),
            asked: BTreeMap::new(),
            draft: None,
            drafting: false,
            writing: false,
            docs: Vec::new(),
            desk_problem: String::new(),
            refreshed: None,
        }
    }

    fn load(&mut self, full: bool) -> Result<Summary> {
        let project = Project::discover(&self.dir)?;
        let check = match (&self.check, full) {
            (Some(check), false) => check.clone(),
            _ => lock::check(&project)?,
        };
        self.check = Some(check.clone());
        report::summarize_with(&project, check)
    }

    /// 当前项目正在进行的运行。
    pub fn live_run(&self) -> Option<&Run> {
        let here = self.dir.canonicalize().ok()?;
        self.running().find(|run| self.projects.get(&run.id).and_then(|dir| dir.canonicalize().ok()).is_some_and(|dir| dir == here))
    }

    fn refresh(&mut self, full: bool) {
        let all = launch::list(&self.workdir);
        self.rounds = all.iter().map(|run| (run.id.clone(), retro::round(&all, run))).collect();
        self.runs = all.into_iter().take(RUNS_SHOWN).map(|run| (run.state(), run.progress(), run)).map(|(state, progress, run)| (run, state, progress)).collect();
        self.projects = owners::projects_of_runs(&self.workdir);
        self.choices = owners::choices(&self.workdir);
        if server() {
            self.choices.retain(|path|path==&self.workdir);
        } else if Project::discover(&self.dir).is_err() {
            // 还没有项目可看时，留意运行有没有把项目建出来。
            if let Some(dir) = launch::projects(&self.workdir).into_iter().next() {
                (self.dir, self.check) = (dir, None);
            }
        }
        self.view = self.load(full).map_err(|error| format!("{error:#}"));
        (self.events, self.items, self.draft, self.desk_problem, self.docs) = Default::default();
        if let Ok(project) = Project::discover(&self.dir) {
            self.events = events::load(&project);
            self.docs = documents::list(&project);
            match decide::items(&project) {
                Ok(items) => {
                    self.asked = items.iter().map(|item| (item.id.clone(), inquiry::of(&project, &item.id))).collect();
                    self.items = items;
                }
                Err(error) => self.desk_problem = format!("{error:#}"),
            }
            // 草案写到一半时文件可能暂时读不懂，等它写完。
            self.draft = decide::draft(&project).unwrap_or_default();
        }
        self.writing = self.live_run().is_some_and(|run| run.crew().get("spec-writer").copied().unwrap_or(false));
        self.drafting = self.draft.is_some() && self.writing;
        self.refreshed = Some(Instant::now());
    }

    /// 还有几件事等着研究者。
    pub fn waiting(&self) -> usize {
        self.items.iter().filter(|item| item.ruling.is_none()).count() + usize::from(self.draft.is_some() && !self.drafting)
    }

    fn save_connection(&mut self) -> Result<()> {
        if self.connection.base_url.is_empty() && !self.own_login {
            return Ok(());
        }
        self.connection.model = self.config.model.clone();
        self.connection.subagent_model = self.config.subagent_model.clone();
        self.connection.role_models = self.config.role_models.clone();
        self.connection.summary_model = self.config.summary_model.clone();
        self.connection.tuning = self.config.tuning.clone();
        launch::save_connection(&self.connection)
    }

    fn forget_models(&mut self) {
        self.config.model.clear();
        self.config.subagent_model.clear();
        self.config.role_models.clear();
        self.config.forget_summary_model();
        self.tested = None;
    }

    pub fn running(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(|(_, state, _)| *state == State::Running).map(|(run, ..)| run)
    }

    /// 新任务建出了项目就换过去看它。
    pub fn follow(&mut self) {
        if let Some((run, dir)) = owners::to_follow(self.running(), &self.projects, &self.followed) {
            self.followed = run;
            if dir != self.dir {
                self.set_dir(dir);
            }
        }
    }

    fn set_dir(&mut self, dir: PathBuf) {
        (self.dir, self.check) = (dir, None);
        self.refresh(true);
    }

    /// 页面上显示的是哪个项目，决定就必须记到哪个项目：另一个标签页可能已经换过了。
    fn project_shown(&self, shown: &str) -> Result<Project> {
        if Path::new(shown) != self.dir {
            bail!("{}", t!("the page was showing another project; look again before you decide", "页面上显示的是另一个项目，请看清楚再决定"));
        }
        Project::discover(&self.dir)
    }
}

impl Shared {
    pub fn new(workdir: PathBuf) -> Arc<Self> {
        let shared = Arc::new(Self { app: Mutex::new(App::new(workdir)), runs: Default::default(), links: Default::default(), logs: Default::default() });
        drop(shared.refreshed(true));
        shared.detect();
        shared
    }

    pub fn app(&self) -> MutexGuard<'_, App> {
        lock_of(&self.app)
    }

    /// 读一遍最新的内容再给出状态。
    pub fn refreshed(&self, force: bool) -> MutexGuard<'_, App> {
        let mut app = self.app();
        if force || app.refreshed.is_none_or(|at| at.elapsed() > FRESH) {
            // 第一次看到一个项目时要核对全部文件，之后只重读小文件。
            let full = app.check.is_none();
            app.refresh(full);
            *self.runs.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = app.runs.iter().map(|(run, ..)| run.clone()).collect();
        }
        app
    }

    /// 检测要运行几个命令、查询模型服务，放在后台。
    pub fn detect(self: &Arc<Self>) {
        let mut app = self.app();
        if app.detecting {
            app.detect_again = true;
            return;
        }
        app.detecting = true;
        let gateway = match app.config.gateway.trim() {
            "" => launch::DEFAULT_GATEWAY.to_string(),
            url => url.to_string(),
        };
        drop(app);
        let shared = self.clone();
        std::thread::spawn(move || {
            let detection = launch::detect(&gateway);
            let mut app = shared.app();
            if detection.gateway.reachable && !app.own_login {
                let found = &detection.gateway;
                if app.connection.base_url.is_empty() {
                    // 本机正好有默认的网关：直接用它。
                    app.connection.base_url = found.url.clone();
                    app.config.gateway = found.url.clone();
                }
                if app.connection.base_url == found.url && app.connection.auth != found.auth {
                    app.connection.auth = found.auth;
                    let _ = app.save_connection();
                }
            }
            // pi 的登录在 pi 自己那里，这里不查。
            let claude = detection.claude.path.clone().filter(|_| app.own_login && app.config.agent != "pi");
            app.detection = Some(detection);
            app.detecting = false;
            let again = std::mem::take(&mut app.detect_again);
            drop(app);
            if let Some(claude) = claude {
                let logged_in = launch::logged_in(&claude);
                shared.app().logged_in = logged_in;
            }
            if again {
                shared.detect();
            }
        });
    }

    fn start_job(self: &Arc<Self>, work: impl FnOnce(&Job) -> Result<()> + Send + 'static) -> Result<()> {
        let mut app = self.app();
        if app.job.as_ref().is_some_and(|job| job.snapshot().running()) {
            bail!("{}", t!("an installation is already running", "已经有一项安装在进行"));
        }
        let job = Arc::new(Job::default());
        app.job = Some(job.clone());
        drop(app);
        lock_of(&self.logs).retain(|log| log.target != "setup");
        let worker = job.clone();
        std::thread::spawn(move || worker.run(work));
        let shared = self.clone();
        std::thread::spawn(move || {
            let mut step = String::new();
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let state = job.snapshot();
                // 每完成一步就重新检测，装好的随即打勾。
                if !state.running() || step != state.step {
                    shared.detect();
                    step = state.step.clone();
                }
                if !state.running() {
                    return;
                }
            }
        });
        Ok(())
    }

    /// 缺的一次装齐。`source` 是下载源的编号，空表示自动选。
    pub fn install(self: &Arc<Self>, source: &str) -> Result<()> {
        let Some(found) = self.app().detection.clone() else {
            bail!("{}", t!("still checking this computer", "正在检查这台电脑"));
        };
        let source = setup::claude_sources().iter().map(|known| known.id).find(|id| *id == source);
        let app=self.app();
        let roles = veriport_core::panel::view(&app.dir)?;
        anyhow::ensure!(roles.route.scheduler.is_none(),"install agent dependencies on the scheduling server");
        let with_pi = app.config.agent == "pi";
        drop(app);
        self.start_job(move |job| {
            if roles.local_evaluator && found.evaluator.is_none() {
                setup::setup_local_evaluator(&setup::default_evaluator_home())?;
            }
            if ((roles.local_build && !found.linker) || found.git.path.is_none()) && cfg!(target_os = "macos") {
                if let Err(error) = setup::request_command_line_tools() {
                    job.say(format!("  {error:#}"));
                }
            }
            if with_pi && found.pi.path.is_none() {
                setup::install_pi(job)?;
            }
            if !with_pi && found.claude.path.is_none() {
                setup::install_claude(&setup::claude_sources(), source, job)?;
            }
            if roles.local_build && found.cargo.path.is_none() {
                setup::install_rust(&setup::rust_sources(), job)?;
            }
            Ok(())
        })
    }

    /// 换一个 Agent 来做。用它自己的登录时，模型的写法两边不一样，所以清掉重选。
    pub fn set_agent(self: &Arc<Self>, agent: &str) -> Result<()> {
        let Some(agent) = launch::AGENTS.into_iter().find(|known| *known == agent) else {
            bail!("unknown agent");
        };
        let mut app = self.app();
        if app.config.agent == agent {
            return Ok(());
        }
        app.config.agent = agent.to_string();
        app.tested = None;
        let own = app.own_login;
        if own {
            app.logged_in = None;
            app.forget_models();
            app.save_connection()?;
        }
        drop(app);
        if own {
            self.detect();
        }
        Ok(())
    }

    pub fn login(self: &Arc<Self>) -> Result<()> {
        if self.app().config.agent == "pi" {
            bail!("{}", t!("pi signs in by itself: run `pi`, then /login", "pi 的登录在 pi 里做：运行 `pi`，输入 /login"));
        }
        let claude = self.app().detection.as_ref().and_then(|found| found.claude.path.clone()).context(t!("Install Claude Code first", "先安装 Claude Code"))?;
        self.start_job(move |job| setup::login(&claude, job))
    }

    /// 用填好的地址和密钥连接。`key` 为空表示用户没有改动它，沿用存下的那个——但只对同一个地址。
    pub fn connect(self: &Arc<Self>, url: &str, key: Option<&str>) -> Result<()> {
        let url = launch::normalize_base_url(url)?;
        let mut app = self.app();
        app.tested = None;
        if app.connection.base_url != url {
            app.forget_models();
            app.connection.api_key.clear();
        }
        if let Some(key) = key {
            app.connection.api_key = key.trim().to_string();
        }
        app.own_login = false;
        app.connection.base_url = url.clone();
        app.config.gateway = url;
        app.save_connection()?;
        drop(app);
        self.detect();
        Ok(())
    }

    /// 改用自己的 Claude 账号；存下的地址和密钥随之去掉。
    pub fn use_own_login(self: &Arc<Self>) -> Result<()> {
        let mut app = self.app();
        if !app.own_login {
            app.own_login = true;
            app.logged_in = None;
            app.forget_models();
            app.config.gateway.clear();
            app.connection = Connection::default();
            app.save_connection()?;
        }
        drop(app);
        self.detect();
        Ok(())
    }

    /// `role` 为空是监督者。
    pub fn pick_model(&self, role: Option<&str>, model: &str) -> Result<()> {
        if role.is_some_and(|role| role != launch::NARRATOR && !launch::ROLES.contains(&role)) {
            bail!("unknown role");
        }
        let mut app = self.app();
        app.config.pick(role, model.trim().to_string());
        app.tested = None;
        app.save_connection()
    }

    /// 改一个模型的思考档位或上限；值为空表示恢复自动。
    pub fn tune(&self, model: &str, key: &str, value: &str) -> Result<()> {
        let mut app = self.app();
        app.config.tune(model, key, value)?;
        app.save_connection()
    }

    /// 七个角色都用同一个模型；空表示都同监督者。
    pub fn pick_for_all(&self, model: &str) -> Result<()> {
        let mut app = self.app();
        app.config.subagent_model.clear();
        app.config.role_models.clear();
        if !model.is_empty() {
            app.config.role_models = launch::ROLES.iter().map(|role| (role.to_string(), model.to_string())).collect();
        }
        app.save_connection()
    }

    pub fn test_model(self: &Arc<Self>, model: &str) {
        let mut app = self.app();
        if app.testing || model.is_empty() {
            return;
        }
        (app.testing, app.tested) = (true, None);
        let (url, model, shared) = (app.config.gateway.clone(), model.to_string(), self.clone());
        drop(app);
        std::thread::spawn(move || {
            let result = launch::test_model(&url, &model);
            let mut app = shared.app();
            app.testing = false;
            // 测试期间换了地址：结果说的已经不是现在这一个。
            if app.config.gateway != url {
                return;
            }
            app.tested = Some(match result {
                Ok(auth) => {
                    app.connection.auth = auth;
                    if let Some(found) = &mut app.detection {
                        found.gateway.auth = auth;
                    }
                    let _ = app.save_connection();
                    Ok(tf!("{model} answers", "{model} 可以用"))
                }
                Err(error) => Err(format!("{model}: {error:#}")),
            });
        });
    }

    pub fn set_workdir(&self, text: &str) -> Result<()> {
        let path = given_path(text, wsl())?;
        if !path.is_dir() {
            std::fs::create_dir(&path).with_context(|| tf!("cannot create {}", "无法创建 {}", path.display()))?;
        }
        let path = path.canonicalize()?;
        prefs::remember_workdir(&path);
        let mut app = self.app();
        app.config.request = launch::load_config(&path).request;
        app.workdir = path.clone();
        app.followed.clear();
        app.set_dir(launch::projects(&path).into_iter().next().unwrap_or(path));
        app.refreshed = None;
        Ok(())
    }

    /// 看某一次运行建出来的项目。
    pub fn show_project(&self, id: &str) -> Result<()> {
        let project = self.run(id)?.project().context(t!("this run has not created a project yet", "这次运行还没有建出项目"))?;
        self.app().set_dir(project);
        Ok(())
    }

    /// 看工作目录里的另一个项目。只认列出来的那几个。
    pub fn switch_project(&self, dir: &str) -> Result<()> {
        let mut app = self.app();
        let dir = app.choices.iter().find(|choice| choice.as_path() == Path::new(dir)).cloned().context(t!("no such project in this directory", "这个目录里没有这个项目"))?;
        app.set_dir(dir);
        Ok(())
    }

    pub fn recheck(&self) {
        self.app().refresh(true);
    }

    pub fn start(&self, request: &str, permission_mode: &str, max_hours: f64, confirm_contract: bool, parallel: usize, after: &str) -> Result<String> {
        let mut app = self.app();
        app.config.request = request.trim().to_string();
        app.config.permission_mode = permission_mode.to_string();
        app.config.max_hours = max_hours;
        app.config.confirm_contract = confirm_contract;
        app.config.parallel = parallel;
        let found = app.detection.clone().context(t!("still checking this computer", "正在检查这台电脑"))?;
        // 接着哪一轮做只对这一次有效，不留在设置里。
        let config = Config { after: after.to_string(), ..app.config.clone() };
        let run = launch::start(&app.workdir, &config, &found)?;
        prefs::remember_workdir(&run.workdir);
        drop(app);
        drop(self.refreshed(true));
        Ok(run.id)
    }

    pub fn run(&self, id: &str) -> Result<Run> {
        let runs = self.runs.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        runs.iter().find(|run| run.id == id).cloned().context(t!("no such run", "没有这次运行"))
    }

    /// 对正在运行的监督者说一句话（只有 pi 的运行能收到）。
    pub fn say(&self, id: &str, text: &str) -> Result<()> {
        self.run(id)?.tell(text)
    }

    /// 监督者和各角色还没写完的话。
    pub fn live(&self, target: &str) -> Vec<veriport_core::drive::Live> {
        self.run(target).map(|run| run.live()).unwrap_or_default()
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        self.run(id)?.stop()?;
        drop(self.refreshed(true));
        Ok(())
    }

    /// 写这一轮的总结。要问一次模型，放在后台；没写成的原因记在总结里。
    pub fn review(&self, id: &str) -> Result<()> {
        let run = self.run(id)?;
        let problem = retro::problem(&run);
        if !problem.is_empty() {
            bail!("{problem}");
        }
        let work = std::thread::spawn({
            let run = run.clone();
            move || drop(retro::write(&run))
        });
        // 等它占住总结再回答，网页马上就能显示“正在写”。
        for _ in 0..50 {
            if work.is_finished() || retro::writing(&run) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(self.refreshed(true));
        Ok(())
    }

    /// 删掉这个任务会动什么。统计大小要走遍文件夹，不占着状态的锁。
    pub fn leftovers(&self, id: &str) -> Result<tidy::Plan> {
        let workdir = self.app().workdir.clone();
        tidy::plan(&workdir, id)
    }

    /// 页面上显示的是哪个工作目录，就只动哪个工作目录。
    fn workdir_shown(&self, shown: &str) -> Result<PathBuf> {
        let app = self.app();
        if Path::new(shown) != app.workdir {
            bail!("{}", t!("the page was showing another directory; look again before you delete", "页面上显示的是另一个工作目录，请看清楚再删"));
        }
        Ok(app.workdir.clone())
    }

    /// 把任务的记录和选中的项目移到废纸篓。
    pub fn delete(&self, shown: &str, id: &str, projects: &[PathBuf]) -> Result<String> {
        let workdir = self.workdir_shown(shown)?;
        let moved = tidy::delete(&workdir, id, projects);
        // 中途失败也可能已经移走了一部分，所以先换掉已经不在的项目再报错。
        let mut app = self.app();
        if !app.dir.is_dir() {
            app.dir = launch::projects(&app.workdir).into_iter().next().unwrap_or_else(|| app.workdir.clone());
            app.check = None;
        }
        drop(app);
        drop(self.refreshed(true));
        Ok(tf!("Moved to the trash ({})", "已移到废纸篓（{}）", tidy::size_text(moved?)))
    }

    pub fn clean(&self, shown: &str, id: &str) -> Result<String> {
        let freed = tidy::clean(&self.workdir_shown(shown)?, id)?;
        Ok(tf!("Build cache deleted, {} freed", "已清掉构建缓存，腾出 {}", tidy::size_text(freed)))
    }

    pub fn record(&self, shown: &str, id: &str, decision: &str, by: &str, note: &str, revision: &str) -> Result<String> {
        let mut app = self.app();
        let project = app.project_shown(shown)?;
        let (title, _) = decide::record_reviewed(&project, "terminal", id, decision.trim(), by.trim(), note.trim(), Some(revision))?;
        prefs::remember_researcher(by.trim());
        app.refresh(true);
        Ok(tf!("Recorded your decision on {id}: {title}", "已记下你对 {id} 的决定：{title}"))
    }

    /// 追问一件等决定的事。要几分钟，放在后台；没有答成的原因记在问答里。
    pub fn ask(&self, shown: &str, id: &str, question: &str) -> Result<()> {
        let app = self.app();
        let project = app.project_shown(shown)?;
        let problem = inquiry::problem(&app.config, app.detection.as_ref());
        if !problem.is_empty() {
            bail!("{problem}");
        }
        let (workdir, config, detection) = (app.workdir.clone(), app.config.clone(), app.detection.clone().unwrap_or_default());
        drop(app);
        let before = inquiry::of(&project, id).turns.len();
        let work = std::thread::spawn({
            let (project, id, question) = (project.clone(), id.to_string(), question.to_string());
            move || inquiry::ask(&project, &workdir, &config, &detection, &id, &question).map(drop)
        });
        // 等问题记下来再回答，网页马上就能显示“正在查”；没有记下来就结束的，把原因说出来。
        while !work.is_finished() && inquiry::of(&project, id).turns.len() == before {
            std::thread::sleep(Duration::from_millis(10));
        }
        if inquiry::of(&project, id).turns.len() == before {
            work.join().unwrap_or(Ok(()))?;
        }
        drop(self.refreshed(true));
        Ok(())
    }

    pub fn approve(&self, shown: &str, by: &str) -> Result<String> {
        let mut app = self.app();
        let project = app.project_shown(shown)?;
        if app.drafting {
            bail!("{}", t!("the spec-writer is still working on it", "规格 Agent 还在写，等它写完"));
        }
        let files = decide::approve(&project, "terminal", by.trim())?;
        prefs::remember_researcher(by.trim());
        app.refresh(true);
        Ok(tf!("Contract approved and locked ({files} files)", "契约已批准并锁定（{files} 个文件）"))
    }

    /// 看历史的是哪个项目。`shown` 是页面上显示的那个，给了就核对。
    pub fn history_project(&self, shown: Option<&str>) -> Result<Project> {
        let app = self.app();
        shown.map_or_else(|| Project::discover(&app.dir), |shown| app.project_shown(shown))
    }

    pub fn rollback(&self, shown: &str, id: &str) -> Result<String> {
        let mut app = self.app();
        let project = app.project_shown(shown)?;
        let done = history::rollback(&project, "terminal", id)?;
        app.refresh(true);
        Ok(tf!("Rolled back to: {}", "已退回到：{}", done.summary()))
    }

    /// 打开当前项目的一份文档。
    pub fn document(&self, shown: &str, rel: &str) -> Result<documents::Page> {
        documents::read(&self.app().project_shown(shown)?, rel)
    }

    /// 保存研究者对文档的修改。
    pub fn save_document(&self, shown: &str, rel: &str, version: &str, text: &str) -> Result<documents::Saved> {
        let mut app = self.app();
        let project = app.project_shown(shown)?;
        if app.writing {
            bail!("{}", t!("the spec-writer is still working on it", "规格 Agent 还在写，等它写完"));
        }
        let saved = documents::save(&project, rel, version, text)?;
        app.refresh(false);
        Ok(saved)
    }

    /// 一件事项的原文。
    pub fn source(&self, id: &str) -> Result<String> {
        let app = self.app();
        let path = match app.items.iter().find(|item| item.id == id) {
            Some(item) => item.path.clone(),
            None => bail!("{}", t!("no such record", "没有这条记录")),
        };
        Ok(std::fs::read_to_string(path).unwrap_or_else(|error| error.to_string()))
    }

    /// 把按键或窗口大小送给一次运行。
    pub fn send(&self, id: &str, message: Message) -> Result<()> {
        let mut links = lock_of(&self.links);
        if let Some(link) = links.get(id) {
            if link.send(message.clone()) {
                return Ok(());
            }
            links.remove(id);
        }
        let run = self.run(id)?;
        let link = run.session.as_ref().and_then(|session| Link::open(&session.keys)).context(t!("this run no longer takes input", "这次运行已经不接收输入"))?;
        link.send(message);
        links.insert(id.to_string(), link);
        Ok(())
    }

    /// 一次运行（按编号）或安装过程（`setup`）的逐行记录，从第 `from` 行起。
    /// 返回：从第几行开始给的、这些行、后面还有没有。
    pub fn log(&self, target: &str, from: usize) -> (usize, Vec<Line>, bool) {
        let lang = lang::current();
        let job = self.app().job.clone().filter(|_| target == "setup");
        let run = self.run(target).ok();
        let mut logs = lock_of(&self.logs);
        // 每行文字带着当时的语言，换了语言就从头再读。
        logs.retain(|log| log.target != target || log.lang == lang);
        let at = logs.iter().position(|log| log.target == target).unwrap_or_else(|| {
            if logs.len() >= LOGS {
                logs.remove(0);
            }
            logs.push(Log { target: target.to_string(), lang, follower: Follower::default(), lines: Vec::new() });
            logs.len() - 1
        });
        let log = &mut logs[at];
        let mut more = false;
        if let Some(job) = job {
            let new = job.snapshot().lines.into_iter().skip(log.lines.len()).map(|text| {
                let kind = match text.chars().next() {
                    Some('▸') => Kind::Say,
                    Some('✓') => Kind::Call,
                    Some('✗') => Kind::Failure,
                    _ => Kind::Output,
                };
                Line { kind, who: String::new(), at: String::new(), text }
            });
            log.lines.extend(new.collect::<Vec<_>>());
        } else if let Some(path) = run.and_then(|run| run.transcript()) {
            if log.lines.is_empty() {
                log.follower = Follower::new(&path);
            }
            let (new, unread) = log.follower.poll();
            log.lines.extend(new);
            more = unread;
        }
        let count = log.lines.len();
        let start = if from == 0 || from > count { count.saturating_sub(LINES) } else { from };
        let end = (start + LINES).min(count);
        (start, log.lines[start..end].to_vec(), more || end < count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_are_understood_inside_wsl() {
        assert_eq!(given_path(r"C:\Users\Xu\my port", true).unwrap(), PathBuf::from("/mnt/c/Users/Xu/my port"));
        assert_eq!(given_path("/srv/data ", true).unwrap(), PathBuf::from("/srv/data"));
        assert_eq!(given_path("~", false).unwrap(), prefs::home());
        assert!(given_path(r"C:\Users", false).is_err());
        assert!(given_path("ports", false).is_err());
    }
}
