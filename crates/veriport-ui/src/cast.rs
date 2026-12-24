//! 角色的形象：每个角色一种颜色、一个 12×12 的像素头像、一个外号和一句话的职责。
//!
//! 头像直接画在画布上，不依赖图片文件。六个角色 Agent 和监督者是机器人，头上的东西说明它干什么；
//! 研究者是唯一的人；评估方是一把锁，因为它在 Agent 够不着的地方；终端是一块屏幕。

use gpui::{canvas, div, point, prelude::*, px, rgb, size, Bounds, Div, FontWeight};
use veriport_core::events::Event;
use veriport_core::lang;

/// 头像的边长，格。
const GRID: usize = 12;

pub struct Persona {
    /// 事件里的角色名；`researcher`、`evaluator`、`agent` 是界面自己加的。
    pub key: &'static str,
    /// 称呼、外号、一句话的职责，每项是（英文，中文）；用同名的方法按当前语言取。
    /// 英文称呼与 `veriport_core::events::actor_label` 给的一致，运行记录行首的称呼才能对上。
    name: (&'static str, &'static str),
    nick: (&'static str, &'static str),
    duty: (&'static str, &'static str),
    pub color: u32,
    /// 每个字符一格：`.` 透明，`#` 轮廓，`o` 角色色，`+` 角色色的浅色，`w` 白，`y` 黄，`r` 红，
    /// `G` 绿，`s` 肤色，`m` 金属灰。
    sprite: [&'static str; GRID],
}

impl Persona {
    pub fn name(&self) -> &'static str {
        pick(self.name)
    }

    pub fn nick(&self) -> &'static str {
        pick(self.nick)
    }

    pub fn duty(&self) -> &'static str {
        pick(self.duty)
    }
}

fn pick((en, zh): (&'static str, &'static str)) -> &'static str {
    match lang::current() {
        lang::Lang::En => en,
        lang::Lang::Zh => zh,
    }
}

pub const CAST: [Persona; 11] = [
    Persona {
        key: "main",
        name: ("supervisor", "监督者"),
        nick: ("Lead", "领队"),
        duty: ("Delegates only, writes no code", "只调度，不写代码"),
        color: 0x44546a,
        sprite: [
            ".....y......",
            ".....#......",
            ".....#......",
            ".##########.",
            "#oooooooooo#",
            "#o++++++++o#",
            "#o+#++++#+o#",
            "#o++++++++o#",
            "#ooo#ww#ooo#",
            ".##########.",
            "...#oooo#...",
            ".##oyyyyo##.",
        ],
    },
    Persona {
        key: "profiler",
        name: ("profiler", "画像 Agent"),
        nick: ("Scout", "探子"),
        duty: ("Sizes up the reference software and the value of a rewrite", "摸清参考软件和重写价值"),
        color: 0x0e7490,
        sprite: [
            "............",
            "....####....",
            "...#o++o#...",
            ".##########.",
            "#o####ooooo#",
            "#o#ww#oowwo#",
            "#o#w##oow#o#",
            "#o####ooooo#",
            "#oo#ooo###o#",
            ".##########.",
            "...#oooo#...",
            ".##oooooo##.",
        ],
    },
    Persona {
        key: "spec-writer",
        name: ("spec-writer", "规格 Agent"),
        nick: ("Scribe", "书记"),
        duty: ("Writes the contract, spec and milestones", "写契约、规格和里程碑"),
        color: 0x4f46e5,
        sprite: [
            "............",
            "############",
            "..########.y",
            ".##########y",
            "#oooooooooo#",
            "#o###oo###o#",
            "#o#w####w#o#",
            "#o###oo###o#",
            "#oooo##oooo#",
            ".##########.",
            "...#oooo#...",
            ".##owwwwo##.",
        ],
    },
    Persona {
        key: "implementer",
        name: ("implementer", "实现 Agent"),
        nick: ("Builder", "工匠"),
        duty: ("Writes the implementation, cannot see holdout data", "写实现，看不到留出数据"),
        color: 0x0969da,
        sprite: [
            "....yyyy....",
            "..yyyyyyyy..",
            "yyyyyyyyyyyy",
            ".##########.",
            "#oooooooooo#",
            "#owwoooowwo#",
            "#ow#oooow#o#",
            "#oooooooooo#",
            "#oo#wwww#oo#",
            ".##########.",
            "...#oooo#...",
            ".##oooooo##.",
        ],
    },
    Persona {
        key: "validator",
        name: ("validator", "验证 Agent"),
        nick: ("Examiner", "考官"),
        duty: ("Designs the acceptance list independently", "独立设计验收清单"),
        color: 0x1a7f37,
        sprite: [
            "............",
            "..########..",
            ".#+++ww+++#.",
            "############",
            "#oooooooooo#",
            "#o##oooo##o#",
            "#ow#oooow#o#",
            "#oooooooooo#",
            "#ooo####ooo#",
            ".##########.",
            "...#oooo#...",
            ".##oowwoo##.",
        ],
    },
    Persona {
        key: "triager",
        name: ("triager", "分类 Agent"),
        nick: ("Triage", "分诊"),
        duty: ("Classifies every difference", "给每条差异定性"),
        color: 0x8250df,
        sprite: [
            "..r..yy..G..",
            "..#..##..#..",
            "..#..##..#..",
            ".##########.",
            "#oooooooooo#",
            "#owwoooowwo#",
            "#ow#oooow#o#",
            "#oooooooooo#",
            "#oo######oo#",
            ".##########.",
            "...#oooo#...",
            ".##oryyGo##.",
        ],
    },
    Persona {
        key: "perf",
        name: ("perf agent", "性能 Agent"),
        nick: ("Sprinter", "快手"),
        duty: ("Diagnoses first, then optimizes", "先诊断，再优化"),
        color: 0xbc4c00,
        sprite: [
            ".......yy...",
            ".....yyyy...",
            ".....yy.....",
            ".##########.",
            "#oooooooooo#",
            "#o########o#",
            "#o#w#++#w#o#",
            "#o########o#",
            "#oooooo##oo#",
            ".##########.",
            "...#oooo#...",
            ".##oooooo##.",
        ],
    },
    Persona {
        key: "researcher",
        name: ("researcher", "研究者"),
        nick: ("You", "你"),
        duty: ("Makes the final decision", "做最后的决定"),
        color: 0x9a6700,
        sprite: [
            "....####....",
            "..########..",
            ".##########.",
            ".##ssssss##.",
            ".#ssssssss#.",
            ".#s#ssss#s#.",
            ".#ssssssss#.",
            ".#sssrrsss#.",
            "..#ssssss#..",
            "...#ssss#...",
            ".#wwwoowww#.",
            "#wwwwoowwww#",
        ],
    },
    Persona {
        key: "evaluator",
        name: ("evaluator", "评估方"),
        nick: ("Seal", "封印"),
        duty: ("Measures in isolation and signs", "隔离测量并签名"),
        color: 0x57606a,
        sprite: [
            "............",
            "....mmmm....",
            "...m....m...",
            "...m....m...",
            "...m....m...",
            ".##########.",
            "#oooooooooo#",
            "#ooo####ooo#",
            "#oooo##oooo#",
            "#oooo##oooo#",
            "#oooooooooo#",
            ".##########.",
        ],
    },
    Persona {
        key: "terminal",
        name: ("terminal", "终端"),
        nick: ("Shell", "终端"),
        duty: ("Commands run directly", "直接运行的命令"),
        color: 0x6e7781,
        sprite: [
            "............",
            ".##########.",
            "#oooooooooo#",
            "#o########o#",
            "#o#w######o#",
            "#o##w#####o#",
            "#o#w##www#o#",
            "#o########o#",
            "#oooooooooo#",
            ".##########.",
            "....#oo#....",
            "..########..",
        ],
    },
    Persona {
        key: "agent",
        name: ("role agent", "角色 Agent"),
        nick: ("Some role", "某个角色"),
        duty: ("Cannot tell which role", "看不出是哪个角色"),
        color: 0x8c959f,
        sprite: [
            "............",
            ".....##.....",
            ".....##.....",
            ".##########.",
            "#oooooooooo#",
            "#owwoooowwo#",
            "#ow#oooow#o#",
            "#oooooooooo#",
            "#ooo####ooo#",
            ".##########.",
            "...#oooo#...",
            ".##oooooo##.",
        ],
    },
];

/// 角色名对应的形象；空串和不认识的名字算终端。
pub fn persona(key: &str) -> &'static Persona {
    CAST.iter().find(|persona| persona.key == key).unwrap_or(&CAST[9])
}

/// 一条事件算在谁头上：研究者的决定算研究者的，其余按记录的角色。
pub fn of_event(event: &Event) -> &'static Persona {
    match event.kind.as_str() {
        "decide" => persona("researcher"),
        _ => persona(&event.actor),
    }
}

/// 这条事件有没有这个角色的份。独立评估除了提交的角色，还算评估方的。
pub fn involves(event: &Event, key: &str) -> bool {
    of_event(event).key == key || (key == "evaluator" && event.kind == "submit")
}

/// 向白色靠拢的浅色，`keep` 是保留原色的比例。
pub fn tint(color: u32, keep: f32) -> u32 {
    let mix = |shift: u32| {
        let channel = ((color >> shift) & 0xff) as f32;
        ((channel * keep + 255.0 * (1.0 - keep)).round() as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}

fn paint(cell: u8, color: u32) -> Option<u32> {
    Some(match cell {
        b'#' => 0x1f2328,
        b'o' => color,
        b'+' => tint(color, 0.35),
        b'w' => 0xffffff,
        b'y' => 0xf2c14e,
        b'r' => 0xe5534b,
        b'G' => 0x2da44e,
        b's' => 0xf1c9a5,
        b'm' => 0x9aa4af,
        _ => return None,
    })
}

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
                for key in ["main", "profiler", "spec-writer", "implementer", "validator", "triager", "perf", "terminal"] {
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
