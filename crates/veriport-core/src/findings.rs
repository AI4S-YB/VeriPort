//! 发现记录：Rust 实现与参考软件之间的每一处差异、性能问题和未覆盖功能。
//! 每条记录是 `validation/findings/` 下的一个 Markdown 文件，文件头为 YAML。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::eval::{EvalOutcome, Layer};
use crate::loose;
use crate::project::{Project, FINDINGS_DIR};
use crate::rulings::{self, Ruling};
use crate::template;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// 范围内的行为与参考结果不一致，且没有解释。
    Bug,
    /// 发现了差异，但还没有定位原因。
    Untriaged,
    /// 参考软件的行为与它自己的文档或论文矛盾。
    ReferenceDefect,
    /// 参考软件自身两次运行也不一致的部分，或研究者裁决可以接受的差异。
    Acceptable,
    /// 结果正确，但速度或内存未达到契约目标。
    Optimization,
    /// 契约范围内尚未实现的功能。
    Uncovered,
}

impl Class {
    pub const ALL: [Class; 6] = [
        Class::Bug,
        Class::Untriaged,
        Class::ReferenceDefect,
        Class::Acceptable,
        Class::Optimization,
        Class::Uncovered,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Class::Bug => "bug",
            Class::Untriaged => "untriaged",
            Class::ReferenceDefect => "reference-defect",
            Class::Acceptable => "acceptable",
            Class::Optimization => "optimization",
            Class::Uncovered => "uncovered",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Class::Bug => t!("bug", "Bug"),
            Class::Untriaged => t!("untriaged", "未分类"),
            Class::ReferenceDefect => t!("reference defect", "参考实现的缺陷"),
            Class::Acceptable => t!("acceptable difference", "可接受的差异"),
            Class::Optimization => t!("to optimize", "待优化项"),
            Class::Uncovered => t!("uncovered", "未覆盖"),
        }
    }

    pub fn parse(text: &str) -> Option<Class> {
        Class::ALL.into_iter().find(|class| class.key() == text.trim())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Open,
    Fixed,
    Accepted,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Open => t!("open", "未解决"),
            Status::Fixed => t!("fixed", "已修复"),
            Status::Accepted => t!("accepted", "已接受"),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Front {
    #[serde(deserialize_with = "loose::string")]
    id: String,
    #[serde(deserialize_with = "loose::string")]
    title: String,
    #[serde(deserialize_with = "loose::string")]
    class: String,
    #[serde(deserialize_with = "loose::string")]
    status: String,
    #[serde(deserialize_with = "loose::string")]
    severity: String,
    #[serde(deserialize_with = "loose::string")]
    milestone: String,
    #[serde(deserialize_with = "loose::string")]
    stage: String,
    #[serde(deserialize_with = "loose::count")]
    affected: u64,
    #[serde(deserialize_with = "loose::count")]
    total: u64,
    #[serde(deserialize_with = "loose::string")]
    downstream: String,
    #[serde(deserialize_with = "loose::string")]
    dataset: String,
    #[serde(deserialize_with = "loose::string")]
    repro: String,
    #[serde(deserialize_with = "loose::string")]
    decided_by: String,
    #[serde(deserialize_with = "loose::string")]
    evidence: String,
    #[serde(deserialize_with = "loose::string")]
    source: String,
    related_checks: BTreeMap<String,String>,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub id: String,
    pub title: String,
    /// 文件里声明的类别。
    pub declared: Class,
    /// 实际计入报告的类别：声明不合规时降为未分类。
    pub class: Class,
    pub status: Status,
    pub severity: String,
    pub milestone: String,
    pub stage: String,
    pub affected: u64,
    pub total: u64,
    pub downstream: String,
    pub dataset: String,
    pub repro: String,
    /// 谁裁决的：有研究者的决定时是决定人，否则是文件里写的（只有 `auto` 算数）。
    pub decided_by: String,
    /// 研究者用 `veriport decide` 记下的决定。
    pub ruling: Option<Ruling>,
    pub evidence: String,
    /// 由评估器自动建立的记录在这里写着对应的检查，形如 `eval:用例/层次/检查名`。
    pub source: String,
    /// A review can link to several individually decidable evaluation findings.
    pub related_checks:BTreeMap<String,String>,
    pub path: PathBuf,
    /// 记录本身的问题，例如缺少证据。
    pub problems: Vec<String>,
}

impl Finding {
    pub fn is_open(&self) -> bool {
        self.status != Status::Fixed
    }

    /// 文件里归为“可接受”或“参考实现的缺陷”，但还没有研究者的裁决（也不属于 auto 的例外）。
    pub fn awaits_ruling(&self) -> bool {
        matches!(self.declared, Class::Acceptable | Class::ReferenceDefect) && self.class == Class::Untriaged
    }

    /// 严重程度的排序值，越小越严重。
    pub fn severity_rank(&self) -> u8 {
        match self.severity.as_str() {
            "critical" => 0,
            "major" => 1,
            "minor" => 2,
            _ => 3,
        }
    }

    /// 是哪一项检查、具体在哪。工具建立的记录从 `source` 里读，手写的用标题。
    pub fn about(&self) -> (String, String) {
        let (kind, rest) = self.source.split_once(':').unwrap_or_default();
        let parts: Vec<&str> = rest.splitn(3, '/').collect();
        match (kind, parts.as_slice()) {
            ("eval", [case, layer, name]) => {
                if let Some(layer) = Layer::ALL.into_iter().find(|known| known.key() == *layer) {
                    return (tf!("{} · {}", "{} · {}", layer.label(), crate::eval::shown_name(layer, name)), case.to_string());
                }
            }
            ("crosscheck", [probe, _, outputs]) => {
                return (t!("cross-check", "交叉检验").to_string(), tf!("{probe} ({})", "{probe}（{}）", outputs.replace('+', t!(", ", "、"))));
            }
            ("review", [milestone, ..]) => {
                let title = self.title.split_once(": ").map_or(self.title.as_str(), |(_, title)| title);
                return (tf!("review of {milestone}", "{milestone} 的审查意见"), title.to_string());
            }
            _ => {}
        }
        (t!("other records", "单独的记录").to_string(), self.title.clone())
    }

    pub fn impact(&self) -> String {
        if self.total == 0 {
            return if self.affected == 0 { "—".to_string() } else { self.affected.to_string() };
        }
        tf!(
            "{} / {} ({:.4}%)",
            "{} / {}（{:.4}%）",
            self.affected,
            self.total,
            self.affected as f64 / self.total as f64 * 100.0
        )
    }
}

/// 同一件事的几条发现：同一项检查在不同用例上没有通过，往往是同一个原因，放在一起看。
#[derive(Debug, Clone)]
pub struct Cluster<'a> {
    pub what: String,
    pub items: Vec<&'a Finding>,
}

impl Cluster<'_> {
    /// 涉及哪些里程碑，按编号里的数字排。
    pub fn milestones(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.items.iter().map(|finding| finding.milestone.as_str()).filter(|id| !id.is_empty()).collect();
        ids.sort_by_key(|id| (id.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<u64>().unwrap_or(u64::MAX), *id));
        ids.dedup();
        ids
    }

    /// 一行的预览：前几条具体在哪。
    pub fn preview(&self) -> String {
        const SHOWN: usize = 6;
        let places: Vec<String> = self.items.iter().take(SHOWN).map(|finding| finding.about().1).filter(|place| !place.is_empty()).collect();
        let rest = if self.items.len() > SHOWN { "…" } else { "" };
        format!("{}{rest}", places.join(t!(", ", "、")))
    }
}

/// 未解决的发现里的一类。
#[derive(Debug, Clone)]
pub struct Section<'a> {
    pub class: Class,
    /// Agent 认为可以接受或是参考软件的缺陷，只差研究者的裁决。它们也计入“未分类”。
    pub waiting: bool,
    pub count: usize,
    pub clusters: Vec<Cluster<'a>>,
}

impl Section<'_> {
    pub fn label(&self) -> &'static str {
        if self.waiting { t!("waiting for your ruling", "等你裁决") } else { self.class.label() }
    }

    pub fn note(&self) -> &'static str {
        match self.class {
            _ if self.waiting => t!("An agent proposes to accept these. They count as untriaged until you decide.", "Agent 建议接受。你决定之前，仍按未分类计。"),
            Class::Untriaged => t!("The cause is not known yet.", "还没有查清原因。"),
            Class::Bug => t!("The port behaves differently from the reference software and has to be fixed.", "移植结果与参考软件不一致，需要修复。"),
            _ => "",
        }
    }
}

/// 未解决的发现，先按类别、再按是不是同一件事归在一起。没有的类别不列。
pub fn sections(findings: &[Finding]) -> Vec<Section<'_>> {
    let order = Class::ALL.into_iter().flat_map(|class| if class == Class::Untriaged { vec![(class, false), (class, true)] } else { vec![(class, false)] });
    order
        .filter_map(|(class, waiting)| {
            let mut clusters: Vec<Cluster> = Vec::new();
            let items = findings.iter().filter(|finding| finding.is_open() && finding.class == class && finding.awaits_ruling() == waiting);
            let mut count = 0;
            for finding in items {
                count += 1;
                let what = finding.about().0;
                match clusters.iter_mut().find(|cluster| cluster.what == what) {
                    Some(cluster) => cluster.items.push(finding),
                    None => clusters.push(Cluster { what, items: vec![finding] }),
                }
            }
            clusters.sort_by_key(|cluster| std::cmp::Reverse(cluster.items.len()));
            (count > 0).then_some(Section { class, waiting, count, clusters })
        })
        .collect()
}

fn split_front_matter(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---")?;
    let end = rest.find("\n---")?;
    Some(&rest[..end])
}

/// 证据里是否提到了 `tests/oracle/` 下一个确实存在的文件或目录。参考结果只能来自真实运行参考软件，
/// Agent 不能用编辑工具写，所以它可以作为“参考软件自身两次运行不一致”的凭据。
fn oracle_evidence(root: &Path, evidence: &str) -> bool {
    evidence
        .split(|c: char| c.is_whitespace() || matches!(c, '；' | ';' | ',' | '，' | '、' | '`' | '"' | '\''))
        .map(|token| token.trim_end_matches(['。', '.', ':', '：']))
        .any(|token| token.starts_with("tests/oracle/") && !token.contains("..") && root.join(token).exists())
}

fn parse(path: PathBuf, text: &str, root: &Path, rulings: &BTreeMap<String, Ruling>) -> Finding {
    let mut problems = Vec::new();
    let front: Front = match split_front_matter(text).map(serde_yaml_ng::from_str::<Front>) {
        Some(Ok(front)) => front,
        Some(Err(error)) => {
            problems.push(tf!("front matter cannot be parsed: {error}", "文件头无法解析：{error}"));
            Front::default()
        }
        None => {
            problems.push(t!("front matter missing", "缺少文件头").to_string());
            Front::default()
        }
    };

    let declared = Class::parse(&front.class).unwrap_or_else(|| {
        problems.push(tf!("unknown class \"{}\"", "未知类别“{}”", front.class));
        Class::Untriaged
    });
    let status = match front.status.as_str() {
        "fixed" => Status::Fixed,
        "accepted" => Status::Accepted,
        _ => Status::Open,
    };
    let fallback_id = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let id = if front.id.is_empty() { fallback_id } else { front.id };

    // “可接受”和“参考实现的缺陷”是最容易被滥用的两个类别：它们让一处差异不再算 bug。
    // 算不算数只看研究者用 veriport decide 记下的决定；文件里的 decided_by 是 Agent 填的，不认。
    // 唯一的例外是参考软件自身两次运行就不一致：decided_by 写 auto，证据指向 tests/oracle/ 下两次运行的输出。
    let ruling = rulings.get(&id).cloned();
    let needs_ruling = matches!(declared, Class::Acceptable | Class::ReferenceDefect);
    let mut class = declared;
    let mut decided_by = String::new();
    match ruling.as_ref().and_then(|ruling| Class::parse(&ruling.decision).map(|ruled| (ruled, ruling))) {
        Some((Class::Bug, ruling)) => {
            if declared != Class::Bug {
                problems.push(tf!(
                    "the researcher ({}) ruled it a bug; \"{}\" written in the file does not count",
                    "研究者（{}）裁决为 bug，文件里写的“{}”不算",
                    ruling.by,
                    declared.label()
                ));
            }
            class = Class::Bug;
            decided_by = ruling.by.clone();
        }
        // 还没分类的，直接按研究者的裁决算，不用等 Agent 去改文件。
        Some((ruled, ruling)) if ruled == declared || declared == Class::Untriaged => {
            class = ruled;
            decided_by = ruling.by.clone();
        }
        Some((ruled, ruling)) if needs_ruling => {
            problems.push(tf!(
                "the file classifies it as \"{}\", but the researcher ({}) ruled \"{}\"",
                "文件里归为“{}”，但研究者（{}）裁决的是“{}”",
                declared.label(),
                ruling.by,
                ruled.label()
            ));
            class = Class::Untriaged;
        }
        Some(_) => {}
        None if declared == Class::Acceptable && front.decided_by == "auto" => {
            if oracle_evidence(root, &front.evidence) {
                decided_by = "auto".to_string();
            } else {
                problems.push(
                    t!(
                        "decided_by: auto is only for two runs of the reference software itself disagreeing, with evidence pointing to the outputs of the two runs under tests/oracle/; any other reason needs the researcher's ruling",
                        "decided_by: auto 只用于参考软件自身两次运行不一致，evidence 要指向 tests/oracle/ 下两次运行的输出；其他理由需要研究者裁决"
                    )
                    .to_string(),
                );
                class = Class::Untriaged;
            }
        }
        None if needs_ruling => {
            problems.push(tf!(
                "classified as \"{}\", but there is no ruling from the researcher: the researcher runs veriport decide {id} --decision {} --by <name> in person, in a terminal, or decides on the Decisions page of the app (decided_by in the file does not count)",
                "归为“{}”，但没有研究者的裁决：由研究者本人在界面的“决定”页决定，或在终端运行 veriport decide {id} --decision {} --by 姓名（文件里的 decided_by 不算）",
                declared.label(),
                declared.key()
            ));
            class = Class::Untriaged;
        }
        None => {}
    }

    Finding {
        id,
        title: front.title,
        declared,
        class,
        status,
        severity: if front.severity.is_empty() { "unknown".to_string() } else { front.severity },
        milestone: front.milestone,
        stage: front.stage,
        affected: front.affected,
        total: front.total,
        downstream: if front.downstream.is_empty() { "unknown".to_string() } else { front.downstream },
        dataset: front.dataset,
        repro: front.repro,
        decided_by,
        ruling,
        evidence: front.evidence,
        source: front.source,
        related_checks:front.related_checks,
        path,
        problems,
    }
}

fn finding_files(project: &Project) -> Result<Vec<PathBuf>> {
    let dir = project.path(FINDINGS_DIR);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).with_context(|| tf!("cannot read {FINDINGS_DIR}", "无法读取 {FINDINGS_DIR}"))? {
        let path = entry?.path();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if path.is_file() && name.ends_with(".md") && !name.starts_with('_') {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// 读取全部发现记录，按严重程度、编号排序。
pub fn load_all(project: &Project) -> Result<Vec<Finding>> {
    let rulings = rulings::load(project);
    let mut findings = Vec::new();
    for path in finding_files(project)? {
        let text = fs::read_to_string(&path).with_context(|| tf!("cannot read {}", "无法读取 {}", path.display()))?;
        findings.push(parse(path, &text, &project.root, &rulings));
    }
    findings.sort_by(|a, b| (a.severity_rank(), &a.id).cmp(&(b.severity_rank(), &b.id)));
    Ok(findings)
}

/// 新建一条发现记录，返回文件路径。类别默认为未分类。
pub fn link_checks(project:&Project,id:&str,keys:&[String])->Result<BTreeMap<String,String>>{
    let existing=load_all(project)?;
    let review=existing.iter().find(|f|f.id==id).context("unknown review finding")?;
    anyhow::ensure!(!review.source.starts_with("eval:")&&!keys.is_empty(),"link a review to one or more failed checks");
    let summary=crate::report::summarize(project)?;
    let evaluation=summary.evaluation.filter(|e|!e.stale).context("evaluate the current snapshot first")?;
    let mut outcome=evaluation.outcome;
    outcome.results.retain(|r|!r.passed&&keys.contains(&r.key()));
    for key in keys{
        anyhow::ensure!(outcome.results.iter().any(|r|r.key()==*key),"not a current failed check: {key}");
    }
    sync_due(project,&outcome,&Default::default())?;
    let _guard=project.exclusive("records")?;
    let all=load_all(project)?;
    let review=all.iter().find(|f|f.id==id).context("missing review")?;
    let mut links=review.related_checks.clone();
    for key in keys {
        let source=format!("eval:{key}");
        let finding=all.iter().rev().find(|f|f.source==source && f.status!=Status::Fixed).context("missing check finding")?;
        links.insert(key.clone(),finding.id.clone());
    }
    let text=fs::read_to_string(&review.path)?;
    let revised=set_field(&text,"related_checks",&serde_json::to_string(&links)?);
    crate::storage::atomic(&review.path,revised.as_bytes())?;
    Ok(links)
}

pub fn create(project: &Project, title: &str, class: Class) -> Result<PathBuf> {
    if title.trim().is_empty() {
        bail!("{}", t!("a finding needs a title", "发现记录需要标题"));
    }
    let _alone = project.exclusive("records")?;
    let next = finding_files(project)?
        .iter()
        .filter_map(|path| {
            let stem = path.file_stem()?.to_string_lossy().into_owned();
            let digits: String = stem.strip_prefix('F')?.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        })
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("F{next:04}");

    let local = project.path(FINDINGS_DIR).join("_template.md");
    let base = match fs::read_to_string(&local) {
        Ok(text) => text,
        Err(_) => template::file_text("validation/findings/_template.md")
            .context(t!("the built-in template has no finding template", "内置模板缺少发现记录模板"))?
            .to_string(),
    };
    let text = base
        .replacen("id: F0000", &format!("id: {id}"), 1)
        .replacen("title: \"\"", &format!("title: {}", serde_json::to_string(title.trim())?), 1)
        .replacen("class: untriaged", &format!("class: {}", class.key()), 1);

    let dir = project.path(FINDINGS_DIR);
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{id}.md"));
    fs::write(&path, text).with_context(|| tf!("cannot write {}", "无法写入 {}", path.display()))?;
    Ok(path)
}

/// 发现记录里“现象”一节的标题。模板改成英文之前建立的项目里是中文，两种都认。
const SYMPTOM_HEADINGS: [&str; 2] = ["## Symptom\n", "## 现象\n"];

/// 把一段说明写到“现象”一节的标题下面；找不到这个标题时原样返回。
pub(crate) fn under_symptom(text: &str, body: &str) -> String {
    match SYMPTOM_HEADINGS.into_iter().find(|heading| text.contains(heading)) {
        Some(heading) => text.replacen(heading, &format!("{heading}\n{}\n", body.trim_end()), 1),
        None => text.to_string(),
    }
}

/// 改写文件头里的一个字段；模板里没有这个字段时补在 `id` 之后。
pub(crate) fn set_field(text: &str, key: &str, value: &str) -> String {
    let prefix = format!("{key}:");
    let mut out = Vec::new();
    let mut done = false;
    let mut fences = 0;
    for line in text.lines() {
        if line.trim_end() == "---" {
            fences += 1;
        }
        if !done && fences == 1 && line.starts_with(&prefix) {
            out.push(format!("{key}: {value}"));
            done = true;
        } else {
            out.push(line.to_string());
        }
    }
    if !done {
        let at = out.iter().position(|line| line.starts_with("id:")).map_or(1, |i| i + 1);
        out.insert(at.min(out.len()), format!("{key}: {value}"));
    }
    out.join("\n") + "\n"
}

/// 评估结果与发现记录的对账。
#[derive(Debug, Default)]
pub struct Sync {
    /// 为未通过的检查新建的记录。
    pub created: Vec<String>,
    /// 仍标为未解决、但对应的检查这次已经通过的记录，等待分类 Agent 核实后关闭。
    pub now_passing: Vec<String>,
}

/// 每一项未通过的检查都必须有一条发现记录。没有的自动建一条“未分类”，
/// 这样差异不会因为没人记录而从报告里消失。
pub fn sync_from_eval(project: &Project, outcome: &EvalOutcome) -> Result<Sync> {
    sync_due(project, outcome, &crate::branches::not_due(project))
}

/// 同上，由调用者说明哪些里程碑的检查现在不算。
pub fn sync_due(project: &Project, outcome: &EvalOutcome, later: &std::collections::BTreeSet<String>) -> Result<Sync> {
    let existing = load_all(project)?;
    let waivers = crate::accepted::load(project)?;
    let issues: std::collections::BTreeSet<String> = crate::refissue::load_all(project)?.into_iter().map(|issue| issue.id).collect();
    let mut sync = Sync::default();
    let quote = |text: &str| serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());

    for result in &outcome.results {
        // 还没有合并的里程碑没有代码，它的检查本来就过不了。
        if later.contains(&result.milestone) {
            continue;
        }
        let source = format!("eval:{}", result.key());
        let open: Vec<&Finding> =
            existing.iter().filter(|f| f.source == source && f.status == Status::Open).collect();
        if result.passed {
            sync.now_passing.extend(open.iter().map(|f| f.id.clone()));
            continue;
        }
        // 照原样复现的错误已经登记为参考软件的问题：研究者在那里裁决一次就够了。
        if result.inherited() && result.science.as_ref().is_some_and(|e| !e.issues.is_empty() && e.issues.iter().all(|id| issues.contains(id))) {
            continue;
        }
        // 有没修好的记录在跟着这项检查，就不再新建：包括标为已接受的。
        // 例外是研究者接受过、现在比当时更严重：那是新的情况，要有新的记录。
        let mut tracked = existing.iter().filter(|f| f.source == source && f.status != Status::Fixed).peekable();
        if tracked.peek().is_some() && (!waivers.exceeded(result) || tracked.any(|f| f.ruling.is_none())) {
            continue;
        }
        let place = if result.case.is_empty() { String::new() } else { tf!("case {}: ", "用例 {}：", result.case) };
        let title = tf!("{place}{} check \"{}\" failed", "{place}{}层检查“{}”未通过", result.layer.label(), result.name);
        let path = create(project, &title, Class::Untriaged)?;
        let mut text = fs::read_to_string(&path)?;
        for (key, value) in [
            ("source", quote(&source)),
            ("milestone", quote(&result.milestone)),
            ("stage", quote(&result.stage)),
            ("affected", result.total.saturating_sub(result.matched).to_string()),
            ("total", result.total.to_string()),
            ("dataset", quote(&result.case)),
        ] {
            text = set_field(&text, key, &value);
        }
        let detail = if result.layer == Layer::Holdout {
            t!(
                "A check on the holdout data failed. To avoid tuning the implementation to the holdout data, the specific differences are not recorded here, only the counts and the stage.",
                "留出数据上的检查未通过。为避免针对留出数据调整实现，这里不记录具体差异，只记录数量和阶段。"
            )
            .to_string()
        } else if result.detail.is_empty() {
            t!("The evaluator gave no further detail.", "评估器没有给出更多说明。").to_string()
        } else {
            result.detail.clone()
        };
        text = under_symptom(&text, &tf!("Recorded automatically by the evaluator. {detail}", "由评估器自动记录。{detail}"));
        fs::write(&path, text)?;
        sync.created.push(path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    }
    Ok(sync)
}
