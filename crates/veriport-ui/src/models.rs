//! “模型”页：接上模型服务，再决定每个角色用哪个模型。

use crate::*;


impl Dashboard {
    /// 正在选的那一个现在是什么模型；角色没有单独选时为空。
    pub fn picked_model(&self) -> &str {
        match self.picking {
            None => &self.config.model,
            Some(launch::NARRATOR) => &self.config.summary_model,
            Some(role) => self.config.role_models.get(role).unwrap_or(&self.config.subagent_model),
        }
    }

    /// 正在选的那一个实际会用的模型。
    pub fn effective_model(&self) -> &str {
        match self.picking {
            None => &self.config.model,
            Some(launch::NARRATOR) => self.config.narrator_model().unwrap_or_default(),
            Some(role) => self.config.model_of(role),
        }
    }

    /// 选定主会话或正在选的那个角色的模型并记住；角色选空表示同主会话。
    pub fn pick_model(&mut self, model: String, cx: &mut Context<Self>) {
        self.config.pick(self.picking, model);
        self.tested = None;
        self.save_connection();
        cx.notify();
    }

    /// 把输入框里的字换成正在选的那一个的模型。
    fn show_picked(&mut self, cx: &mut Context<Self>) {
        // “不汇报”不是模型名，不放进输入框。
        let model = Some(self.picked_model()).filter(|model| *model != launch::NO_SUMMARY).unwrap_or_default().to_string();
        self.model_input.update(cx, |input, cx| input.set_text(&model, cx));
        cx.notify();
    }

    pub fn models_page(&self, cx: &mut Context<Self>) -> Div {
        let detection = self.detection.clone().unwrap_or_default();
        let chosen = self.own_login || detection.gateway.reachable || !self.config.model.is_empty();
        let ready = self.models_ready() == Some(true);
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(title(t!("Models", "模型"), t!("Connect a model service, then decide who uses which model.", "先接上模型服务，再决定谁用哪个模型。")))
            .child(self.connection_card(cx))
            .children(chosen.then(|| self.roster(&detection, cx)))
            .children(ready.then(|| {
                div().flex().child(primary("models-next", t!("Next: start a port", "下一步：启动移植"), true).on_click(cx.listener(|this, _, _, cx| this.go(Tab::Launch, cx))))
            }))
    }

    /// 左边是监督者、七个角色和写进度汇报的，右边是选中的那一个可以用的模型。
    fn roster(&self, detection: &Detection, cx: &mut Context<Self>) -> Div {
        let mut team = div().flex_none().w(px(284.)).flex().flex_col().p(px(8.)).gap(px(2.)).border_r_1().border_color(rgb(BORDER));
        for (index, role) in std::iter::once(None).chain(launch::ROLES.into_iter().map(Some)).chain((!self.own_login).then_some(Some(launch::NARRATOR))).enumerate() {
            let persona = cast::persona(role.unwrap_or("main"));
            let own = match role {
                None => &self.config.model,
                Some(launch::NARRATOR) => &self.config.summary_model,
                Some(role) => self.config.role_models.get(role).unwrap_or(&self.config.subagent_model),
            };
            let model = match (own.is_empty(), role) {
                (false, Some(launch::NARRATOR)) if own == launch::NO_SUMMARY => muted(t!("off", "不汇报")),
                (false, _) => mono(own.clone()).text_color(rgb(TEXT)),
                (true, Some(_)) => muted(t!("same as the supervisor", "同监督者")),
                (true, None) if self.own_login => muted(tf!("{}'s default", "{} 的默认模型", launch::agent_label(&self.config.agent))),
                (true, None) => note(t!("choose a model", "请选一个模型"), AMBER),
            };
            let active = self.picking == role;
            team = team.child(
                div()
                    .id(("role", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .p(px(7.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .map(|this| if active { this.bg(rgb(cast::tint(persona.color, 0.10))) } else { this.hover(|this| this.bg(rgb(BG))) })
                    .child(cast::avatar(persona.key, 24.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::SEMIBOLD).when(active, |this| this.text_color(rgb(persona.color))).child(persona.name()))
                            .child(model.truncate()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.picking = role;
                        this.tested = None;
                        this.show_picked(cx);
                    })),
            );
        }
        panel().flex_row().child(team).child(self.picker(detection, cx))
    }

    fn picker(&self, detection: &Detection, cx: &mut Context<Self>) -> Div {
        let persona = cast::persona(self.picking.unwrap_or("main"));
        let picked = self.picked_model();
        let mut options = div().id("models").flex().flex_col().gap(px(2.)).max_h(px(236.)).overflow_y_scroll();
        let option = |id: (&'static str, usize), label: Div, chosen: bool, value: String, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .px_2()
                .py(px(5.))
                .rounded(px(7.))
                .cursor_pointer()
                .map(|this| if chosen { this.bg(rgb(FIELD)) } else { this.hover(|this| this.bg(rgb(BG))) })
                .child(
                    div()
                        .flex_none()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if chosen { TEXT } else { FAINT }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(chosen.then(|| div().size(px(8.)).rounded_full().bg(rgb(TEXT)))),
                )
                .child(label.flex_1().min_w_0().truncate())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_model(value.clone(), cx);
                    this.show_picked(cx);
                }))
        };
        let inherit = match self.picking {
            Some(_) if self.config.model.is_empty() => Some(div().child(t!("Same as the supervisor", "同监督者"))),
            Some(_) => Some(div().child(tf!("Same as the supervisor ({})", "同监督者（{}）", self.config.model))),
            None => self.own_login.then(|| div().child(tf!("{}'s default", "{} 的默认模型", launch::agent_label(&self.config.agent)))),
        };
        if let Some(label) = inherit {
            options = options.child(option(("inherit", 0), label, picked.is_empty(), String::new(), cx));
        }
        if self.picking == Some(launch::NARRATOR) {
            let off = launch::NO_SUMMARY;
            options = options.child(option(("no-summary", 0), div().child(t!("No progress reports", "不汇报")), picked == off, off.to_string(), cx));
        }

        let mut filter = None;
        let with_pi = self.config.agent == "pi";
        if self.own_login && with_pi {
            // pi 自己登录了哪些服务、有哪些模型，VeriPort 不去读：照 pi 的写法填。
            options = options.child(div().px_2().py(px(5.)).child(muted(t!(
                "Type the model the way pi names it, provider/id; `pi --list-models` lists what your sign-in offers.",
                "按 pi 的写法填模型：服务方/模型名。`pi --list-models` 会列出你登录的服务提供哪些模型。"
            ))));
        } else if self.own_login {
            for (index, alias) in launch::ALIASES.into_iter().enumerate() {
                options = options.child(option(("alias", index), mono(alias), picked == alias, alias.to_string(), cx));
            }
        } else {
            let all = providers(detection);
            let models = &detection.gateway.models;
            // 输入框里的字不是列表里的某个模型时，拿它来筛选。
            let typed = self.model_input.read(cx).text().trim().to_lowercase();
            let searching = !typed.is_empty() && !models.iter().any(|model| model.id.to_lowercase() == typed);
            // 只有一家时不用分；筛选时跨所有提供方找。
            filter = (all.len() > 1 && !searching).then(|| {
                segmented(all.iter().enumerate().map(|(index, provider)| {
                    let target = provider.clone();
                    let count = models.iter().filter(|model| provider_of(&model.id) == provider).count();
                    segment(("provider", index), format!("{provider} {count}"), &self.provider == provider).on_click(cx.listener(move |this, _, _, cx| {
                        this.provider = target.clone();
                        cx.notify();
                    }))
                }))
            });
            for (index, model) in models.iter().enumerate() {
                let shown = if searching { model.id.to_lowercase().contains(&typed) } else { provider_of(&model.id) == self.provider };
                if !shown {
                    continue;
                }
                if model.blocked {
                    options = options.child(div().flex_none().px_2().py(px(5.)).pl(px(34.)).opacity(0.5).child(mono(tf!("{} (excluded)", "{}（已排除）", model.id))));
                    continue;
                }
                options = options.child(option(("model", index), mono(model.id.clone()), picked == model.id, model.id.clone(), cx));
            }
        }

        let model = self.effective_model().to_string();
        let separate = !self.config.role_models.is_empty() || !self.config.subagent_model.is_empty();
        let mut actions = div().flex().flex_wrap().items_center().gap_2();
        if !self.own_login {
            let ready = !model.is_empty() && !self.testing;
            let label = if self.testing { t!("Testing…", "测试中…") } else { t!("Test this model", "测试这个模型") };
            actions = actions.child(pill("test-model", label, false).when(!ready, |this| this.opacity(0.5)).when(ready, |this| this.on_click(cx.listener(|this, _, _, cx| this.test_model(cx)))));
        }
        if self.picking.is_some_and(|role| role != launch::NARRATOR) && !picked.is_empty() {
            actions = actions.child(pill("roles-all", t!("Use it for all seven roles", "七个角色都用它"), false).on_click(cx.listener(move |this, _, _, cx| {
                this.config.subagent_model.clear();
                this.config.role_models = launch::ROLES.iter().map(|role| (role.to_string(), model.clone())).collect();
                this.save_connection();
                cx.notify();
            })));
        }
        if separate {
            actions = actions.child(pill("roles-main", t!("Everyone same as the supervisor", "全部改回同监督者"), false).on_click(cx.listener(|this, _, _, cx| {
                this.config.role_models.clear();
                this.config.subagent_model.clear();
                this.save_connection();
                this.show_picked(cx);
            })));
        }
        let result = match &self.tested {
            Some(Ok(text)) => Some(note(format!("✓ {text}"), GREEN)),
            Some(Err(text)) => Some(note(format!("✗ {text}"), RED)),
            None => None,
        };
        div()
            .flex_1()
            .min_w_0()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(cast::avatar(persona.key, 36.))
                    .child(div().flex_1().min_w_0().child(heading(persona.name())).child(muted(persona.duty()))),
            )
            .children(filter)
            .children((!self.own_login || with_pi).then(|| self.model_input.clone()))
            .child(options)
            .child(actions)
            .children(result)
            .children(self.tuning_block(detection, cx))
    }

    /// 选中的模型怎样运行：思考档位、上下文、单次输出。改动对用这个模型的所有角色有效。
    fn tuning_block(&self, detection: &Detection, cx: &mut Context<Self>) -> Option<Div> {
        let model = self.effective_model().to_string();
        if self.own_login || self.picking == Some(launch::NARRATOR) || model.is_empty() {
            return None;
        }
        let block = div().flex().flex_col().gap_2().pt_3().border_t_1().border_color(rgb(BORDER));
        if !self.config.tunable() {
            return Some(block.child(muted(t!("With Claude Code, thinking and context size are up to Claude Code.", "用 Claude Code 时，思考和上下文大小由 Claude Code 决定。"))));
        }
        // 没连上时不知道模型的能力，显示保守值会让人以为它真的不能思考。
        if !detection.gateway.reachable {
            return Some(block.child(muted(t!("How this model runs is shown once the model service is connected.", "连上模型服务后，这里显示这个模型怎么运行。"))));
        }
        let (rows, unknown) = self.config.tuning_rows(detection, &model);
        let block = block
            .child(div().font_weight(FontWeight::SEMIBOLD).child(t!("How this model runs", "这个模型怎么运行")))
            .child(muted(tf!("{model}: applies to every role that uses it, from the next run on.", "{model}：对用它的每个角色都有效，从下一次运行开始。")));
        let block = rows.into_iter().fold(block, |block, row| {
            let key = row.key;
            let choices = segmented(row.choices.into_iter().enumerate().map(|(index, choice)| {
                let (model, value) = (model.clone(), choice.value);
                segment((key, index), choice.label, choice.chosen).on_click(cx.listener(move |this, _, _, cx| {
                    if let Err(error) = this.config.tune(&model, key, &value) {
                        this.tested = Some(Err(format!("{error:#}")));
                    }
                    this.save_connection();
                    cx.notify();
                }))
            }));
            block.child(field(row.name, choices))
        });
        Some(block.children(unknown.map(|text| note(text, AMBER))))
    }

    fn connection_card(&self, cx: &mut Context<Self>) -> Div {
        let detection = self.detection.clone().unwrap_or_default();
        let gateway = &detection.gateway;
        // 连上之后收成一行，要改时再展开。
        if !self.own_login && !self.editing && (gateway.reachable || (self.detecting && !self.connection.base_url.is_empty())) {
            let (ok, text) = match (self.detecting, gateway.models.len()) {
                (true, _) => (None, t!("Connecting…", "正在连接…").to_string()),
                (_, 0) => (None, tf!("Reachable; {}", "地址能访问；{}", gateway.problem)),
                (_, count) => (Some(true), tf!("Connected, {count} models", "已连接，{count} 个模型")),
            };
            return panel().child(
                line(true)
                    .child(mark(ok))
                    .child(div().flex_1().min_w_0().child(mono(self.config.gateway.clone()).truncate()).child(muted(text)))
                    .child(pill("edit-connection", t!("Change", "更改"), false).on_click(cx.listener(|this, _, _, cx| {
                        this.editing = true;
                        cx.notify();
                    }))),
            );
        }
        let mode = segmented([
            segment("via-gateway", t!("Base URL and API key", "Base URL 和 API Key"), !self.own_login).on_click(cx.listener(|this, _, _, cx| this.set_own_login(false, cx))),
            segment("via-login", if self.config.agent == "pi" { t!("pi's own sign-in", "pi 自己的登录") } else { t!("Claude account", "Claude 账号") }, self.own_login).on_click(cx.listener(|this, _, _, cx| this.set_own_login(true, cx))),
        ]);
        let mut body = card().gap_4().child(field(t!("Connect with", "连接方式"), mode));
        if self.own_login {
            return body.child(field(t!("Account", "账号"), self.login_row(&detection, cx)));
        }
        let url = self.url_input.read(cx).text().to_string();
        let connected = !self.connection.base_url.is_empty() || gateway.reachable;
        let state = if self.detecting {
            Some((MUTED, t!("Connecting…", "正在连接…").to_string()))
        } else if !connected {
            None
        } else if !gateway.reachable {
            Some((RED, tf!("Not connected: {}", "没有连上：{}", gateway.problem)))
        } else {
            Some((GREEN, t!("Connected", "已连接").to_string()))
        };
        body = body
            .child(field(
                "Base URL",
                div().flex().flex_col().gap_1().child(self.url_input.clone()).child(muted(t!(
                    "The address your provider gives for Claude Code (Anthropic Messages API).",
                    "服务方给 Claude Code 用的地址（兼容 Anthropic Messages 接口）。"
                ))).children(launch::sends_key_in_clear(&url).then(|| note(t!(
                    "This is plain http to another machine: the key and everything the model reads travel unencrypted.",
                    "这是连到另一台机器的明文 http：密钥和模型读到的内容在路上都没有加密。"
                ), RED))),
            ))
            .child(field(
                "API Key",
                div().flex().flex_col().gap_1().child(self.key_input.clone()).child(muted(t!(
                    "Stored on this computer, readable only by you, and sent only to the address above.",
                    "存在本机，只有你本人可读，只会发给上面这个地址。"
                ))),
            ))
            .child(field(
                "",
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(primary("connect", t!("Save and connect", "保存并连接"), true).on_click(cx.listener(|this, _, _, cx| this.connect(cx))))
                    .children(state.map(|(color, text)| div().flex_1().min_w_0().text_color(rgb(color)).child(text))),
            ));
        body
    }

    fn login_row(&self, detection: &Detection, cx: &mut Context<Self>) -> Div {
        if self.config.agent == "pi" {
            return div().pt(px(6.)).child(muted(t!(
                "pi uses the services you signed in to in pi itself (run `pi`, then /login). VeriPort neither reads nor changes that sign-in.",
                "pi 用你在 pi 里登录的服务（运行 `pi`，输入 /login）。VeriPort 不读取也不改动这份登录。"
            )));
        }
        let Some(claude) = detection.claude.path.clone() else {
            return div().pt(px(6.)).child(t!("Install Claude Code on the Setup page first.", "先到“环境”页安装 Claude Code。"));
        };
        let (color, text) = match self.logged_in {
            Some(true) => (GREEN, t!("Signed in", "已登录")),
            Some(false) => (AMBER, t!("Not signed in", "还没有登录")),
            None => (MUTED, t!("Checking…", "正在检查…")),
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(32.))
            .child(div().text_color(rgb(color)).child(text))
            .children((self.logged_in == Some(false)).then(|| {
                primary("login", t!("Sign in in the browser", "在浏览器里登录"), true).on_click(cx.listener(move |this, _, _, cx| {
                    let claude = claude.clone();
                    this.start_job(cx, move |job| veriport_core::setup::login(&claude, job));
                }))
            }))
    }
}

/// 模型编号里斜杠前的部分；没有斜杠的归在“其他”。
pub fn provider_of(model: &str) -> &str {
    model.split_once('/').map_or(other_provider(), |(provider, _)| provider)
}

/// 有哪些提供方，按出现顺序去重。
pub fn providers(detection: &Detection) -> Vec<String> {
    let mut providers: Vec<String> = Vec::new();
    for model in &detection.gateway.models {
        let provider = provider_of(&model.id).to_string();
        if !providers.contains(&provider) {
            providers.push(provider);
        }
    }
    providers
}
