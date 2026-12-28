//! 任务管理：新建任务、查看运行状态、停止或恢复指定会话。

use crate::*;

impl Dashboard {
    pub fn run_page(&self, cx: &mut Context<Self>) -> Div {
        if self.routing.hosted() || self.routing.view.is_err(){
            return div().flex().flex_col().gap_5().child(title(t!("Run","运行"),t!("Check jobs before resubmitting.","重新提交前请先核对原任务。"))).child(self.route_card(false,cx))
        }
        let creating = self.runs.is_empty() || self.new_task;
        let mut head = div().flex().items_center().justify_between().gap_3().child(title(
            if creating { t!("New task", "新建任务") } else { t!("Tasks", "任务管理") },
            if creating { t!("Describe the port and choose its settings.", "写下移植目标，选择本次任务的运行方式。") }
            else { t!("Resume the same conversation with its original settings. The time limit starts over.", "继续会恢复原会话和原任务设置，时间上限重新计时。") },
        ));
        if !self.runs.is_empty() {
            head = head.child(pill("toggle-create", if creating { t!("Back to tasks", "返回任务列表") } else { t!("New task", "新建任务") }, !creating)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.new_task = !creating;
                    this.config.after.clear();
                    this.notice.clear();
                    cx.notify();
                })));
        }
        let page = div().flex().flex_col().gap_5().child(head).child(self.route_card(false,cx)).children(self.removal_outcome(cx));
        if !creating {
            let running = self.runs.iter().filter(|(_, state, ..)| *state == State::Running).count();
            let total = self.runs.len();
            let ended = total - running;
            let tabs = segmented([
                ("task-all", None, tf!("All {total}", "全部 {total}")),
                ("task-live", Some(true), tf!("Running {running}", "运行中 {running}")),
                ("task-ended", Some(false), tf!("Inactive {ended}", "未运行 {ended}")),
            ].map(|(id, filter, text)| segment(id, text, self.task_filter == filter).on_click(cx.listener(move |this, _, _, cx| {
                this.task_filter = filter;
                cx.notify();
            }))));
            return page.child(div().flex().items_center().gap_3().child(tabs)
                .child(div().flex_1().min_w_0())
                .child(mono(short_path(&self.workdir)).min_w_0().truncate())
                .child(pill("switch-dir", t!("Change folder…", "切换目录…"), false).on_click(cx.listener(|this, _, _, cx| this.choose_workdir(cx)))))
                .child(self.runs_card(cx));
        }
        #[cfg(windows)]
        let page = page.when(self.routing.local_build(), |page|page.child(note(t!(
            "Use a Linux worker for shell commands, isolated evaluation and benchmarks. WSL is optional.",
            "建议选择 Linux 执行机来运行 Shell 命令、隔离验收和性能测试。WSL 可选。"
        ), AMBER)));
        page.child(self.start_card(cx))
    }

    /// 试运行还是正式运行：两张可选的卡，后果写在卡上。
    fn mode_choice(&self, id: &'static str, mode: &'static str, name: &'static str, what: &'static str, color: u32, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = self.config.permission_mode == mode;
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(if active { TEXT } else { BORDER }))
            .bg(rgb(if active { CARD } else { BG }))
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).when(!active, |this| this.text_color(rgb(MUTED))).child(name))
            .child(note(what, if active { color } else { MUTED }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.config.permission_mode = mode.to_string();
                cx.notify();
            }))
    }

    /// 这次会用到哪些模型：头像后面跟模型名，用同一个模型的角色并在一起。
    fn models_line(&self) -> Div {
        let mut groups: Vec<(String, Vec<&'static str>)> = Vec::new();
        for role in std::iter::once("main").chain(launch::ROLES) {
            let model = if role == "main" { &self.config.model } else { self.config.model_of(role) };
            match groups.iter_mut().find(|(name, _)| name == model) {
                Some((_, roles)) => roles.push(role),
                None => groups.push((model.to_string(), vec![role])),
            }
        }
        div().flex().flex_wrap().items_center().gap_x_4().gap_y_2().children(groups.into_iter().map(|(model, roles)| {
            // 思考开没开、上下文多大，启动之前就要看得到。
            let how = self.detection.as_ref().filter(|detection| detection.gateway.reachable && self.config.tunable() && !model.is_empty()).map(|detection| muted(self.config.effective(detection, &model).text()));
            let name = match (model.is_empty(), self.own_login) {
                (false, _) => mono(model),
                (true, true) => muted(tf!("{}'s default", "{} 的默认模型", launch::agent_label(&self.config.agent))),
                (true, false) => note(t!("not chosen yet", "还没有选"), AMBER),
            };
            div().flex().items_center().gap_1().children(roles.into_iter().map(|role| cast::avatar(role, 24.))).child(div().pl_1().child(name).children(how))
        }))
    }

    fn start_card(&self, cx: &mut Context<Self>) -> Div {
        let limits = [("cap-1", 1.0, t!("1 hour", "1 小时")), ("cap-3", 3.0, t!("3 hours", "3 小时")), ("cap-8", 8.0, t!("8 hours", "8 小时")), ("cap-0", 0.0, t!("No limit", "不限"))];
        let limits = segmented(limits.map(|(id, hours, text)| {
            segment(id, text, self.config.max_hours == hours).on_click(cx.listener(move |this, _, _, cx| {
                this.config.max_hours = hours;
                cx.notify();
            }))
        }));
        // 减、数字、加：几个都行，没有上限。
        let step = |id: &'static str, label: &'static str, to: usize| {
            segment(id, label, false).on_click(cx.listener(move |this, _, _, cx| {
                this.config.parallel = to.max(1);
                cx.notify();
            }))
        };
        let parallel = self.config.parallel;
        let parallel = div()
            .flex()
            .items_center()
            .gap_3()
            .child(segmented([step("parallel-less", "−", parallel.saturating_sub(1)), segment("parallel", parallel.to_string(), true), step("parallel-more", "+", parallel + 1)]))
            .child(div().flex_1().min_w_0().child(muted(t!(
                "Up to this many are worked on side by side, each on its own git branch, and merged one at a time after a review. More finish sooner and use up the model quota faster.",
                "最多同时做这么多个，各在自己的 git 分支上，审查之后一个一个合并。数字越大越快，额度也用得越快。"
            ))));
        let approval = div().flex().flex_col().gap_1().child(segmented([("contract-auto", false, t!("Approved automatically", "自动批准")), ("contract-me", true, t!("Wait for me", "等我批准"))].map(|(id, mine, text)| {
            segment(id, text, self.config.confirm_contract == mine).on_click(cx.listener(move |this, _, _, cx| {
                this.config.confirm_contract = mine;
                cx.notify();
            }))
        })))
        .child(muted(if self.config.confirm_contract {
            t!("The run stops when the contract is drafted. Read it and the specs on the Documents page, change what you want, then approve it on the Decisions page.", "契约（做什么、做到什么程度）写好后停下，你在“文档”页看契约和规格，想改就改，再到“决定”页批准。")
        } else {
            t!("The contract says what is ported and how good it has to be. The run goes on as soon as it is drafted.", "契约写明做什么、做到什么程度。写好后不等你，直接往下做。")
        }));
        let with_pi = self.config.agent == "pi";
        let agents = div().flex().flex_col().gap_1().child(segmented(launch::AGENTS.map(|agent| {
            segment(if agent == "pi" { "agent-pi" } else { "agent-claude" }, launch::agent_label(agent), self.config.agent == agent).on_click(cx.listener(move |this, _, _, cx| this.set_agent(agent, cx)))
        })))
        .child(muted(if with_pi {
            t!("The open-source pi agent. The supervisor and each role run as separate pi processes; watch them on Agent activity.", "开源的 pi。监督者和每个角色各是一个独立的 pi 进程，在「Agent 活动」页看它们做什么。")
        } else {
            t!("Claude Code runs in its own terminal, which you can open and type into on Agent activity.", "Claude Code 在它自己的终端里运行，可以在「Agent 活动」页打开并输入。")
        }));
        let detection = self.detection.clone().unwrap_or_default();
        let problems = if self.detection.is_some() { self.config.problems(&detection) } else { vec![t!("still checking this computer", "正在检查这台电脑").to_string()] };
        let ready = problems.is_empty();
        let start = primary("start", t!("Start", "启动"), ready).when(ready, |this| this.on_click(cx.listener(|this, _, _, cx| this.start_run(cx))));
        let modes = div()
            .flex()
            .gap_2()
            .child(self.mode_choice(
                "perm-edits",
                "acceptEdits",
                if with_pi { t!("Trial run", "试运行") } else { t!("Ask me each time", "逐条确认") },
                if with_pi {
                    t!("pi reads and edits files and runs veriport commands. Every other command is refused, so nothing gets built or tested.", "pi 可以读写文件、运行 veriport 命令；其他命令一律拒绝，所以不会构建和测试。")
                } else {
                    t!("Review Claude Code’s requests on Agent activity. You can open the terminal there too.", "在「Agent 活动」页确认命令，也能随时打开实时终端。")
                },
                MUTED,
                cx,
            ))
            .child(self.mode_choice(
                "perm-bypass",
                "bypassPermissions",
                t!("On its own", "自动运行"),
                t!(
                    "The model runs any command without asking. Use it only in a directory and on a machine you are willing to hand over.",
                    "模型不经确认就能运行任何命令。只在你愿意交给它的目录和机器上用。"
                ),
                RED,
                cx,
            ));
        card()
            .p_5()
            .gap_4()
            .children(self.round_banner(cx))
            .child(div().text_size(px(16.)).child(self.request_input.clone()))
            .child(field(
                t!("Directory", "工作目录"),
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_h(px(32.))
                    .child(mono(short_path(&self.workdir)).min_w_0().truncate())
                    .child(pill("workdir", t!("Choose…", "选择…"), false).on_click(cx.listener(|this, _, _, cx| this.choose_workdir(cx)))),
            ))
            .child(field(
                t!("Models", "模型"),
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_h(px(32.))
                    .child(self.models_line().min_w_0())
                    .child(pill("to-models", t!("Change", "更改"), false).on_click(cx.listener(|this, _, _, cx| this.go(Tab::Models, cx)))),
            ))
            .child(field("Agent", agents))
            .child(field(t!("Mode", "方式"), modes))
            .child(field(t!("Contract", "契约"), approval))
            .child(field(t!("Time limit", "时间上限"), limits))
            .child(field(t!("Milestones at once", "同时做的里程碑"), parallel))
            .child(field(
                "",
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(start)
                    .child(div().flex_1().min_w_0().child(if ready {
                        muted(t!("Runs in the background and keeps going if you close this window.", "在后台运行，关掉这个窗口也会继续。"))
                    } else {
                        note(tf!("Cannot start yet: {}", "还不能启动：{}", problems.join(t!("; ", "；"))), AMBER)
                    })),
            ))
            .children(self.detection.iter().flat_map(Detection::warnings).map(|warning| field("", note(tf!("Note: {warning} (see the Setup page)", "注意：{warning}（见“环境”页）"), AMBER))))
            .children((!self.notice.is_empty()).then(|| field("", div().child(self.notice.clone()))))
    }

    /// 换一个 Agent 来做。用它自己的登录时，模型的写法两边不一样，所以清掉重选。
    fn set_agent(&mut self, agent: &'static str, cx: &mut Context<Self>) {
        if self.config.agent == agent {
            return;
        }
        self.config.agent = agent.to_string();
        if self.own_login {
            self.config.model.clear();
            self.config.subagent_model.clear();
            self.config.role_models.clear();
            self.config.forget_summary_model();
            self.model_input.update(cx, |input, cx| input.set_text("", cx));
            self.save_connection();
            self.check_login(cx);
        }
        cx.notify();
    }

    fn start_run(&mut self, cx: &mut Context<Self>) {
        let detection = self.detection.clone().unwrap_or_default();
        match launch::start(&self.workdir, &self.config, &detection) {
            Ok(run) => {
                self.config.after.clear();
                self.notice.clear();
                self.new_task = false;
                self.task_filter = None;
                remember_workdir(&run.workdir);
                self.refresh(false);
                // 直接去看它做什么。
                self.show_terminal(terminal::Target::Run(run.id), cx);
            }
            Err(error) => self.notice = tf!("Not started: {error:#}", "没有启动：{error:#}"),
        }
        cx.notify();
    }

    /// `strong`：这一页最主要的动作时用深色。任务列表里每一行都有它，就不用。
    pub fn resume_button(&self, run: &Run, strong: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let run = run.clone();
        let label = if run.config.permission_mode == "bypassPermissions" {
            t!("Resume automatically", "继续（自动运行）")
        } else {
            t!("Resume", "继续")
        };
        pill(gpui::SharedString::from(format!("resume-{}", run.id)), label, strong).on_click(cx.listener(move |this, _, _, cx| {
            let result = match &this.detection {
                None => Err(anyhow::anyhow!("{}", t!("Checking this computer. Try again shortly.", "环境检测中，请稍后再试。"))),
                Some(_) if this.own_login == run.config.via_gateway() => Err(anyhow::anyhow!("{}", t!(
                    "Switch back to the original login or gateway on Models.", "请先在“模型”页切回原任务的登录方式或网关。"
                ))),
                Some(detection) => launch::resume(&this.workdir, &run, detection),
            };
            match result {
                Ok(next) => {
                    this.new_task = false;
                    this.task_filter = None;
                    this.resume_error = None;
                    this.notice.clear();
                    this.refresh(false);
                    this.show_terminal(terminal::Target::Run(next.id), cx);
                }
                Err(error) => this.resume_error = Some((run.id.clone(), format!("{error:#}"))),
            }
            cx.notify();
        }))
    }

    pub fn resume_problem(&self, run: &Run) -> Option<Div> {
        self.resume_error.as_ref().filter(|(id, _)| id == &run.id).map(|(_, error)| note(error.clone(), RED))
    }

    /// 正在做的几步：同一个角色连着做的，只在第一行写它是谁。
    fn steps(&self, progress: &Progress) -> Option<Div> {
        const SHOWN: usize = 4;
        let skipped = progress.recent.len().saturating_sub(SHOWN);
        let home = std::env::home_dir().map(|dir| dir.display().to_string()).filter(|dir| !dir.is_empty());
        let mut last = None;
        let rows: Vec<Div> = progress
            .recent
            .iter()
            .zip(&progress.who)
            .skip(skipped)
            .map(|(text, key)| {
                let persona = (!key.is_empty()).then(|| cast::persona(key));
                let mut text = match persona {
                    // 行首的称呼由头像代替。核心库写的是 actor_label 给的称呼，后面英文跟两个空格，中文跟一个全角空格。
                    Some(persona) => text
                        .strip_prefix(events::actor_label(key).as_str())
                        .or_else(|| text.strip_prefix(persona.name()))
                        .map(|rest| rest.trim_start_matches(['　', ' ']))
                        .unwrap_or(text)
                        .to_string(),
                    None => text.clone(),
                };
                if let Some(home) = &home {
                    text = text.replace(&format!("{}/", self.workdir.display()), "").replace(home.as_str(), "~");
                }
                let same = last == Some(key);
                last = Some(key);
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_none().w(px(132.)).h(px(22.)).flex().items_center().gap_2().children(persona.filter(|_| !same).map(|persona| {
                        div().flex().items_center().gap_2().child(cast::avatar(persona.key, 18.)).child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(persona.name()))
                    })))
                    .child(one_line(muted(text).flex_1()).mr_3())
            })
            .collect();
        (!rows.is_empty()).then(|| div().px_3().py_2().rounded(px(8.)).bg(rgb(BG)).flex().flex_col().gap(px(2.)).children(rows))
    }

    /// 一个任务一张卡：任务和状态在上，动作在下。
    fn task_card(&self, index: usize, run: &Run, state: State, progress: &Progress, attempts: usize, cx: &mut Context<Self>) -> Div {
        let running = state == State::Running;
        let target = terminal::Target::Run(run.id.clone());
        let waiting = running && self.terminal.target.as_ref() == Some(&target) && self.terminal.needs_attention(cx);
        let status = if waiting { badge(t!("Review", "待确认"), AMBER) } else { badge(state.label(), run_color(state)) };
        let round = Some(self.reviews.round(&run.id)).filter(|round| *round > 1).map(|round| badge(tf!("Round {round}", "第 {round} 轮"), GRAY));
        let top = div()
            .flex()
            .items_start()
            .gap_2()
            .child(status.mt(px(2.)))
            .children(round.map(|round| round.mt(px(2.))))
            .child(clamped(div().flex_1(), 2).mr_3().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(run.config.request.clone()))
            .child(div().flex_none().pl_2().text_color(rgb(if running { BLUE } else { MUTED })).child(run.elapsed_text()));

        let started = run.started_at.get(..16).unwrap_or(&run.started_at).replace('T', " ");
        let model = if run.config.model.is_empty() { t!("Default model", "默认模型") } else { &run.config.model };
        let agent = launch::agent_label(&run.config.agent);
        let mode = match (run.config.permission_mode == "bypassPermissions", run.config.agent == "pi") {
            (true, _) => t!("Automatic", "自动运行"),
            (false, true) => t!("Trial run", "试运行"),
            (false, false) => t!("Ask first", "逐条确认"),
        };
        let cap = run.config.max_hours;
        let limit = if cap > 0.0 { tf!("limit {cap} h", "上限 {cap} 小时") } else { t!("No limit", "不限时").to_string() };
        let again = if attempts > 1 { tf!("  ·  Run {attempts}", "  ·  第 {attempts} 次运行") } else { String::new() };
        let facts = muted(format!("{started}{again}  ·  {agent}  ·  {model}  ·  {mode}  ·  {limit}")).truncate();

        let mut actions = div().flex().flex_wrap().items_center().gap_1();
        if running {
            actions = actions.child(pill(("watch", index), t!("Watch", "看进展"), false).mr_1().on_click(cx.listener(move |this, _, _, cx| {
                this.show_terminal(target.clone(), cx);
                cx.notify();
            })));
        } else {
            actions = actions
                .children(run.resumable().then(|| self.resume_button(run, false, cx).mr_1()))
                .child(quiet(("watch", index), t!("Log", "看记录")).on_click(cx.listener(move |this, _, _, cx| {
                this.show_terminal(target.clone(), cx);
                cx.notify();
            })));
        }
        if let Some(project) = self.projects.get(&run.id).cloned() {
            actions = actions.child(quiet(("open", index), t!("Results", "看结果")).on_click(cx.listener(move |this, _, _, cx| {
                this.tab = Tab::Overview;
                this.show_project(project.clone(), cx);
            })));
        }
        if !running {
            actions = actions.children(self.review_buttons(run, cx));
        }
        actions = actions.child(div().flex_1()).child(if running { self.stop_button(("stop", index), run.clone(), cx) } else { self.remove_button(run, cx) });

        // 自己停下的（包括到了时间上限）不是出错。
        let ink = if run_color(state) == GRAY { AMBER } else { RED };
        card()
            .child(top)
            .child(facts)
            .children(self.resume_problem(run))
            .children(running.then(|| self.steps(progress)).flatten())
            .children(progress.result.as_ref().map(|result| clamped(div(), 4).text_color(rgb(GRAY)).child(result.clone())))
            .children((matches!(state, State::Failed(_) | State::Lost) && !progress.errors.is_empty()).then(|| note(progress.errors.clone(), ink)))
            .children((!running).then(|| self.review_card(run, cx)).flatten())
            .child(actions.pt_1())
            .children(self.removal_card(run, cx))
    }

    fn runs_card(&self, cx: &mut Context<Self>) -> Div {
        let shown = self.runs.iter().enumerate().filter(|(_, (_, state, ..))| self.task_filter.is_none_or(|active| active == (*state == State::Running)));
        let cards: Vec<Div> = shown.map(|(index, (run, state, progress, attempts))| self.task_card(index, run, *state, progress, *attempts, cx)).collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(cards.is_empty().then(|| muted(t!("No matching tasks.", "没有符合条件的任务。"))))
            .children(cards)
            .child(muted(tf!("Line-by-line logs are in {}", "逐条记录在 {}", short_path(&self.workdir.join(launch::RUNS_DIR)))))
    }
}
