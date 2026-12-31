//! 验证清单：验证 Agent 用声明的方式写下“怎么运行、比什么、应当满足什么关系”，
//! 由评估器执行。清单本身是验收证据，封存后只增不改，所以按文件拆分：
//!
//! - `tests/acceptance/candidate.yaml`：怎么构建和运行 Rust 实现，写一次。
//! - `tests/acceptance/cases/*.yaml`：验证用例，每个里程碑新增文件。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

pub const CANDIDATE_FILE: &str = "tests/acceptance/candidate.yaml";
pub const CASES_DIR: &str = "tests/acceptance/cases";

pub const PROPERTIES: [&str; 3] = ["deterministic", "thread-invariant", "conserved"];
pub const TRANSFORMS: [&str; 4] = ["shuffle-fastq", "shuffle-lines", "gzip-multimember", "duplicate"];
pub const EXPECTATIONS: [&str; 2] = ["same", "scaled"];

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Candidate {
    /// 属于 Rust 实现的文件。提交给独立评估环境的只有这些文件，代码指纹也只算它们。
    pub sources: Vec<String>,
    /// Extra build files, hashed and transferred with sources.
    pub build_inputs: Vec<String>,
    /// Public development fixtures mounted read-only for unit tests.
    pub unit_fixtures: Vec<String>,
    /// Restore execution bits when preparing archives on Windows.
    pub executable: Vec<String>,
    /// 构建命令，在实现的根目录执行。留空表示不需要构建。
    pub build: String,
    /// 单元测试命令。留空表示跳过单元层。
    pub unit: String,
    /// 构建产物相对实现根目录的路径。
    pub bin: String,
}

impl Default for Candidate {
    fn default() -> Self {
        Self {
            sources: ["src/**", "Cargo.toml", "Cargo.lock", "build.rs", "vendor/**", "tests/unit/**"]
                .map(String::from)
                .to_vec(),
            build_inputs: Vec::new(),
            unit_fixtures: Vec::new(),
            executable: Vec::new(),
            build: "cargo build --release".to_string(),
            unit: "cargo test --release".to_string(),
            bin: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Compare {
    /// 逐行完全一致。
    #[default]
    Exact,
    /// 行的集合一致，顺序不限。用于输出顺序本身不确定的文件。
    Sorted,
    /// 逐行逐列比较，数值列允许 `tolerance` 以内的相对误差。
    Numeric,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OutputSpec {
    /// 输出文件相对 `{out}` 的路径。
    pub path: String,
    /// 参考软件的输出，相对项目根目录。
    pub oracle: String,
    pub compare: Compare,
    pub tolerance: f64,
    /// 以这些前缀开头的行不参与比较，例如 SAM 的 `@PG`。
    pub ignore_prefixes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default,deny_unknown_fields)]
pub struct Metamorphic {
    /// Optional explicit partition. Omitted lists retain the old all-output relation.
    pub outputs: Option<Vec<String>>,
    /// Compare these outputs to an actual run of the reference on transformed input.
    pub reference_outputs: Vec<String>,
    /// 对输入做的变换，见 [`TRANSFORMS`]。
    pub transform: String,
    /// 被变换的输入文件，相对用例的输入目录。
    pub file: String,
    /// 变换后的输出与原输出应满足的关系：`same`（按各输出的比较方式一致）或 `scaled`。
    pub expect: String,
    /// `scaled` 的倍数。
    pub factor: f64,
    /// `scaled` 只作用于第一列是这些键的行，其余行必须不变。留空表示所有数值列都按倍数变化。
    pub keys: Vec<String>,
    /// `gzip-multimember` 拆成几个压缩块。
    pub parts: usize,
    pub seed: u64,
}

impl Default for Metamorphic {
    fn default() -> Self {
        Self {
            outputs:None,
            reference_outputs:Vec::new(),
            transform: String::new(),
            file: String::new(),
            expect: "same".to_string(),
            factor: 2.0,
            keys: Vec::new(),
            parts: 3,
            seed: 20261223,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Case {
    pub id: String,
    pub milestone: String,
    /// 输入数据目录，相对项目根目录。位于 `holdout/` 下的用例属于留出层。
    pub input: String,
    /// 运行命令模板。可用占位符：`{bin}` `{input}` `{out}` `{threads}`。
    pub run: String,
    pub threads: u32,
    /// 期望的退出码，默认 0。参考软件在这份输入上以非零退出时，实现也应当如此。
    pub exit_code: i32,
    pub outputs: Vec<OutputSpec>,
    /// 参考软件的阶段计数文件。填写后，评估器会逐阶段核对并报告第一个出现分歧的阶段。
    pub stages: String,
    /// 采集参考结果时记录的 `RUN.json`，用来计算用时和内存的相对倍数。
    pub reference_run: String,
    /// 见 [`PROPERTIES`]。
    pub properties: Vec<String>,
    pub metamorphic: Vec<Metamorphic>,
    pub science: Vec<crate::science::Rule>,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            id: String::new(),
            milestone: String::new(),
            input: String::new(),
            run: String::new(),
            threads: 1,
            exit_code: 0,
            outputs: Vec::new(),
            stages: String::new(),
            reference_run: String::new(),
            properties: Vec::new(),
            metamorphic: Vec::new(),
            science: Vec::new(),
        }
    }
}

impl Case {
    pub(crate) fn relation_name(&self,spec:&Metamorphic)->String {
        let transform=if spec.outputs.is_some(){
            let rules:Vec<_>=self.outputs.iter().map(|s| (&s.path,&s.oracle,s.compare,s.tolerance,&s.ignore_prefixes)).collect();
            let hash=crate::lock::hash_bytes(&serde_json::to_vec(&(spec,rules,&self.run,self.exit_code,&self.reference_run)).expect("serializable rules"));
            format!("{}@v2-{}",spec.transform,&hash[..16])
        }else{spec.transform.clone()};
        crate::eval::names::metamorphic(&transform,&spec.file)
    }

    pub fn is_holdout(&self) -> bool {
        self.input == "holdout" || self.input.starts_with("holdout/")
    }

    /// Literal sibling scripts and project-relative Rust drivers can be
    /// shared by several cases. Never expose the rest of their directory.
    pub(crate) fn shared_helpers(&self) -> Result<BTreeSet<String>> {
        let mut paths = BTreeSet::new();
        for word in self.run.split_ascii_whitespace() {
            let word = helper_argument(word);
            let safe = |name: &str| {
                !name.is_empty()
                    && !name.starts_with('.')
                    && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            };
            let rel = if word.starts_with("tests/fixtures/") && word.ends_with(".rs") {
                anyhow::ensure!(
                    word.split('/').all(safe),
                    "invalid public Rust driver in case {}: {word}", self.id
                );
                crate::storage::relative(word)?
            } else if word.starts_with("{input}/../") && word.ends_with(".sh") {
                let name = &word["{input}/../".len()..];
                anyhow::ensure!(
                    self.input.starts_with("tests/fixtures/") && safe(name),
                    "invalid shared fixture script in case {}: {word}", self.id
                );
                let input = crate::storage::relative(&self.input)?;
                let (parent, _) = input.rsplit_once('/').context("invalid fixture path")?;
                format!("{parent}/{name}")
            } else {
                continue;
            };
            crate::inputs::public(&rel)?;
            paths.insert(rel);
        }
        Ok(paths)
    }

    /// 清单里写到的参考结果文件：输出、阶段计数和采集记录。
    pub(crate) fn references(&self) -> impl Iterator<Item = &str> {
        self.outputs.iter().map(|spec| spec.oracle.as_str()).chain([self.stages.as_str(), self.reference_run.as_str()]).filter(|rel| !rel.is_empty())
    }

    /// 放在输入目录里面的参考结果，相对输入目录。
    fn answers_inside(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let input = plain(&self.input);
        self.references().filter_map(move |rel| plain(rel).strip_prefix(&input).ok().map(Path::to_path_buf))
    }

    /// 这个用例把参考结果放进了输入目录里：输入目录会整个交给被测程序。
    pub fn exposes_answers(&self) -> bool {
        self.answers_inside().next().is_some()
    }
}

pub(crate) fn helper_argument(word: &str) -> &str {
    word.trim_end_matches([';', '|', '&']).trim_matches(['\'', '"'])
}

/// In a double-quoted YAML scalar, a single backslash before a space is
/// consumed by YAML. Preserve the explicit shell escape in placeholder paths
/// so that an argument such as {input}/two\ words stays one argument. Never
/// guess from bare spaces, touch a block scalar or change reference commands.
pub(crate) fn preserve_path_escapes<'a>(
    text: &str,
    commands: impl ExactSizeIterator<Item = &'a mut String>,
) {
    if !text.contains("\\ ") {
        return;
    }
    let fields = text.lines().filter_map(|line| line.trim().strip_prefix("run:"));
    // Do not infer a source position for inlined YAML or ambiguous layouts.
    if fields.clone().count() != commands.len() {
        return;
    }
    for (value, command) in fields.zip(commands) {
        let value = value.trim();
        if !value.starts_with('"') || !value.ends_with('"') || !value.contains("\\ ") {
            continue;
        }
        // Match the whole decoded scalar, not a substring of another command.
        if serde_yaml_ng::from_str::<String>(value).as_ref().ok() != Some(command) {
            continue;
        }
        let mut chars = value.char_indices();
        let mut escaped = String::with_capacity(value.len());
        let mut path = false;
        while let Some((offset, c)) = chars.next() {
            if c == '{' && (offset == 1 || value.as_bytes()[offset - 1].is_ascii_whitespace()) {
                let rest = &value[offset..];
                path = rest.starts_with("{input}/") || rest.starts_with("{out}/");
            }
            escaped.push(c);
            if c == '\\' {
                if let Some((_, next)) = chars.next() {
                    if path && next == ' ' {
                        escaped.push('\\');
                    }
                    escaped.push(next);
                }
            } else if c.is_ascii_whitespace() || ";&|<>".contains(c) {
                path = false;
            }
        }
        if let Ok(fixed) = serde_yaml_ng::from_str::<String>(&escaped) {
            *command = fixed;
        }
    }
}

/// 去掉路径里的 `.` 和 `..`，不看磁盘。
fn plain(rel: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for part in Path::new(rel).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            part => path.push(part),
        }
    }
    path
}

/// 输入目录里不能交给被测程序的部分，相对输入目录：参考结果，连同它所在的那次采集的整个目录。
/// 几个用例共用一份输入时，其中任何一个的参考结果都不给。
pub fn withheld(root: &Path, cases: &[Case], case: &Case) -> Vec<PathBuf> {
    let input = plain(&case.input);
    let mut parts: Vec<PathBuf> = Vec::new();
    for file in cases.iter().filter(|other| plain(&other.input) == input).flat_map(Case::answers_inside) {
        let captured = file
            .ancestors()
            .skip(1)
            .filter(|dir| !dir.as_os_str().is_empty())
            .find(|dir| root.join(&input).join(dir).join(crate::steady::RUN_FILE).is_file())
            .map(Path::to_path_buf);
        parts.push(captured.unwrap_or(file));
    }
    parts.sort();
    parts.dedup();
    parts
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct CaseFile {
    pub cases: Vec<Case>,
}

#[derive(Debug, Clone, Default)]
pub struct Checks {
    pub candidate: Candidate,
    pub cases: Vec<Case>,
}

/// 读取项目中的全部验证清单。还没有清单时返回空清单。
pub fn load(root: &Path) -> Result<Checks> {
    let (candidate, files) = read(root, |_| true)?;
    let checks = Checks { candidate, cases: files.into_iter().flat_map(|(_, cases)| cases).collect() };
    validate(&checks)?;
    Ok(checks)
}

/// 只要某些清单文件里的用例，按文件的相对路径挑。
pub fn load_where(root: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<Case>> {
    Ok(read(root, keep)?.1.into_iter().flat_map(|(_, cases)| cases).collect())
}

pub fn candidate(root: &Path) -> Result<Candidate> {
    let mut spec: Candidate = match fs::read_to_string(root.join(CANDIDATE_FILE)) {
        Ok(text) => serde_yaml_ng::from_str(&text).with_context(|| tf!("{CANDIDATE_FILE} is malformed", "{CANDIDATE_FILE} 格式错误"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Candidate::default(),
        Err(e) => return Err(e.into()),
    };
    spec.sources.extend(spec.build_inputs.iter().cloned());
    Ok(spec)
}

fn read(root: &Path, keep: impl Fn(&str) -> bool) -> Result<(Candidate, Vec<(String, Vec<Case>)>)> {
    let candidate = candidate(root)?;
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(root.join(CASES_DIR)) {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_yaml = matches!(path.extension().and_then(|e| e.to_str()), Some("yaml" | "yml"));
            if path.is_file() && is_yaml {
                files.push(path);
            }
        }
    }
    files.sort();

    let mut listed = Vec::new();
    for path in files {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !keep(&format!("{CASES_DIR}/{name}")) { continue; }
        let text = fs::read_to_string(&path).with_context(|| tf!("Cannot read {CASES_DIR}/{name}", "无法读取 {CASES_DIR}/{name}"))?;
        let mut file: CaseFile =
            serde_yaml_ng::from_str(&text).with_context(|| tf!("{CASES_DIR}/{name} is malformed", "{CASES_DIR}/{name} 格式错误"))?;
        preserve_path_escapes(&text, file.cases.iter_mut().map(|case| &mut case.run));
        listed.push((format!("{CASES_DIR}/{name}"), file.cases));
    }
    Ok((candidate, listed))
}

pub(crate) fn validate(checks: &Checks) -> Result<()> {
    let mut seen = BTreeSet::new();
    for case in &checks.cases {
        let id = &case.id;
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!(
                "{}",
                tf!(
                    "Invalid case id \"{id}\": only letters, digits, hyphens and underscores are allowed",
                    "用例编号“{id}”无效：只能包含字母、数字、连字符和下划线"
                )
            );
        }
        if !seen.insert(id.clone()) {
            bail!("{}", tf!("Duplicate case id {id}", "用例编号 {id} 重复"));
        }
        if case.input.is_empty() || case.run.is_empty() {
            bail!("{}", tf!("Case {id} is missing input or run", "用例 {id} 缺少 input 或 run"));
        }
        if case.outputs.is_empty() {
            bail!("{}", tf!("Case {id} declares no output to compare", "用例 {id} 没有声明任何要比对的输出"));
        }
        let mut paths=BTreeSet::new();
        for output in &case.outputs {
            if output.path.is_empty() || output.oracle.is_empty() {
                bail!("{}", tf!("An output of case {id} is missing path or oracle", "用例 {id} 的输出缺少 path 或 oracle"));
            }
            anyhow::ensure!(paths.insert(&output.path),"duplicate output {} in {id}",output.path);
            anyhow::ensure!(output.tolerance.is_finite()&&output.tolerance>=0.0,"invalid tolerance in {id}");
        }
        if let Some(unknown) = case.properties.iter().find(|p| !PROPERTIES.contains(&p.as_str())) {
            bail!("{}", tf!("Case {id}: unknown property {unknown}, available: {}", "用例 {id}：未知性质 {unknown}，可选：{}", PROPERTIES.join(t!(", ", "、"))));
        }
        crate::science::validate(case)?;
        let mut rules=BTreeSet::new();
        for m in &case.metamorphic {
            if !TRANSFORMS.contains(&m.transform.as_str()) {
                bail!("{}", tf!("Case {id}: unknown transform {}, available: {}", "用例 {id}：未知变换 {}，可选：{}", m.transform, TRANSFORMS.join(t!(", ", "、"))));
            }
            if !EXPECTATIONS.contains(&m.expect.as_str()) {
                bail!("{}", tf!("Case {id}: unknown relation {}, available: {}", "用例 {id}：未知关系 {}，可选：{}", m.expect, EXPECTATIONS.join(t!(", ", "、"))));
            }
            if m.file.is_empty() {
                bail!("{}", tf!("Case {id}: transform {} names no file", "用例 {id}：变换 {} 没有指定 file", m.transform));
            }
            crate::storage::relative(&m.file)?;
            anyhow::ensure!(m.factor.is_finite(),"invalid factor in {id}");
            anyhow::ensure!(rules.insert(case.relation_name(m)),"duplicate metamorphic check in {id}");
            if let Some(selected)=&m.outputs{
                anyhow::ensure!(!selected.is_empty(),"{id}: empty outputs");
                let partition:BTreeSet<_>=selected.iter().chain(&m.reference_outputs).collect();
                anyhow::ensure!(partition==paths && partition.len()==selected.len()+m.reference_outputs.len(),
                    "{id}: list every output exactly once in outputs or reference_outputs");
                anyhow::ensure!(m.reference_outputs.is_empty() || !case.reference_run.is_empty(),
                    "{id}: reference_outputs requires a replayable reference_run");
            }else{
                anyhow::ensure!(m.reference_outputs.is_empty(),"{id}: reference_outputs requires explicit outputs");
            }
        }
    }
    Ok(())
}
