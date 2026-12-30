//! “决定”页：只能由研究者本人做的决定，和 `veriport decide`、`veriport approve` 是同一件事。
//!
//! 每个决定分两步：先选，再点“记录”。写哪个名字由研究者自己填，不替他猜。
//! 这里没有能从命令行触发的入口：Agent 不能借启动界面来做决定。

use std::collections::BTreeMap;

use gpui::SharedString;
use veriport_core::decide::{self as core, Draft, Item};
use veriport_core::inquiry::{self, Inquiry};
use veriport_core::markdown::Block;
use veriport_core::rulings::Kind;

use crate::*;

mod review;
use review::{Pane, Section};

/// 正在做的决定。
#[derive(Clone, PartialEq, Eq)]
struct Pick {
    id: String,
    revision: String,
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
    /// 追问过什么（按编号），连同排好版的回答。
    asked: BTreeMap<String, (Inquiry, Vec<Vec<Block>>)>,
    /// 按事项版本保留尚未发送的问题，换页签不清空。
    drafts: BTreeMap<String, String>,
    question: Entity<TextInput>,
    /// 问题没能提出去的原因，和是哪一件事。
    refused: Option<(String, String)>,
    reading: Option<Pane>,
    list: gpui::ScrollHandle,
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
        let question = cx.new(|cx| TextInput::new("", false, || t!("What do you need to know before you can decide?", "要弄清什么，才好决定？"), cx));
        cx.subscribe(&question, |this, input, event, cx| {
            let Some(pane) = this.desk.reading.as_ref().filter(|pane| pane.section == Section::Ask) else { return };
            let text = input.read(cx).text().to_string();
            match event {
                InputEvent::Submitted => this.ask(&pane.id.clone(), &text, cx),
                InputEvent::Edited => {
                    this.desk.drafts.insert(pane.revision.clone(), text);
                    cx.notify();
                }
            }
        })
        .detach();
        Self { items: Vec::new(), draft: None, drafting: false, problem: String::new(), pick: None, name, answer, note, asked: BTreeMap::new(), drafts: BTreeMap::new(), question, refused: None, reading: None, list: Default::default(), outcome: None }
    }

    /// 换了项目：没做完的选择不带过去。
    pub fn clear(&mut self) {
        (self.pick, self.reading, self.outcome) = (None, None, None);
        self.refused = None;
        self.drafts.clear();
        self.list = Default::default();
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
        let Ok(project) = Project::discover(&self.dir) else {
            self.desk.reading = None;
            return;
        };
        match core::items(&project) {
            Ok(items) => self.desk.items = items,
            Err(error) => self.desk.problem = format!("{error:#}"),
        }
        if self.desk.reading.as_ref().is_some_and(|pane| !self.desk.items.iter().any(|item| pane.matches(item))) {
            self.desk.reading = None;
        }
        if self.desk.pick.as_ref().is_some_and(|pick| !self.desk.items.iter().any(|item| item.id == pick.id && item.revision() == pick.revision)) {
            self.desk.pick = None;
        }
        let mut before = std::mem::take(&mut self.desk.asked);
        for item in &self.desk.items {
            let now = inquiry::of(&project, &item.id);
            // 回答没有变就不重新排版。
            let laid_out = match before.remove(&item.id) {
                Some((old, laid_out)) if old == now => laid_out,
                _ => now.turns.iter().map(|turn| turn.blocks()).collect(),
            };
            self.desk.asked.insert(item.id.clone(), (now, laid_out));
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
            .and_then(|project| core::record_reviewed(&project, "terminal", &pick.id, &decision, &name, &note, Some(&pick.revision)))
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
        let Some(revision) = self.desk.items.iter().find(|item| item.id==id).map(Item::revision) else { return };
        if self.desk.reading.as_ref().is_some_and(|pane| pane.revision != revision) {
            self.desk.reading = None;
        }
        if self.desk.pick.as_ref().is_none_or(|pick| pick.id != id || pick.revision != revision) {
            for input in [&self.desk.answer, &self.desk.note] {
                input.update(cx, |input, cx| input.set_text("", cx));
            }
        }
        self.desk.pick = Some(Pick { id: id.to_string(), revision, choice: choice.to_string() });
        self.desk.outcome = None;
        cx.notify();
    }

    /// 把问题交给只读的 Agent。要几分钟，放在后台；进展和回答从记录里读。
    fn ask(&mut self, id: &str, question: &str, cx: &mut Context<Self>) {
        let problem = inquiry::problem(&self.config, self.detection.as_ref());
        let busy = self.desk.asked.get(id).is_some_and(|(asked, _)| asked.busy);
        if question.trim().is_empty() || busy || !problem.is_empty() {
            return;
        }
        let (Ok(project), Some(detection)) = (Project::discover(&self.dir), self.detection.clone()) else { return };
        if let Some(pane) = self.desk.reading.as_ref().filter(|pane| pane.id == id && self.desk.question.read(cx).text().trim() == question.trim()) {
            self.desk.drafts.remove(&pane.revision);
            self.desk.question.update(cx, |input, cx| input.set_text("", cx));
        }
        self.desk.refused = None;
        let before = inquiry::of(&project, id).turns.len();
        // 还没有写进记录之前先显示出来，不会以为没点上。
        if let Some((asked, laid_out)) = self.desk.asked.get_mut(id) {
            asked.turns.push(inquiry::Turn { question: question.trim().to_string(), ..Default::default() });
            asked.busy = true;
            laid_out.push(Vec::new());
            if let Some(pane) = &self.desk.reading {
                pane.conversation.scroll_to_top_of_item(asked.turns.len() - 1);
            }
        }
        let (workdir, config, id, question) = (self.workdir.clone(), self.config.clone(), id.to_string(), question.to_string());
        cx.spawn(async move |this, cx| {
            let (at, about, root) = (id.clone(), project.clone(), project.root.clone());
            let done = cx.background_executor().spawn(async move { inquiry::ask(&project, &workdir, &config, &detection, &id, &question) }).await;
            let _ = this.update(cx, |this, cx| {
                // 记进问答里的失败会显示在那里；没能记下的在这里说。
                if let Some(error) = done.err().filter(|_| this.dir == root && inquiry::of(&about, &at).turns.len() == before) {
                    this.desk.refused = Some((at, format!("{error:#}")));
                }
                this.read_decisions();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 一问一答。
    fn turn(&self, id: &str, index: usize, last: bool, busy: bool, turn: &inquiry::Turn, blocks: &[Block], cx: &mut Context<Self>) -> Div {
        let looked = (turn.looked > 0).then(|| tf!("looked at {} places", "查了 {} 处", turn.looked)).unwrap_or_default();
        let about = [turn.model.as_str(), turn.at.as_str(), looked.as_str()].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ");
        let (id, question) = (id.to_string(), turn.question.clone());
        let foot = if last && busy {
            let text = if turn.looking.is_empty() { t!("Looking into it; this can take a few minutes…", "正在查，可能要几分钟…").to_string() } else { tf!("Looking into it: {}", "正在查：{}", turn.looking) };
            one_line(div()).text_color(rgb(MUTED)).text_xs().child(text)
        } else {
            div().flex().items_center().gap_3().child(muted(about).flex_1().min_w_0()).children(last.then(|| {
                pill(SharedString::from(format!("pass-{id}")), t!("Have the agents find out", "让 Agent 去查"), false).on_click(cx.listener(move |this, _, _, cx| this.pass(&inquiry::pass_on(&id, &question), cx)))
            }))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(index > 0, |this| this.pt_3().border_t_1().border_color(rgb(BORDER)))
            .child(div().flex().items_start().gap_2().child(cast::avatar("researcher", 22.)).child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(turn.question.clone())))
            .children((!blocks.is_empty()).then(|| div().flex().flex_col().children(blocks.iter().enumerate().map(|(at, block)| documents::prose(block, at == 0)))))
            .children((!turn.problem.is_empty()).then(|| note(tf!("Not answered: {}", "没有答成：{}", turn.problem), AMBER)))
            .child(foot)
    }

    /// 问答单独滚动，输入框留在右栏底部。
    fn inquiry_area(&self, item: &Item, pane: &Pane, cx: &mut Context<Self>) -> Div {
        let asked = self.desk.asked.get(&item.id);
        let count = asked.map_or(0, |(asked, _)| asked.turns.len());
        let busy = asked.is_some_and(|(asked, _)| asked.busy);
        let turns: Vec<Div> = asked.into_iter().flat_map(|(asked, laid_out)| asked.turns.iter().zip(laid_out).enumerate()).map(|(index, (turn, blocks))| self.turn(&item.id, index, index + 1 == count, busy, turn, blocks, cx)).collect();
        let problem = inquiry::problem(&self.config, self.detection.as_ref());
        let suggestions = (count == 0).then(|| {
            div().flex().flex_col().gap_2()
                .child(heading(t!("Questions to check", "决定前可以先核对")))
                .children(inquiry::suggestions(item.kind).into_iter().enumerate().map(|(index, text)| {
                    let id = item.id.clone();
                    pill(("suggestion", index), text, false)
                        .when(problem.is_empty(), |button| button.on_click(cx.listener(move |this, _, _, cx| this.ask(&id, text, cx))))
                        .when(!problem.is_empty(), |button| button.cursor(gpui::CursorStyle::Arrow).text_color(rgb(MUTED)))
                }))
        });
        let write = (!busy).then(|| {
            let ready = problem.is_empty() && !self.desk.question.read(cx).text().trim().is_empty();
            let id = item.id.clone();
            let refused = self.desk.refused.as_ref().filter(|(about, _)| *about == item.id).map(|(_, why)| tf!("Not answered: {why}", "没有答成：{why}"));
            let hint = match (problem.is_empty(), refused) {
                (false, _) => note(problem.clone(), AMBER),
                (_, Some(refused)) => note(refused, AMBER),
                _ => muted(t!("Answered by an agent that only reads the files. It is a model's view, not a decision.", "由只读文件的 Agent 回答，是模型的看法，不算决定。")),
            };
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(rgb(BORDER))
                .child(
                    div().flex().items_center().gap_2().child(div().flex_1().min_w_0().child(self.desk.question.clone())).child(primary("ask", t!("Ask", "提问"), ready).when(ready, |this| {
                        this.on_click(cx.listener(move |this, _, _, cx| {
                            let text = this.desk.question.read(cx).text().to_string();
                            this.ask(&id, &text, cx);
                        }))
                    })),
                )
                .child(hint)
        });
        div().flex_1().min_h_0().flex().flex_col().gap_3()
            .child(div().id(SharedString::from(format!("turns-{}", item.id))).flex_1().min_h_0().overflow_y_scroll()
                .track_scroll(&pane.conversation).flex().flex_col().gap_3()
                .children(suggestions.map(|choices| choices.flex_none())).children(turns.into_iter().map(|turn| turn.flex_none())))
            .children(write)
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
        let reviewing = self.desk.reading.as_ref().is_some_and(|pane| pane.matches(item));
        let evidence = item.evidence_index.map(|i| item.facts[i].1.clone());
        let details = item.facts.iter().enumerate().filter(|(i, _)| Some(*i) != item.evidence_index)
            .map(|(_, (name, text))| Self::fact(name, text.clone()));
        let question = if item.kind == Kind::Issue { t!("Should the port preserve this behavior?", "移植时要保留这种行为吗？") } else { t!("Your decision", "你的决定") };
        card()
            .flex_none()
            .gap_3()
            .when(reviewing, |card| card.border_color(rgb(BLUE)))
            .child(div().flex().items_center().gap_2()
                .child(badge(item.id.clone(), AMBER))
                .child(muted(item.kind_label()).flex_1().min_w_0())
                .child(self.inspection_button(item, Section::Record, cx)))
            .child(heading(item.title.clone()).text_size(px(16.)))
            .children((!item.facts.is_empty()).then(|| div().flex().flex_col().gap_1().children(details)))
            .children((evidence.is_some() || matches!(item.kind, Kind::Issue | Kind::Finding)).then(|| {
                div().flex().items_center().gap_3().p_2().bg(rgb(BG)).rounded(px(8.))
                    .child(self.inspection_button(item, Section::Evidence, cx))
                    .child(mono(evidence.unwrap_or_else(|| t!("No evidence cited.", "记录未注明证据。").to_string())).flex_1().min_w_0().text_color(rgb(GRAY)))
            }))
            .child(div().flex().items_center().gap_2()
                .child(heading(question).flex_1().min_w_0())
                .child(self.inspection_button(item, Section::Ask, cx)))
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
        let page = div().flex_1().min_h_0().flex().flex_col().gap_3().child(title(
            t!("Decisions", "决定"),
            t!("Check the evidence and ask questions first. Only you can record a decision.", "先核对证据，有疑问可以追问。只有你点“记录”后，决定才生效。"),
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
            .child(div().flex_1().min_w_0().max_w(px(320.)).child(desk.name.clone()))
            .when(desk.reading.is_none(), |row| row.child(muted(short_path(&self.dir)).flex_1().min_w_0().text_right().truncate()));
        let count = self.desk.waiting();
        let page = page.child(who.flex_none());
        let intro = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_4()
            .children(self.outcome_card(cx))
            .children((!desk.problem.is_empty()).then(|| note(desk.problem.clone(), RED)))
            .child(heading(if count == 0 { t!("Nothing is waiting for you", "没有在等你的事").to_string() } else { tf!("Waiting for you ({count})", "等你决定（{count}）") }))
            .children(desk.draft.as_ref().map(|draft| self.contract_card(draft, cx)));
        let mut body = div().id("decisions").track_scroll(&desk.list).flex_1().min_h_0().flex().flex_col().gap_3().pb_4().overflow_y_scroll()
            .child(intro)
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
            body = body.child(heading(t!("Decided", "已经决定")).flex_none()).child(list.flex_none());
        }
        page.child(body)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// 先核对三种视图和草稿，在 Unix 上还用脚本模拟一次完整问答。
    #[gpui::test]
    fn a_question_is_typed_and_its_answer_shown(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("veriport-ui-ask-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("work/port");
        // 不读使用者自己的设置，也不连真的模型服务。
        std::env::set_var("VERIPORT_HOME", dir.join("home"));
        fs::create_dir_all(dir.join("home")).unwrap();
        fs::create_dir_all(dir.join("pi")).unwrap();
        fs::write(dir.join("home/connection.json"), r#"{"base_url":"http://127.0.0.1:9","model":"some/model"}"#).unwrap();
        fs::write(dir.join("pi/veriport.ts"), "").unwrap();
        veriport_core::template::init(&root, "rewrite tool in Rust").unwrap();
        fs::create_dir_all(root.join("references/upstream")).unwrap();
        fs::write(root.join("references/upstream/a.py"), "return_value = 1\n").unwrap();
        fs::write(root.join("validation/findings/F0001.md"), "---\nid: F0001\ntitle: t\nclass: acceptable\nstatus: open\nevidence: a.py:1\n---\n").unwrap();
        let agent = dir.join("agent");
        fs::write(&agent, "#!/bin/sh\necho '{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"The **check** is wrong.\"}]}}'\n").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
        let tool = || launch::Tool { path: Some(agent.clone()), version: "fake".into() };
        let detection = Detection {
            pi: tool(),
            veriport: tool(),
            git: tool(),
            plugin: Some(dir.clone()),
            gateway: launch::Gateway { url: "http://127.0.0.1:9".into(), reachable: true, ..Default::default() },
            ..Default::default()
        };

        cx.update(input::bind_keys);
        let window = cx.add_window(|_, cx| Dashboard::new(dir.join("work"), Some(Tab::Decide), None, cx));
        cx.run_until_parked();
        window
            .update(cx, |this, window, cx| {
                this.detection = Some(detection);
                assert_eq!(this.desk.waiting(), 1);
                assert!(this.review_sidebar(cx).is_none());
                this.show_review("F0001", &this.desk.items[0].revision(), Section::Ask, cx);
                assert!(this.review_sidebar(cx).is_some());
                window.focus(&gpui::Focusable::focus_handle(this.desk.question.read(cx), cx), cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_input(window.into(), "why?");
        cx.run_until_parked();
        window.update(cx, |this, _, cx| {
            let revision = this.desk.items[0].revision();
            this.pick("F0001", "bug", cx);
            this.show_review("F0001", &revision, Section::Record, cx);
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |this, window, cx| {
            let revision = this.desk.items[0].revision();
            assert_eq!(this.desk.reading.as_ref().unwrap().section, Section::Record);
            this.show_review("F0001", &revision, Section::Evidence, cx);
            this.show_review("F0001", &revision, Section::Ask, cx);
            assert_eq!(this.desk.pick.as_ref().unwrap().choice, "bug");
            assert_eq!(this.desk.question.read(cx).text(), "why?");
            window.focus(&gpui::Focusable::focus_handle(this.desk.question.read(cx), cx), cx);
        }).unwrap();
        cx.run_until_parked();
        if !cfg!(unix) {
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |this, _, cx| {
                let (asked, laid_out) = &this.desk.asked["F0001"];
                assert_eq!((asked.busy, asked.turns.len(), asked.turns[0].question.as_str()), (false, 1, "why?"), "{:?}", this.desk.refused);
                assert_eq!((asked.turns[0].answer.as_str(), laid_out[0].len()), ("The **check** is wrong.", 1));
                assert_eq!(this.desk.question.read(cx).text(), "");
                // 问过不等于决定了。
                assert_eq!(this.desk.waiting(), 1);
            })
            .unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
