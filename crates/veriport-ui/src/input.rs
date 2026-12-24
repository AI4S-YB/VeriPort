//! 单行输入框：光标、选择、复制粘贴，以及系统输入法（可以直接打中文）。密钥用的输入框显示为圆点。
//!
//! 结构照 GPUI 自带的 `input` 示例，加了遮蔽显示和内容过长时的横向滚动。

use std::ops::Range;

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, rgb, rgba, size, App, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine, Style, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::style::{BLUE, CARD, FAINT, MUTED, TEXT};

actions!(text_input, [Backspace, Delete, Left, Right, SelectLeft, SelectRight, SelectAll, Home, End, Paste, Cut, Copy, Clear, Submit]);

const CONTEXT: &str = "TextInput";
/// 遮蔽时每个字显示成的符号。
const DOT: char = '•';

/// 复制粘贴这一类快捷键：macOS 用 Command，其他系统用 Ctrl。
macro_rules! command {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new(command!("a"), SelectAll, context),
        KeyBinding::new(command!("v"), Paste, context),
        KeyBinding::new(command!("c"), Copy, context),
        KeyBinding::new(command!("x"), Cut, context),
        KeyBinding::new(command!("backspace"), Clear, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("enter", Submit, context),
    ]);
}

pub enum InputEvent {
    /// 内容变了（由用户改的）。
    Edited,
    /// 按了回车。
    Submitted,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    /// 每次显示时取，跟着界面语言走。
    placeholder: fn() -> &'static str,
    masked: bool,
    selected: Range<usize>,
    reversed: bool,
    /// 输入法正在拼写、还没有确定的部分。
    marked: Option<Range<usize>>,
    layout: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    /// 内容比输入框宽时，向左移出去多少。
    scroll: Pixels,
    selecting: bool,
}

impl EventEmitter<InputEvent> for TextInput {}

impl TextInput {
    pub fn new(content: &str, masked: bool, placeholder: fn() -> &'static str, cx: &mut Context<Self>) -> Self {
        let end = content.len();
        Self {
            focus_handle: cx.focus_handle(),
            content: content.to_string(),
            placeholder,
            masked,
            selected: end..end,
            reversed: false,
            marked: None,
            layout: None,
            bounds: None,
            scroll: px(0.),
            selecting: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// 由程序改内容，不发 `Edited`。
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.content = text.to_string();
        self.selected = text.len()..text.len();
        (self.reversed, self.marked) = (false, None);
        cx.notify();
    }

    fn shown(&self) -> String {
        if self.masked { self.content.chars().map(|_| DOT).collect() } else { self.content.clone() }
    }

    /// 内容里的位置 → 显示文字里的位置。
    fn to_shown(&self, offset: usize) -> usize {
        if self.masked { self.content[..offset].chars().count() * DOT.len_utf8() } else { offset }
    }

    fn from_shown(&self, offset: usize) -> usize {
        if !self.masked {
            return offset;
        }
        self.content.char_indices().nth(offset / DOT.len_utf8()).map_or(self.content.len(), |(at, _)| at)
    }

    fn cursor(&self) -> usize {
        if self.reversed { self.selected.start } else { self.selected.end }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected = offset..offset;
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn previous(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).rev().find_map(|(at, _)| (at < offset).then_some(at)).unwrap_or(0)
    }

    fn next(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).find_map(|(at, _)| (at > offset).then_some(at)).unwrap_or(self.content.len())
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() { self.previous(self.cursor()) } else { self.selected.start };
        self.move_to(to, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() { self.next(self.cursor()) } else { self.selected.end };
        self.move_to(to, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous(self.cursor()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next(self.cursor()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(self.previous(self.cursor()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(self.next(self.cursor()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn clear(&mut self, _: &Clear, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = 0..self.content.len();
        self.replace_text_in_range(None, "", window, cx);
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Submitted);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.trim().replace(['\n', '\r'], " "), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        // 遮蔽的内容不往剪贴板里放。
        if !self.selected.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected.clone()].to_string()));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(line)) = (self.bounds.as_ref(), self.layout.as_ref()) else { return 0 };
        if self.content.is_empty() {
            return 0;
        }
        self.from_shown(line.closest_index_for_x(position.x - bounds.left() + self.scroll)).min(self.content.len())
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.selecting = true;
        window.focus(&self.focus_handle, cx);
        let at = self.index_at(event.position);
        if event.modifiers.shift {
            self.select_to(at, window, cx);
        } else {
            self.move_to(at, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.select_to(self.index_at(event.position), window, cx);
        }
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
        self.reversed = false;
        range.start
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(&mut self, range: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let range = self.range_from_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected), reversed: self.reversed })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = self.range_from_utf16(&range);
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.to_utf16(self.content.len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.content.clone();
        let end = self.splice(range, text) + text.len();
        self.selected = end..end;
        self.marked = None;
        window.notify_text_input_changed(&self.focus_handle);
        if self.content != before {
            cx.emit(InputEvent::Edited);
        }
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
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Edited);
        cx.notify();
    }

    fn bounds_for_range(&mut self, range: Range<usize>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let line = self.layout.as_ref()?;
        let range = self.range_from_utf16(&range);
        let x = |offset: usize| bounds.left() + line.x_for_index(self.to_shown(offset)) - self.scroll;
        Some(Bounds::from_corners(point(x(range.start), bounds.top()), point(x(range.end), bounds.bottom())))
    }

    fn character_index_for_point(&mut self, position: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.to_utf16(self.index_at(position)))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct Prepared {
    line: ShapedLine,
    scroll: Pixels,
    cursor: PaintQuad,
    selection: Option<PaintQuad>,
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

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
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
        let input = self.input.read(cx);
        let style = window.text_style();
        let empty = input.content.is_empty();
        let text = if empty { (input.placeholder)().to_string() } else { input.shown() };
        let color = if empty { rgb(MUTED).into() } else { style.color };
        let run = |len: usize, underline: bool| TextRun {
            len,
            font: style.font(),
            color,
            background_color: None,
            underline: underline.then_some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }),
            strikethrough: None,
        };
        let runs: Vec<TextRun> = match input.marked.as_ref().filter(|_| !empty) {
            Some(marked) => {
                let (from, to) = (input.to_shown(marked.start), input.to_shown(marked.end));
                [run(from, false), run(to - from, true), run(text.len() - to, false)].into_iter().filter(|run| run.len > 0).collect()
            }
            None => vec![run(text.len(), false)],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(text.into(), font_size, &runs, None);
        let x = |offset: usize| if empty { px(0.) } else { line.x_for_index(input.to_shown(offset)) };

        // 让光标始终在看得见的范围里。
        let (width, caret) = (bounds.size.width - px(2.), x(input.cursor()));
        let longest = (if empty { px(0.) } else { x(input.content.len()) } - width).max(px(0.));
        let scroll = input.scroll.min(caret).max(caret - width).min(longest).max(px(0.));
        let left = bounds.left() - scroll;
        let cursor = fill(Bounds::new(point(left + caret, bounds.top()), size(px(1.5), bounds.size.height)), rgb(BLUE));
        let selection = (!input.selected.is_empty()).then(|| {
            let corners = Bounds::from_corners(
                point(left + x(input.selected.start), bounds.top()),
                point(left + x(input.selected.end), bounds.bottom()),
            );
            fill(corners, rgba(0x0969da30))
        });
        Some(Prepared { line, scroll, cursor, selection })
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
        let Some(Prepared { line, scroll, cursor, selection }) = prepared.take() else { return };
        let focus = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        if let Some(selection) = selection {
            window.paint_quad(selection);
        }
        let origin = point(bounds.left() - scroll, bounds.top());
        let _ = line.paint(origin, window.line_height(), gpui::TextAlign::Left, None, window, cx);
        if focus.is_focused(window) {
            window.paint_quad(cursor);
        }
        self.input.update(cx, |input, _| (input.layout, input.bounds, input.scroll) = (Some(line), Some(bounds), scroll));
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::clear))
            .on_action(cx.listener(Self::submit))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .px_3()
            .py(px(6.))
            .rounded(px(8.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(if focused { TEXT } else { FAINT }))
            .child(div().w_full().overflow_hidden().child(TextElement { input: cx.entity() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn input_methods_compose_and_commit(cx: &mut gpui::TestAppContext) {
        cx.update(bind_keys);
        let window = cx.add_window(|_, cx| TextInput::new("用 ", false, || "", cx));
        window
            .update(cx, |input, window, cx| {
                // 拼写中的内容可以反复替换，确定后只留下最终的字。
                input.replace_and_mark_text_in_range(None, "chong", None, window, cx);
                input.replace_and_mark_text_in_range(None, "chong xie", None, window, cx);
                assert_eq!(input.text(), "用 chong xie");
                assert_eq!(input.marked_text_range(window, cx), Some(2..11));
                input.replace_text_in_range(None, "重写", window, cx);
                assert_eq!((input.text(), input.marked.clone()), ("用 重写", None));
                input.left(&Left, window, cx);
                input.backspace(&Backspace, window, cx);
                assert_eq!(input.text(), "用 写");
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_masked_field_never_shows_or_copies_its_content(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, cx| TextInput::new("sk-密钥", true, || "", cx));
        window
            .update(cx, |input, window, cx| {
                assert_eq!(input.shown(), "•••••");
                assert_eq!(input.from_shown(input.to_shown(6)), 6);
                input.select_all(&SelectAll, window, cx);
                input.copy(&Copy, window, cx);
                assert!(cx.read_from_clipboard().is_none());
                input.clear(&Clear, window, cx);
                assert_eq!(input.text(), "");
            })
            .unwrap();
    }
}
