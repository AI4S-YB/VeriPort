//! “环境”页：第一次用时需要的一切都在这里完成，不用打开终端。
//!
//! - 环境：Claude Code、Rust、命令行工具、评估方，缺什么装什么；
//! - 模型：填 Base URL 和 API Key，或者登录 Claude 账号，选模型并实际测试一次。

use veriport_core::setup::{self, Job};

use crate::*;

/// 安装进行时刷新进度的间隔。
const TICK: Duration = Duration::from_millis(300);

/// 测试模型的结果：成功与否，以及一句话。
pub type Tested = Result<String, String>;

impl Dashboard {
    /// 在后台线程里做一件安装的事；同一时间只做一件。
    pub fn start_job(&mut self, cx: &mut Context<Self>, work: impl FnOnce(&Job) -> anyhow::Result<()> + Send + 'static) {
        if self.job.as_ref().is_some_and(|job| job.snapshot().running()) {
            return;
        }
        let job = Arc::new(Job::default());
        self.job = Some(job.clone());
        if self.terminal.target == Some(terminal::Target::Setup) {
            self.terminal.show(terminal::Target::Setup);
        }
        let worker = job.clone();
        std::thread::spawn(move || worker.run(work));
        let mut step = String::new();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(TICK).await;
            let state = job.snapshot();
            let running = state.running();
            // 每完成一步就重新检测，装好的随即打勾，不用等全部装完。
            let advanced = step != state.step;
            step = state.step;
            let alive = this.update(cx, |this, cx| {
                if this.tab == Tab::Terminal {
                    this.follow(cx);
                }
                if !running || advanced {
                    this.detect(cx);
                }
                cx.notify();
            });
            if alive.is_err() {
                // 窗口关了：不在背后继续安装，下次接着已下载的部分。
                job.cancel();
            }
            if alive.is_err() || !running {
                break;
            }
        })
        .detach();
        cx.notify();
    }

    /// 缺的一次装齐。
    fn install_missing(&mut self, cx: &mut Context<Self>) {
        let Some(detection) = self.detection.clone() else { return };
        if self.routing.hosted() || self.routing.view.is_err(){return}
        let local_build=self.routing.local_build();
        let local_evaluator=self.routing.local_evaluator();
        let source = self.source;
        let with_pi = self.config.agent == "pi";
        self.start_job(cx, move |job| {
            if local_evaluator && !cfg!(windows) && detection.evaluator.is_none() {
                setup::setup_local_evaluator(&setup::default_evaluator_home())?;
            }
            if !cfg!(windows) && ((local_build && !detection.linker) || detection.git.path.is_none()) {
                // 系统自己的安装窗口，由用户在里面确认；不等它装完。
                if let Err(error) = setup::request_command_line_tools() {
                    job.say(format!("  {error:#}"));
                }
            }
            if with_pi && detection.pi.path.is_none() {
                setup::install_pi(job)?;
            }
            if !with_pi && detection.claude.path.is_none() {
                setup::install_claude(&setup::claude_sources(), source, job)?;
            }
            if local_build && detection.cargo.path.is_none() {
                setup::install_rust(&setup::rust_sources(), job)?;
            }
            Ok(())
        });
    }

    /// 正在做什么、做了多少，以及取消和看过程的按钮。
    pub fn job_progress(&self, job: &Arc<Job>, cx: &mut Context<Self>) -> Div {
        let state = job.snapshot();
        let mut top = div().flex().items_center().gap_3();
        match &state.outcome {
            None => {
                let cancel = job.clone();
                top = top
                    .child(div().flex_1().min_w_0().child(div().font_weight(FontWeight::SEMIBOLD).child(state.step.clone())).child(muted(state.download_text())))
                    .child(pill("job-cancel", t!("Cancel", "取消"), false).on_click(move |_, _, _| cancel.cancel()));
            }
            Some(Ok(())) => top = top.child(mark(Some(true))).child(div().flex_1().child(t!("Installation finished", "安装完成"))),
            Some(Err(error)) => top = top.child(mark(Some(false))).child(div().flex_1().min_w_0().text_color(rgb(RED)).child(error.clone())),
        }
        if self.tab != Tab::Terminal {
            top = top.child(pill("job-details", t!("Details", "看过程"), false).on_click(cx.listener(|this, _, _, cx| {
                this.show_terminal(terminal::Target::Setup, cx);
                cx.notify();
            })));
        }
        let bar = (state.running() && state.total > 0).then(|| blocks(state.fraction()));
        div().w_full().flex().flex_col().gap_3().child(top).children(bar)
    }

    /// 页面最上面的一块：还缺什么、正在装什么，或者都好了。
    fn environment_summary(&self, detection: &Detection, cx: &mut Context<Self>) -> Div {
        let job = self.job.as_ref();
        if let Some(job) = job.filter(|job| job.snapshot().running()) {
            return card().p_5().child(self.job_progress(job, cx));
        }
        let mut missing = Vec::new();
        for (absent, name) in [
            (detection.agent(&self.config.agent).path.is_none(), launch::agent_label(&self.config.agent)),
            (self.routing.local_build() && detection.cargo.path.is_none(), "Rust"),
            (self.routing.local_build() && !cfg!(windows) && !detection.linker, t!("build tools", "编译工具")),
            (detection.git.path.is_none(), "Git"),
            (self.routing.local_evaluator() && !cfg!(windows) && detection.evaluator.is_none(), t!("the evaluator", "评估方")),
        ] {
            if absent {
                missing.push(name);
            }
        }
        if let Some(problem) = detection.too_old(&self.config.agent).filter(|_| missing.is_empty()) {
            // 由用户自己升级：不知道当初是怎么装的，替他再装一份可能不会被用到。
            return card().p_5().child(
                div().flex().items_center().gap_4().child(cast::avatar("implementer", 36.)).child(div().flex_1().min_w_0().child(heading(t!("Update pi first", "先升级 pi"))).child(muted(problem))),
            );
        }
        if missing.is_empty() {
            return card().p_5().child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(cast::avatar("main", 36.))
                    .child(div().flex_1().min_w_0().child(heading(if !self.routing.local_build(){t!("Local tools ready","本机工具已就绪").into()}else if cfg!(windows) { tf!("{} and Rust detected", "已检测到 {} 和 Rust", launch::agent_label(&self.config.agent)) } else { t!("This computer is ready", "这台电脑已经准备好了").to_string() })).child(muted(t!("Next, connect a model.", "接下来接上模型。"))))
                    .child(primary("setup-next", t!("Next: models", "下一步：模型"), true).on_click(cx.listener(|this, _, _, cx| this.go(Tab::Models, cx)))),
            );
        }
        let failed = job.filter(|job| matches!(job.snapshot().outcome, Some(Err(_))));
        let mut body = card().p_5().gap_4().child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .child(cast::avatar("implementer", 36.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(heading(tf!("Still missing: {}", "还缺：{}", missing.join(t!(", ", "、")))))
                        .child(muted(t!("VeriPort installs them for you. No administrator rights needed.", "由 VeriPort 来装，不需要管理员权限。"))),
                )
                .child(primary("install-all", t!("Set up everything", "一键配置"), true).on_click(cx.listener(|this, _, _, cx| this.install_missing(cx)))),
        );
        if self.config.agent != "pi" && detection.claude.path.is_none() {
            body = body.child(self.source_row(cx));
        }
        body.children(failed.map(|job| self.job_progress(job, cx)))
    }

    fn source_row(&self, cx: &mut Context<Self>) -> Div {
        let option = |index: usize, id: Option<&'static str>, label: &'static str| {
            segment(("source", index), label, self.source == id).on_click(cx.listener(move |this, _, _, cx| {
                this.source = id;
                cx.notify();
            }))
        };
        let mut options = vec![option(0, None, t!("Fastest for you", "自动选最快的"))];
        options.extend(setup::claude_sources().iter().enumerate().map(|(index, source)| option(index + 1, Some(source.id), source.label())));
        div().flex().items_center().gap_3().child(muted(t!("Download Claude Code from", "Claude Code 从哪里下载")).flex_none()).child(segmented(options))
    }

    pub fn setup_page(&self, cx: &mut Context<Self>) -> Div {
        let page = div().flex().flex_col().gap_5().child(title(t!("Setup", "环境"), if cfg!(windows) { t!("Install Git for Windows for the plugin hooks. WSL is optional.", "插件钩子需要 Git for Windows 提供的 Git Bash。WSL 可选。") } else { t!("VeriPort installs what it needs. You do not have to open a terminal.", "需要的东西由 VeriPort 来装，不用打开终端。") }));
        let page=page.child(self.route_card(true,cx));
        if self.routing.hosted() || self.routing.view.is_err(){return page}
        let Some(detection) = self.detection.clone() else {
            return page.child(card().p_5().child(muted(t!("Checking what is installed on this computer…", "正在检查这台电脑上装了什么…"))));
        };
        let item = |first: bool, ok: Option<bool>, name: &'static str, what: &'static str, detail: Div| {
            line(first)
                .child(mark(ok))
                .child(div().flex_none().w(px(290.)).child(div().font_weight(FontWeight::MEDIUM).child(name)).child(muted(what)))
                .child(detail.flex_1().min_w_0())
        };
        let tool = |tool: &launch::Tool| match &tool.path {
            Some(path) => (Some(true), div().child(mono(short_path(path)).truncate()).child(muted(tool.version.clone()).truncate())),
            None => (Some(false), muted(t!("not installed", "没有安装"))),
        };
        // 选中的 Agent 必须有；另一个有没有都行。
        let with_pi = self.config.agent == "pi";
        let agent_row = |agent: &'static str| {
            let chosen = (agent == "pi") == with_pi;
            let (ok, detail) = tool(detection.agent(agent));
            let too_old = detection.too_old(agent);
            let ok = if too_old.is_some() { Some(false) } else { ok };
            let detail = match (ok, agent) {
                _ if too_old.is_some() => muted(too_old.unwrap_or_default()),
                (Some(false), "pi") => muted(t!(
                    "not installed; needs Node.js 22.19 or later: npm install -g --ignore-scripts @earendil-works/pi-coding-agent",
                    "没有安装；需要 Node.js 22.19 以上：npm install -g --ignore-scripts @earendil-works/pi-coding-agent"
                )),
                _ => detail,
            };
            let what = match (chosen, agent) {
                (true, _) => t!("does the porting work", "移植工作由它来做"),
                (false, "pi") => t!("the default agent; choose it on New task", "默认的 Agent，在“新建任务”里选"),
                (false, _) => t!("the alternative agent; choose it on New task", "备选的 Agent，在“新建任务”里选"),
            };
            (if chosen { ok } else { ok.filter(|found| *found) }, launch::agent_label(agent), what, detail)
        };
        let (first, second) = if with_pi { ("pi", "claude") } else { ("claude", "pi") };
        let (first, second) = (agent_row(first), agent_row(second));
        let (rust_ok, rust) = tool(&detection.cargo);
        let linker = if detection.linker {
            muted(t!("installed", "已安装"))
        } else if cfg!(windows) {
            muted(t!("Install Visual Studio Build Tools with Desktop development with C++ and Windows SDK.", "请安装 Visual Studio Build Tools，勾选“使用 C++ 的桌面开发”和 Windows SDK。"))
        } else if cfg!(target_os = "macos") {
            muted(t!("missing; macOS will show its own install window", "没有安装；macOS 会弹出它自己的安装窗口"))
        } else {
            muted(t!("no C compiler; install one with the system's package manager", "没有 C 编译器；请用系统的包管理器安装"))
        };
        let (git_ok, git) = match &detection.git.path {
            Some(_) => tool(&detection.git),
            None => (Some(false), muted(tf!("not installed; {}", "没有安装；{}", veriport_core::history::how_to_install()))),
        };
        let (evaluator_ok, evaluator) = match &detection.evaluator {
            Some(place) => (Some(true), mono(short_path(std::path::Path::new(place))).truncate()),
            None if cfg!(windows) => (None, muted(t!("Use Linux or WSL for evaluation. Windows has no sandbox.", "评估请使用 Linux 或 WSL。Windows 暂无评估沙箱。"))),
            None => (None, muted(tf!("will be a folder on this computer: {}", "会放在本机的一个目录里：{}", short_path(&setup::default_evaluator_home())))),
        };
        let mut list = panel()
            .child(item(true, first.0, first.1, first.2, first.3))
            .child(item(false, second.0, second.1, second.2, second.3))
            .when(self.routing.local_build(),|list|list.child(item(false, rust_ok, "Rust", t!("builds the port", "构建写出来的实现"), rust))
            .child(item(false, Some(detection.linker), t!("Build tools", "编译工具"), t!("Rust and the reference software need them", "Rust 和参考软件都要用"), linker)))
            .child(item(false, git_ok, "Git", t!("keeps the versions of a project, so you can go back", "保存项目的各个版本，可以退回"), git))
            .child(item(false, None, t!("Local tools", "本机工具"), t!("Optional for reference software", "按参考软件需要选用"), muted(detection.host.summary())))
            .when(self.routing.local_evaluator(), |list|list.child(item(false, evaluator_ok, t!("Evaluator", "评估方"), t!("checks the results independently and signs them", "独立核对结果并签名"), evaluator)));
        // 这两项随 VeriPort 一起安装，正常情况下不用显示。
        if detection.veriport.path.is_none() || detection.plugin.is_none() {
            list = list.child(item(
                false,
                Some(false),
                "VeriPort",
                t!("its own files", "自己的文件"),
                note(
                    t!(
                        "the veriport command or the plugin files are missing next to this app: install VeriPort again and keep its files together",
                        "本程序旁边缺少 veriport 命令或插件文件：请重新安装 VeriPort，不要把里面的文件拆开"
                    ),
                    RED,
                ),
            ));
        }
        let redo = pill("detect", if self.detecting { t!("Checking…", "检查中…") } else { t!("Check again", "重新检查") }, false).on_click(cx.listener(|this, _, _, cx| {
            this.detect(cx);
            cx.notify();
        }));
        page.child(self.environment_summary(&detection, cx)).child(list).child(div().flex().child(redo))
    }

    /// 存下模型来源和选的模型，以后每个工作目录都用它。
    pub fn save_connection(&mut self) {
        if self.connection.base_url.is_empty() && !self.own_login {
            return;
        }
        self.connection.model = self.config.model.clone();
        self.connection.subagent_model = self.config.subagent_model.clone();
        self.connection.role_models = self.config.role_models.clone();
        self.connection.summary_model = self.config.summary_model.clone();
        self.connection.tuning = self.config.tuning.clone();
        if let Err(error) = launch::save_connection(&self.connection) {
            self.tested = Some(Err(tf!("not saved: {error:#}", "没有保存：{error:#}")));
        }
    }

    /// 用填好的地址和密钥连接。
    pub fn connect(&mut self, cx: &mut Context<Self>) {
        self.tested = None;
        let url = match launch::normalize_base_url(self.url_input.read(cx).text()) {
            Ok(url) => url,
            Err(error) => {
                self.tested = Some(Err(format!("{error:#}")));
                cx.notify();
                return;
            }
        };
        self.url_input.update(cx, |input, cx| input.set_text(&url, cx));
        if self.connection.base_url != url {
            self.config.model.clear();
            self.config.subagent_model.clear();
            self.config.role_models.clear();
            self.config.forget_summary_model();
            self.model_input.update(cx, |input, cx| input.set_text("", cx));
            self.provider.clear();
        }
        self.connection.api_key = self.key_input.read(cx).text().trim().to_string();
        self.connection.base_url = url.clone();
        self.config.gateway = url;
        self.editing = false;
        self.save_connection();
        if self.detecting {
            self.detect_again = true;
        } else {
            self.detect(cx);
        }
        cx.notify();
    }

    pub fn set_own_login(&mut self, own: bool, cx: &mut Context<Self>) {
        if self.own_login == own {
            return;
        }
        self.own_login = own;
        self.tested = None;
        self.picking = None;
        self.config.model.clear();
        self.config.subagent_model.clear();
        self.config.role_models.clear();
        self.config.forget_summary_model();
        self.model_input.update(cx, |input, cx| input.set_text("", cx));
        if own {
            self.config.gateway.clear();
            self.connection.base_url.clear();
            self.save_connection();
            self.check_login(cx);
        } else {
            self.config.gateway = launch::DEFAULT_GATEWAY.to_string();
            if !self.url_input.read(cx).text().is_empty() {
                self.connect(cx);
            }
        }
        cx.notify();
    }

    pub fn check_login(&mut self, cx: &mut Context<Self>) {
        // pi 的登录在 pi 自己那里，这里不查。
        if self.config.agent == "pi" {
            self.logged_in = None;
            return;
        }
        let Some(claude) = self.detection.as_ref().and_then(|detection| detection.claude.path.clone()) else { return };
        cx.spawn(async move |this, cx| {
            let logged_in = cx.background_executor().spawn(async move { launch::logged_in(&claude) }).await;
            let _ = this.update(cx, |this, cx| {
                this.logged_in = logged_in;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn test_model(&mut self, cx: &mut Context<Self>) {
        if self.testing {
            return;
        }
        (self.testing, self.tested) = (true, None);
        let (url, model) = (self.config.gateway.clone(), self.effective_model().to_string());
        cx.spawn(async move |this, cx| {
            let (asked_url, asked) = (url.clone(), model.clone());
            let result = cx.background_executor().spawn(async move { launch::test_model(&url, &model) }).await;
            let _ = this.update(cx, |this, cx| {
                this.testing = false;
                // 测试期间换了地址或模型：结果说的已经不是现在这一个。
                if this.config.gateway == asked_url && this.effective_model() == asked {
                    this.tested = Some(match result {
                        Ok(auth) => {
                            this.connection.auth = auth;
                            if let Some(detection) = &mut this.detection {
                                detection.gateway.auth = auth;
                            }
                            this.save_connection();
                            Ok(tf!("{asked} answers", "{asked} 可以用"))
                        }
                        Err(error) => Err(format!("{asked}: {error:#}")),
                    });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
