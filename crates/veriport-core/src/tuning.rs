//! 每个模型怎么运行：思考档位、上下文和单次输出的上限。
//!
//! 模型来源说了什么就用什么，没说的取保守值；用户可以逐个模型改。实际生效的值只在这里算一次：
//! 界面、命令行显示的和交给 pi 的是同一份。只对经模型来源运行的 pi 有效，Claude Code 自己决定这些。

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::launch::{Config, Detection, Model};

/// pi 认识的思考档位，从低到高。
const LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];
const OFF: &str = "off";
/// 来源说能思考时默认的档位；模型没有这一档就取上面最近的一档。
const DEFAULT_LEVEL: &str = "medium";
/// 来源没说时的上限。
const CONTEXT_UNKNOWN: u64 = 200_000;
const OUTPUT_UNKNOWN: u64 = 16_384;
/// 思考也算输出。这套流程里没有哪次回答用得了更多，再大只会让跑偏的一次更贵。
const OUTPUT_DEFAULT: u64 = 64_000;
const CONTEXT_LEAST: u64 = 32_000;
const OUTPUT_LEAST: u64 = 1_024;
const CONTEXT_CHOICES: [u64; 4] = [64_000, 128_000, 200_000, 400_000];
const OUTPUT_CHOICES: [u64; 4] = [16_000, 32_000, 64_000, 128_000];

/// 用户对一个模型的调整。空和 0 表示自动。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuning {
    pub thinking: String,
    pub context: u64,
    pub output: u64,
}

pub type Tunings = BTreeMap<String, Tuning>;

/// 实际生效的值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    pub thinking: String,
    pub context: u64,
    pub output: u64,
}

/// 界面上的一行设置：名称和可选的值，第一个总是“自动”。
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    /// [`Config::tune`] 用的名字：thinking、context、output。
    pub key: &'static str,
    pub name: &'static str,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Choice {
    /// 空表示自动。
    pub value: String,
    pub label: String,
    pub chosen: bool,
}

/// 1048576 → `1,048,576`。
pub fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn short(value: u64) -> String {
    match value % 1000 {
        0 if value > 0 => format!("{}K", value / 1000),
        _ => thousands(value),
    }
}

/// `200000`、`200k`、`1m`。
pub fn parse_tokens(text: &str) -> Result<u64> {
    let text = text.trim().to_ascii_lowercase();
    let (digits, unit) = match (text.strip_suffix('k'), text.strip_suffix('m')) {
        (Some(digits), _) => (digits, 1_000),
        (_, Some(digits)) => (digits, 1_000_000),
        _ => (text.as_str(), 1),
    };
    match digits.parse::<u64>().ok().and_then(|value| value.checked_mul(unit)) {
        Some(value) if value > 0 => Ok(value),
        _ => bail!("{}", tf!("\"{text}\" is not a number of tokens; write it like 200000, 200k or 1m", "“{text}”不是 token 数；写成 200000、200k 或 1m 这样")),
    }
}

pub fn level_name(level: &str) -> &str {
    if level == OFF { t!("off", "关闭") } else { level }
}

impl Effective {
    pub fn text(&self) -> String {
        tf!(
            "thinking {}, context {}, output up to {}",
            "思考 {}，上下文 {}，单次输出最多 {}",
            level_name(&self.thinking),
            thousands(self.context),
            thousands(self.output)
        )
    }
}

impl Model {
    /// 来源列出的、pi 也认识的档位。
    fn named_levels(&self) -> Vec<&'static str> {
        LEVELS.into_iter().filter(|level| self.reasoning_levels.iter().any(|own| own == level)).collect()
    }

    /// 能选哪些思考档位。来源没说能不能思考时也可以打开，由用户负责。
    fn levels(&self) -> Vec<&'static str> {
        let named = self.named_levels();
        let mut levels = vec![OFF];
        match self.reasoning {
            Some(false) => {}
            _ if named.is_empty() => levels.extend(["low", "medium", "high"]),
            _ => levels.extend(named),
        }
        levels
    }

    fn default_level(&self) -> &'static str {
        if self.reasoning != Some(true) {
            return OFF;
        }
        let rank = |level: &str| LEVELS.iter().position(|known| *known == level);
        let levels = self.levels();
        let wanted = rank(DEFAULT_LEVEL);
        let on = || levels.iter().copied().filter(|level| *level != OFF);
        on().find(|level| rank(level) >= wanted).or_else(|| on().last()).unwrap_or(OFF)
    }

    /// 这个模型按这份调整会怎样运行。用不了的调整按自动处理，[`Config::tuning_problems`] 会说明。
    pub fn effective(&self, tuning: &Tuning) -> Effective {
        let thinking = if self.levels().contains(&tuning.thinking.as_str()) { tuning.thinking.clone() } else { self.default_level().to_string() };
        let most = if self.context > 0 { self.context } else { CONTEXT_UNKNOWN };
        let context = match tuning.context {
            0 => most,
            wanted if self.context > 0 => wanted.min(self.context),
            wanted => wanted,
        };
        let output = match (tuning.output, self.output) {
            (0, 0) => OUTPUT_UNKNOWN,
            (0, own) => own.min(OUTPUT_DEFAULT),
            (wanted, 0) => wanted,
            (wanted, own) => wanted.min(own),
        };
        Effective { thinking, context, output: output.min(context / 2) }
    }

    /// 交给 pi 扩展的说明（`pi/models.ts`）。
    pub(crate) fn for_pi(&self, tuning: &Tuning) -> serde_json::Value {
        let Effective { thinking, context, output } = self.effective(tuning);
        let mut levels = self.named_levels();
        // 来源有“none”这一档时，关掉思考要明说；没有这一档的，只能不提思考。
        let can_say_off = self.reasoning_levels.iter().any(|level| level == "none");
        if can_say_off {
            levels.push("none");
        }
        serde_json::json!({ "id": self.id, "reasoning": thinking != OFF || can_say_off, "levels": levels, "thinking": thinking, "context": context, "output": output })
    }

    fn rows(&self, tuning: &Tuning) -> Vec<Row> {
        let automatic = self.effective(&Tuning::default());
        let now = self.effective(tuning);
        let auto = |value: String, chosen: bool| Choice { value: String::new(), label: tf!("Automatic ({value})", "自动（{value}）"), chosen };
        let numbers = |automatic: u64, wanted: u64, most: u64, all: &[u64]| {
            let mut values: Vec<u64> = all.iter().copied().filter(|value| most == 0 || *value <= most).collect();
            // 命令行或旧设置里的值也要显示出来，不能看起来像没有调整过。
            if wanted > 0 && !values.contains(&wanted) {
                values.push(wanted);
                values.sort();
            }
            let mut choices = vec![auto(thousands(automatic), wanted == 0)];
            choices.extend(values.into_iter().map(|value| Choice { value: value.to_string(), label: short(value), chosen: value == wanted }));
            choices
        };
        let valid = self.levels().contains(&tuning.thinking.as_str());
        let mut thinking = vec![auto(level_name(&automatic.thinking).to_string(), !valid)];
        thinking.extend(self.levels().into_iter().map(|level| Choice { value: level.to_string(), label: level_name(level).to_string(), chosen: valid && level == tuning.thinking }));
        let most_output = if self.output > 0 { self.output.min(now.context / 2) } else { now.context / 2 };
        vec![
            Row { key: "thinking", name: t!("Thinking", "思考"), choices: thinking },
            Row { key: "context", name: t!("Context", "上下文"), choices: numbers(automatic.context, tuning.context, self.context, &CONTEXT_CHOICES) },
            // 自动的输出上限跟着现在的上下文走。
            Row { key: "output", name: t!("Output limit", "单次输出"), choices: numbers(self.effective(&Tuning { output: 0, ..tuning.clone() }).output, tuning.output, most_output, &OUTPUT_CHOICES) },
        ]
    }

    /// 自动值里哪些是来源没说、我们取的保守值。
    fn unknown(&self) -> Option<String> {
        let missing: Vec<&str> = [
            (self.reasoning.is_none(), t!("whether it can think", "能不能思考")),
            (self.context == 0, t!("its context size", "上下文多大")),
            (self.output == 0, t!("its output limit", "单次能输出多少")),
        ]
        .into_iter()
        .filter_map(|(missing, what)| missing.then_some(what))
        .collect();
        (!missing.is_empty()).then(|| {
            let missing = missing.join(t!(", ", "、"));
            tf!("The model source does not say {missing}; the automatic value is a cautious one.", "模型来源没有说明这个模型{missing}，自动值取的是保守值。")
        })
    }
}

impl Config {
    /// 思考和上下文由我们设的只有经模型来源运行的 pi。
    pub fn tunable(&self) -> bool {
        self.agent == "pi" && self.via_gateway()
    }

    /// 监督者和七个角色会用到的模型，不重复。
    pub fn models_used(&self) -> Vec<&str> {
        let mut models: Vec<&str> = crate::launch::ROLES.iter().map(|role| self.model_of(role)).chain([self.model.as_str()]).filter(|model| !model.is_empty()).collect();
        models.sort();
        models.dedup();
        models
    }

    pub fn tuning_of(&self, model: &str) -> Tuning {
        self.tuning.get(model).cloned().unwrap_or_default()
    }

    pub fn effective(&self, detection: &Detection, model: &str) -> Effective {
        detection.gateway.model(model).effective(&self.tuning_of(model))
    }

    /// 界面上这个模型的设置，和要提醒的话。
    pub fn tuning_rows(&self, detection: &Detection, model: &str) -> (Vec<Row>, Option<String>) {
        let found = detection.gateway.model(model);
        (found.rows(&self.tuning_of(model)), found.unknown())
    }

    /// 改一个模型的一项设置；值为空表示恢复自动。
    pub fn tune(&mut self, model: &str, key: &str, value: &str) -> Result<()> {
        let mut tuning = self.tuning_of(model);
        let number = |value: &str| if value.is_empty() { Ok(0) } else { parse_tokens(value) };
        match key {
            "thinking" if value.is_empty() || value == OFF || LEVELS.contains(&value) => tuning.thinking = value.to_string(),
            "thinking" => bail!("{}", tf!("there is no thinking level {value}; the levels are {OFF}, {}", "没有 {value} 这个思考档位；档位有 {OFF}、{}", LEVELS.join(t!(", ", "、")))),
            "context" => tuning.context = number(value)?,
            "output" => tuning.output = number(value)?,
            _ => bail!("{}", tf!("there is no model setting {key}", "没有 {key} 这项模型设置")),
        }
        if tuning == Tuning::default() {
            self.tuning.remove(model);
        } else {
            self.tuning.insert(model.to_string(), tuning);
        }
        Ok(())
    }

    /// 用不了的调整。不说就按自动运行，正是最难发现的那种错。
    pub(crate) fn tuning_problems(&self, detection: &Detection) -> Vec<String> {
        let mut problems = Vec::new();
        if !self.tunable() {
            return problems;
        }
        for id in self.models_used() {
            let (model, tuning) = (detection.gateway.model(id), self.tuning_of(id));
            let levels = model.levels();
            if !tuning.thinking.is_empty() && !levels.contains(&tuning.thinking.as_str()) {
                problems.push(tf!(
                    "model {id} has no thinking level {}; it offers {}",
                    "模型 {id} 没有 {} 这个思考档位；可以选 {}",
                    tuning.thinking,
                    levels.join(t!(", ", "、"))
                ));
            }
            for (what, wanted, least, most) in [
                (t!("context", "上下文"), tuning.context, CONTEXT_LEAST, model.context),
                (t!("output limit", "单次输出上限"), tuning.output, OUTPUT_LEAST, model.output),
            ] {
                if wanted == 0 {
                    continue;
                }
                if wanted < least {
                    problems.push(tf!("the {what} set for model {id} is too small: {}; at least {}", "模型 {id} 的{what}设得太小：{}，至少 {}", thousands(wanted), thousands(least)));
                } else if most > 0 && wanted > most {
                    problems.push(tf!("the {what} set for model {id} is {}, but it only offers {}", "模型 {id} 的{what}设成了 {}，但它只有 {}", thousands(wanted), thousands(most)));
                }
            }
        }
        problems
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::Gateway;

    fn model(id: &str, reasoning: Option<bool>, levels: &[&str], context: u64, output: u64) -> Model {
        Model { id: id.into(), reasoning, reasoning_levels: levels.iter().map(|level| level.to_string()).collect(), context, output, ..Default::default() }
    }

    fn level(reasoning: Option<bool>, levels: &[&str]) -> String {
        model("m", reasoning, levels, 0, 0).effective(&Tuning::default()).thinking
    }

    #[test]
    fn automatic_values_follow_the_model_source() {
        assert_eq!(level(Some(true), &["low", "high", "max"]), "high");
        assert_eq!(level(Some(true), &["low", "medium", "high"]), "medium");
        assert_eq!(level(Some(true), &["low"]), "low");
        assert_eq!(level(Some(true), &["max"]), "max");
        assert_eq!(level(Some(true), &[]), "medium");
        assert_eq!(level(None, &[]), "off");
        assert_eq!(level(Some(false), &[]), "off");
        let kimi = model("k", Some(true), &["low", "high", "max"], 1_048_576, 1_048_576);
        assert_eq!(kimi.effective(&Tuning::default()), Effective { thinking: "high".into(), context: 1_048_576, output: 64_000 });
        assert_eq!(model("p", None, &[], 0, 0).effective(&Tuning::default()), Effective { thinking: "off".into(), context: 200_000, output: 16_384 });
        assert_eq!(model("s", Some(true), &[], 65_536, 65_536).effective(&Tuning::default()).output, 32_768);
        assert_eq!(
            kimi.for_pi(&Tuning::default()),
            serde_json::json!({"id":"k","reasoning":true,"levels":["low","high","max"],"thinking":"high","context":1048576,"output":64000})
        );
        // 关掉思考：有 none 的明说，没有的不提。
        let off = Tuning { thinking: "off".into(), ..Default::default() };
        assert_eq!(kimi.for_pi(&off)["reasoning"], false);
        assert_eq!(model("d", Some(true), &["none", "high"], 0, 0).for_pi(&off)["reasoning"], true);
    }

    #[test]
    fn adjustments_apply_per_model_and_impossible_ones_are_reported() {
        crate::lang::set_for_thread(crate::lang::Lang::En);
        let models = vec![model("k", Some(true), &["low", "high", "max"], 1_048_576, 1_048_576), model("p", None, &[], 0, 0)];
        let detection = Detection { gateway: Gateway { reachable: true, models, ..Default::default() }, ..Default::default() };
        let mut config = Config { model: "k".into(), ..Default::default() };
        config.role_models.insert("implementer".into(), "p".into());
        assert_eq!(config.models_used(), ["k", "p"]);
        config.tune("k", "thinking", "max").unwrap();
        config.tune("k", "context", "200k").unwrap();
        config.tune("k", "output", "128000").unwrap();
        assert_eq!(config.effective(&detection, "k"), Effective { thinking: "max".into(), context: 200_000, output: 100_000 });
        assert_eq!(config.effective(&detection, "p").thinking, "off");
        assert!(config.tuning_problems(&detection).is_empty());
        let (rows, note) = config.tuning_rows(&detection, "k");
        let chosen: Vec<&str> = rows.iter().flat_map(|row| &row.choices).filter(|choice| choice.chosen).map(|choice| choice.label.as_str()).collect();
        assert_eq!((chosen, note), (vec!["max", "200K", "128K"], None));
        assert_eq!(rows[0].choices.iter().map(|choice| choice.label.as_str()).collect::<Vec<_>>(), ["Automatic (high)", "off", "low", "high", "max"]);
        assert!(config.tuning_rows(&detection, "p").1.unwrap().contains("whether it can think"));

        config.tune("k", "thinking", "medium").unwrap();
        config.tune("k", "context", "2m").unwrap();
        config.tune("p", "output", "100").unwrap();
        let problems = config.tuning_problems(&detection).join("\n");
        assert!(problems.contains("no thinking level medium; it offers off, low, high, max") && problems.contains("only offers 1,048,576") && problems.contains("too small: 100"), "{problems}");
        // Claude Code 自己决定，这些设置不挡它启动。
        assert!(Config { agent: "claude".into(), ..config.clone() }.tuning_problems(&detection).is_empty());
        assert!(config.tune("k", "thinking", "huge").is_err() && config.tune("k", "context", "x").is_err() && config.tune("k", "speed", "1").is_err());
        for key in ["thinking", "context", "output"] {
            config.tune("k", key, "").unwrap();
        }
        assert!(!config.tuning.contains_key("k"));
        assert_eq!(parse_tokens("1M").unwrap(), 1_000_000);
    }
}
