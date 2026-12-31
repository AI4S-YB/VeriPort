//! 把角色的头像画到窗口里。形象本身（颜色、像素画、称呼）在 veriport_core::cast。
//!
//! 头像直接画在画布上，不依赖图片文件。

use gpui::{canvas, div, point, prelude::*, px, rgb, size, Bounds, Div, FontWeight};
pub use veriport_core::cast::*;

/// 把字符画画成一格一格的方块；`color` 是 `o` 的颜色，其余见 [`Persona::sprite`]。
pub fn pixels(sprite: &'static [&'static str], color: u32, side: f32) -> Div {
    let picture = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let cell = bounds.size.width / sprite.len() as f32;
            for (row, line) in sprite.iter().enumerate() {
                for (column, code) in line.bytes().enumerate() {
                    let Some(fill) = paint(code, color) else { continue };
                    let origin = point(bounds.origin.x + cell * column as f32, bounds.origin.y + cell * row as f32);
                    window.paint_quad(gpui::fill(Bounds { origin, size: size(cell, cell) }, rgb(fill)));
                }
            }
        },
    )
    .size(px(side));
    div().flex_none().child(picture)
}

/// 角色的头像。边长取 12 的倍数，每一格才是整数像素。
pub fn avatar(key: &str, side: f32) -> Div {
    let persona = persona(key);
    div().flex_none().p(px((side / 8.0).round())).rounded(px(6.)).bg(rgb(tint(persona.color, 0.14))).child(pixels(&persona.sprite, persona.color, side))
}

/// 头像加名字，用在时间线和运行记录的每一行。
pub fn chip(persona: &'static Persona) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .child(avatar(persona.key, 24.0))
        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(persona.name()))
}

#[cfg(test)]
mod tests {
    use veriport_core::events::Event;
    use super::*;

    #[test]
    fn every_sprite_is_a_full_grid_of_known_cells() {
        for persona in &CAST {
            for line in persona.sprite {
                assert_eq!(line.len(), GRID, "{}：{line}", persona.key);
                assert!(line.bytes().all(|cell| cell == b'.' || paint(cell, 0).is_some()), "{}：{line}", persona.key);
            }
        }
    }

    #[test]
    fn names_follow_the_language_and_match_the_core() {
        use veriport_core::events::actor_label;
        use veriport_core::lang::{with, Lang};
        for lang in [Lang::En, Lang::Zh] {
            with(lang, || {
                for key in ["main", "profiler", "spec-writer", "implementer", "validator", "auditor", "reviewer", "triager", "perf", "terminal"] {
                    assert_eq!(persona(key).name(), actor_label(key), "{key}");
                }
                for persona in &CAST {
                    assert!(!persona.name().is_empty() && !persona.nick().is_empty() && !persona.duty().is_empty(), "{}", persona.key);
                }
            });
        }
        assert_eq!(with(Lang::En, || (persona("main").nick(), persona("researcher").name())), ("Lead", "researcher"));
        assert_eq!(with(Lang::Zh, || (persona("main").nick(), persona("researcher").name())), ("领队", "研究者"));
        // 运行记录里分不清是哪个角色的行，核心库在行首写的就是这个称呼。
        let line = r#"{"type":"assistant","parent_tool_use_id":"x","message":{"content":[{"type":"text","text":"hi"}]}}"#;
        for lang in [Lang::En, Lang::Zh] {
            with(lang, || {
                let (key, text) = veriport_core::launch::describe_as(line, &Default::default()).unwrap();
                assert!(text.starts_with(persona(&key).name()), "{text}");
            });
        }
    }

    #[test]
    fn events_map_to_personas() {
        let event = |kind: &str, actor: &str| Event { kind: kind.to_string(), actor: actor.to_string(), ..Default::default() };
        assert_eq!(of_event(&event("eval", "implementer")).key, "implementer");
        assert_eq!(of_event(&event("decide", "terminal")).key, "researcher");
        assert_eq!(of_event(&event("init", "")).key, "terminal");
        assert_eq!(persona("someone-new").key, "terminal");
        assert!(involves(&event("submit", "main"), "evaluator") && involves(&event("submit", "main"), "main"));
        assert!(!involves(&event("eval", "main"), "evaluator"));
        assert_eq!(tint(0x000000, 0.0), 0xffffff);
        assert_eq!(tint(0x123456, 1.0), 0x123456);
    }
}
