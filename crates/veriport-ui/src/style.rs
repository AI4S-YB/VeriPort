//! 界面的配色和基本部件，各页共用。
//!
//! 颜色只用来表示两件事：是谁（角色的颜色，见 [`crate::cast`]）和结果如何（绿、黄、红、蓝）。
//! 按钮和导航只用墨色，这样一眼看到颜色时，它一定在说明什么。

use gpui::{div, prelude::*, px, relative, rgb, Div, ElementId, FontWeight, SharedString, Stateful};

use crate::cast;

pub const BG: u32 = 0xf7f8fa;
pub const SIDEBAR: u32 = 0xeceff3;
pub const CARD: u32 = 0xffffff;
pub const FIELD: u32 = 0xeef1f5;
pub const BORDER: u32 = 0xe1e5ea;
pub const TEXT: u32 = 0x18212b;
pub const MUTED: u32 = 0x647082;
pub const FAINT: u32 = 0xced4dc;
pub const GREEN: u32 = 0x1a7f4b;
pub const AMBER: u32 = 0x9a6100;
pub const RED: u32 = 0xc4302b;
pub const BLUE: u32 = 0x2563c9;
pub const GRAY: u32 = 0x56616f;

/// 路径、模型名和终端用等宽字体：它们要逐字核对。
pub const MONO: &str = if cfg!(target_os = "macos") { "Menlo" } else if cfg!(windows) { "Consolas" } else { "DejaVu Sans Mono" };

/// 一页的标题和一句说明。
pub fn title(text: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
    let note: SharedString = note.into();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .child(div().text_size(px(22.)).line_height(relative(1.3)).font_weight(FontWeight::BOLD).child(text.into()))
        .children((!note.is_empty()).then(|| div().text_color(rgb(MUTED)).child(note)))
}

/// 白底的一块，里面自己留边距。
pub fn card() -> Div {
    panel().gap_2().p_4()
}

/// 白底的一块，内容是一行行的（见 [`line`]），边距由行自己留。
pub fn panel() -> Div {
    div().flex().flex_col().bg(rgb(CARD)).border_1().border_color(rgb(BORDER)).rounded(px(10.))
}

/// [`panel`] 里的一行，除第一行外上面有一条细线。
pub fn line(first: bool) -> Div {
    div().w_full().flex().items_center().gap_3().px_4().py(px(10.)).min_h(px(46.)).when(!first, |this| this.border_t_1().border_color(rgb(BORDER)))
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(text.into())
}

pub fn muted(text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(rgb(MUTED)).child(text.into())
}

pub fn note(text: impl Into<SharedString>, color: u32) -> Div {
    div().text_xs().text_color(rgb(color)).child(text.into())
}

pub fn mono(text: impl Into<SharedString>) -> Div {
    div().text_xs().font_family(MONO).child(text.into())
}

pub fn badge(text: impl Into<SharedString>, color: u32) -> Div {
    let ink = if color == FAINT { MUTED } else { color };
    div()
        .flex_none()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(5.))
        .bg(rgb(cast::tint(color, 0.13)))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(ink))
        .child(text.into())
}

/// 次要按钮。`active` 表示选中。
pub fn pill(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    let (background, foreground, border) = if active { (TEXT, 0xffffff, TEXT) } else { (CARD, TEXT, BORDER) };
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py(px(4.))
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(background))
        .text_color(rgb(foreground))
        .cursor_pointer()
        .when(!active, |this| this.hover(|this| this.bg(rgb(FIELD))))
        .child(label.into())
}

/// 不抢眼的按钮：没有边框，一行里有好几个动作时用。
pub fn quiet(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(9.))
        .py(px(4.))
        .rounded(px(7.))
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .hover(|this| this.bg(rgb(FIELD)).text_color(rgb(TEXT)))
        .child(label.into())
}

/// 只占一行、放不下时以省略号结尾。不裁剪：中英文混排时省略号会略微超出算好的宽度，裁掉就看不见了。
pub fn one_line(this: Div) -> Div {
    this.min_w_0().whitespace_nowrap().text_ellipsis()
}

/// 最多占 `lines` 行，其余同 [`one_line`]。
pub fn clamped(this: Div, lines: usize) -> Div {
    let mut this = this.min_w_0().line_clamp(lines).text_ellipsis();
    this.style().overflow = Default::default();
    this
}

/// 可以点开的一行前面的箭头。
pub fn chevron(open: bool) -> Div {
    div().flex_none().w(px(14.)).text_size(px(15.)).line_height(relative(1.)).text_color(rgb(MUTED)).child(if open { "▾" } else { "▸" })
}

/// 做到了几分之几的细条；没有数字时是空的。
pub fn bar(done: usize, total: usize, color: u32) -> Div {
    let fraction = if total == 0 { 0. } else { done as f32 / total as f32 };
    div().w_full().h(px(4.)).rounded_full().overflow_hidden().bg(rgb(FIELD)).child(div().h_full().w(relative(fraction)).bg(rgb(color)))
}

/// 一页里最主要的那个动作。
pub fn primary(id: &'static str, label: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(18.))
        .py(px(7.))
        .rounded(px(8.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(if enabled { 0xffffff } else { MUTED }))
        .bg(rgb(if enabled { TEXT } else { FIELD }))
        .when(enabled, |this| this.cursor_pointer().hover(|this| this.bg(rgb(0x33404f))))
        .child(label.into())
}

/// 几选一：并排的几段放在一个浅色槽里，选中的一段浮起来。
pub fn segmented(segments: impl IntoIterator<Item = Stateful<Div>>) -> Div {
    div().flex().child(div().flex().flex_wrap().gap(px(2.)).p(px(3.)).rounded(px(9.)).bg(rgb(FIELD)).children(segments))
}

pub fn segment(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py(px(3.))
        .rounded(px(6.))
        .cursor_pointer()
        .map(|this| {
            if active {
                this.bg(rgb(CARD)).shadow_xs().font_weight(FontWeight::SEMIBOLD)
            } else {
                this.text_color(rgb(MUTED)).hover(|this| this.text_color(rgb(TEXT)))
            }
        })
        .child(label.into())
}

/// 左边是名称、右边是内容的一行表单。
pub fn field(name: &'static str, content: Div) -> Div {
    div()
        .w_full()
        .flex()
        .items_start()
        .gap_3()
        .child(div().flex_none().w(px(96.)).pt(px(6.)).text_color(rgb(MUTED)).child(name))
        .child(content.flex_1().min_w_0())
}

/// 完成了多少，用一排方块表示，和角色头像是同一种画法。
pub fn blocks(fraction: f32) -> Div {
    const COUNT: usize = 56;
    let filled = (fraction * COUNT as f32).round() as usize;
    div().w_full().flex().gap(px(2.)).children((0..COUNT).map(|index| div().flex_1().h(px(10.)).rounded(px(1.)).bg(rgb(if index < filled { TEXT } else { BORDER }))))
}

/// 状态标记：✓、✗ 或 !，画在一个小方块里。
pub fn mark(ok: Option<bool>) -> Div {
    let (text, color) = match ok {
        Some(true) => ("✓", GREEN),
        Some(false) => ("✗", RED),
        None => ("!", AMBER),
    };
    div()
        .flex_none()
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .bg(rgb(cast::tint(color, 0.14)))
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(color))
        .child(text)
}
