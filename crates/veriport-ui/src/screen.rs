//! “Agent 活动”页的可选终端：显示后台那个 Claude Code 的画面，并把按键送过去。
//!
//! 画面的解析交给 alacritty 的终端内核；程序由 `veriport tty-host` 托管（见 veriport_core::tty），
//! 这里只读它的屏幕记录、画出来。

use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as Cell, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{viewport_to_point, Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb};
use gpui::{
    canvas, fill, font, point, ClipboardItem, ElementInputHandler, EntityInputHandler, FocusHandle, Focusable, FontStyle, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, StrikethroughStyle, TextAlign, TextRun, UTF16Selection, UnderlineStyle,
};
use veriport_core::tty::{Link, Message};

use crate::terminal::{SCREEN, SCREEN_TEXT};
use crate::*;

mod approval;
pub use approval::{Approval, Mode, Prompt, Request};

const FONT_SIZE: f32 = 12.5;
const LINE_HEIGHT: f32 = 17.;
/// 读新画面的间隔。打字的回显也要等它，所以比别处短得多。
const FRAME: Duration = Duration::from_millis(25);
/// 一次最多读这么多，打开很长的记录时界面不会停住。
const CHUNK: u64 = 2 * 1024 * 1024;

/// 16 种基本颜色，按 ANSI 的次序。
const PALETTE: [u32; 16] = [
    0x484f58, 0xff7b72, 0x7ee787, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x76e3ea, 0xd0d7de, 0x6e7681, 0xffa198, 0xa5f3ad, 0xf2cc60, 0xa5d6ff, 0xe2c5ff, 0xb3f0ff, 0xffffff,
];

#[derive(Clone, Copy, PartialEq, Eq)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// 终端内核要对外说的话（回答查询、写剪贴板、改标题），先攒着，读完一段再处理。
#[derive(Clone, Default)]
struct Outbox(Rc<RefCell<Vec<TermEvent>>>);

impl EventListener for Outbox {
    fn send_event(&self, event: TermEvent) {
        self.0.borrow_mut().push(event);
    }
}

pub struct Screen {
    term: Term<Outbox>,
    parser: Processor,
    outbox: Outbox,
    size: Size,
    path: PathBuf,
    /// 正在读的是哪个文件（托管进程会换新文件）、读到哪里。
    file: u64,
    offset: u64,
    /// 打开时已经写下的部分读完了没有。旧内容里的查询早已有人答过，不能再答一遍。
    caught_up: bool,
    keys: PathBuf,
    link: Option<Link>,
    title: String,
    /// 只由当前活动页上的按钮开启，不写进配置。
    pub approval: Approval,
    focus: FocusHandle,
    want_focus: bool,
    /// 输入法正在拼写、还没有上屏的字。
    composing: String,
    bounds: Bounds<Pixels>,
    cell_width: Pixels,
    pressed: bool,
    /// 触控板滚动不足一行的部分。
    scrolled: f32,
}

#[cfg(unix)]
fn file_number(meta: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(meta)
}

#[cfg(windows)]
fn file_number(meta: &fs::Metadata) -> u64 {
    std::os::windows::fs::MetadataExt::creation_time(meta)
}

#[cfg(not(any(unix, windows)))]
fn file_number(_: &fs::Metadata) -> u64 {
    0
}

fn hex(color: u32) -> Rgb {
    Rgb { r: (color >> 16) as u8, g: (color >> 8) as u8, b: color as u8 }
}

fn to_hsla(color: Rgb) -> Hsla {
    rgb(u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)).into()
}

fn indexed(index: u8) -> Rgb {
    match index {
        0..=15 => hex(PALETTE[index as usize]),
        16..=231 => {
            let step = |n: u8| if n == 0 { 0 } else { 55 + n * 40 };
            let index = index - 16;
            Rgb { r: step(index / 36), g: step(index / 6 % 6), b: step(index % 6) }
        }
        _ => {
            let gray = 8 + (index - 232) * 10;
            Rgb { r: gray, g: gray, b: gray }
        }
    }
}

fn resolve(color: Color) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(index) => indexed(index),
        Color::Named(NamedColor::Background) => hex(SCREEN),
        Color::Named(name) => match name as usize {
            index @ 0..=15 => hex(PALETTE[index]),
            // 暗色的八种：基本颜色调暗，见下面的 DIM。
            index @ 259..=266 => mix(hex(PALETTE[index - 259]), hex(SCREEN), 0.35),
            _ => hex(SCREEN_TEXT),
        },
    }
}

fn mix(color: Rgb, with: Rgb, amount: f32) -> Rgb {
    let part = |a: u8, b: u8| (f32::from(a) * (1. - amount) + f32::from(b) * amount) as u8;
    Rgb { r: part(color.r, with.r), g: part(color.g, with.g), b: part(color.b, with.b) }
}

/// 方块字符由哪几个四分之一格组成（左上 1、右上 2、左下 4、右下 8）。
/// 自己画成色块：字体里的方块字形不一定填满一格，拼起来会有缝。
fn quadrants(c: char) -> Option<u8> {
    Some(match c {
        '█' => 15,
        '▀' => 3,
        '▄' => 12,
        '▌' => 5,
        '▐' => 10,
        '▘' => 1,
        '▝' => 2,
        '▖' => 4,
        '▗' => 8,
        '▚' => 9,
        '▞' => 6,
        '▛' => 7,
        '▜' => 11,
        '▙' => 13,
        '▟' => 14,
        _ => return None,
    })
}

/// 一段样式相同、连续排列的字。
struct Piece {
    row: usize,
    col: usize,
    text: String,
    color: Hsla,
    flags: Flags,
}

/// 一帧画面：色块（列、行、宽、高，以格为单位）和文字。
#[derive(Default)]
struct Frame {
    blocks: Vec<(f32, f32, f32, f32, Hsla)>,
    pieces: Vec<Piece>,
    cursor: Option<(usize, usize)>,
}

impl Screen {
    pub fn new(path: PathBuf, keys: PathBuf, cx: &mut Context<Self>) -> Self {
        let size = Size { cols: 120, rows: 36 };
        let outbox = Outbox::default();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(FRAME).await;
            let alive = this.update(cx, |this, cx| {
                if this.read(cx) {
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
        Self {
            term: Term::new(Config::default(), &size, outbox.clone()),
            parser: Processor::new(),
            outbox,
            size,
            path,
            file: 0,
            offset: 0,
            caught_up: false,
            keys,
            link: None,
            title: String::new(),
            approval: Approval::default(),
            focus: cx.focus_handle(),
            want_focus: true,
            composing: String::new(),
            bounds: Bounds::default(),
            cell_width: px(7.5),
            pressed: false,
            scrolled: 0.,
        }
    }

    /// 读进新写出来的画面；返回真表示有变化。
    fn read(&mut self, cx: &mut Context<Self>) -> bool {
        let Ok(mut file) = fs::File::open(&self.path) else { return false };
        let Ok(meta) = file.metadata() else { return false };
        if self.file != file_number(&meta) || meta.len() < self.offset {
            self.caught_up = false;
            self.approval.step(None, false);
            if self.file != 0 {
                self.term = Term::new(Config::default(), &self.size, self.outbox.clone());
                self.parser = Processor::new();
            }
            (self.file, self.offset) = (file_number(&meta), 0);
        }
        if meta.len() <= self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            if !self.caught_up && self.link.is_none() {
                // 活动视图中没有绘制画布，也要让重新连接的 Claude Code 按当前网格重画。
                self.message(Message::Size { cols: self.size.cols as u16, rows: self.size.rows as u16 });
            }
            self.caught_up = true;
            return false;
        }
        let mut bytes = Vec::new();
        if file.take(CHUNK).read_to_end(&mut bytes).is_err() {
            return false;
        }
        self.offset += bytes.len() as u64;
        self.feed(&bytes, cx);
        true
    }

    fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.parser.advance(&mut self.term, bytes);
        let events = std::mem::take(&mut *self.outbox.0.borrow_mut());
        for event in events {
            match event {
                TermEvent::Title(title) => self.title = title,
                TermEvent::ResetTitle => self.title.clear(),
                _ if !self.caught_up => {}
                TermEvent::PtyWrite(text) => self.send(text),
                TermEvent::ColorRequest(index, answer) => {
                    let color = match index {
                        0..=255 => indexed(index as u8),
                        257 => hex(SCREEN),
                        _ => hex(SCREEN_TEXT),
                    };
                    self.send(answer(color));
                }
                // 在 Claude Code 里选中文字，它会请终端放进剪贴板。
                TermEvent::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                _ => {}
            }
        }
    }

    /// Claude Code 把忙不忙写在窗口标题的第一个字符里：✳ 是停下来等人。
    pub fn waiting(&self) -> bool {
        self.title.starts_with('✳')
    }

    /// 只处理已经读到文件末尾的实时画面。回放、回滚和输入法拼写期间不发按键。
    fn current(&self) -> bool {
        self.caught_up && self.term.grid().display_offset() == 0 && !self.pressed && self.composing.is_empty()
            && fs::metadata(&self.path).is_ok_and(|meta| file_number(&meta) == self.file && meta.len() == self.offset)
    }

    pub fn follow_approval(&mut self) -> bool {
        if !self.current() {
            return false;
        }
        let prompt = Prompt::read(&self.term).filter(|p| p.request == Request::Workspace || self.waiting());
        let changed = self.approval.prompt != prompt;
        let stalled = self.approval.stalled;
        let app_cursor = self.term.mode().contains(TermMode::APP_CURSOR);
        if let Some(keys) = self.approval.step(prompt, app_cursor) {
            if !self.message(Message::Keys(keys.into())) {
                self.approval = Approval::default();
            }
            return true;
        }
        changed || stalled != self.approval.stalled
    }

    /// 点击到达时重新比对原问题，过期按钮不能回答另一条命令。
    fn matches_prompt(&self, expected: &Prompt) -> bool {
        self.current() && self.approval.prompt.as_ref() == Some(expected) && Prompt::read(&self.term).as_ref() == Some(expected)
            && (expected.request == Request::Workspace || self.waiting()) && !self.approval.submitted
    }

    pub fn allow_future(&mut self, expected: &Prompt) {
        let Some(rule) = expected.request.rule() else { return };
        if self.matches_prompt(expected) && !self.approval.policy.allows(&expected.request) {
            self.approval.toggle_rule(rule);
            self.follow_approval();
        }
    }

    pub fn answer(&mut self, expected: &Prompt, yes: bool) {
        if self.matches_prompt(expected) {
            self.approval.choose(yes);
            self.follow_approval();
        }
    }

    pub fn show_input(&mut self) {
        self.want_focus = true;
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn needs_attention(&self) -> bool {
        match &self.approval.prompt {
            Some(prompt) => self.approval.stalled || !self.approval.submitted && !self.approval.policy.allows(&prompt.request),
            None => self.question().is_some(),
        }
    }

    /// 未能可靠定位单次同意选项时，提示用户到实时终端处理。
    pub fn question(&self) -> Option<&'static str> {
        let shown: String = self.term.grid().display_iter().map(|cell| cell.c).filter(|c| !c.is_whitespace()).collect();
        if shown.contains("Yes,Itrustthisfolder") {
            return Some(t!(
                "Open Live terminal to review Claude Code's directory trust prompt.",
                "请打开「实时终端」，确认是否信任这个目录。"
            ));
        }
        if shown.contains("Yes,Iaccept") {
            return Some(t!(
                "Open Live terminal to decide whether Claude Code may run commands without asking.",
                "请打开「实时终端」，确认是否允许 Claude Code 不经逐条确认就运行命令。"
            ));
        }
        (self.waiting() && (shown.ends_with("Esctocancel·Tabtoamend") || shown.contains("Doyouwanttoproceed?")))
            .then(|| t!("Review this prompt in Live terminal.", "有请求待处理，请在「实时终端」中查看并选择。"))
    }

    fn message(&mut self, message: Message) -> bool {
        if self.link.is_none() {
            self.link = Link::open(&self.keys);
        }
        let sent = self.link.as_ref().is_some_and(|link| link.send(message));
        if !sent {
            self.link = None;
        }
        sent
    }

    fn send(&mut self, text: impl Into<String>) {
        self.message(Message::Keys(text.into()));
    }

    /// 用户按了键：回到最新的画面，再送过去。
    fn typed(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        // 手工接管时不能再跟着补一个回车。
        self.approval = Approval::default();
        self.term.selection = None;
        self.term.scroll_display(Scroll::Bottom);
        self.send(text);
        cx.notify();
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            self.typed(format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")), cx);
        } else {
            self.typed(text, cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // 正在用输入法拼写：回车、退格、方向键都归输入法。
        if !self.composing.is_empty() {
            return;
        }
        let key = &event.keystroke;
        // Windows 保留 Ctrl+C 中断；有选区时复制。Ctrl+Shift+C/V 始终操作剪贴板。
        let clipboard = cfg!(windows) && key.modifiers.control && !key.modifiers.alt
            && (key.modifiers.shift || key.key == "v" || key.key == "c" && self.term.selection_to_string().is_some_and(|s| !s.is_empty()));
        if key.modifiers.platform || clipboard {
            match key.key.as_str() {
                "c" => {
                    if let Some(text) = self.term.selection_to_string().filter(|text| !text.is_empty()) {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }
                "v" => self.paste(cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if let Some(bytes) = key_bytes(key, self.term.mode().contains(TermMode::APP_CURSOR)) {
            self.typed(bytes, cx);
            cx.stop_propagation();
        }
    }

    fn resize(&mut self, bounds: Bounds<Pixels>, cell_width: Pixels) {
        (self.bounds, self.cell_width) = (bounds, cell_width);
        let size = Size { cols: ((bounds.size.width / cell_width) as usize).max(20), rows: ((bounds.size.height / px(LINE_HEIGHT)) as usize).max(5) };
        if size != self.size || self.link.is_none() {
            if size != self.size {
                self.term.resize(size);
            }
            self.size = size;
            self.message(Message::Size { cols: size.cols as u16, rows: size.rows as u16 });
        }
    }

    /// 窗口里的位置是第几列、第几行（从 0 数），以及在格子的哪一半。
    fn cell_at(&self, position: Point<Pixels>) -> (usize, usize, Side) {
        let x = ((position.x - self.bounds.left()) / self.cell_width).max(0.);
        let y = ((position.y - self.bounds.top()) / px(LINE_HEIGHT)).max(0.);
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        ((x as usize).min(self.size.cols - 1), (y as usize).min(self.size.rows - 1), side)
    }

    fn grid_point(&self, position: Point<Pixels>) -> (Cell, Side) {
        let (col, row, side) = self.cell_at(position);
        (viewport_to_point(self.term.grid().display_offset(), Cell::new(row, Column(col))), side)
    }

    /// 鼠标是不是归里面的程序用；按住 Shift 时总是归这里选文字。
    fn mouse_reported(&self, shift: bool) -> bool {
        !shift && self.term.mode().intersects(TermMode::MOUSE_MODE) && self.term.mode().contains(TermMode::SGR_MOUSE)
    }

    fn report(&mut self, button: u8, position: Point<Pixels>, press: bool) {
        let (col, row, _) = self.cell_at(position);
        self.send(format!("\x1b[<{button};{};{}{}", col + 1, row + 1, if press { 'M' } else { 'm' }));
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.pressed = true;
        if self.mouse_reported(event.modifiers.shift) {
            self.approval = Approval::default();
            self.report(0, event.position, true);
        } else {
            let (at, side) = self.grid_point(event.position);
            let kind = match event.click_count {
                2 => SelectionType::Semantic,
                3.. => SelectionType::Lines,
                _ => SelectionType::Simple,
            };
            self.term.selection = Some(Selection::new(kind, at, side));
        }
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.pressed || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if self.mouse_reported(event.modifiers.shift) {
            if self.term.mode().intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                self.report(32, event.position, true);
            }
        } else {
            let (at, side) = self.grid_point(event.position);
            if let Some(selection) = &mut self.term.selection {
                selection.update(at, side);
                cx.notify();
            }
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if std::mem::take(&mut self.pressed) && self.mouse_reported(event.modifiers.shift) {
            self.report(0, event.position, false);
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.scrolled += event.delta.pixel_delta(px(LINE_HEIGHT)).y / px(LINE_HEIGHT);
        let lines = self.scrolled.trunc();
        if lines == 0. {
            return;
        }
        self.scrolled -= lines;
        let (up, count) = (lines > 0., (lines.abs() as usize).min(20));
        if self.mouse_reported(event.modifiers.shift) {
            self.approval = Approval::default();
            for _ in 0..count {
                self.report(if up { 64 } else { 65 }, event.position, true);
            }
        } else if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.typed((if up { "\x1b[A" } else { "\x1b[B" }).repeat(count), cx);
        } else {
            self.term.scroll_display(Scroll::Delta(lines as i32));
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn frame(&self) -> Frame {
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        let mut frame = Frame::default();
        let mut open: Option<Piece> = None;
        for cell in content.display_iter {
            let (row, col) = ((cell.point.line.0 + offset) as usize, cell.point.column.0);
            let flags = cell.flags;
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let (mut fg, mut bg) = (resolve(cell.fg), resolve(cell.bg));
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = mix(fg, bg, 0.4);
            }
            if content.selection.is_some_and(|selection| selection.contains(cell.point)) {
                bg = hex(0x264f78);
            }
            let wide = if flags.contains(Flags::WIDE_CHAR) { 2. } else { 1. };
            let mut block = |x: f32, y: f32, w: f32, h: f32, color: Rgb| {
                let color = to_hsla(color);
                match frame.blocks.last_mut() {
                    // 同一行里相邻的同色块并成一条，少画很多，也不会有接缝。
                    Some(last) if last.1 == y && last.3 == h && last.4 == color && last.0 + last.2 == x => last.2 += w,
                    _ => frame.blocks.push((x, y, w, h, color)),
                }
            };
            let (x, y) = (col as f32, row as f32);
            if bg != hex(SCREEN) {
                block(x, y, wide, 1., bg);
            }
            let hidden = flags.contains(Flags::HIDDEN) || (cell.c == ' ' && !flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT));
            let filled = quadrants(cell.c);
            if let Some(filled) = filled.filter(|_| !hidden) {
                for (bit, dx, dy) in [(1, 0., 0.), (2, 0.5, 0.), (4, 0., 0.5), (8, 0.5, 0.5)] {
                    if filled & bit != 0 {
                        block(x + dx, y + dy, 0.5, 0.5, fg);
                    }
                }
            }
            if hidden || filled.is_some() {
                frame.pieces.extend(open.take());
                continue;
            }
            let color = to_hsla(fg);
            let style = flags & (Flags::BOLD_ITALIC | Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
            // 只有 ASCII 能连着排：别的字宽度不一定正好一格，各自按格子定位才对得齐。
            let plain = cell.c.is_ascii();
            match &mut open {
                Some(piece) if plain && piece.row == row && piece.col + piece.text.len() == col && piece.color == color && piece.flags == style && piece.text.is_ascii() => {
                    piece.text.push(cell.c)
                }
                _ => {
                    frame.pieces.extend(open.take());
                    let mut text = cell.c.to_string();
                    text.extend(cell.zerowidth().into_iter().flatten());
                    open = Some(Piece { row, col, text, color, flags: style });
                }
            }
        }
        frame.pieces.extend(open);
        let cursor = content.cursor.point;
        let row = cursor.line.0 + offset;
        if self.term.mode().contains(TermMode::SHOW_CURSOR) && row >= 0 && (row as usize) < self.size.rows {
            frame.cursor = Some((cursor.column.0, row as usize));
        }
        frame
    }

    fn cursor_origin(&self) -> Point<Pixels> {
        let Cell { line: Line(row), column: Column(col) } = self.term.grid().cursor.point;
        self.bounds.origin + point(self.cell_width * col as f32, px(LINE_HEIGHT) * row as f32)
    }
}

/// 一个键在终端里对应的字节。普通的字返回空，走输入法那条路。
fn key_bytes(key: &gpui::Keystroke, app_cursor: bool) -> Option<String> {
    let held = key.modifiers;
    // 方向键等带着修饰键时，用一个数字说明按了哪些。
    let modifier = 1 + u8::from(held.shift) + 2 * u8::from(held.alt) + 4 * u8::from(held.control);
    let arrow = |letter: char| match (modifier, app_cursor) {
        (1, true) => format!("\x1bO{letter}"),
        (1, false) => format!("\x1b[{letter}"),
        _ => format!("\x1b[1;{modifier}{letter}"),
    };
    let tilde = |number: u8| if modifier == 1 { format!("\x1b[{number}~") } else { format!("\x1b[{number};{modifier}~") };
    Some(match key.key.as_str() {
        // Shift 或 Option 加回车是换行，不提交。
        "enter" if held.shift || held.alt => "\x1b\r".into(),
        "enter" => "\r".into(),
        "backspace" if held.alt => "\x1b\x7f".into(),
        "backspace" if held.control => "\x08".into(),
        "backspace" => "\x7f".into(),
        "tab" if held.shift => "\x1b[Z".into(),
        "tab" => "\t".into(),
        "escape" => "\x1b".into(),
        "up" => arrow('A'),
        "down" => arrow('B'),
        "right" => arrow('C'),
        "left" => arrow('D'),
        "home" => arrow('H'),
        "end" => arrow('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "space" if held.control => "\0".into(),
        name if held.control && name.len() == 1 => match name.as_bytes()[0] {
            letter @ (b'a'..=b'z' | b'[' | b'\\' | b']') => char::from(letter & 0x1f).to_string(),
            b'-' | b'_' | b'/' => "\x1f".into(),
            _ => return None,
        },
        // Option 加字母：有的键盘布局用它打 @ 之类的符号，那时照打。
        name if held.alt && name.len() == 1 && name.as_bytes()[0].is_ascii_lowercase() && !key.key_char.as_deref().is_some_and(str::is_ascii) => format!("\x1b{name}"),
        _ => return None,
    })
}

impl Focusable for Screen {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// 输入法：终端自己不存文字，只在拼写期间记着还没上屏的那几个字。
impl EntityInputHandler for Screen {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn set_selected_text_range(&mut self, _: Range<usize>, _: &mut Window, _: &mut Context<Self>) {}

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.composing.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.composing.is_empty()).then(|| 0..self.composing.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.composing.clear();
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.composing.clear();
        if !text.is_empty() {
            self.typed(text, cx);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        self.composing = text.to_string();
        cx.notify();
    }

    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(self.cursor_origin(), size(self.cell_width, px(LINE_HEIGHT))))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for Screen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.want_focus) {
            window.focus(&self.focus, cx);
        }
        let (measured, painted) = (cx.entity(), cx.entity());
        div()
            .id("screen")
            .size_full()
            .track_focus(&self.focus)
            .cursor_text()
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let run = TextRun { len: 1, font: font(MONO), color: rgb(SCREEN_TEXT).into(), background_color: None, underline: None, strikethrough: None };
                        let width = window.text_system().shape_line("M".into(), px(FONT_SIZE), &[run], None).width;
                        measured.update(cx, |this, _| {
                            this.resize(bounds, width);
                            (this.frame(), width)
                        })
                    },
                    move |bounds, (frame, width), window, cx| {
                        let focus = painted.read(cx).focus.clone();
                        window.handle_input(&focus, ElementInputHandler::new(bounds, painted.clone()), cx);
                        paint(bounds, frame, width, focus.is_focused(window), window, cx);
                        let this = painted.read(cx);
                        if !this.composing.is_empty() {
                            let (text, origin) = (this.composing.clone(), this.cursor_origin());
                            let color: Hsla = rgb(SCREEN_TEXT).into();
                            let underline = Some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false });
                            let run = TextRun { len: text.len(), font: font(MONO), color, background_color: None, underline, strikethrough: None };
                            let line = window.text_system().shape_line(text.into(), px(FONT_SIZE), &[run], None);
                            window.paint_quad(fill(Bounds::new(origin, size(line.width, px(LINE_HEIGHT))), rgb(0x232c36)));
                            let _ = line.paint(origin, px(LINE_HEIGHT), TextAlign::Left, None, window, cx);
                        }
                    },
                )
                .size_full(),
            )
    }
}

fn paint(bounds: Bounds<Pixels>, frame: Frame, width: Pixels, focused: bool, window: &mut Window, cx: &mut App) {
    let at = |x: f32, y: f32| bounds.origin + point(width * x, px(LINE_HEIGHT) * y);
    for (x, y, w, h, color) in frame.blocks {
        window.paint_quad(fill(Bounds::from_corners(at(x, y), at(x + w, y + h)), color));
    }
    if let Some((col, row)) = frame.cursor {
        let color = gpui::Rgba { a: if focused { 0.75 } else { 0.25 }, ..rgb(SCREEN_TEXT) };
        let (x, y) = (col as f32, row as f32);
        window.paint_quad(fill(Bounds::from_corners(at(x, y), at(x + 1., y + 1.)), color));
    }
    for piece in frame.pieces {
        let mut font = font(MONO);
        if piece.flags.contains(Flags::BOLD) {
            font.weight = FontWeight::BOLD;
        }
        if piece.flags.contains(Flags::ITALIC) {
            font.style = FontStyle::Italic;
        }
        let run = TextRun {
            len: piece.text.len(),
            font,
            color: piece.color,
            background_color: None,
            underline: piece.flags.intersects(Flags::ALL_UNDERLINES).then_some(UnderlineStyle { color: Some(piece.color), thickness: px(1.), wavy: false }),
            strikethrough: piece.flags.contains(Flags::STRIKEOUT).then_some(StrikethroughStyle { color: Some(piece.color), thickness: px(1.) }),
        };
        let grid = piece.text.is_ascii().then_some(width);
        let line = window.text_system().shape_line(piece.text.into(), px(FONT_SIZE), &[run], grid);
        let _ = line.paint(at(piece.col as f32, piece.row as f32), px(LINE_HEIGHT), TextAlign::Left, None, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_the_bytes_a_terminal_sends() {
        let bytes = |key: &'static str, app| key_bytes(&gpui::Keystroke::parse(key).unwrap(), app);
        assert_eq!(bytes("enter", false).as_deref(), Some("\r"));
        assert_eq!(bytes("shift-enter", false).as_deref(), Some("\x1b\r"));
        assert_eq!(bytes("shift-tab", false).as_deref(), Some("\x1b[Z"));
        assert_eq!(bytes("up", false).as_deref(), Some("\x1b[A"));
        assert_eq!(bytes("up", true).as_deref(), Some("\x1bOA"));
        assert_eq!(bytes("ctrl-right", true).as_deref(), Some("\x1b[1;5C"));
        assert_eq!(bytes("ctrl-c", false).as_deref(), Some("\x03"));
        assert_eq!(bytes("a", false), None, "普通的字由输入法送来");
    }

    #[test]
    fn colors_follow_the_256_color_table() {
        assert_eq!(indexed(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(indexed(174), Rgb { r: 215, g: 135, b: 135 });
        assert_eq!(indexed(255), Rgb { r: 238, g: 238, b: 238 });
    }
}
