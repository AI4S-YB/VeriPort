//! 多行编辑器：改文档用，也用来看原文（只读，能选中和复制）。
//!
//! 按宽度自动折行；光标、选择、复制粘贴、撤销，以及系统输入法（可以直接打中文）。
//! 单行的输入框见 [`crate::input`]，两边的输入法接口是同一套写法。

use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, rgb, rgba, size, App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollHandle, Style, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::style::{BLUE, TEXT};

actions!(
    editor,
    [
        Backspace, Delete, DeleteToStart, Left, Right, Up, Down, PageUp, PageDown, WordLeft, WordRight, LineStart, LineEnd, Top, Bottom, SelectLeft,
        SelectRight, SelectUp, SelectDown, SelectWordLeft, SelectWordRight, SelectLineStart, SelectLineEnd, SelectTop, SelectBottom, SelectAll, Newline,
        Indent, Paste, Cut, Copy, Undo, Redo, Save
    ]
);

const CONTEXT: &str = "Editor";
/// 最多能撤销多少步。
const STEPS: usize = 200;
/// 接连打的字，隔得不久就算一步。
const PAUSE: Duration = Duration::from_millis(900);

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("shift-backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("home", LineStart, context),
        KeyBinding::new("end", LineEnd, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("shift-up", SelectUp, context),
        KeyBinding::new("shift-down", SelectDown, context),
        KeyBinding::new("shift-home", SelectLineStart, context),
        KeyBinding::new("shift-end", SelectLineEnd, context),
        KeyBinding::new("enter", Newline, context),
        KeyBinding::new("shift-enter", Newline, context),
        KeyBinding::new("tab", Indent, context),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("alt-left", WordLeft, context),
            KeyBinding::new("alt-right", WordRight, context),
            KeyBinding::new("alt-shift-left", SelectWordLeft, context),
            KeyBinding::new("alt-shift-right", SelectWordRight, context),
            KeyBinding::new("cmd-left", LineStart, context),
            KeyBinding::new("cmd-right", LineEnd, context),
            KeyBinding::new("cmd-shift-left", SelectLineStart, context),
            KeyBinding::new("cmd-shift-right", SelectLineEnd, context),
            KeyBinding::new("cmd-up", Top, context),
            KeyBinding::new("cmd-down", Bottom, context),
            KeyBinding::new("cmd-shift-up", SelectTop, context),
            KeyBinding::new("cmd-shift-down", SelectBottom, context),
            KeyBinding::new("cmd-backspace", DeleteToStart, context),
            KeyBinding::new("cmd-a", SelectAll, context),
            KeyBinding::new("cmd-v", Paste, context),
            KeyBinding::new("cmd-c", Copy, context),
            KeyBinding::new("cmd-x", Cut, context),
            KeyBinding::new("cmd-z", Undo, context),
            KeyBinding::new("cmd-shift-z", Redo, context),
            KeyBinding::new("cmd-s", Save, context),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-left", WordLeft, context),
            KeyBinding::new("ctrl-right", WordRight, context),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, context),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, context),
            KeyBinding::new("ctrl-home", Top, context),
            KeyBinding::new("ctrl-end", Bottom, context),
            KeyBinding::new("ctrl-shift-home", SelectTop, context),
            KeyBinding::new("ctrl-shift-end", SelectBottom, context),
            KeyBinding::new("ctrl-a", SelectAll, context),
            KeyBinding::new("ctrl-v", Paste, context),
            KeyBinding::new("ctrl-c", Copy, context),
            KeyBinding::new("ctrl-x", Cut, context),
            KeyBinding::new("ctrl-z", Undo, context),
            KeyBinding::new("ctrl-shift-z", Redo, context),
            KeyBinding::new("ctrl-y", Redo, context),
            KeyBinding::new("ctrl-s", Save, context),
        ]);
    }
}

pub enum EditorEvent {
    /// 内容变了（由用户改的）。
    Edited,
    /// 按了保存的快捷键。
    Save,
}

/// 撤销时回到的样子。
type Step = (String, Range<usize>);

/// 排好的各行：每一行从第几个字节开始、画在多高的地方。
struct Laid {
    width: Pixels,
    line_height: Pixels,
    lines: Vec<(usize, Pixels, WrappedLine)>,
    height: Pixels,
}

impl Laid {
    /// 第 `offset` 个字节在哪。折行处算下一行的开头，不算上一行的结尾：不然向下走会停在那里。
    fn position(&self, offset: usize) -> Point<Pixels> {
        let index = self.lines.partition_point(|(start, ..)| *start <= offset).saturating_sub(1);
        let Some((start, top, line)) = self.lines.get(index) else { return Point::default() };
        let within = (offset - start).min(line.len());
        let (row, from) = breaks(line).take_while(|at| *at <= within).fold((0, 0), |(row, _), at| (row + 1, at));
        let x = line.unwrapped_layout.x_for_index(within) - line.unwrapped_layout.x_for_index(from);
        point(x, *top + self.line_height * row as f32)
    }

    /// 离这一点最近的字节。
    fn offset(&self, at: Point<Pixels>) -> usize {
        let y = at.y.max(px(0.));
        let index = self.lines.partition_point(|(_, top, _)| *top <= y).saturating_sub(1);
        let Some((start, top, line)) = self.lines.get(index) else { return 0 };
        let rows = line.wrap_boundaries().len();
        let row = (((y - *top) / self.line_height) as usize).min(rows);
        // 取一行正中间的高度，避开两行交界处的误差。
        let spot = point(at.x.max(px(0.)), self.line_height * (row as f32 + 0.5));
        let within = line.closest_index_for_position(spot, self.line_height).unwrap_or_else(|end| end).min(line.len());
        // 折行处属于下一行，所以这一行最右边是它前面的那个字。
        let end = breaks(line).nth(row);
        let within = if end == Some(within) { line.text[..within].grapheme_indices(true).next_back().map_or(0, |(at, _)| at) } else { within };
        start + within
    }
}

/// 一行里在哪些字节处折行。
fn breaks(line: &WrappedLine) -> impl Iterator<Item = usize> + '_ {
    line.wrap_boundaries().iter().map(|at| line.unwrapped_layout.runs[at.run_ix].glyphs[at.glyph_ix].index)
}

pub struct Editor {
    focus_handle: FocusHandle,
    content: String,
    read_only: bool,
    selected: Range<usize>,
    reversed: bool,
    /// 输入法正在拼写、还没有确定的部分。
    marked: Option<Range<usize>>,
    laid: Option<Rc<Laid>>,
    /// 文字画在窗口的哪里（随滚动变）。
    bounds: Option<Bounds<Pixels>>,
    scroll: ScrollHandle,
    /// 光标动过，下一次画的时候要让它看得见。
    follow: bool,
    /// 上一次画的时候看得见的部分有多高。
    view: Pixels,
    selecting: bool,
    /// 上下走的时候一直对着的横坐标。
    goal: Option<Pixels>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// 上一次打字在什么时候、打到了哪里；接着打的算同一步。
    typed: Option<(Instant, usize)>,
}

impl EventEmitter<EditorEvent> for Editor {}

impl Editor {
    /// 光标在开头：从头读起。
    pub fn new(content: &str, read_only: bool, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: content.replace("\r\n", "\n"),
            read_only,
            selected: 0..0,
            reversed: false,
            marked: None,
            laid: None,
            bounds: None,
            scroll: ScrollHandle::new(),
            follow: false,
            view: px(0.),
            selecting: false,
            goal: None,
            undo: Vec::new(),
            redo: Vec::new(),
            typed: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    fn cursor(&self) -> usize {
        if self.reversed { self.selected.start } else { self.selected.end }
    }

    fn moved(&mut self, window: &Window, cx: &mut Context<Self>) {
        (self.follow, self.goal, self.typed) = (true, None, None);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        (self.selected, self.reversed) = (offset..offset, false);
        self.moved(window, cx);
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let anchor = if self.reversed { self.selected.end } else { self.selected.start };
        (self.selected, self.reversed) = (anchor.min(offset)..anchor.max(offset), offset < anchor);
        self.moved(window, cx);
    }

    fn go(&mut self, offset: usize, select: bool, window: &Window, cx: &mut Context<Self>) {
        if select { self.select_to(offset, window, cx) } else { self.move_to(offset, window, cx) }
    }

    /// 这个位置所在的一行（按 \n 分）从哪里到哪里。
    fn line_at(&self, offset: usize) -> Range<usize> {
        let start = self.content[..offset].rfind('\n').map_or(0, |at| at + 1);
        start..self.content[offset..].find('\n').map_or(self.content.len(), |at| offset + at)
    }

    /// 只在一行里找前后的字：整篇从头数，文档长时每按一下都要等。
    fn previous(&self, offset: usize) -> usize {
        let line = self.line_at(offset);
        self.content[line.start..offset].grapheme_indices(true).next_back().map_or(offset.saturating_sub(1), |(at, _)| line.start + at)
    }

    fn next(&self, offset: usize) -> usize {
        let line = self.line_at(offset);
        self.content[offset..line.end].graphemes(true).next().map_or((offset + 1).min(self.content.len()), |first| offset + first.len())
    }

    fn previous_word(&self, offset: usize) -> usize {
        let line = self.line_at(offset);
        let word = self.content[line.start..offset].split_word_bound_indices().rev().find(|(_, word)| !word.trim().is_empty());
        word.map_or(if line.start == offset { self.previous(offset) } else { line.start }, |(at, _)| line.start + at)
    }

    fn next_word(&self, offset: usize) -> usize {
        let line = self.line_at(offset);
        let word = self.content[offset..line.end].split_word_bound_indices().find(|(_, word)| !word.trim().is_empty());
        word.map_or(if line.end == offset { self.next(offset) } else { line.end }, |(at, word)| offset + at + word.len())
    }

    /// 上下走几行（按折好的行算）。
    fn vertical(&mut self, rows: f32, select: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(laid) = self.laid.clone() else { return };
        let from = if self.selected.is_empty() || select {
            self.cursor()
        } else if rows < 0. {
            self.selected.start
        } else {
            self.selected.end
        };
        let at = laid.position(from);
        let goal = self.goal.unwrap_or(at.x);
        let y = at.y + laid.line_height * (rows + 0.5);
        let to = if y < px(0.) {
            0
        } else if y > laid.height {
            self.content.len()
        } else {
            laid.offset(point(goal, y))
        };
        self.go(to, select, window, cx);
        self.goal = Some(goal);
    }

    /// 折好的一行的开头或结尾。
    fn edge(&self, end: bool) -> usize {
        let Some(laid) = &self.laid else { return self.cursor() };
        let y = laid.position(self.cursor()).y + laid.line_height * 0.5;
        laid.offset(point(if end { Pixels::MAX } else { px(0.) }, y))
    }

    /// 看得见多少行。
    fn page(&self) -> f32 {
        let Some(laid) = &self.laid else { return 1. };
        (self.scroll.bounds().size.height / laid.line_height - 2.).floor().max(1.)
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() { self.previous(self.cursor()) } else { self.selected.start };
        self.move_to(to, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() { self.next(self.cursor()) } else { self.selected.end };
        self.move_to(to, window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        (self.selected, self.reversed) = (0..self.content.len(), false);
        self.moved(window, cx);
        // 全选时留在原处。
        self.follow = false;
    }

    fn remove_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let (typed, range) = (self.typed, self.selected.clone());
        if range.is_empty() {
            self.select_to(offset, window, cx);
        }
        self.typed = typed;
        self.replace_text_in_range(None, "", window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        // 新的一行和上一行缩进一样多：YAML 靠缩进分层。
        let start = self.line_at(self.selected.start).start;
        let indent: String = self.content[start..self.selected.start].chars().take_while(|c| *c == ' ').collect();
        self.replace_text_in_range(None, &format!("\n{indent}"), window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.typed = None;
            self.replace_text_in_range(None, &text.replace("\r\n", "\n").replace('\r', "\n"), window, cx);
            self.typed = None;
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() && !self.read_only {
            self.copy(&Copy, window, cx);
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    /// 改之前记下现在的样子。
    fn remember(&mut self) {
        self.undo.push((self.content.clone(), self.selected.clone()));
        if self.undo.len() > STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        // 正在拼写时由输入法自己处理。
        if self.marked.is_some() {
            return;
        }
        let Some((content, selected)) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return };
        let now = (std::mem::replace(&mut self.content, content), std::mem::replace(&mut self.selected, selected));
        if back { self.redo.push(now) } else { self.undo.push(now) }
        (self.reversed, self.laid) = (false, None);
        self.moved(window, cx);
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(EditorEvent::Edited);
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        match (&self.bounds, &self.laid) {
            (Some(bounds), Some(laid)) => laid.offset(position - bounds.origin),
            _ => 0,
        }
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let at = self.index_at(event.position);
        match event.click_count {
            2 => {
                let line = self.line_at(at);
                let word = self.content[line.clone()].split_word_bound_indices().find(|(start, word)| line.start + start + word.len() > at);
                self.selected = word.map_or(at..at, |(start, word)| line.start + start..line.start + start + word.len());
                self.reversed = false;
                self.moved(window, cx);
            }
            3 => {
                (self.selected, self.reversed) = (self.line_at(at), false);
                self.moved(window, cx);
            }
            _ => {
                self.selecting = true;
                self.go(at, event.modifiers.shift, window, cx);
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    /// 系统输入法用 UTF-16 计位置，这里用 UTF-8。
    fn from_utf16(&self, offset: usize) -> usize {
        let mut units = 0;
        self.content
            .char_indices()
            .find_map(|(at, c)| {
                let here = units >= offset;
                units += c.len_utf16();
                here.then_some(at)
            })
            .unwrap_or(self.content.len())
    }

    fn to_utf16(&self, offset: usize) -> usize {
        self.content[..offset].encode_utf16().count()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.from_utf16(range.start)..self.from_utf16(range.end)
    }

    /// 替换一段内容，返回新内容开始的位置。没有指定范围时替换正在拼写的部分，否则替换选中的。
    fn splice(&mut self, range: Option<Range<usize>>, text: &str) -> usize {
        let range = range.map(|range| self.range_from_utf16(&range)).or(self.marked.clone()).unwrap_or(self.selected.clone());
        self.content.replace_range(range.clone(), text);
        (self.reversed, self.laid, self.follow, self.goal) = (false, None, true, None);
        range.start
    }

    /// 按这个宽度排好；内容和宽度都没变时用上一次的。
    fn lay(&mut self, width: Pixels, window: &mut Window) -> Rc<Laid> {
        let line_height = window.line_height();
        if let Some(laid) = self.laid.as_ref().filter(|laid| laid.width == width && laid.line_height == line_height) {
            return laid.clone();
        }
        let style = window.text_style();
        let run = |len: usize, underline: bool| TextRun {
            len,
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: underline.then_some(UnderlineStyle { color: Some(style.color), thickness: px(1.), wavy: false }),
            strikethrough: None,
        };
        let marked = self.marked.clone().unwrap_or(0..0);
        let runs: Vec<TextRun> = [run(marked.start, false), run(marked.len(), true), run(self.content.len() - marked.end, false)].into_iter().filter(|run| run.len > 0).collect();
        let shaped = window.text_system().shape_text(self.content.clone().into(), style.font_size.to_pixels(window.rem_size()), &runs, Some(width), None).unwrap_or_default();
        let (mut start, mut top) = (0, px(0.));
        let mut lines = Vec::with_capacity(shaped.len());
        for line in shaped {
            let (len, height) = (line.len(), line.size(line_height).height);
            lines.push((start, top, line));
            start += len + 1;
            top += height;
        }
        let laid = Rc::new(Laid { width, line_height, lines, height: top.max(line_height) });
        self.laid = Some(laid.clone());
        laid
    }

    /// 光标不在看得见的范围里时滚过去。返回真表示滚动了，要再画一次。
    fn reveal(&mut self, laid: &Laid) -> bool {
        let view = self.scroll.bounds().size.height;
        // 上面多出一条提示，看得见的部分就矮了，光标可能被挤到外面。
        let was_shown = {
            let at = laid.position(self.cursor()).y + self.scroll.offset().y;
            at >= px(0.) && at < self.view
        };
        self.follow |= view < self.view && was_shown;
        self.view = view;
        if !self.follow || view <= px(0.) {
            return false;
        }
        self.follow = false;
        let (top, now) = (laid.position(self.cursor()).y, self.scroll.offset());
        // 上下各留一点余地。
        let margin = laid.line_height.min(view / 4.);
        let (lowest, highest) = (view - top - laid.line_height - margin, margin - top);
        let wanted = now.y.min(lowest).max(highest.min(px(0.))).min(px(0.));
        if wanted == now.y {
            return false;
        }
        self.scroll.set_offset(point(now.x, wanted));
        true
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(&mut self, range: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let range = self.range_from_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected), reversed: self.reversed })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        (self.selected, self.reversed) = (self.range_from_utf16(&range), false);
        self.moved(window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.to_utf16(self.content.len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.marked, self.laid) = (None, None);
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let target = range.as_ref().map(|range| self.range_from_utf16(range)).or(self.marked.clone()).unwrap_or(self.selected.clone());
        if target.is_empty() && text.is_empty() {
            return;
        }
        // 拼写开始时已经记过一步。
        let together = self.typed.is_some_and(|(at, end)| at.elapsed() < PAUSE && (end == target.start || end == target.end)) && !text.contains('\n');
        if self.marked.is_none() && !together {
            self.remember();
        }
        let end = self.splice(range, text) + text.len();
        self.selected = end..end;
        self.marked = None;
        self.typed = (!text.contains('\n')).then(|| (Instant::now(), end));
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(EditorEvent::Edited);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        if self.marked.is_none() {
            self.remember();
        }
        let start = self.splice(range, text);
        let end = start + text.len();
        self.marked = (!text.is_empty()).then_some(start..end);
        self.selected = match selected {
            Some(selected) => {
                let base = self.to_utf16(start);
                let chosen = self.range_from_utf16(&(base + selected.start..base + selected.end));
                chosen.start.min(end)..chosen.end.min(end)
            }
            None => end..end,
        };
        self.typed = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(EditorEvent::Edited);
        cx.notify();
    }

    fn bounds_for_range(&mut self, range: Range<usize>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let laid = self.laid.clone()?;
        let range = self.range_from_utf16(&range);
        let (from, to) = (laid.position(range.start), laid.position(range.end));
        let right = if to.y == from.y { to.x.max(from.x) } else { bounds.size.width };
        Some(Bounds::from_corners(bounds.origin + from, bounds.origin + point(right, from.y + laid.line_height)))
    }

    fn character_index_for_point(&mut self, position: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.to_utf16(self.index_at(position)))
    }
}

struct TextElement {
    editor: Entity<Editor>,
}

struct Prepared {
    laid: Rc<Laid>,
    cursor: PaintQuad,
    selection: Vec<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Prepared>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, window: &mut Window, _: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.flex_shrink = 0.;
        let editor = self.editor.clone();
        // 排版的时候文字样式已经退回到外层的了，先记下来。
        let text_style = window.text_style();
        let layout = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => px(600.),
            });
            let refinement = gpui::TextStyleRefinement {
                font_family: Some(text_style.font_family.clone()),
                font_size: Some(text_style.font_size),
                line_height: Some(text_style.line_height),
                color: Some(text_style.color),
                ..Default::default()
            };
            let height = window.with_text_style(Some(refinement), |window| editor.update(cx, |editor, _| editor.lay(width, window).height));
            size(width, height)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Prepared> {
        let (laid, moved) = self.editor.update(cx, |editor, _| {
            let laid = editor.lay(bounds.size.width, window);
            let moved = editor.reveal(&laid);
            (laid, moved)
        });
        if moved {
            let editor = self.editor.clone();
            window.on_next_frame(move |_, cx| editor.update(cx, |_, cx| cx.notify()));
        }
        let editor = self.editor.read(cx);
        let line = laid.line_height;
        let caret = bounds.origin + laid.position(editor.cursor());
        let cursor = fill(Bounds::new(caret, size(px(1.5), line)), rgb(BLUE));
        let mut selection = Vec::new();
        if !editor.selected.is_empty() {
            let (from, to) = (laid.position(editor.selected.start), laid.position(editor.selected.end));
            let mut quad = |left: Pixels, top: Pixels, right: Pixels, bottom: Pixels| {
                if right > left && bottom > top {
                    selection.push(fill(Bounds::from_corners(bounds.origin + point(left, top), bounds.origin + point(right, bottom)), rgba(0x0969da30)));
                }
            };
            if from.y == to.y {
                quad(from.x, from.y, to.x, from.y + line);
            } else {
                quad(from.x, from.y, bounds.size.width, from.y + line);
                quad(px(0.), from.y + line, bounds.size.width, to.y);
                quad(px(0.), to.y, to.x, to.y + line);
            }
        }
        Some(Prepared { laid, cursor, selection })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepared: &mut Option<Prepared>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(Prepared { laid, cursor, selection }) = prepared.take() else { return };
        let (focus, read_only, selecting) = {
            let editor = self.editor.read(cx);
            (editor.focus_handle.clone(), editor.read_only, editor.selecting)
        };
        if !read_only {
            window.handle_input(&focus, ElementInputHandler::new(bounds, self.editor.clone()), cx);
        }
        for quad in selection {
            window.paint_quad(quad);
        }
        // 只画看得见的行。
        let seen = window.content_mask().bounds;
        for (_, top, line) in &laid.lines {
            let origin = bounds.origin + point(px(0.), *top);
            if origin.y > seen.bottom() {
                break;
            }
            if origin.y + line.size(laid.line_height).height >= seen.top() {
                let _ = line.paint(origin, laid.line_height, gpui::TextAlign::Left, None, window, cx);
            }
        }
        if focus.is_focused(window) && !read_only {
            window.paint_quad(cursor);
        }
        if selecting {
            // 按着拖到外面也接着选，并跟着滚动。
            let editor = self.editor.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() && event.pressed_button == Some(MouseButton::Left) {
                    editor.update(cx, |editor, cx| editor.select_to(editor.index_at(event.position), window, cx));
                }
            });
        }
        self.editor.update(cx, |editor, _| editor.bounds = Some(bounds));
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        /// 一个走动的动作和它的“同时选中”版本。
        macro_rules! motion {
            ($this:expr, $($plain:ident, $select:ident => |$editor:ident| $to:expr;)+) => {
                $this$(
                    .on_action(cx.listener(|$editor, _: &$plain, window, cx| { let to = $to; $editor.go(to, false, window, cx) }))
                    .on_action(cx.listener(|$editor, _: &$select, window, cx| { let to = $to; $editor.go(to, true, window, cx) }))
                )+
            };
        }
        let area = div()
            .id("editor")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(|this, _: &SelectLeft, window, cx| this.select_to(this.previous(this.cursor()), window, cx)))
            .on_action(cx.listener(|this, _: &SelectRight, window, cx| this.select_to(this.next(this.cursor()), window, cx)))
            .on_action(cx.listener(|this, _: &Up, window, cx| this.vertical(-1., false, window, cx)))
            .on_action(cx.listener(|this, _: &Down, window, cx| this.vertical(1., false, window, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, window, cx| this.vertical(-1., true, window, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, window, cx| this.vertical(1., true, window, cx)))
            .on_action(cx.listener(|this, _: &PageUp, window, cx| this.vertical(-this.page(), false, window, cx)))
            .on_action(cx.listener(|this, _: &PageDown, window, cx| this.vertical(this.page(), false, window, cx)))
            .on_action(cx.listener(|this, _: &Backspace, window, cx| this.remove_to(this.previous(this.cursor()), window, cx)))
            .on_action(cx.listener(|this, _: &Delete, window, cx| this.remove_to(this.next(this.cursor()), window, cx)))
            .on_action(cx.listener(|this, _: &DeleteToStart, window, cx| this.remove_to(this.edge(false), window, cx)))
            .on_action(cx.listener(|this, _: &Indent, window, cx| this.replace_text_in_range(None, "  ", window, cx)))
            .on_action(cx.listener(|this, _: &Undo, window, cx| this.step(true, window, cx)))
            .on_action(cx.listener(|this, _: &Redo, window, cx| this.step(false, window, cx)))
            .on_action(cx.listener(|_, _: &Save, _, cx| cx.emit(EditorEvent::Save)))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut));
        let area = motion!(area,
            WordLeft, SelectWordLeft => |this| this.previous_word(this.cursor());
            WordRight, SelectWordRight => |this| this.next_word(this.cursor());
            LineStart, SelectLineStart => |this| this.edge(false);
            LineEnd, SelectLineEnd => |this| this.edge(true);
            Top, SelectTop => |_this| 0;
            Bottom, SelectBottom => |this| this.content.len();
        );
        area.on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .font_family(crate::style::MONO)
            .text_size(px(12.5))
            .line_height(px(20.))
            .text_color(rgb(TEXT))
            .child(TextElement { editor: cx.entity() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(text: &str, read_only: bool, cx: &mut gpui::TestAppContext) -> gpui::WindowHandle<Editor> {
        let window = cx.add_window(|_, cx| Editor::new(text, read_only, cx));
        cx.run_until_parked();
        window
    }

    #[gpui::test]
    fn typing_is_undone_in_steps_and_input_methods_count_as_one(cx: &mut gpui::TestAppContext) {
        let window = open("一\n  key: 二\n", false, cx);
        window
            .update(cx, |editor, window, cx| {
                let end = editor.text().len() - 1;
                editor.move_to(end, window, cx);
                editor.newline(&Newline, window, cx);
                for letter in ["a", "b", "c"] {
                    editor.replace_text_in_range(None, letter, window, cx);
                }
                assert_eq!(editor.text(), "一\n  key: 二\n  abc\n");
                editor.replace_and_mark_text_in_range(None, "chong", None, window, cx);
                editor.replace_and_mark_text_in_range(None, "chong xie", None, window, cx);
                editor.replace_text_in_range(None, "重写", window, cx);
                assert_eq!(editor.text(), "一\n  key: 二\n  abc重写\n");
                editor.step(true, window, cx);
                assert_eq!(editor.text(), "一\n  key: 二\n  abc\n");
                editor.step(true, window, cx);
                assert_eq!(editor.text(), "一\n  key: 二\n  \n");
                editor.step(true, window, cx);
                assert_eq!((editor.text(), editor.cursor()), ("一\n  key: 二\n", end));
                editor.step(true, window, cx);
                editor.step(false, window, cx);
                editor.step(false, window, cx);
                editor.step(false, window, cx);
                assert_eq!(editor.text(), "一\n  key: 二\n  abc重写\n");
            })
            .unwrap();
    }

    #[gpui::test]
    fn moving_up_and_down_visits_every_wrapped_row_and_keeps_the_column(cx: &mut gpui::TestAppContext) {
        let long = "word ".repeat(400);
        let window = open(&format!("first\n{long}\n\nlast 行"), false, cx);
        window
            .update(cx, |editor, window, cx| {
                let laid = editor.laid.clone().unwrap();
                let rows = (laid.height / laid.line_height).round() as usize;
                assert!(rows > 6, "{rows}");
                // 从头一直往下，每一步都到下一行，最后到结尾那一行。
                for row in 1..rows {
                    editor.vertical(1., false, window, cx);
                    assert_eq!(laid.position(editor.cursor()).y, laid.line_height * row as f32);
                    assert_eq!(laid.position(editor.cursor()).x, px(0.));
                }
                assert_eq!(&editor.text()[editor.cursor()..], "last 行");
                editor.move_to(editor.edge(true), window, cx);
                assert_eq!(editor.cursor(), editor.text().len());
                // 经过空行之后回到原来的列。
                let column = laid.position(editor.cursor()).x;
                editor.vertical(-1., false, window, cx);
                editor.vertical(-1., false, window, cx);
                assert!((laid.position(editor.cursor()).x - column).abs() < px(10.));
                // 每个字的位置和从位置找回来的字是同一个。
                for (at, _) in editor.text().char_indices() {
                    assert_eq!(laid.offset(laid.position(at) + point(px(0.), px(3.))), at);
                }
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_read_only_text_can_be_copied_but_not_changed(cx: &mut gpui::TestAppContext) {
        let window = open("a\r\nb", true, cx);
        window
            .update(cx, |editor, window, cx| {
                editor.select_all(&SelectAll, window, cx);
                editor.cut(&Cut, window, cx);
                editor.newline(&Newline, window, cx);
                editor.remove_to(0, window, cx);
                editor.replace_and_mark_text_in_range(None, "x", None, window, cx);
                assert_eq!(editor.text(), "a\nb");
                editor.copy(&Copy, window, cx);
                assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("a\nb"));
            })
            .unwrap();
    }
}
