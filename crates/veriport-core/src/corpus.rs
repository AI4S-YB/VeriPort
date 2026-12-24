//! 探测库：同一个参考软件的各次移植共用的探测输入。
//!
//! 一次移植里，验证 Agent 写的探测输入和交叉检验缩减出来的分歧输入，对下一次移植同样有用：
//! 换一个模型重写同一个软件，多半会在同样的地方出错。这些输入原来只留在各自的项目里，
//! 要靠人手工搬。探测库把它们存到项目之外，按参考软件的名字归档。
//!
//! 库里只存输入，不存答案，也不存运行方式：
//! - 答案每次都由导入方自己的参考软件现场给出，所以库里的东西不需要被信任，
//!   参考软件的版本对不上也只是输入不那么对症，不会得出错误的裁决。
//! - 运行方式（命令、比对哪些输出）因项目而异，导入时套用导入方自己已有的一个探测。
//!
//! 留出数据不会进库：探测本来就不允许用留出数据，分歧输入也都来自本地的交叉检验。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::attest;
use crate::checks::Compare;
use crate::crosscheck::{self, Adjudicate, Mutate, Probe, PROBES_DIR, REPRO_DIR};
use crate::findings;
use crate::lock;
use crate::project::Project;

/// 导入的探测的编号前缀。
pub const PROBE_PREFIX: &str = "corpus-";
/// 导入的输入放在这里。
pub const FIXTURES_DIR: &str = "tests/fixtures/corpus";
/// 单个输入目录超过这个大小不入库：库是给小而刁钻的输入用的，不是放性能数据集的地方。
pub const DEFAULT_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// 探测库的位置：环境变量 `VERIPORT_CORPUS`，否则是用户级配置目录下的 `corpus/`。
pub fn library_dir() -> PathBuf {
    match std::env::var_os("VERIPORT_CORPUS") {
        Some(path) => PathBuf::from(path),
        None => attest::config_dir().join("corpus"),
    }
}

/// 参考软件的名字在库里对应的目录名。契约里的名字是各次移植的规格 Agent 自己写的，有的后面带着
/// 出处和说明，所以只取第一段：`calculate_map_resolution.sh（aidenlab/juicer 的 misc 目录）` 和
/// `calculate_map_resolution.sh` 归到同一处。还对不上的，用 `--shelf` 指定。
pub fn slug(reference: &str) -> String {
    let head = reference
        .trim()
        .split(|c: char| c.is_whitespace() || matches!(c, '（' | '(' | '，' | ',' | '：' | ':' | '；' | ';' | '/'))
        .next()
        .unwrap_or("");
    let mut out = String::new();
    for c in head.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    /// 内容指纹的前 12 位：输入目录里每个文件的路径和内容，加上变异的写法。
    pub key: String,
    /// probe：一个探测的输入（可能带变异）；repro：交叉检验缩减出来的分歧输入。
    pub kind: String,
    /// 来自哪个项目（目录名）的哪个探测或哪条发现。
    pub origin: String,
    pub origin_id: String,
    /// 分歧输入对应的发现标题。
    pub note: String,
    /// 导出方契约里写的参考软件版本，仅供对照。
    pub reference_version: String,
    /// 输入目录里的文件，相对路径，已排序。导入时靠它判断能套用哪个本地探测。
    pub files: Vec<String>,
    pub bytes: u64,
    pub mutate: Option<Mutate>,
    pub count: usize,
    pub added_at: String,
}

impl Entry {
    pub fn describe(&self) -> String {
        let what = if self.kind == "repro" { t!("diverging input", "分歧输入") } else { t!("probe", "探测") };
        let note = if self.note.is_empty() { String::new() } else { tf!(": {}", "：{}", self.note) };
        tf!("{0} ({what} {2} from {1}{note})", "{0}（{1} 的{what} {2}{note}）", self.key, self.origin, self.origin_id)
    }

    /// 导入后生成的探测编号。带变异的条目另有一个不带变异的 `-base`。
    pub fn probe_ids(&self) -> Vec<String> {
        let id = format!("{PROBE_PREFIX}{}", self.key);
        if self.mutate.is_some() { vec![format!("{id}-base"), id] } else { vec![id] }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    reference: String,
    entries: Vec<Entry>,
}

/// 这个项目在库里用哪一格（按参考软件归档），以及契约里写的版本。
fn reference_of(project: &Project, shelf: Option<&str>) -> Result<(String, String)> {
    let contract = project.contract()?;
    let name = slug(shelf.unwrap_or(&contract.reference.name));
    if name.is_empty() {
        bail!(
            "{}",
            t!(
                "The contract does not name the reference software yet (reference.name), and the probe library is filed by it; --shelf can name it instead",
                "契约还没有填参考软件的名字（reference.name），探测库按它归档；也可以用 --shelf 指定"
            )
        );
    }
    Ok((name, contract.reference.version))
}

/// 库里的各格和各自的条目数。
fn shelves(library: &Path) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = fs::read_dir(library)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            let count = read_index(&path).ok()?.entries.len();
            (count > 0).then_some((name, count))
        })
        .collect();
    out.sort();
    out
}

fn read_index(shelf: &Path) -> Result<Index> {
    let path = shelf.join("index.json");
    if !path.is_file() {
        return Ok(Index::default());
    }
    let text = fs::read_to_string(&path).with_context(|| tf!("Cannot read {}", "无法读取 {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| tf!("Cannot parse {}", "{} 无法解析", path.display()))
}

/// 目录里的普通文件（相对路径，正斜杠，已排序）。符号链接和特殊文件不算。
fn files_of(dir: &Path) -> Result<Vec<String>> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(dir).with_context(|| tf!("Cannot read {}", "无法读取 {}", dir.display()))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                visit(root, &path, out)?;
            } else if kind.is_file() {
                let rel: Vec<_> = path.strip_prefix(root).unwrap_or(&path).iter().map(|p| p.to_string_lossy()).collect();
                out.push(rel.join("/"));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// 一份候选条目：还没有决定入不入库。
struct Draft {
    entry: Entry,
    source: PathBuf,
}

fn draft(dir: &Path, kind: &str, origin_id: &str, note: &str, mutate: Option<&Mutate>, count: usize) -> Result<Draft> {
    let files = files_of(dir)?;
    let mut hasher = Sha256::new();
    let mut bytes = 0;
    for rel in &files {
        let path = dir.join(rel);
        bytes += fs::metadata(&path)?.len();
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        hasher.update(lock::hash_file(&path)?.as_bytes());
        hasher.update([b'\n']);
    }
    // 只有决定生成什么输入的部分进指纹：同一份输入、同一种变异，份数不同也算同一条。
    if let Some(spec) = mutate {
        let mut ops = spec.ops.clone();
        ops.sort();
        hasher.update(format!("mutate {} {} {} {} {}", spec.file, ops.join(","), spec.record_lines, spec.max_records, spec.rounds));
    }
    let key: String = hasher.finalize().iter().take(6).map(|b| format!("{b:02x}")).collect();
    Ok(Draft {
        entry: Entry {
            key,
            kind: kind.to_string(),
            origin_id: origin_id.to_string(),
            note: note.to_string(),
            files,
            bytes,
            mutate: mutate.cloned(),
            count,
            ..Default::default()
        },
        source: dir.to_path_buf(),
    })
}

/// 项目里可以入库的全部条目：自己写的探测的输入，和交叉检验留下的分歧输入。
fn drafts(project: &Project) -> Result<Vec<Draft>> {
    let mut out: Vec<Draft> = Vec::new();
    let push = |draft: Draft, out: &mut Vec<Draft>| {
        match out.iter_mut().find(|known| known.entry.key == draft.entry.key) {
            Some(known) => known.entry.count = known.entry.count.max(draft.entry.count),
            None => out.push(draft),
        }
    };
    for probe in crosscheck::load(&project.root)? {
        // 导入来的探测不再导出：它们已经在库里了。
        if probe.id.starts_with(PROBE_PREFIX) {
            continue;
        }
        let dir = project.path(&probe.input);
        if dir.is_dir() {
            let count = if probe.mutate.is_some() { probe.inputs() } else { 1 };
            push(draft(&dir, "probe", &probe.id, "", probe.mutate.as_ref(), count)?, &mut out);
        }
    }
    let titles: BTreeMap<String, String> =
        findings::load_all(project)?.into_iter().map(|finding| (finding.id, finding.title)).collect();
    let mut repros: Vec<PathBuf> = fs::read_dir(project.path(REPRO_DIR))
        .map(|entries| entries.flatten().map(|entry| entry.path().join("input")).collect())
        .unwrap_or_default();
    repros.retain(|dir| dir.is_dir());
    repros.sort();
    for dir in repros {
        let id = dir.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let note = titles.get(&id).cloned().unwrap_or_default();
        push(draft(&dir, "repro", &id, &note, None, 1)?, &mut out);
    }
    Ok(out)
}

fn project_name(project: &Project) -> String {
    project.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn copy_tree(source: &Path, target: &Path, files: &[String]) -> Result<()> {
    for rel in files {
        let to = target.join(rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source.join(rel), &to).with_context(|| tf!("Cannot copy {rel}", "无法复制 {rel}"))?;
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct Exported {
    pub reference: String,
    pub added: Vec<Entry>,
    /// 库里已经有的条数。
    pub known: usize,
    /// 没有入库的输入目录和原因。
    pub skipped: Vec<(String, String)>,
}

/// 把项目里的探测输入和分歧输入存进探测库。已经在库里的不重复存。
pub fn export(project: &Project, library: &Path, shelf: Option<&str>, max_bytes: u64) -> Result<Exported> {
    let (reference, version) = reference_of(project, shelf)?;
    let shelf = library.join(&reference);
    let mut index = read_index(&shelf)?;
    index.reference = reference.clone();
    let origin = project_name(project);
    let mut report = Exported { reference, ..Default::default() };

    for Draft { mut entry, source } in drafts(project)? {
        let label = format!("{} {}", if entry.kind == "repro" { t!("diverging input", "分歧输入") } else { t!("probe", "探测") }, entry.origin_id);
        if index.entries.iter().any(|known| known.key == entry.key) {
            report.known += 1;
            continue;
        }
        if entry.files.is_empty() {
            report.skipped.push((label, t!("the input directory is empty", "输入目录是空的").to_string()));
            continue;
        }
        if entry.bytes > max_bytes {
            report.skipped.push((
                label,
                tf!(
                    "the input is {:.1} MB, over the limit of {:.1} MB",
                    "输入有 {:.1} MB，超过上限 {:.1} MB",
                    entry.bytes as f64 / 1_048_576.0,
                    max_bytes as f64 / 1_048_576.0
                ),
            ));
            continue;
        }
        entry.origin = origin.clone();
        entry.reference_version = version.clone();
        entry.added_at = attest::now();
        copy_tree(&source, &shelf.join("entries").join(&entry.key).join("input"), &entry.files)?;
        index.entries.push(entry.clone());
        report.added.push(entry);
    }
    if !report.added.is_empty() {
        fs::create_dir_all(&shelf)?;
        fs::write(shelf.join("index.json"), serde_json::to_string_pretty(&index)? + "\n")?;
    }
    Ok(report)
}

/// 导入时的选项。
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// 库里的哪一格；不指定时按契约里参考软件的名字。
    pub shelf: Option<String>,
    /// 指定套用哪个本地探测；不指定时自动挑。
    pub like: Option<String>,
    /// 文件名对照：库里的名字 → 本项目里的名字。各次移植给同一种输入起的文件名可能不同。
    pub map: Vec<(String, String)>,
    /// 带变异的条目最多生成几份输入。
    pub max_count: usize,
}

impl Options {
    fn local_name(&self, name: &str) -> String {
        self.map.iter().find(|(from, _)| from == name).map_or(name, |(_, to)| to.as_str()).to_string()
    }
}

/// 一条可以导入的条目：套用哪个本地探测，从库里取哪些文件。
#[derive(Debug, Clone)]
pub struct Plan {
    pub entry: Entry,
    /// 模板：本项目里一个带变异、有参考命令的探测。运行方式和输入目录里的其余文件都照它的来。
    pub template: String,
    /// 从条目里取的文件（库里的名字，本项目里的名字）。模板输入目录里的同名文件被它们替换。
    pub take: Vec<(String, String)>,
}

/// 库里的条目相对这个项目的状态。
#[derive(Debug, Default)]
pub struct Status {
    pub reference: String,
    pub library: PathBuf,
    /// 库里这个参考软件名下的条目数。
    pub total: usize,
    /// 本项目自己导出的条目，不需要再导入。
    pub own: usize,
    pub imported: usize,
    /// 可以导入的条目。
    pub ready: Vec<Plan>,
    /// 找不到可套用的本地探测的条目。
    pub unmatched: Vec<Entry>,
    /// 本项目里还没有入库的条目数。
    pub unexported: usize,
    /// 库里别的格和各自的条目数：名字对不上时，同一个软件的输入可能在那里。
    pub other_shelves: Vec<(String, usize)>,
}

/// 给一条库里的输入找模板。各个项目的输入目录里除了数据文件，还有各自的辅助文件（说明、生成脚本、
/// 运行脚本要读的参数），所以不整目录照搬：只取条目里与模板输入目录同名的文件，其余沿用模板的。
/// 模板要变异的那个文件必须由条目提供，否则这份输入对它没有意义。
fn plan(entry: &Entry, templates: &[(&Probe, BTreeSet<String>)], options: &Options) -> Option<Plan> {
    let names: Vec<(String, String)> =
        entry.files.iter().map(|file| (file.clone(), options.local_name(file))).collect();
    templates
        .iter()
        .filter(|(probe, _)| options.like.as_deref().is_none_or(|id| probe.id == id))
        .filter_map(|(probe, files)| {
            let spec = probe.mutate.as_ref()?;
            let take: Vec<(String, String)> =
                names.iter().filter(|(_, local)| files.contains(local)).cloned().collect();
            let provides = |local: &str| take.iter().any(|(_, name)| name == local);
            if !provides(&spec.file) {
                return None;
            }
            // 条目自己要变异的文件也得在取用之列。
            if entry.mutate.as_ref().is_some_and(|own| !provides(&options.local_name(&own.file))) {
                return None;
            }
            Some((files.len() - take.len(), probe.id.clone(), take))
        })
        // 优先选条目能覆盖得最全的模板：模板自带、条目没有提供的文件越少越好。
        .min_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)))
        .map(|(_, template, take)| Plan { entry: entry.clone(), template, take })
}

pub fn status(project: &Project, library: &Path, options: &Options) -> Result<Status> {
    let (reference, _) = reference_of(project, options.shelf.as_deref())?;
    let index = read_index(&library.join(&reference))?;
    let probes = crosscheck::load(&project.root)?;
    if let Some(id) = &options.like {
        match probes.iter().find(|probe| &probe.id == id) {
            None => bail!("{}", tf!("No probe {id}", "没有探测 {id}")),
            Some(probe) if probe.reference.is_empty() || probe.mutate.is_none() => {
                bail!(
                    "{}",
                    tf!(
                        "Probe {id} cannot serve as a template: a template needs a reference command and mutate (that is how the data file is known)",
                        "探测 {id} 不能当模板：模板要有参考命令和 mutate（这样才知道哪个文件是数据）"
                    )
                )
            }
            Some(_) => {}
        }
    }
    let ids: BTreeSet<&str> = probes.iter().map(|probe| probe.id.as_str()).collect();
    let templates: Vec<(&Probe, BTreeSet<String>)> = probes
        .iter()
        .filter(|probe| !probe.reference.is_empty() && probe.mutate.is_some() && !probe.id.starts_with(PROBE_PREFIX))
        .map(|probe| (probe, files_of(&project.path(&probe.input)).unwrap_or_default().into_iter().collect()))
        .collect();
    let origin = project_name(project);
    let local: BTreeSet<String> = drafts(project)?.into_iter().map(|draft| draft.entry.key).collect();
    let known: BTreeSet<&str> = index.entries.iter().map(|entry| entry.key.as_str()).collect();

    let mut status = Status {
        library: library.to_path_buf(),
        total: index.entries.len(),
        unexported: local.iter().filter(|key| !known.contains(key.as_str())).count(),
        other_shelves: shelves(library).into_iter().filter(|(name, _)| name != &reference).collect(),
        reference,
        ..Default::default()
    };
    for entry in &index.entries {
        if entry.probe_ids().iter().any(|id| ids.contains(id.as_str())) {
            status.imported += 1;
        } else if entry.origin == origin || local.contains(&entry.key) {
            // 自己导出的，或者内容与自己已有的输入完全相同的，不用再导入。
            status.own += 1;
        } else {
            match plan(entry, &templates, options) {
                Some(plan) => status.ready.push(plan),
                None => status.unmatched.push(entry.clone()),
            }
        }
    }
    Ok(status)
}

#[derive(Serialize)]
struct OutputOut {
    path: String,
    compare: Compare,
    #[serde(skip_serializing_if = "is_zero")]
    tolerance: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    ignore_prefixes: Vec<String>,
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

#[derive(Serialize)]
struct ProbeOut {
    id: String,
    milestone: String,
    input: String,
    run: String,
    threads: u32,
    reference: String,
    adjudicate: Adjudicate,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    outputs: Vec<OutputOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mutate: Option<Mutate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<usize>,
    timeout: f64,
    reference_timeout: f64,
    minimize_runs: usize,
}

#[derive(Serialize)]
struct FileOut {
    probes: Vec<ProbeOut>,
}

#[derive(Debug, Default)]
pub struct Imported {
    /// 新写的探测文件，相对项目根目录。没有可导入的条目时为空。
    pub file: Option<String>,
    /// 这次生成的探测编号，与 `status.ready` 一一对应。
    pub probes: Vec<Vec<String>>,
    /// 导入之前的状态：`ready` 就是这次导入的条目。
    pub status: Status,
}

/// 把库里别的移植留下的输入导入本项目。每条输入在 `tests/fixtures/corpus/<指纹>/` 下得到一个目录：
/// 模板探测的输入目录的副本，其中同名的文件换成库里的。探测写进一个新的
/// `tests/acceptance/probes/corpus-*.yaml`，运行方式照抄模板，每份输入都由本项目的参考软件现场裁决。
/// 导入之后先试跑（`crosscheck --dry-run`）再封存。
pub fn import(project: &Project, library: &Path, options: &Options) -> Result<Imported> {
    let status = status(project, library, options)?;
    let mut report = Imported::default();
    if status.ready.is_empty() {
        report.status = status;
        return Ok(report);
    }
    let shelf = library.join(&status.reference);
    let templates: BTreeMap<String, Probe> =
        crosscheck::load(&project.root)?.into_iter().map(|probe| (probe.id.clone(), probe)).collect();

    let mut out = Vec::new();
    let mut staged = Vec::new();
    let mut notes = String::new();
    for Plan { entry, template: template_id, take } in &status.ready {
        let template = &templates[template_id];
        let input = format!("{FIXTURES_DIR}/{}", entry.key);
        let target = project.path(&input);
        if target.exists() {
            bail!(
                "{}",
                tf!(
                    "{input} already exists but the project has no matching probe: deal with this directory before importing",
                    "{input} 已经存在，但项目里没有对应的探测：先处理这个目录再导入"
                )
            );
        }
        let scene = project.path(&template.input);
        copy_tree(&scene, &target, &files_of(&scene)?)?;
        staged.push(target.clone());
        for (from, to) in take {
            fs::copy(shelf.join("entries").join(&entry.key).join("input").join(from), target.join(to))
                .with_context(|| tf!("Entry {} in the probe library is incomplete: {from} is missing", "探测库里的条目 {} 不完整：缺 {from}", entry.key))?;
        }
        let ids = entry.probe_ids();
        for id in &ids {
            let mutated = entry.mutate.is_some() && !id.ends_with("-base");
            let mutate = entry.mutate.clone().filter(|_| mutated).map(|mut spec| {
                spec.file = options.local_name(&spec.file);
                spec
            });
            out.push(ProbeOut {
                id: id.clone(),
                milestone: template.milestone.clone(),
                input: input.clone(),
                run: template.run.clone(),
                threads: template.threads,
                reference: template.reference.clone(),
                // 这些输入就是拿来问参考软件的，每一份都问。
                adjudicate: Adjudicate::Always,
                outputs: template
                    .outputs
                    .iter()
                    .map(|spec| OutputOut {
                        path: spec.path.clone(),
                        compare: spec.compare,
                        tolerance: spec.tolerance,
                        ignore_prefixes: spec.ignore_prefixes.clone(),
                    })
                    .collect(),
                mutate,
                count: mutated.then(|| entry.count.clamp(1, options.max_count.max(1))),
                timeout: template.timeout,
                reference_timeout: template.reference_timeout,
                minimize_runs: template.minimize_runs,
            });
        }
        let files: Vec<String> =
            take.iter().map(|(from, to)| if from == to { from.clone() } else { format!("{from} → {to}") }).collect();
        notes += &tf!(
            "# {} ← {}; template {template_id}; takes {}\n",
            "# {} ← {}；模板 {template_id}；取用 {}\n",
            ids.join(t!(", ", "、")),
            entry.describe().replace('\n', " "),
            files.join(t!(", ", "、"))
        );
        report.probes.push(ids);
    }

    let stamp = chrono::Local::now().format("%Y%m%d%H%M%S");
    let mut rel = format!("{PROBES_DIR}/{PROBE_PREFIX}{stamp}.yaml");
    let mut suffix = 1;
    while project.path(&rel).exists() {
        suffix += 1;
        rel = format!("{PROBES_DIR}/{PROBE_PREFIX}{stamp}-{suffix}.yaml");
    }
    let text = tf!(
        "# Generated by veriport corpus import: probe inputs that other ports accumulated on the same reference software.\n\
         # Each input is under tests/fixtures/corpus/: a copy of the template probe's input directory, with the files of the same name replaced by those from the probe library.\n\
         # They run exactly as the template does; every input is adjudicated on the spot by this project's reference software.\n{notes}{}",
        "# 由 veriport corpus import 生成：别的移植在同一个参考软件上积累的探测输入。\n\
         # 每条输入在 tests/fixtures/corpus/ 下：模板探测的输入目录的副本，其中同名的文件换成探测库里的。\n\
         # 运行方式照抄模板；每份输入都由本项目的参考软件现场裁决。\n{notes}{}",
        serde_yaml_ng::to_string(&FileOut { probes: out })?
    );
    let path = project.path(&rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, text)?;
    // 写出来的文件必须能被读回去；读不回去就撤掉，不留半截的验收证据。
    if let Err(error) = crosscheck::load(&project.root) {
        let _ = fs::remove_file(&path);
        for dir in staged {
            let _ = fs::remove_dir_all(dir);
        }
        return Err(error.context(t!("The probes generated by the import cannot be read back; the import was undone", "导入生成的探测无法读回，已撤销")));
    }
    report.file = Some(rel);
    report.status = status;
    Ok(report)
}
