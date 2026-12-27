//! “决定”页：只能由研究者本人做的决定，和 `veriport decide`、`veriport approve` 是同一件事。
//!
//! 每个决定分两步：先选，再点“记录”。写哪个名字由研究者自己填，不替他猜。
//! 这里没有能从命令行触发的入口：Agent 不能借启动界面来做决定。

use gpui::SharedString;
use veriport_core::decide::{self as core, Draft, Item};
use veriport_core::rulings::Kind;

use crate::*;

/// 正在做的决定。
#[derive(Clone, PartialEq, Eq)]
struct Pick {
    id: String,
    /// 选中的选项；空表示自己写。
    choice: String,
}

pub struct Desk {
    items: Vec<Item>,
    draft: Option<Draft>,
    /// 规格 Agent 正在写契约，这时候批准会锁住半份草案。
    drafting: bool,
    problem: String,
    pick: Option<Pick>,
    name: Entity<TextInput>,
    answer: Entity<TextInput>,
    note: Entity<TextInput>,
    /// 展开了原文的记录，和它的内容。
    reading: Option<(String, SharedString)>,
    /// 上一次点“记录”或“批准”的结果。
    outcome: Option<Result<String, String>>,
}

impl Desk {
    pub fn new(cx: &mut Context<Dashboard>) -> Self {
        let name = cx.new(|cx| TextInput::new(&prefs::researcher(), false, || t!("Your name, recorded with every decision", "你的名字，会和每个决定记在一起"), cx));
        let answer = cx.new(|cx| TextInput::new("", false, || t!("Write what you decide", "写下你的决定"), cx));
        let note = cx.new(|cx| TextInput::new("", false, || t!("Reason (optional)", "理由（可以不写）"), cx));
        for input in [&name, &answer, &note] {
            cx.subscribe(input, |_, _, _, cx| cx.notify()).detach();
        }
        Self { items: Vec::new(), draft: None, drafting: false, problem: String::new(), pick: None, name, answer, note, reading: None, outcome: None }
    }

    /// 换了项目：没做完的选择不带过去。
    pub fn clear(&mut self) {
        (self.pick, self.reading, self.outcome) = (None, None, None);
    }

    /// 还有几件事等着决定。
    pub fn waiting(&self) -> usize {
        self.items.iter().filter(|item| item.ruling.is_none()).count() + usize::from(self.draft.is_some() && !self.drafting)
    }
}

impl Dashboard {
    /// 当前项目正在进行的运行。
    pub fn live_run(&self) -> Option<&Run> {
        let here = self.dir.canonicalize().ok();
        self.runs.iter().find(|(run, state, ..)| *state == State::Running && self.projects.get(&run.id).and_then(|dir| dir.canonicalize().ok()).is_some_and(|dir| Some(dir) == here)).map(|(run, ..)| run)
    }

    pub fn read_decisions(&mut self) {
        (self.desk.items, self.desk.draft, self.desk.problem) = (Vec::new(), None, String::new());
        let Ok(project) = Project::discover(&self.dir) else { return };
        match core::items(&project) {
            Ok(items) => self.desk.items = items,
            Err(error) => self.desk.problem = format!("{error:#}"),
        }
        // 草案写到一半时文件可能暂时读不懂，等它写完。
        self.desk.draft = core::draft(&project).unwrap_or_default();
        self.desk.drafting = self.desk.draft.is_some() && self.live_run().is_some_and(|run| run.crew().get("spec-writer").copied().unwrap_or(false));
    }

    fn researcher(&self, cx: &App) -> Option<String> {
        let name = self.desk.name.read(cx).text().trim().to_string();
        (!name.is_empty() && name != "auto").then_some(name)
    }

    fn finish(&mut self, outcome: anyhow::Result<String>, name: &str, cx: &mut Context<Self>) {
        if outcome.is_ok() {
            prefs::remember_researcher(name);
            self.desk.pick = None;
        }
        self.desk.outcome = Some(outcome.map_err(|error| tf!("Not recorded: {error:#}", "没有记下：{error:#}")));
        // 契约刚锁定时要重新核对一遍文件，结论才对。
        self.refresh(true);
        cx.notify();
    }

    fn record(&mut self, cx: &mut Context<Self>) {
        let (Some(pick), Some(name)) = (self.desk.pick.clone(), self.researcher(cx)) else { return };
        let decision = if pick.choice.is_empty() { self.desk.answer.read(cx).text().trim().to_string() } else { pick.choice };
        let note = self.desk.note.read(cx).text().trim().to_string();
        let done = Project::discover(&self.dir)
            .and_then(|project| core::record(&project, "terminal", &pick.id, &decision, &name, &note))
            .map(|(title, _)| tf!("Recorded your decision on {}: {title}", "已记下你对 {} 的决定：{title}", pick.id));
        self.finish(done, &name, cx);
    }

    fn approve(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.researcher(cx) else { return };
        let done = Project::discover(&self.dir)
            .and_then(|project| core::approve(&project, "terminal", &name))
            .map(|files| tf!("Contract approved and locked ({files} files)", "契约已批准并锁定（{files} 个文件）"));
        self.finish(done, &name, cx);
    }

    fn pick(&mut self, id: &str, choice: &str, cx: &mut Context<Self>) {
        // 换了一件事，上一件写的理由和答案不带过来。
        if self.desk.pick.as_ref().is_none_or(|pick| pick.id != id) {
            for input in [&self.desk.answer, &self.desk.note] {
                input.update(cx, |input, cx| input.set_text("", cx));
            }
        }
        self.desk.pick = Some(Pick { id: id.to_string(), choice: choice.to_string() });
        self.desk.outcome = None;
        cx.notify();
    }

    /// 再启动一次，让它按记下的决定接着做：只把那句话填好（`more` 是还要说的），启动仍由用户点。
    pub fn go_on(&mut self, more: &str, cx: &mut Context<Self>) {
        let name = self.dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let request = tf!(
            "The project {name} already exists; continue from the position recorded in veriport/ledger.md",
            "{name} 这个项目已经建好，从 veriport/ledger.md 记录的位置接着做"
        );
        let request = if more.is_empty() { request } else { format!("{request}{}{more}", t!(". ", "。")) };
        self.request_input.update(cx, |input, cx| input.set_text(&request, cx));
        self.config.request = request;
        self.new_task = true;
        self.go(Tab::Launch, cx);
    }

    /// 原文：展开就在页面里看，不用另找编辑器。
    fn source_link(&self, id: &str, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.desk.reading.as_ref().is_some_and(|(shown, _)| shown == id);
        let id = id.to_string();
        pill(SharedString::from(format!("read-{id}")), if open { t!("Hide the file", "收起原文") } else { t!("Read the file", "看原文") }, false).on_click(cx.listener(move |this, _, _, cx| {
            let open = this.desk.reading.as_ref().is_some_and(|(shown, _)| *shown == id);
            this.desk.reading = (!open).then(|| {
                let text = paths.iter().map(|path| fs::read_to_string(path).unwrap_or_else(|error| error.to_string())).collect::<Vec<_>>().join("\n\n");
                (id.clone(), text.into())
            });
            cx.notify();
        }))
    }

    fn source(&self, id: &str) -> Option<Div> {
        let (_, text) = self.desk.reading.as_ref().filter(|(shown, _)| shown == id)?;
        Some(div().w_full().p_3().rounded(px(7.)).bg(rgb(BG)).border_1().border_color(rgb(BORDER)).text_xs().font_family(MONO).child(text.clone()))
    }

    fn fact(name: &'static str, text: String) -> Div {
        let body = div().flex_1().min_w_0().child(text);
        if name.is_empty() {
            return div().flex().child(body);
        }
        div().flex().gap_3().child(div().flex_none().w(px(76.)).text_color(rgb(MUTED)).child(name)).child(body)
    }

    /// 选好之后：写理由，记录。
    fn confirm(&self, pick: &Pick, cx: &mut Context<Self>) -> Div {
        let named = self.researcher(cx).is_some();
        let answered = !pick.choice.is_empty() || !self.desk.answer.read(cx).text().trim().is_empty();
        let ready = named && answered;
        let missing = match (named, answered) {
            (false, _) => Some(t!("Write your name above first.", "先在上面写上你的名字。")),
            (_, false) => Some(t!("Write what you decide first.", "先写下你的决定。")),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_1()
            .children(pick.choice.is_empty().then(|| self.desk.answer.clone()))
            .child(self.desk.note.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(primary("record", t!("Record", "记录"), ready).when(ready, |this| this.on_click(cx.listener(|this, _, _, cx| this.record(cx)))))
                    .child(pill("record-cancel", t!("Cancel", "取消"), false).on_click(cx.listener(|this, _, _, cx| {
                        this.desk.pick = None;
                        cx.notify();
                    })))
                    .children(missing.map(|text| note(text, AMBER))),
            )
    }

    fn option(&self, item: &Item, index: usize, key: &str, label: String, means: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = self.desk.pick.as_ref().is_some_and(|pick| pick.id == item.id && pick.choice == key);
        let (id, choice) = (item.id.clone(), key.to_string());
        div()
            .id(SharedString::from(format!("pick-{}-{index}", item.id)))
            .flex()
            .items_start()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(if active { TEXT } else { BORDER }))
            .when(active, |this| this.bg(rgb(BG)))
            .cursor_pointer()
            .hover(|this| this.bg(rgb(BG)))
            .child(
                div().flex_none().mt(px(3.)).size(px(14.)).rounded_full().border_1().border_color(rgb(if active { TEXT } else { FAINT })).flex().items_center().justify_center().children(active.then(|| div().size(px(8.)).rounded_full().bg(rgb(TEXT)))),
            )
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(label))
            .child(div().flex_1().min_w_0().text_color(rgb(MUTED)).child(means))
            .on_click(cx.listener(move |this, _, _, cx| this.pick(&id, &choice, cx)))
    }

    fn pending_card(&self, item: &Item, cx: &mut Context<Self>) -> Div {
        let pick = self.desk.pick.as_ref().filter(|pick| pick.id == item.id);
        let mut options: Vec<_> = item.choices.iter().enumerate().map(|(index, choice)| self.option(item, index, &choice.key, choice.label.clone(), choice.means.clone(), cx)).collect();
        if item.kind == Kind::Question {
            let label = if options.is_empty() { t!("Write your decision", "写下你的决定") } else { t!("Something else", "都不选，自己写") };
            options.push(self.option(item, options.len(), "", label.to_string(), String::new(), cx));
        }
        card()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(badge(item.id.clone(), AMBER).mt(px(2.)))
                    .child(div().flex_1().min_w_0().child(heading(item.title.clone())).child(muted(item.kind_label())))
                    .child(self.source_link(&item.id, vec![item.path.clone()], cx)),
            )
            .children((!item.facts.is_empty()).then(|| div().flex().flex_col().gap_1().children(item.facts.iter().map(|(name, text)| Self::fact(name, text.clone())))))
            .children(self.source(&item.id))
            .child(div().flex().flex_col().gap(px(6.)).children(options))
            .children(pick.map(|pick| self.confirm(pick, cx)))
    }

    fn contract_card(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let named = self.researcher(cx).is_some();
        let ready = named && !self.desk.drafting;
        let hint = if self.desk.drafting {
            note(t!("The spec-writer is still working on it.", "规格 Agent 还在写，等它写完。"), AMBER)
        } else if !named {
            note(t!("Write your name above first.", "先在上面写上你的名字。"), AMBER)
        } else {
            muted(t!("Once locked, no agent can change it.", "锁定之后，任何 Agent 都不能再改。"))
        };
        card()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(badge(t!("Contract", "契约"), AMBER).mt(px(2.)))
                    .child(div().flex_1().min_w_0().child(heading(tf!("Approve the contract for {}", "批准 {} 的移植契约", draft.reference))).child(muted(t!("What will be ported, and how good it has to be", "移植什么，做到什么程度"))))
                    .child(pill("contract-read", t!("Read and edit", "查看和修改"), false).on_click(cx.listener(|this, _, _, cx| this.show_document(veriport_core::project::CONTRACT, cx)))),
            )
            .child(div().flex().flex_col().gap_1().children(draft.facts.iter().map(|(name, text)| Self::fact(name, text.clone()))))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(primary("approve", t!("Approve and lock", "批准并锁定"), ready).when(ready, |this| this.on_click(cx.listener(|this, _, _, cx| this.approve(cx)))))
                    .child(hint),
            )
    }

    /// 记下之后怎么让流程接着走。
    fn outcome_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let text = match self.desk.outcome.as_ref()? {
            Err(error) => return Some(card().flex_row().items_center().gap_3().child(mark(Some(false))).child(div().flex_1().min_w_0().child(error.clone()))),
            Ok(text) => text.clone(),
        };
        let (next, button) = match self.live_run().map(|run| (run.id.clone(), run.config.agent == "pi")) {
            Some((id, true)) => (
                t!(
                    "The run does not notice by itself. Tell its supervisor on the Agent activity page, in the box at the bottom.",
                    "正在进行的运行不会自己发现。去“Agent 活动”页，在底部的输入框里告诉监督者一声。"
                ),
                pill("desk-terminal", t!("Tell the supervisor", "去告诉监督者"), false).on_click(cx.listener(move |this, _, _, cx| {
                    this.show_terminal(terminal::Target::Run(id.clone()), cx);
                    cx.notify();
                })),
            ),
            Some((id, false)) => (
                t!("The run does not notice by itself. Tell Claude Code to continue in the terminal.", "正在进行的运行不会自己发现。去终端对 Claude Code 说一声“继续”。"),
                pill("desk-terminal", t!("Go to the terminal", "去终端"), false).on_click(cx.listener(move |this, _, _, cx| {
                    this.show_terminal(terminal::Target::Run(id.clone()), cx);
                    this.terminal.show_raw(cx);
                    cx.notify();
                })),
            ),
            None => (
                t!("Nothing is running. To have the agents go on from here, start another run.", "现在没有在进行的运行。要让各个角色接着做，再启动一次。"),
                pill("desk-continue", t!("Continue the port", "接着做"), false).on_click(cx.listener(|this, _, _, cx| this.go_on("", cx))),
            ),
        };
        Some(card().flex_row().items_center().gap_3().child(mark(Some(true))).child(div().flex_1().min_w_0().child(div().child(text)).child(muted(next))).child(button))
    }

    pub fn decide_page(&self, cx: &mut Context<Self>) -> Div {
        let desk = &self.desk;
        // 标题和名字留在上面不动，下面的事项自己滚动：选到哪一条都看得见是以谁的名义。
        let page = div().flex_1().min_h_0().flex().flex_col().gap_4().child(title(
            t!("Decisions", "决定"),
            t!("Only you can decide these. No agent can do it for you, and nothing counts until it is recorded here.", "这些事只能由你决定，任何 Agent 都不能代做；在这里记下才算数。"),
        ));
        let (decided, pending): (Vec<&Item>, Vec<&Item>) = desk.items.iter().partition(|item| item.ruling.is_some());
        let empty = desk.items.is_empty() && desk.draft.is_none();
        if empty && desk.problem.is_empty() {
            return page.children(self.outcome_card(cx)).child(
                card()
                    .items_center()
                    .gap_3()
                    .py(px(56.))
                    .child(cast::avatar("researcher", 44.))
                    .child(heading(t!("Nothing to decide yet", "现在没有要你决定的事")))
                    .child(muted(t!("When a port needs you, it appears here and is counted in the sidebar.", "移植过程中需要你的时候，会列在这里，左边也会显示数字。"))),
            );
        }
        let who = card()
            .flex_row()
            .items_center()
            .gap_3()
            .py_3()
            .child(cast::avatar("researcher", 30.))
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(t!("Decided by", "决定人")))
            .child(div().flex_none().w(px(320.)).child(desk.name.clone()))
            .child(div().flex_1())
            .child(muted(short_path(&self.dir)).min_w_0().truncate());
        let count = self.desk.waiting();
        let page = page.child(who.flex_none());
        let mut body = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_4()
            .pb_4()
            .children(self.outcome_card(cx))
            .children((!desk.problem.is_empty()).then(|| note(desk.problem.clone(), RED)))
            .child(heading(if count == 0 { t!("Nothing is waiting for you", "没有在等你的事").to_string() } else { tf!("Waiting for you ({count})", "等你决定（{count}）") }))
            .children(desk.draft.as_ref().map(|draft| self.contract_card(draft, cx)))
            .children(pending.into_iter().map(|item| self.pending_card(item, cx)));
        if !decided.is_empty() {
            let mut list = panel();
            for (index, item) in decided.into_iter().enumerate() {
                let changing = desk.pick.as_ref().is_some_and(|pick| pick.id == item.id);
                if changing {
                    list = list.child(line(index == 0).child(div().flex_1().min_w_0().child(self.pending_card(item, cx))));
                    continue;
                }
                let ruling = item.ruling.as_ref().expect("只列有决定的");
                let when = ruling.at.get(..16).unwrap_or(&ruling.at).replace('T', " ");
                let why = if ruling.note.is_empty() { String::new() } else { tf!(" · {}", " · {}", ruling.note) };
                // 当时是自己写的，就把原话带回来改。
                let own = !item.choices.iter().any(|choice| choice.key == ruling.decision);
                let (id, choice) = (item.id.clone(), ruling.decision.clone());
                list = list.child(
                    line(index == 0)
                        .child(badge(item.id.clone(), GRAY))
                        .child(div().flex_1().min_w_0().child(div().truncate().child(item.title.clone())).child(muted(format!("{} · {when}{why}", ruling.by)).truncate()))
                        .child(badge(item.decided().unwrap_or_default().chars().take(24).collect::<String>(), GREEN))
                        .child(pill(("change", index), t!("Change", "更改"), false).on_click(cx.listener(move |this, _, _, cx| {
                            this.pick(&id, if own { "" } else { &choice }, cx);
                            if own {
                                this.desk.answer.update(cx, |input, cx| input.set_text(&choice, cx));
                            }
                        }))),
                );
            }
            body = body.child(heading(t!("Decided", "已经决定"))).child(list);
        }
        page.child(div().id("decisions").flex_1().min_h_0().flex().flex_col().overflow_y_scroll().child(body))
    }
}
