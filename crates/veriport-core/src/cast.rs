//! 角色的形象：每个角色一种颜色、一个 12×12 的像素头像、一个外号和一句话的职责。桌面界面和网页共用。
//!
//! 八个角色 Agent 和监督者是机器人，头上的东西说明它干什么；
//! 研究者是唯一的人；评估方是一把锁，因为它在 Agent 够不着的地方；终端是一块屏幕。

use crate::events::Event;
use crate::lang;

/// 头像的边长，格。
pub const GRID: usize = 12;

pub struct Persona {
    /// 事件里的角色名；`researcher`、`evaluator`、`agent` 是界面自己加的。
    pub key: &'static str,
    /// 称呼、外号、一句话的职责，每项是（英文，中文）；用同名的方法按当前语言取。
    /// 英文称呼与 `crate::events::actor_label` 给的一致，运行记录行首的称呼才能对上。
    name: (&'static str, &'static str),
    nick: (&'static str, &'static str),
    duty: (&'static str, &'static str),
    pub color: u32,
    /// 每个字符一格：`.` 透明，`#` 轮廓，`o` 角色色，`+` 角色色的浅色，`w` 白，`y` 黄，`r` 红，
    /// `G` 绿，`s` 肤色，`m` 金属灰。
    pub sprite: [&'static str; GRID],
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

pub const CAST: [Persona; 14] = [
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
        key: "reviewer",
        name: ("reviewer", "审查 Agent"),
        nick: ("Checker", "质检"),
        duty: ("Checks once whether the requirements are met", "只看需求满足没有"),
        color: 0xbe185d,
        sprite: [
            "............",
            ".....##.....",
            "....#G#.....",
            ".##########.",
            "#oooooooooo#",
            "#o####oooo##",
            "#o#ww#o##oo#",
            "#o####oooo##",
            "#ooo####ooo#",
            ".##########.",
            "...#oooo#...",
            ".##owwGwo##.",
        ],
    },
    Persona {
        key: "auditor",
        name: ("independent auditor", "独立审计员"),
        nick: ("Auditor", "巡查"),
        duty: ("Checks implementation and evidence independently and follows up on fixes", "独立检查实现和证据，跟进修复与复测"),
        color: 0x0e7490,
        sprite: [
            "....####....",
            "...#wwww#...",
            ".##########.",
            "#oooooooooo#",
            "#oo####oooo#",
            "#o#wwww#ooo#",
            "#o#wwww#ooo#",
            "#oo#####ooo#",
            "#ooooooo#oo#",
            ".##########.",
            "...#oooo#...",
            "..###..###..",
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
    Persona {
        key: "narrator",
        name: ("progress report", "进度汇报"),
        nick: ("Herald", "传令"),
        duty: ("Reads the log and says every 10 minutes how far the project is; does no work itself", "每 10 分钟看一次记录，说说进展到哪了；不参与干活"),
        color: 0xb45309,
        sprite: [
            "............",
            "..........##",
            "........##o#",
            ".#######ooo#",
            "#o+++oooooo#",
            "#o+++oooooo#",
            "#o+++oooooo#",
            ".#######ooo#",
            "..#o#...##o#",
            "..#o#.....##",
            "..#oo#......",
            "...##.......",
        ],
    },
];

/// 角色名对应的形象；空串和不认识的名字算终端。
pub fn persona(key: &str) -> &'static Persona {
    let named = |key: &str| CAST.iter().find(|persona| persona.key == key);
    named(key).or_else(|| named("terminal")).unwrap_or(&CAST[0])
}

/// 一条事件算在谁头上：研究者的决定算研究者的，其余按记录的角色。
pub fn of_event(event: &Event) -> &'static Persona {
    match event.kind.as_str() {
        "decide" | "edit" | "ask" => persona("researcher"),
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

/// 字符画里一格的颜色；透明的返回空。
pub fn paint(cell: u8, color: u32) -> Option<u32> {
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
