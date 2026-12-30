//! 右侧核对栏。只在打开记录或代码时读取文件，追问可以单独使用。
use super::*;
use crate::editor::Editor;
use gpui::{relative, ClipboardItem, Focusable, ScrollHandle, Task};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Evidence,
    Record,
    Ask,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Evidence => t!("Code and output", "代码与输出"),
            Self::Record => t!("Original", "原文"),
            Self::Ask => t!("Questions", "追问"),
        }
    }
}

struct Loaded {
    path: String,
    source: Entity<Editor>,
    snippets: Vec<core::Snippet>,
    selected: usize,
    scroll: ScrollHandle,
}

pub(super) struct Pane {
    pub(super) id: String,
    pub(super) revision: String,
    pub(super) section: Section,
    pub(super) conversation: ScrollHandle,
    loaded: Option<Result<Loaded, String>>,
    // 关闭侧栏或切换事项会丢弃任务，避免迟到的结果覆盖另一条记录。
    request: Option<Task<()>>,
}

impl Pane {
    pub(super) fn matches(&self, item: &Item) -> bool {
        self.id == item.id && self.revision == item.revision()
    }
}

impl Dashboard {
    pub(super) fn show_review(&mut self, id: &str, revision: &str, section: Section, cx: &mut Context<Self>) {
        let desk = &mut self.desk;
        if !desk.items.iter().any(|item| item.id == id && item.revision() == revision) {
            return;
        }
        if desk.reading.as_ref().is_none_or(|pane| pane.revision != revision) {
            // 出现侧栏后卡片会变窄、变高，把正在看的那一条留在视野里。
            if let Some(index) = desk.items.iter().filter(|item| item.ruling.is_none()).position(|item| item.id == id) {
                desk.list.scroll_to_item(index + 1);
            }
            let conversation = ScrollHandle::new();
            if let Some(last) = desk.asked.get(id).and_then(|(asked, _)| asked.turns.len().checked_sub(1)) {
                conversation.scroll_to_top_of_item(last);
            }
            desk.reading = Some(Pane { id: id.into(), revision: revision.into(), section, conversation, loaded: None, request: None });
        }
        let pane = desk.reading.as_mut().unwrap();
        pane.section = section;
        if section == Section::Ask {
            let draft = desk.drafts.get(revision).cloned().unwrap_or_default();
            desk.question.update(cx, |input, cx| input.set_text(&draft, cx));
        } else if pane.loaded.is_none() && pane.request.is_none() {
            let (dir, id, revision, language) = (self.dir.clone(), id.to_string(), revision.to_string(), lang::current());
            pane.request = Some(cx.spawn(async move |this, cx| {
                let result = cx.background_executor().spawn(async move {
                    lang::with(language, || Project::discover(&dir).and_then(|project| core::review(&project, &id, &revision)))
                }).await;
                let _ = this.update(cx, |this, cx| {
                    let Some(pane) = &mut this.desk.reading else { return };
                    pane.loaded = Some(result.map(|review| Loaded {
                        path: review.path,
                        source: cx.new(|cx| Editor::new(&review.text, true, cx)),
                        selected: review.snippets.iter().position(|s| !s.lines.is_empty()).unwrap_or_default(),
                        snippets: review.snippets,
                        scroll: ScrollHandle::new(),
                    }).map_err(|e| format!("{e:#}")));
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    pub(super) fn inspection_button(&self, item: &Item, section: Section, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = self.desk.reading.as_ref().is_some_and(|pane| pane.matches(item) && pane.section == section);
        let label = match section {
            Section::Evidence => section.label().to_string(),
            Section::Record => if active { t!("Hide the file", "收起原文") } else { t!("Read the file", "看原文") }.to_string(),
            Section::Ask => match self.desk.asked.get(&item.id) {
                Some((asked, _)) if asked.busy => t!("Checking…", "正在查证…").to_string(),
                Some((asked, _)) if !asked.turns.is_empty() => tf!("Questions ({})", "追问记录（{}）", asked.turns.len()),
                _ => t!("Ask why", "追问原因").to_string(),
            },
        };
        let (id, revision) = (item.id.clone(), item.revision());
        pill(SharedString::from(format!("review-{id}-{section:?}")), label, active)
            .when(!active && section == Section::Evidence, |btn| btn.text_color(rgb(BLUE)).border_color(rgb(cast::tint(BLUE, 0.32))).font_weight(FontWeight::SEMIBOLD))
            .on_click(cx.listener(move |this, _, window, cx| {
            if active {
                this.desk.reading = None;
                cx.notify();
            } else {
                this.show_review(&id, &revision, section, cx);
                if section == Section::Ask {
                    window.focus(&this.desk.question.read(cx).focus_handle(cx), cx);
                }
            }
        }))
    }

    pub(crate) fn review_sidebar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let pane = self.desk.reading.as_ref()?;
        let item = self.desk.items.iter().find(|item| pane.matches(item))?;
        let header = div().flex_none().flex().items_start().gap_2()
            .child(badge(item.id.clone(), BLUE).mt_1())
            .child(clamped(heading(item.title.clone()), 3).flex_1())
            .child(quiet("close-review", t!("Close", "关闭")).on_click(cx.listener(|this, _, _, cx| {
                this.desk.reading = None;
                cx.notify();
            })));
        let tabs = segmented([Section::Evidence, Section::Record, Section::Ask].into_iter().enumerate().map(|(i, section)| {
            let (id, revision) = (item.id.clone(), pane.revision.clone());
            segment(("review-tab", i), section.label(), section == pane.section)
                .px_2().on_click(cx.listener(move |this, _, window, cx| {
                    this.show_review(&id, &revision, section, cx);
                    if section == Section::Ask {
                        window.focus(&this.desk.question.read(cx).focus_handle(cx), cx);
                    }
                }))
        })).flex_none();
        let body = match (pane.section, &pane.loaded) {
            (Section::Ask, _) => self.inquiry_area(item, pane, cx),
            (_, None) => muted(t!("Reading the record…", "正在读取记录…")),
            (_, Some(Err(error))) => note(error.clone(), RED),
            (Section::Record, Some(Ok(data))) => div().flex().flex_col().flex_1().min_h_0().gap_3()
                .child(mono(data.path.clone()).flex_none().text_color(rgb(MUTED)))
                .child(div().flex_1().min_h_0().border_t_1().border_color(rgb(BORDER)).pt_2().child(data.source.clone())),
            (Section::Evidence, Some(Ok(data))) => self.evidence_view(data, cx),
        };
        Some(div().flex_none().w(relative(0.46)).max_w(px(780.)).h_full().bg(rgb(CARD)).border_l_1().border_color(rgb(BORDER))
            .flex().flex_col().gap_3().p_4().pt_6().child(header).child(tabs).child(body))
    }

    fn evidence_view(&self, data: &Loaded, cx: &mut Context<Self>) -> Div {
        let Some(file) = data.snippets.get(data.selected) else {
            return div().flex().flex_col().gap_2().p_3().bg(rgb(BG)).rounded(px(8.))
                .child(heading(t!("No preview available", "没有可预览的证据")))
                .child(muted(t!("Check the original or ask for the exact source lines and saved output.", "请核对原文，或在“追问”中请 Agent 找出具体源码行和实际输出。")));
        };
        let select = div().flex_none().flex().flex_wrap().gap_1()
            .children(data.snippets.iter().enumerate().map(|(i, file)| {
                let kind = if file.kind == "source" { t!("Code", "代码") } else { t!("Output", "输出") };
                let name = file.path.rsplit('/').next().unwrap_or_default();
                pill(("review-file", i), format!("{kind} · {name}"), data.selected == i)
                    .text_xs().px_2().max_w_full().truncate().on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Ok(data)) = this.desk.reading.as_mut().and_then(|pane| pane.loaded.as_mut()) {
                            data.selected = i;
                            data.scroll = ScrollHandle::new();
                            cx.notify();
                        }
                    }))
            }));
        let path = div().flex_none().flex().items_start().gap_2()
            .child(mono(file.path.clone()).flex_1().min_w_0().text_color(rgb(MUTED)))
            .children((!file.lines.is_empty()).then(|| {
                quiet("copy-snippet", t!("Copy", "复制")).text_xs().on_click(cx.listener(|this, _, _, cx| {
                    if let Some(Ok(data)) = this.desk.reading.as_ref().and_then(|pane| pane.loaded.as_ref()) {
                        let mut text = String::new();
                        let mut previous = None;
                        for line in &data.snippets[data.selected].lines {
                            if previous.is_some_and(|n| n + 1 != line.number) {
                                text.push_str("…\n");
                            }
                            text.push_str(&line.text);
                            text.push('\n');
                            previous = Some(line.number);
                        }
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }))
            }));
        let mut code = div().flex().flex_col().font_family(MONO).text_size(px(12.5)).line_height(px(20.));
        for (i, line) in file.lines.iter().enumerate() {
            if i > 0 && file.lines[i - 1].number + 1 != line.number {
                code = code.child(muted(t!("… lines omitted …", "… 中间行省略 …")).py_1().pl_3());
            }
            let tint = if line.cited { cast::tint(BLUE, 0.08) } else { CARD };
            code = code.child(div().flex().items_start().gap_2().pr_2().bg(rgb(tint))
                .border_l_2().border_color(rgb(if line.cited { BLUE } else { CARD }))
                .child(div().flex_none().w(px(46.)).text_right().text_color(rgb(if line.cited { BLUE } else { MUTED })).child(line.number.to_string()))
                .child(div().flex_1().min_w_0().child(line.text.replace('\t', "    "))));
        }
        div().flex_1().min_h_0().flex().flex_col().gap_2().child(select).child(path)
            .children((!file.notice.is_empty()).then(|| note(file.notice.clone(), AMBER).flex_none()))
            .children(file.lines.iter().any(|line| line.cited).then(|| note(t!("Blue marks cited lines", "蓝色标出记录引用的行"), BLUE).flex_none()))
            .child(div().id("review-code").track_scroll(&data.scroll).flex_1().min_h_0().overflow_y_scroll().child(code))
    }
}
