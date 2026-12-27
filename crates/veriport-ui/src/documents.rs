//! “文档”页：契约、规格、理由和报告，排好版看；契约批准之前可以改，规格随时可以改。
//!
//! 能不能改、怎么存都由 veriport-core 的 `documents` 决定，网页用的是同一套。
//! 没有保存的修改按项目和文档各留各的，换页、换项目都不丢。

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::{list, AnyElement, ClipboardItem, Focusable, FontStyle, HighlightStyle, ListAlignment, ListOffset, ListState, PromptLevel, SharedString, StyledText};
use veriport_core::documents::{self as core, Access, Doc, Page, Saved};
use veriport_core::markdown::{Block, Span};

use crate::editor::{Editor, EditorEvent};
use crate::*;

/// 正文最宽多少：再宽，一行太长不好读。
const MEASURE: f32 = 760.;

/// 打开着的一份文档。
struct Open {
    dir: PathBuf,
    page: Page,
    blocks: Rc<Vec<Block>>,
    /// 原文，只能看和复制。
    source: Entity<Editor>,
}

/// 正在改的一份文档。
struct Edit {
    /// 从哪一版改起。
    version: String,
    before: String,
    editor: Entity<Editor>,
    dirty: bool,
    problem: String,
    /// 保存时发现文件又变了。
    conflict: bool,
}

pub struct Library {
    docs: Vec<Doc>,
    /// 选中的文档。
    chosen: String,
    open: Option<Open>,
    problem: String,
    raw: bool,
    list: ListState,
    edits: BTreeMap<(PathBuf, String), Edit>,
    /// 存下了、还没有告诉监督者的修改，和它们是哪个项目的。
    told: Option<(PathBuf, BTreeSet<String>)>,
    /// 规格 Agent 正在写，这时候改会互相盖掉。
    writing: bool,
}

impl Library {
    pub fn new() -> Self {
        Self {
            docs: Vec::new(),
            chosen: String::new(),
            open: None,
            problem: String::new(),
            raw: false,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            edits: BTreeMap::new(),
            told: None,
            writing: false,
        }
    }

    pub fn docs(&self) -> &[Doc] {
        &self.docs
    }

    /// 有没有还没保存的修改。
    pub fn unsaved(&self) -> bool {
        self.edits.values().any(|edit| edit.dirty)
    }
}

/// 一段带样式的文字。
fn words(spans: &[Span]) -> StyledText {
    let (mut text, mut looks, mut fonts) = (String::new(), Vec::new(), Vec::new());
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        let range = start..text.len();
        if range.is_empty() || !(span.bold || span.italic || span.code) {
            continue;
        }
        looks.push((
            range.clone(),
            HighlightStyle {
                font_weight: span.bold.then_some(FontWeight::SEMIBOLD),
                font_style: span.italic.then_some(FontStyle::Italic),
                background_color: span.code.then(|| rgb(FIELD).into()),
                ..Default::default()
            },
        ));
        if span.code {
            fonts.push((range, SharedString::from(MONO)));
        }
    }
    StyledText::new(text).with_highlights(looks).with_font_family_overrides(fonts)
}

fn plain(spans: &[Span]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

/// 显示时大约占几个半角字宽。
fn breadth(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

/// 表格各列占多宽：字多的宽一些，字少的也放得下最长的那个词。
fn shares(head: &[Vec<Span>], rows: &[Vec<Vec<Span>>]) -> Vec<f32> {
    let columns = rows.iter().map(Vec::len).chain([head.len()]).max().unwrap_or(0);
    let wants: Vec<f32> = (0..columns)
        .map(|column| {
            let cells = rows.iter().chain([&head.to_vec()]).filter_map(|row| row.get(column)).map(|cell| plain(cell)).collect::<Vec<_>>();
            let longest = cells.iter().map(|cell| breadth(cell)).max().unwrap_or(0).clamp(4, 70);
            let word = cells.iter().flat_map(|cell| cell.split_whitespace()).map(breadth).max().unwrap_or(0).min(24);
            longest.max(word) as f32 + 3.
        })
        .collect();
    let total: f32 = wants.iter().sum();
    wants.into_iter().map(|want| want / total.max(1.)).collect()
}

fn table(head: &[Vec<Span>], rows: &[Vec<Vec<Span>>]) -> Div {
    let shares = shares(head, rows);
    let row = |cells: &[Vec<Span>], first: bool| {
        div().flex().w_full().when(!first, |this| this.border_t_1().border_color(rgb(BORDER))).children(shares.iter().enumerate().map(|(column, share)| {
            div()
                .w(gpui::relative(*share))
                .min_w_0()
                .px(px(10.))
                .py(px(6.))
                .when(column > 0, |this| this.border_l_1().border_color(rgb(BORDER)))
                .children(cells.get(column).map(|cell| words(cell)))
        }))
    };
    let header = !head.iter().all(|cell| plain(cell).is_empty());
    div()
        .flex()
        .flex_col()
        .w_full()
        .my_2()
        .text_size(px(12.5))
        .rounded(px(7.))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(BORDER))
        .children(header.then(|| row(head, true).bg(rgb(BG)).font_weight(FontWeight::SEMIBOLD)))
        .children(rows.iter().enumerate().map(|(index, cells)| row(cells, index == 0 && !header)))
}

fn block(block: &Block, first: bool) -> AnyElement {
    let indent = |depth: usize| px(depth.saturating_sub(1) as f32 * 20.);
    let body = div().w_full().max_w(px(MEASURE)).text_size(px(13.5)).line_height(gpui::relative(1.7));
    let body = match block {
        Block::Heading { level, spans } => {
            let size = match level {
                1 => 20.,
                2 => 17.,
                3 => 15.,
                _ => 13.5,
            };
            body.pt(px(if first { 4. } else { 18. })).pb(px(5.)).child(
                div()
                    .when(*level == 2 && !first, |this| this.pt(px(14.)).border_t_1().border_color(rgb(BORDER)))
                    .text_size(px(size))
                    .line_height(gpui::relative(1.4))
                    .font_weight(FontWeight::BOLD)
                    .child(words(spans)),
            )
        }
        Block::Text { depth, marker, quote, spans } => body.py(px(3.)).child(
            div()
                .flex()
                .gap_2()
                .ml(indent(*depth))
                .when(*quote, |this| this.pl_3().border_l_2().border_color(rgb(BORDER)).text_color(rgb(GRAY)))
                .children((*depth > 0).then(|| div().flex_none().min_w(px(12.)).text_color(rgb(MUTED)).child(marker.clone())))
                .child(div().flex_1().min_w_0().child(words(spans))),
        ),
        Block::Code { depth, text } => {
            body.py_1().child(div().ml(indent(*depth)).px_3().py_2().rounded(px(7.)).bg(rgb(FIELD)).font_family(MONO).text_size(px(12.)).line_height(gpui::relative(1.55)).child(text.clone()))
        }
        Block::Table { head, rows } => body.child(table(head, rows)),
        Block::Rule => body.py_3().child(div().h(px(1.)).bg(rgb(BORDER))),
    };
    div().w_full().px(px(20.)).child(body).into_any_element()
}

impl Dashboard {
    fn edit_key(&self, rel: &str) -> (PathBuf, String) {
        (self.dir.clone(), rel.to_string())
    }

    /// 重读列表；正在看的那份变了也重读，位置不动。
    pub fn read_documents(&mut self, cx: &mut Context<Self>) {
        if self.tab != Tab::Documents {
            return;
        }
        self.library.writing = self.live_run().is_some_and(|run| run.crew().get("spec-writer").copied().unwrap_or(false));
        let Ok(project) = Project::discover(&self.dir) else {
            (self.library.docs, self.library.open) = (Vec::new(), None);
            return;
        };
        let library = &mut self.library;
        library.docs = core::list(&project);
        let Some(doc) = library.docs.iter().find(|doc| doc.rel == library.chosen).or(library.docs.first()).cloned() else {
            library.open = None;
            return;
        };
        library.chosen = doc.rel.clone();
        let same = library.open.as_ref().is_some_and(|open| open.dir == self.dir && open.page.doc.rel == doc.rel);
        if same && library.open.as_ref().is_some_and(|open| open.page.doc == doc) {
            return;
        }
        library.problem.clear();
        match core::read(&project, &doc.rel) {
            Ok(page) => {
                // 只是批准了或者碰过时间，内容没变：不重新排版。
                if let Some(open) = library.open.as_mut().filter(|open| same && open.page.version == page.version) {
                    open.page.doc = page.doc;
                    return;
                }
                let blocks = Rc::new(page.blocks().unwrap_or_default());
                let at = library.list.logical_scroll_top();
                library.list.reset(blocks.len());
                if same {
                    library.list.scroll_to(at);
                }
                let source = cx.new(|cx| Editor::new(&page.text, true, cx));
                library.open = Some(Open { dir: self.dir.clone(), page, blocks, source });
            }
            Err(error) => (library.open, library.problem) = (None, format!("{error:#}")),
        }
    }

    /// 打开一份文档。
    pub fn show_document(&mut self, rel: &str, cx: &mut Context<Self>) {
        self.library.chosen = rel.to_string();
        self.go(Tab::Documents, cx);
    }

    fn start_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.library.open else { return };
        let (key, version) = (self.edit_key(&open.page.doc.rel), open.page.version.clone());
        let editor = cx.new(|cx| Editor::new(&open.page.text, false, cx));
        let changed = key.clone();
        cx.subscribe(&editor, move |this, editor, event, cx| match event {
            EditorEvent::Edited => {
                if let Some(edit) = this.library.edits.get_mut(&changed) {
                    edit.dirty = editor.read(cx).text() != edit.before;
                }
                cx.notify();
            }
            EditorEvent::Save => this.save_edit(changed.clone(), cx),
        })
        .detach();
        window.focus(&editor.focus_handle(cx), cx);
        let before = editor.read(cx).text().to_string();
        self.library.edits.insert(key, Edit { version, before, editor, dirty: false, problem: String::new(), conflict: false });
        cx.notify();
    }

    fn save_edit(&mut self, key: (PathBuf, String), cx: &mut Context<Self>) {
        // 是不是还有规格 Agent 在写，以现在为准。
        self.read_documents(cx);
        let library = &mut self.library;
        let Some(edit) = library.edits.get_mut(&key).filter(|edit| edit.dirty && !library.writing && key.0 == self.dir) else { return };
        let text = edit.editor.read(cx).text().to_string();
        (edit.problem, edit.conflict) = (String::new(), false);
        match Project::discover(&key.0).and_then(|project| core::save(&project, &key.1, &edit.version, &text)) {
            Ok(Saved::Conflict) => edit.conflict = true,
            Err(error) => edit.problem = format!("{error:#}"),
            Ok(saved) => {
                library.edits.remove(&key);
                if saved == Saved::Done {
                    let mut changed = library.told.take().filter(|(dir, _)| *dir == key.0).map(|(_, changed)| changed).unwrap_or_default();
                    changed.insert(key.1);
                    library.told = Some((key.0, changed));
                }
                self.refresh(false);
            }
        }
        self.read_documents(cx);
        cx.notify();
    }

    /// 用户看过冲突的提示之后，仍要用自己的这一份。
    fn keep_mine(&mut self, key: (PathBuf, String), cx: &mut Context<Self>) {
        let now = Project::discover(&key.0).and_then(|project| core::read(&project, &key.1));
        let Some(edit) = self.library.edits.get_mut(&key) else { return };
        match now {
            Ok(page) => {
                edit.version = page.version;
                self.save_edit(key, cx);
            }
            Err(error) => {
                (edit.problem, edit.conflict) = (format!("{error:#}"), false);
                cx.notify();
            }
        }
    }

    /// 把一句话放到 Agent 会读到的地方：正在运行的监督者的输入框、Claude Code 的终端，或者新的一次运行。发出去仍由用户点。
    fn pass(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some((id, pi)) = self.live_run().map(|run| (run.id.clone(), run.config.agent == "pi")) else {
            self.go_on(text, cx);
            return;
        };
        self.show_terminal(terminal::Target::Run(id), cx);
        if pi {
            self.say_input.update(cx, |input, cx| input.set_text(text, cx));
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            self.terminal.show_raw(cx);
        }
        cx.notify();
    }

    /// 关窗口时还有没保存的修改，先问一声。返回能不能直接关。
    pub fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.library.unsaved() {
            return true;
        }
        let names = self.library.edits.iter().filter(|(_, edit)| edit.dirty).map(|((_, rel), _)| rel.as_str()).collect::<Vec<_>>().join("\n");
        let answer = window.prompt(
            PromptLevel::Warning,
            t!("Close without saving your changes?", "有修改还没有保存，要关闭吗？"),
            Some(&names),
            &[t!("Keep editing", "继续编辑"), t!("Close and discard them", "关闭并放弃修改")],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, window, _| {
                    this.library.edits.clear();
                    window.remove_window();
                });
            }
        })
        .detach();
        false
    }

    fn told_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (_, changed) = self.library.told.as_ref().filter(|(dir, _)| *dir == self.dir)?;
        let changed: Vec<String> = changed.iter().cloned().collect();
        let (next, label) = match self.live_run().map(|run| run.config.agent == "pi") {
            None => (t!("Nothing is running. The next run reads the new content.", "现在没有在进行的运行，下一次启动会读到新的内容。"), t!("Continue the port", "接着做")),
            Some(true) => (t!("The run does not notice by itself.", "正在进行的运行不会自己发现。"), t!("Tell the supervisor", "去告诉监督者")),
            Some(false) => (
                t!("The run does not notice by itself. The message is copied; paste it in the terminal.", "正在进行的运行不会自己发现。会把要说的话复制好，去终端粘贴。"),
                t!("Copy and go to the terminal", "复制并去终端"),
            ),
        };
        let names = changed.join(t!(", ", "、"));
        let button = pill("told-pass", label, false).on_click(cx.listener(move |this, _, _, cx| {
            this.library.told = None;
            this.pass(&core::tell(&changed), cx);
        }));
        let close = quiet("told-close", t!("Close", "关闭")).on_click(cx.listener(|this, _, _, cx| {
            this.library.told = None;
            cx.notify();
        }));
        Some(
            card()
                .flex_none()
                .flex_row()
                .items_center()
                .gap_3()
                .py(px(10.))
                .child(mark(Some(true)))
                .child(div().flex_1().min_w_0().child(div().child(tf!("Saved: {names}", "已保存：{names}"))).child(muted(next)))
                .child(button)
                .child(close),
        )
    }

    /// 左边的列表，和正在看的那份的目录。
    fn shelf(&self, laid_out: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let library = &self.library;
        let mut shelf = div().id("shelf").flex_none().w(px(232.)).h_full().overflow_y_scroll().px_2().pb_3().bg(rgb(BG)).border_r_1().border_color(rgb(BORDER));
        for group in core::Group::ALL {
            let docs: Vec<(usize, &Doc)> = library.docs.iter().enumerate().filter(|(_, doc)| doc.group == group).collect();
            if docs.is_empty() {
                continue;
            }
            shelf = shelf.child(div().px(px(10.)).pt_3().pb_1().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(rgb(MUTED)).child(group.label()));
            for (index, doc) in docs {
                let active = doc.rel == library.chosen;
                let unsaved = library.edits.get(&self.edit_key(&doc.rel)).is_some_and(|edit| edit.dirty);
                let rel = doc.rel.clone();
                shelf = shelf.child(
                    div()
                        .id(("doc", index))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .map(|this| if active { this.bg(rgb(CARD)).shadow_xs().font_weight(FontWeight::SEMIBOLD) } else { this.hover(|this| this.bg(rgb(BORDER))) })
                        .child(one_line(div().flex_1()).child(doc.title.clone()))
                        .children(unsaved.then(|| div().flex_none().size(px(7.)).rounded_full().bg(rgb(0xe0a030))))
                        .on_click(cx.listener(move |this, _, _, cx| this.show_document(&rel, cx))),
                );
                let Some(open) = library.open.as_ref().filter(|open| active && laid_out && open.page.doc.rel == doc.rel) else { continue };
                let heads: Vec<(usize, u8, String)> = open
                    .blocks
                    .iter()
                    .enumerate()
                    .filter_map(|(at, block)| match block {
                        Block::Heading { level: level @ 2..=3, spans } => Some((at, *level, plain(spans))),
                        _ => None,
                    })
                    .collect();
                if heads.len() < 3 {
                    continue;
                }
                shelf = shelf.child(div().ml(px(14.)).mt(px(2.)).mb(px(6.)).border_l_1().border_color(rgb(BORDER)).children(heads.into_iter().map(|(at, level, text)| {
                    div()
                        .id(("head", at))
                        .pl(px(if level == 2 { 10. } else { 22. }))
                        .pr_1()
                        .py(px(2.))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .cursor_pointer()
                        .hover(|this| this.text_color(rgb(TEXT)))
                        .child(one_line(div()).child(text))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.library.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.) });
                            cx.notify();
                        }))
                })));
            }
        }
        shelf
    }

    /// 正在改的那份：编辑器、出错或冲突的说明、保存和放弃。
    fn edit_area(&self, key: (PathBuf, String), edit: &Edit, cx: &mut Context<Self>) -> Div {
        let ready = edit.dirty && !self.library.writing;
        let (save, drop, mine, theirs) = (key.clone(), key.clone(), key.clone(), key);
        let conflict = edit.conflict.then(|| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    note(t!("This file was changed while you were editing, probably by an agent. Nothing was saved.", "你修改期间这个文件又变了，多半是 Agent 改的。还没有保存。"), AMBER)
                        .flex_1()
                        .min_w_0(),
                )
                .child(pill("keep-mine", t!("Save mine over it", "用我的盖掉它"), false).on_click(cx.listener(move |this, _, _, cx| this.keep_mine(mine.clone(), cx))))
                .child(pill("take-theirs", t!("Drop mine, show the new one", "放弃我的，看新的"), false).on_click(cx.listener(move |this, _, _, cx| {
                    this.library.edits.remove(&theirs);
                    cx.notify();
                })))
        });
        let hint = if self.library.writing {
            note(t!("The spec-writer is still working. You can save when it is done.", "规格 Agent 还在写，等它写完才能保存。"), AMBER)
        } else {
            muted(t!("The previous version stays in the history.", "改之前的内容会留在历史里。"))
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .px(px(20.))
            .pb(px(14.))
            .children(conflict)
            .children((!edit.problem.is_empty()).then(|| note(edit.problem.clone(), RED)))
            .child(div().flex_1().min_h_0().pl_3().py_2().rounded(px(8.)).border_1().border_color(rgb(FAINT)).child(edit.editor.clone()))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(primary("doc-save", t!("Save", "保存"), ready).when(ready, |this| this.on_click(cx.listener(move |this, _, _, cx| this.save_edit(save.clone(), cx)))))
                    .child(pill("doc-drop", if edit.dirty { t!("Discard changes", "放弃修改") } else { t!("Close", "关闭") }, false).on_click(cx.listener(move |this, _, _, cx| {
                        this.library.edits.remove(&drop);
                        cx.notify();
                    })))
                    .child(hint),
            )
    }

    pub fn documents_page(&self, cx: &mut Context<Self>) -> Div {
        let library = &self.library;
        let page = div().flex_1().min_h_0().flex().flex_col().gap_4().child(title(
            t!("Documents", "文档"),
            t!(
                "What is being ported and how it is judged, why, and how it went. You can change the specs, and the contract until it is approved.",
                "移植什么、怎么算对、理由和经过都在这里。规格可以改，契约在批准之前也可以改。"
            ),
        ));
        let Some(doc) = library.docs.iter().find(|doc| doc.rel == library.chosen) else {
            return page.child(
                card()
                    .items_center()
                    .gap_3()
                    .py(px(56.))
                    .child(cast::avatar("spec-writer", 44.))
                    .child(heading(t!("No documents yet", "还没有文档")))
                    .child(muted(t!(
                        "The profile comes first, then the contract and the specs. They appear here as soon as they are written.",
                        "先有画像，再有契约和规格，写出来就会显示在这里。"
                    ))),
            );
        };
        let open = library.open.as_ref().filter(|open| open.page.doc.rel == doc.rel);
        // 有认不出的字节时只能看，以读出来的为准。
        let doc = open.map_or(doc, |open| &open.page.doc);
        let key = self.edit_key(&doc.rel);
        let edit = library.edits.get(&key);
        let has_layout = open.is_some_and(|open| !open.blocks.is_empty());
        let laid_out = edit.is_none() && has_layout && !library.raw;
        let editable = edit.is_none() && doc.access == Access::Edit;
        let state = match doc.access {
            Access::Edit => badge(t!("editable", "可以改"), GREEN),
            Access::Locked { .. } => badge(t!("locked", "已锁定"), GRAY),
            Access::Read => badge(t!("read only", "只读"), GRAY),
        };
        let top = div()
            .flex_none()
            .flex()
            .items_start()
            .gap_3()
            .px(px(20.))
            .pt(px(14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().flex().items_center().gap_2().child(one_line(div()).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(doc.title.clone())).child(state))
                    .child(mono(tf!("{} · {}", "{} · {}", doc.rel, doc.when())).text_color(rgb(MUTED)))
                    .child(muted(doc.note())),
            )
            .children((edit.is_none() && has_layout).then(|| {
                segmented([("doc-laid", false, t!("Layout", "排版")), ("doc-raw", true, t!("Source", "原文"))].map(|(id, raw, label)| {
                    segment(id, label, library.raw == raw).on_click(cx.listener(move |this, _, _, cx| {
                        this.library.raw = raw;
                        cx.notify();
                    }))
                }))
                .flex_none()
            }))
            .children(editable.then(|| {
                let rel = doc.rel.clone();
                pill("doc-ask", t!("Ask the agents", "请 Agent 改"), false).on_click(cx.listener(move |this, _, _, cx| this.pass(&core::ask(&rel), cx)))
            }))
            .children(editable.then(|| {
                let ready = open.is_some() && !library.writing;
                primary("doc-edit", t!("Edit", "修改"), ready).when(ready, |this| this.on_click(cx.listener(|this, _, window, cx| this.start_edit(window, cx))))
            }));
        let body = match (edit, open) {
            (Some(edit), _) => self.edit_area(key, edit, cx),
            (None, None) => div().px(px(20.)).child(note(library.problem.clone(), RED)),
            (None, Some(open)) if laid_out => {
                let blocks = open.blocks.clone();
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(list(library.list.clone(), move |index, _, _| blocks.get(index).map_or_else(|| div().into_any_element(), |one| block(one, index == 0))).flex_1().w_full().py_2())
            }
            (None, Some(open)) => div().flex_1().min_h_0().pl(px(20.)).pt_2().border_t_1().border_color(rgb(BORDER)).child(open.source.clone()),
        };
        let writing = (editable && library.writing).then(|| {
            note(t!("The spec-writer is still working on these documents.", "规格 Agent 还在写这些文档，等它写完再改。"), AMBER).px(px(20.))
        });
        let desk = div().flex_1().min_w_0().h_full().flex().flex_col().gap_3().child(top).children(writing).child(body);
        page.children(self.told_card(cx)).child(panel().flex_1().min_h_0().flex_row().overflow_hidden().child(self.shelf(laid_out, cx)).child(desk))
    }
}
