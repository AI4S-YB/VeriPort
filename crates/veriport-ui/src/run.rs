//! 任务管理：新建任务、查看运行状态、停止或恢复指定会话。

use crate::*;

impl Dashboard {
    pub fn run_page(&self, cx: &mut Context<Self>) -> Div {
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
        let page = div().flex().flex_col().gap_5().child(head).children(self.removal_outcome(cx));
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
        let page = page.child(note(t!(
            "Windows preview · Use native Claude Code here. For evaluation and benchmarks, use Linux or WSL. Windows has no evaluation sandbox.",
            "Windows 实验版支持原生 Claude Code。评估和性能测试请在 Linux 或 WSL 中运行，原生 Windows 暂无评估沙箱。"
        ), AMBER));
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
            t!("The run stops when the contract is drafted. You read it and approve it on the Decisions page.", "契约（做什么、做到什么程度）写好后停下，你在“决定”页看过再批准。")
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

    pub fn resume_button(&self, run: &Run, cx: &mut Context<Self>) -> Stateful<Div> {
        let run = run.clone();
        let label = if run.config.permission_mode == "bypassPermissions" {
            t!("Resume automatically", "继续（自动运行）")
        } else {
            t!("Resume", "继续")
        };
        pill(gpui::SharedString::from(format!("resume-{}", run.id)), label, true).on_click(cx.listener(move |this, _, _, cx| {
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

    fn runs_card(&self, cx: &mut Context<Self>) -> Div {
        let mut list = panel();
        let mut first = true;
        for (index, (run, state, progress, attempts)) in self.runs.iter().enumerate() {
            if self.task_filter.is_some_and(|active| active != (*state == State::Running)) {
                continue;
            }
            let running = *state == State::Running;
            let target = terminal::Target::Run(run.id.clone());
            let mut top = div()
                .flex()
                .items_center()
                .gap_2()
                .child(if running && self.terminal.target.as_ref() == Some(&target) && self.terminal.needs_attention(cx) {
                    badge(t!("Review", "待确认"), AMBER)
                } else { badge(state.label(), run_color(*state)) })
                .children(Some(self.reviews.round(&run.id)).filter(|round| *round > 1).map(|round| badge(tf!("Round {round}", "第 {round} 轮"), BLUE)))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(run.config.request.clone()))
                .child(muted(run.elapsed_text()).flex_none());
            if running {
                top = top.child(self.stop_button(("stop", index), run.clone(), cx));
            } else if run.resumable() {
                top = top.child(self.resume_button(run, cx));
            }
            top = top.child(pill(("watch", index), if running { t!("Watch", "看进展") } else { t!("Log", "看记录") }, false).on_click(cx.listener(move |this, _, _, cx| {
                this.show_terminal(target.clone(), cx);
                cx.notify();
            })));
            if let Some(project) = self.projects.get(&run.id).cloned() {
                top = top.child(pill(("open", index), t!("Results", "看结果"), false).on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = Tab::Overview;
                    this.show_project(project.clone(), cx);
                })));
            }
            if !running {
                top = top.children(self.review_buttons(run, cx)).child(self.remove_button(run, cx));
            }
            let mut body = div().flex_1().min_w_0().flex().flex_col().gap(px(6.)).child(top);
            let started = run.started_at.get(..16).unwrap_or(&run.started_at).replace('T', " ");
            let model = if run.config.model.is_empty() { t!("Default model", "默认模型") } else { &run.config.model };
            let agent = launch::agent_label(&run.config.agent);
            let mode = match (run.config.permission_mode == "bypassPermissions", run.config.agent == "pi") {
                (true, _) => t!("Automatic", "自动运行"),
                (false, true) => t!("Trial run", "试运行"),
                (false, false) => t!("Ask first", "逐条确认"),
            };
            let cap = run.config.max_hours;
            let limit = if cap > 0.0 { tf!("{cap} h", "{cap} 小时") } else { t!("No limit", "不限时").to_string() };
            body = body.child(muted(tf!(
                "{started}  ·  Run {attempts}  ·  {agent}  ·  {model}  ·  {mode}  ·  {limit}",
                "{started}  ·  第 {attempts} 次运行  ·  {agent}  ·  {model}  ·  {mode}  ·  {limit}"
            )).truncate()).children(self.resume_problem(run));
            // 正在运行的列出最近几步，结束了的只留结论。
            let recent = progress.recent.iter().zip(&progress.who).skip(if running { 0 } else { progress.recent.len() });
            for (text, key) in recent {
                let persona = (!key.is_empty()).then(|| cast::persona(key));
                let text = match persona {
                    // 行首的称呼由头像代替。核心库写的是 actor_label 给的称呼，后面英文跟两个空格，中文跟一个全角空格。
                    Some(persona) => text
                        .strip_prefix(events::actor_label(key).as_str())
                        .or_else(|| text.strip_prefix(persona.name()))
                        .map(|rest| rest.trim_start_matches(['　', ' ']))
                        .unwrap_or(text)
                        .to_string(),
                    None => text.clone(),
                };
                body = body.child(div().flex().items_center().gap_2().children(persona.map(cast::chip)).child(muted(text).flex_1().min_w_0().truncate()));
            }
            if let Some(result) = &progress.result {
                body = body.child(muted(result.clone()));
            }
            if matches!(state, State::Failed(_) | State::Lost) && !progress.errors.is_empty() {
                body = body.child(note(progress.errors.clone(), RED));
            }
            if !running {
                body = body.children(self.review_card(run, cx));
            }
            body = body.children(self.removal_card(run, cx));
            list = list.child(line(first).child(body));
            first = false;
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(first.then(|| muted(t!("No matching tasks.", "没有符合条件的任务。"))))
            .child(list)
            .child(muted(tf!("Line-by-line logs are in {}", "逐条记录在 {}", short_path(&self.workdir.join(launch::RUNS_DIR)))))
    }
}
