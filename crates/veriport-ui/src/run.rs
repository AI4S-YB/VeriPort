//! “运行”页：写一句话，启动一次移植；下面是这个目录里的历次运行。

use crate::*;

impl Dashboard {
    pub fn run_page(&self, cx: &mut Context<Self>) -> Div {
        let page = div()
            .flex()
            .flex_col()
            .gap_5()
            .child(title(t!("Run", "运行"), t!("Say in one sentence what to port. VeriPort's agents do the rest and you watch.", "用一句话说清楚要移植什么，剩下的由各个角色去做，你来监督。")));
        #[cfg(windows)]
        let page = page.child(note(t!(
            "Windows preview · Use native Claude Code here. For evaluation and benchmarks, use Linux or WSL. Windows has no evaluation sandbox.",
            "Windows 实验版支持原生 Claude Code。评估和性能测试请在 Linux 或 WSL 中运行，原生 Windows 暂无评估沙箱。"
        ), AMBER));
        // 有运行时先看运行；第一次用时配置在前。
        if self.runs.is_empty() {
            page.child(self.start_card(cx))
        } else if self.runs.iter().any(|(_, state, _)| *state == State::Running) {
            page.child(self.runs_card(cx)).child(self.start_card(cx))
        } else {
            page.child(self.start_card(cx)).child(self.runs_card(cx))
        }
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
            let name = match (model.is_empty(), self.own_login) {
                (false, _) => mono(model),
                (true, true) => muted(t!("Claude Code's default", "Claude Code 的默认模型")),
                (true, false) => note(t!("not chosen yet", "还没有选"), AMBER),
            };
            div().flex().items_center().gap_1().children(roles.into_iter().map(|role| cast::avatar(role, 24.))).child(div().pl_1().child(name))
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
                t!("Ask me each time", "逐条确认"),
                t!("Claude Code asks in the terminal before it runs a command. Stay at the computer.", "每次要运行命令，Claude Code 都在终端里问你。需要你守在电脑前。"),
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
            .child(field(t!("Mode", "方式"), modes))
            .child(field(t!("Contract", "契约"), approval))
            .child(field(t!("Time limit", "时间上限"), limits))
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

    fn start_run(&mut self, cx: &mut Context<Self>) {
        let detection = self.detection.clone().unwrap_or_default();
        match launch::start(&self.workdir, &self.config, &detection) {
            Ok(run) => {
                self.notice.clear();
                remember_workdir(&run.workdir);
                self.refresh(false);
                // 直接去看它做什么。
                self.show_terminal(terminal::Target::Run(run.id), cx);
            }
            Err(error) => self.notice = tf!("Not started: {error:#}", "没有启动：{error:#}"),
        }
        cx.notify();
    }

    fn runs_card(&self, cx: &mut Context<Self>) -> Div {
        let mut list = panel();
        for (index, (run, state, progress)) in self.runs.iter().enumerate() {
            let running = *state == State::Running;
            let target = terminal::Target::Run(run.id.clone());
            let mut top = div()
                .flex()
                .items_center()
                .gap_2()
                .child(badge(state.label(), run_color(*state)))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(run.config.request.clone()))
                .child(muted(run.elapsed_text()).flex_none());
            if running {
                top = top.child(self.stop_button(("stop", index), run.clone(), cx));
            }
            top = top.child(pill(("watch", index), if running { t!("Watch", "看进展") } else { t!("Log", "看记录") }, false).on_click(cx.listener(move |this, _, _, cx| {
                this.show_terminal(target.clone(), cx);
                cx.notify();
            })));
            if let Some(project) = run.project() {
                top = top.child(pill(("open", index), t!("Results", "看结果"), false).on_click(cx.listener(move |this, _, _, cx| {
                    this.dir = project.clone();
                    this.desk.clear();
                    this.tab = Tab::Overview;
                    this.refresh(true);
                    cx.notify();
                })));
            }
            let mut body = div().flex_1().min_w_0().flex().flex_col().gap(px(6.)).child(top);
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
            list = list.child(line(index == 0).child(body));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(t!("Runs in this directory", "这个目录里的运行")))
            .child(list)
            .child(muted(tf!("Line-by-line logs are in {}", "逐条记录在 {}", short_path(&self.workdir.join(launch::RUNS_DIR)))))
    }
}
