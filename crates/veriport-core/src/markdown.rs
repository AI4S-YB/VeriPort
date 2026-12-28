//! 把文档排成一块一块的，网页和桌面界面照着画。
//!
//! 只产出文字和样式，不产出 HTML：文档是 Agent 写的，里面的 HTML 当普通文字显示。

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use serde::Serialize;
use serde_yaml_ng::Value;

/// 一行里样式相同的一段。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Span {
    pub text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Block {
    Heading { level: u8, spans: Vec<Span> },
    /// 一段文字。`depth` 是在第几层列表里，0 是不在列表里；`marker` 是列表项的记号，同一项的后续段落为空。
    Text { depth: usize, marker: String, quote: bool, spans: Vec<Span> },
    Code { depth: usize, text: String },
    Table { head: Vec<Vec<Span>>, rows: Vec<Vec<Vec<Span>>> },
    Rule,
}

fn plain(text: impl Into<String>) -> Span {
    Span { text: text.into(), ..Default::default() }
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    spans: Vec<Span>,
    /// 各层列表的下一个编号；没有编号的列表为空。
    lists: Vec<Option<u64>>,
    marker: String,
    quote: usize,
    bold: usize,
    italic: usize,
    link: Vec<(String, usize)>,
    code: Option<String>,
    head: Vec<Vec<Span>>,
    rows: Vec<Vec<Vec<Span>>>,
}

impl Builder {
    fn push(&mut self, text: &str, code: bool) {
        let span = Span { text: text.to_string(), bold: self.bold > 0, italic: self.italic > 0, code };
        match self.spans.last_mut() {
            Some(last) if (last.bold, last.italic, last.code) == (span.bold, span.italic, span.code) && !code => last.text.push_str(text),
            _ => self.spans.push(span),
        }
    }

    /// 写到这里的文字自成一段。
    fn flush(&mut self) {
        if self.spans.is_empty() {
            return;
        }
        let (spans, marker) = (std::mem::take(&mut self.spans), std::mem::take(&mut self.marker));
        self.blocks.push(Block::Text { depth: self.lists.len(), marker, quote: self.quote > 0, spans });
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => match &mut self.code {
                Some(code) => code.push_str(&text),
                None => self.push(&text, false),
            },
            Event::Code(text) => self.push(&text, true),
            // 源文件里的换行只是折行；中文之间不该因此多出空格。
            Event::SoftBreak => {
                if self.spans.last().and_then(|span| span.text.chars().next_back()).is_some_and(|c| c.is_ascii()) {
                    self.push(" ", false);
                }
            }
            Event::HardBreak => self.push("\n", false),
            Event::Rule => self.blocks.push(Block::Rule),
            Event::TaskListMarker(done) => self.marker = if done { "☑" } else { "☐" }.to_string(),
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Heading { .. } | Tag::HtmlBlock => self.flush(),
            Tag::List(first) => {
                self.flush();
                self.lists.push(first);
            }
            Tag::Item => {
                self.marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{}.", *number - 1)
                    }
                    _ => "•".to_string(),
                }
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.quote += 1;
            }
            Tag::CodeBlock(_) => {
                self.flush();
                self.code = Some(String::new());
            }
            Tag::Strong => self.bold += 1,
            Tag::Emphasis => self.italic += 1,
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => self.link.push((dest_url.to_string(), self.spans.iter().map(|span| span.text.len()).sum())),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush(),
            TagEnd::HtmlBlock => {
                if let Some(last) = self.spans.last_mut() {
                    last.text.truncate(last.text.trim_end().len());
                }
                self.flush();
            }
            TagEnd::Heading(level) => {
                let spans = std::mem::take(&mut self.spans);
                self.blocks.push(Block::Heading { level: level as u8, spans });
            }
            TagEnd::Item => {
                self.flush();
                self.marker.clear();
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                let text = self.code.take().unwrap_or_default().trim_end().to_string();
                self.blocks.push(Block::Code { depth: self.lists.len(), text });
            }
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            // 链接不能点（多半指向项目里的文件），所以把网址写出来。
            TagEnd::Link | TagEnd::Image => {
                let Some((url, from)) = self.link.pop() else { return };
                let shown: String = self.spans.iter().map(|span| span.text.as_str()).collect();
                if url.starts_with("http") && shown.get(from..).is_some_and(|text| text != url) {
                    self.push(&format!(" ({url})"), false);
                }
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.spans);
                match self.rows.last_mut() {
                    Some(row) => row.push(cell),
                    None => self.head.push(cell),
                }
            }
            // 表头和每一行结束时，都为下一行开一个空行；表格结束时去掉多开的那个。
            TagEnd::TableHead | TagEnd::TableRow => self.rows.push(Vec::new()),
            TagEnd::Table => {
                self.rows.pop();
                self.blocks.push(Block::Table { head: std::mem::take(&mut self.head), rows: std::mem::take(&mut self.rows) });
            }
            _ => {}
        }
    }
}

pub fn blocks(text: &str) -> Vec<Block> {
    let mut builder = Builder::default();
    Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS).for_each(|event| builder.event(event));
    builder.flush();
    builder.blocks
}

// ───────────────────────── YAML ─────────────────────────

/// 契约和里程碑里的字段，用读者的语言说。没有列出的照字段名显示。
fn label(key: &str) -> String {
    let zh = match key {
        "request" => "用户的请求",
        "reference" => "参考软件",
        "name" => "名称",
        "version" => "版本",
        "source" => "来源",
        "license" => "许可证",
        "lines" => "代码行数",
        "build" => "构建命令",
        "run" => "运行命令",
        "target" => "移植目标",
        "language" => "语言",
        "scope" => "范围",
        "included" => "范围内",
        "excluded" => "不做",
        "options_total" => "参考软件的选项总数",
        "determinism" => "确定性",
        "pinned" => "固定下来的条件",
        "nondeterministic" => "参考软件自己也不稳定的输出",
        "outputs" => "要比较的输出",
        "path" => "路径",
        "compare" => "比较方式",
        "tolerance" => "允许的误差",
        "note" => "说明",
        "datasets" => "数据",
        "dev" => "开发用",
        "holdout" => "留出",
        "acceptance" => "验收标准",
        "holdout_concordance" => "留出数据一致率的下限",
        "max_open_bugs" => "未修复错误的上限",
        "max_untriaged" => "未分类发现的上限",
        "time_ratio" => "用时上限（参考软件的倍数）",
        "memory_ratio" => "内存上限（参考软件的倍数）",
        "require_independent" => "必须独立评估",
        "require_crosscheck" => "必须交叉检验",
        "require_science" => "必须进行独立科学检验",
        "thickness" => "验收清单的厚度下限",
        "min_cases" => "用例数",
        "min_error_cases" => "出错用例数",
        "min_holdout_cases" => "留出用例数",
        "min_checks" => "检查数",
        "min_crosscheck_inputs" => "交叉检验输入数",
        "performance" => "性能条件",
        "platform" => "平台",
        "threads" => "线程数",
        "dataset" => "数据",
        "prior_art" => "已有的更快实现",
        "allowed_result_changes" => "允许改变结果的优化",
        "budget" => "预算",
        "max_iterations" => "迭代上限（0 为不限）",
        "max_cost_usd" => "费用上限，美元（0 为不限）",
        "milestones" => "里程碑",
        "title" => "标题",
        "needs" => "依赖",
        "oracle" => "参考结果的来源",
        _ => "",
    };
    let words = key.replace('_', " ");
    let mut letters = words.chars();
    let en: String = letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default();
    if zh.is_empty() { en } else { tf!("{en}", "{zh}") }
}

/// 反引号里的是代码，其余照原样：YAML 里的星号和井号不是记号。
fn ticks(text: &str) -> Vec<Span> {
    let text = text.trim();
    if text.is_empty() {
        return vec![plain("—")];
    }
    if text.matches('`').count() % 2 == 1 {
        return vec![plain(text)];
    }
    text.split('`').enumerate().filter(|(_, part)| !part.is_empty()).map(|(index, part)| Span { code: index % 2 == 1, ..plain(part) }).collect()
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some(String::new()),
        Value::Bool(yes) => Some(if *yes { t!("yes", "是") } else { t!("no", "否") }.to_string()),
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.clone()),
        Value::Sequence(items) if items.is_empty() => Some(String::new()),
        Value::Mapping(map) if map.is_empty() => Some(String::new()),
        Value::Tagged(tagged) => scalar(&tagged.value),
        _ => None,
    }
}

fn key_text(key: &Value) -> String {
    scalar(key).unwrap_or_default()
}

fn field(name: &str, value: &Value, depth: usize, out: &mut Vec<Block>) {
    let head = Span { bold: true, ..plain(tf!("{}: ", "{}：", label(name))) };
    // 编号这类短的列在一行里。
    let short = value.as_sequence().and_then(|items| items.iter().map(scalar).collect::<Option<Vec<_>>>()).filter(|items| items.iter().all(|item| item.chars().count() <= 12)).map(|items| items.join(t!(", ", "、")));
    let text = scalar(value).or(short);
    let mut spans = vec![head];
    spans.extend(text.as_deref().map(ticks).unwrap_or_default());
    out.push(Block::Text { depth, marker: "•".into(), quote: false, spans });
    if text.is_none() {
        nested(value, depth + 1, out);
    }
}

fn nested(value: &Value, depth: usize, out: &mut Vec<Block>) {
    match value {
        Value::Mapping(map) => map.iter().for_each(|(key, value)| field(&key_text(key), value, depth.max(1), out)),
        Value::Sequence(items) => {
            for item in items {
                let Value::Mapping(map) = item else {
                    match scalar(item) {
                        Some(text) => out.push(Block::Text { depth: depth.max(1), marker: "•".into(), quote: false, spans: ticks(&text) }),
                        None => nested(item, depth + 1, out),
                    }
                    continue;
                };
                // 有名字的条目拿名字当小标题。
                const NAMES: [&str; 3] = ["id", "title", "name"];
                let name = NAMES.iter().filter_map(|key| map.get(*key).and_then(scalar)).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
                let titled = !name.is_empty();
                if titled && depth == 0 {
                    out.push(Block::Heading { level: 3, spans: vec![plain(name)] });
                } else if titled {
                    out.push(Block::Text { depth, marker: "•".into(), quote: false, spans: vec![Span { bold: true, ..plain(name) }] });
                }
                let inner = if titled && depth > 0 { depth + 1 } else { depth.max(1) };
                map.iter().filter(|(key, _)| !(titled && NAMES.contains(&key_text(key).as_str()))).for_each(|(key, value)| field(&key_text(key), value, inner, out));
            }
        }
        _ => out.push(Block::Text { depth, marker: String::new(), quote: false, spans: ticks(&scalar(value).unwrap_or_default()) }),
    }
}

/// 契约和里程碑排成标题和条目。读不懂时为空，那就只能看原文。
pub fn yaml(text: &str) -> Option<Vec<Block>> {
    let Value::Mapping(map) = serde_yaml_ng::from_str(text).ok()? else { return None };
    let mut out = Vec::new();
    for (key, value) in &map {
        let key = key_text(key);
        // 开头的 version 是文件格式的版本，不是软件的。
        if key == "version" {
            continue;
        }
        if map.len() > 1 {
            out.push(Block::Heading { level: 2, spans: vec![plain(label(&key))] });
        }
        nested(value, 0, &mut out);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[Span]) -> String {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    /// 一块一行：层数、记号、文字。
    fn lines(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|block| match block {
                Block::Heading { level, spans } => format!("h{level} {}", text(spans)),
                Block::Text { depth, marker, quote, spans } => format!("{depth}{}{marker} {}", if *quote { ">" } else { "" }, text(spans)),
                Block::Code { depth, text } => format!("{depth}code {text}"),
                Block::Table { head, rows } => format!("table {} / {}", head.iter().map(|cell| text(cell)).collect::<Vec<_>>().join("|"), rows.iter().map(|row| row.iter().map(|cell| text(cell)).collect::<Vec<_>>().join("|")).collect::<Vec<_>>().join(" / ")),
                Block::Rule => "rule".into(),
            })
            .collect()
    }

    #[test]
    fn documents_become_blocks() {
        let source = "# 标题 `x`\n\n第一行\n第二行 a\nb\n\n- one\n  - two\n\n    more\n1. first\n2. **second**\n\n> said\n\n```sh\na | b\n```\n\n| a | b |\n|---|---|\n| 1 | `2` |\n| 3 | |\n\n---\n[file](x.md) [site](https://a.b)";
        assert_eq!(
            lines(&blocks(source)),
            ["h1 标题 x", "0 第一行第二行 a b", "1• one", "2• two", "2 more", "11. first", "12. second", "0> said", "0code a | b", "table a|b / 1|2 / 3|", "rule", "0 file site (https://a.b)"]
        );
        let Block::Text { spans, .. } = &blocks("a **b** `c` *d*")[0] else { panic!() };
        assert!(spans[1].bold && spans[3].code && spans[5].italic, "{spans:?}");
    }

    #[test]
    fn html_in_a_document_is_only_text() {
        assert_eq!(lines(&blocks("<script>alert(1)</script>\n\na <b>x</b>")), ["0 <script>alert(1)</script>", "0 a <b>x</b>"]);
    }

    #[test]
    fn the_contract_and_the_milestones_are_laid_out() {
        let contract = "version: 1\nreference:\n  name: tool\n  license: ''\nscope:\n  included: [\"`-a` *.fa files only\", b long enough to need its own line]\noutputs:\n  - name: stdout\n    compare: exact\n";
        let shown = lines(&yaml(contract).unwrap());
        assert_eq!(shown, ["h2 Reference", "1• Name: tool", "1• License: —", "h2 Scope", "1• Included: ", "2• -a *.fa files only", "2• b long enough to need its own line", "h2 Outputs", "h3 stdout", "1• Compare: exact"]);
        let shown = lines(&yaml("milestones:\n  - id: M1\n    title: read\n    needs: []\n  - id: M2\n    title: write\n    needs: [M1]\n").unwrap());
        assert_eq!(shown, ["h3 M1 read", "1• Needs: —", "h3 M2 write", "1• Needs: M1"]);
        assert!(yaml("a: [").is_none());
    }
}
