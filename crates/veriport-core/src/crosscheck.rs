//! 交叉检验：在验收清单之外的输入上，让实现与一份独立写成的对照实现互相比，
//! 不一致时由参考软件裁决。
//!
//! 五层验证只能看见清单写到的行为。交叉检验的“探测”不需要事先采集参考结果，
//! 所以验证 Agent 可以便宜地列出很多情形（变异后的输入、奇怪的参数、文件权限），
//! 只有出现分歧的那几份输入才需要运行参考软件。没有对照实现时，直接与参考软件比。
//!
//! - `tests/acceptance/probes/*.yaml`：探测，验证 Agent 编写，是验收证据，封存后只增不改。
//! - `validation/crosscheck/*.json`：每次运行的记录，绑定代码指纹，只由本模块写入。
//! - `tests/regression/xc-*`：出现分歧的输入，缩减到尽量小之后保存在这里。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::attest;
use crate::checks::{self, OutputSpec};
use crate::compare;
use crate::eval::{self, EXIT_CODE_FILE, STDERR_FILE, STDOUT_FILE};
use crate::findings::{self, Class, Status};
use crate::project::Project;
use crate::sandbox::{self, Policy, Sandbox};
use crate::transform::{self, Rng};

pub const PROBES_DIR: &str = "tests/acceptance/probes";
pub const RESULTS_DIR: &str = "validation/crosscheck";
pub const REPRO_DIR: &str = "tests/regression";

/// 内置的变异。都按行处理，不理解具体格式；`record_lines` 大于 1 时，增删和打乱以整条记录为单位。
pub const MUTATIONS: [&str; 11] = [
    "drop-lines",
    "dup-lines",
    "shuffle-lines",
    "truncate",
    "no-final-newline",
    "blank-lines",
    "crlf",
    "flip-case",
    "perturb-numbers",
    "swap-fields",
    "drop-fields",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Mutate {
    /// 被变异的输入文件，相对探测的输入目录。gzip 文件解压后变异，再压回去。
    pub file: String,
    /// 可用的变异，见 [`MUTATIONS`]。每份输入随机叠加其中的 1 到 `rounds` 种。
    pub ops: Vec<String>,
    /// 几行算一条记录，FASTQ 是 4。
    pub record_lines: usize,
    /// 先随机抽取至多这么多条记录再变异，0 表示不抽。输入小，参考软件裁决才快。
    pub max_records: usize,
    pub rounds: usize,
}

impl Default for Mutate {
    fn default() -> Self {
        Self { file: String::new(), ops: Vec::new(), record_lines: 1, max_records: 0, rounds: 3 }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Adjudicate {
    /// 两份实现不一致时才运行参考软件。没有对照实现时等同于 `always`。
    #[default]
    Disagreement,
    /// 每份输入都运行参考软件：两份实现犯同样的错也能发现，代价是参考软件的运行时间。
    Always,
    /// 不运行参考软件，分歧一律记为“未裁决”。
    Never,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Probe {
    pub id: String,
    pub milestone: String,
    /// 输入数据目录，相对项目根目录。不能用留出数据。
    pub input: String,
    /// 运行实现的命令模板，占位符与验证用例相同：`{bin}` `{input}` `{out}` `{threads}`。
    pub run: String,
    pub threads: u32,
    /// 运行参考软件的命令模板，在项目根目录执行，占位符 `{input}` `{out}`。留空表示无法裁决。
    pub reference: String,
    pub adjudicate: Adjudicate,
    /// 比对哪些输出。只用 `path`、`compare`、`tolerance`、`ignore_prefixes`；
    /// 留空时比对标准输出和退出码。双方都没有生成的文件视为一致。
    pub outputs: Vec<OutputSpec>,
    pub mutate: Option<Mutate>,
    /// 生成几份输入。没有 `mutate` 的探测只运行一次。
    pub count: usize,
    /// 实现的超时，秒。超时本身算一种结果：一方超时、另一方没有，就是分歧。
    pub timeout: f64,
    /// 参考软件的超时，秒。超时视为没有裁决。
    pub reference_timeout: f64,
    /// 缩减一份分歧输入时最多试几次。
    pub minimize_runs: usize,
    /// 一次运行里单个输出文件的大小上限，MB。超过时进程被系统终止，和超时一样算一种结果。
    /// 0 表示不限。
    pub max_output_mb: u64,
}

impl Default for Probe {
    fn default() -> Self {
        Self {
            id: String::new(),
            milestone: String::new(),
            input: String::new(),
            run: String::new(),
            threads: 1,
            reference: String::new(),
            adjudicate: Adjudicate::default(),
            outputs: Vec::new(),
            mutate: None,
            count: 0,
            timeout: 60.0,
            reference_timeout: 30.0,
            minimize_runs: 60,
            max_output_mb: 256,
        }
    }
}

impl Probe {
    fn output_limit(&self) -> Option<u64> {
        (self.max_output_mb > 0).then(|| self.max_output_mb * 1024 * 1024)
    }

    pub fn inputs(&self) -> usize {
        match (&self.mutate, self.count) {
            (None, _) => 1,
            (Some(_), 0) => 50,
            (Some(_), count) => count,
        }
    }

    fn output_specs(&self) -> Vec<OutputSpec> {
        if !self.outputs.is_empty() {
            return self.outputs.clone();
        }
        [STDOUT_FILE, EXIT_CODE_FILE]
            .map(|path| OutputSpec { path: path.to_string(), ..Default::default() })
            .to_vec()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ProbeFile {
    pub probes: Vec<Probe>,
}

/// 读取项目中的全部探测。还没有探测时返回空表。
pub fn load(root: &Path) -> Result<Vec<Probe>> {
    load_where(root, |_| true)
}

pub(crate) fn load_where(root: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<Probe>> {
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(root.join(PROBES_DIR)) {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_yaml = matches!(path.extension().and_then(|e| e.to_str()), Some("yaml" | "yml"));
            if path.is_file() && is_yaml {
                files.push(path);
            }
        }
    }
    files.sort();

    let mut probes = Vec::new();
    for path in files {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !keep(&format!("{PROBES_DIR}/{name}")) { continue; }
        let text = fs::read_to_string(&path).with_context(|| tf!("Cannot read {PROBES_DIR}/{name}", "无法读取 {PROBES_DIR}/{name}"))?;
        let mut file: ProbeFile =
            serde_yaml_ng::from_str(&text).with_context(|| tf!("{PROBES_DIR}/{name} is malformed", "{PROBES_DIR}/{name} 格式错误"))?;
        checks::preserve_path_escapes(&text, file.probes.iter_mut().map(|probe| &mut probe.run));
        probes.extend(file.probes);
    }

    validate(&probes)?;
    Ok(probes)
}

pub(crate) fn validate(probes: &[Probe]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for probe in probes {
        let id = &probe.id;
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!(
                "{}",
                tf!(
                    "Invalid probe id \"{id}\": only letters, digits, hyphens and underscores are allowed",
                    "探测编号“{id}”无效：只能包含字母、数字、连字符和下划线"
                )
            );
        }
        if !seen.insert(id.clone()) {
            bail!("{}", tf!("Duplicate probe id {id}", "探测编号 {id} 重复"));
        }
        if probe.input.is_empty() || probe.run.is_empty() {
            bail!("{}", tf!("Probe {id} is missing input or run", "探测 {id} 缺少 input 或 run"));
        }
        if probe.input == "holdout" || probe.input.starts_with("holdout/") {
            bail!(
                "{}",
                tf!(
                    "Probe {id} may not use holdout data: the cross-check runs locally and diverging inputs are saved",
                    "探测 {id} 不能使用留出数据：交叉检验在本地运行，分歧的输入会保存下来"
                )
            );
        }
        if probe.outputs.iter().any(|output| output.path.is_empty()) {
            bail!("{}", tf!("An output of probe {id} is missing path", "探测 {id} 的输出缺少 path"));
        }
        match &probe.mutate {
            Some(mutate) => {
                if mutate.file.is_empty() || mutate.ops.is_empty() {
                    bail!("{}", tf!("The mutate of probe {id} is missing file or ops", "探测 {id} 的 mutate 缺少 file 或 ops"));
                }
                if let Some(unknown) = mutate.ops.iter().find(|op| !MUTATIONS.contains(&op.as_str())) {
                    bail!(
                        "{}",
                        tf!(
                            "Probe {id}: unknown mutation {unknown}, available: {}",
                            "探测 {id}：未知变异 {unknown}，可选：{}",
                            MUTATIONS.join(t!(", ", "、"))
                        )
                    );
                }
            }
            None if probe.count > 1 => {
                bail!(
                    "{}",
                    tf!(
                        "Probe {id} has no mutate, so every run gets the same input; count cannot be greater than 1",
                        "探测 {id} 没有 mutate，每次运行的输入都一样，count 不能大于 1"
                    )
                )
            }
            None => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- 变异

fn split_lines(bytes: &[u8]) -> Vec<Vec<u8>> {
    bytes.split_inclusive(|byte| *byte == b'\n').map(<[u8]>::to_vec).collect()
}

fn records(bytes: &[u8], record_lines: usize) -> Vec<Vec<u8>> {
    split_lines(bytes).chunks(record_lines.max(1)).map(|chunk| chunk.concat()).collect()
}

/// 把一行拆成“正文”和“行尾”。
fn body_and_ending(line: &[u8]) -> (&[u8], &[u8]) {
    let end = line.iter().rposition(|byte| *byte != b'\n' && *byte != b'\r').map_or(0, |at| at + 1);
    line.split_at(end)
}

fn delimiter(body: &[u8]) -> u8 {
    if body.contains(&b'\t') {
        b'\t'
    } else {
        b' '
    }
}

/// 随机选一些行：有时只选一行，有时选一小部分，有时选三成。
fn pick(rng: &mut Rng, count: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let percent = [0, 5, 30][rng.below(3)];
    let mut picked: Vec<usize> = (0..count).filter(|_| rng.below(100) < percent).collect();
    if picked.is_empty() {
        picked.push(rng.below(count));
    }
    picked
}

fn edit_fields(line: &[u8], edit: impl FnOnce(&mut Vec<Vec<u8>>)) -> Vec<u8> {
    let (body, ending) = body_and_ending(line);
    let delimiter = delimiter(body);
    let mut fields: Vec<Vec<u8>> = body.split(|byte| *byte == delimiter).map(<[u8]>::to_vec).collect();
    edit(&mut fields);
    let mut out = fields.join(&delimiter);
    out.extend_from_slice(ending);
    out
}

const NUMBER_SWAPS: [&str; 16] =
    ["0", "-1", "1", "", "abc", "1e3", "0x10", "inf", "nan", "-0", "+7", "007", ".5", "5.", "99999999999999999999", "1e-320"];

fn mutate_once(rng: &mut Rng, op: &str, bytes: Vec<u8>, record_lines: usize) -> Vec<u8> {
    match op {
        "drop-lines" => {
            let percent = [10, 30, 60, 95][rng.below(4)];
            records(&bytes, record_lines).into_iter().filter(|_| rng.below(100) >= percent).collect::<Vec<_>>().concat()
        }
        "dup-lines" => {
            let mut items = records(&bytes, record_lines);
            if items.is_empty() {
                return bytes;
            }
            for _ in 0..1 + rng.below(items.len().div_ceil(10).min(20)) {
                let from = rng.below(items.len());
                let to = if rng.below(2) == 0 { from + 1 } else { rng.below(items.len() + 1) };
                let copy = items[from].clone();
                items.insert(to, copy);
            }
            items.concat()
        }
        "shuffle-lines" => {
            let mut items = records(&bytes, record_lines);
            // 最后一行没有换行符时先补上，否则打乱后会和下一行粘在一起。
            if let Some(last) = items.last_mut().filter(|last| !last.ends_with(b"\n")) {
                last.push(b'\n');
            }
            rng.shuffle(&mut items);
            items.concat()
        }
        "truncate" => {
            let keep = rng.below(bytes.len() + 1);
            bytes[..keep].to_vec()
        }
        "no-final-newline" => {
            let (body, _) = body_and_ending(&bytes);
            body.to_vec()
        }
        "blank-lines" => {
            let mut lines = split_lines(&bytes);
            for _ in 0..1 + rng.below(5) {
                let blank: &[u8] = [b"\n".as_slice(), b"  \n", b"\t\n"][rng.below(3)];
                lines.insert(rng.below(lines.len() + 1), blank.to_vec());
            }
            lines.concat()
        }
        "crlf" => {
            let mut lines = split_lines(&bytes);
            let all = rng.below(2) == 0;
            let chosen: BTreeSet<usize> = if all { (0..lines.len()).collect() } else { pick(rng, lines.len()).into_iter().collect() };
            for index in chosen {
                let line = &mut lines[index];
                if line.ends_with(b"\n") && !line.ends_with(b"\r\n") {
                    line.insert(line.len() - 1, b'\r');
                }
            }
            lines.concat()
        }
        "flip-case" => {
            let mut lines = split_lines(&bytes);
            for index in pick(rng, lines.len()) {
                for byte in lines[index].iter_mut() {
                    if byte.is_ascii_lowercase() {
                        byte.make_ascii_uppercase();
                    } else if byte.is_ascii_uppercase() {
                        byte.make_ascii_lowercase();
                    }
                }
            }
            lines.concat()
        }
        "perturb-numbers" => {
            let mut lines = split_lines(&bytes);
            for index in pick(rng, lines.len()) {
                lines[index] = edit_fields(&lines[index], |fields| {
                    let numeric: Vec<usize> = fields
                        .iter()
                        .enumerate()
                        .filter(|(_, field)| std::str::from_utf8(field).is_ok_and(|text| text.parse::<f64>().is_ok()))
                        .map(|(at, _)| at)
                        .collect();
                    if numeric.is_empty() {
                        return;
                    }
                    let at = numeric[rng.below(numeric.len())];
                    let old: f64 = std::str::from_utf8(&fields[at]).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0);
                    let choice = rng.below(NUMBER_SWAPS.len() + 2);
                    fields[at] = match choice {
                        0 => format!("{}", old + 1.0),
                        1 => format!("{}", old - 1.0),
                        other => NUMBER_SWAPS[other - 2].to_string(),
                    }
                    .into_bytes();
                });
            }
            lines.concat()
        }
        "swap-fields" => {
            let mut lines = split_lines(&bytes);
            for index in pick(rng, lines.len()) {
                lines[index] = edit_fields(&lines[index], |fields| {
                    if fields.len() >= 2 {
                        let (a, b) = (rng.below(fields.len()), rng.below(fields.len()));
                        fields.swap(a, b);
                    }
                });
            }
            lines.concat()
        }
        "drop-fields" => {
            let mut lines = split_lines(&bytes);
            for index in pick(rng, lines.len()) {
                lines[index] = edit_fields(&lines[index], |fields| {
                    if fields.len() >= 2 {
                        fields.truncate(1 + rng.below(fields.len() - 1));
                    }
                });
            }
            lines.concat()
        }
        _ => bytes,
    }
}

/// 生成一份变异后的内容，返回内容和实际用到的变异。同一个种子在任何机器上结果相同。
pub fn mutate(spec: &Mutate, seed: u64, bytes: &[u8]) -> (Vec<u8>, Vec<String>) {
    let mut rng = Rng::new(seed);
    let mut content = bytes.to_vec();
    if spec.max_records > 0 {
        let items = records(&content, spec.record_lines);
        if items.len() > spec.max_records {
            let mut order: Vec<usize> = (0..items.len()).collect();
            rng.shuffle(&mut order);
            let mut keep = order[..spec.max_records].to_vec();
            keep.sort_unstable();
            content = keep.into_iter().map(|index| items[index].as_slice()).collect::<Vec<_>>().concat();
        }
    }
    let mut applied = Vec::new();
    for _ in 0..1 + rng.below(spec.rounds.max(1)) {
        let op = &spec.ops[rng.below(spec.ops.len())];
        content = mutate_once(&mut rng, op, content, spec.record_lines);
        applied.push(op.clone());
    }
    (content, applied)
}

fn mix(seed: u64, id: &str, index: usize) -> u64 {
    let mut hash = seed ^ 0xcbf2_9ce4_8422_2325;
    for byte in id.bytes().chain((index as u64).to_le_bytes()) {
        hash = (hash ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 缩减：反复去掉一段记录，只要 `still_fails` 仍然成立就保留缩减后的结果。最多试 `budget` 次。
fn shrink(
    mut items: Vec<Vec<u8>>,
    mut budget: usize,
    still_fails: &mut dyn FnMut(&[Vec<u8>]) -> Result<bool>,
) -> Result<Vec<Vec<u8>>> {
    let mut parts = 2;
    while items.len() >= 2 && budget > 0 {
        let chunk = items.len().div_ceil(parts);
        let mut reduced = false;
        let mut start = 0;
        while start < items.len() && budget > 0 {
            let end = (start + chunk).min(items.len());
            let candidate: Vec<Vec<u8>> = items[..start].iter().chain(&items[end..]).cloned().collect();
            budget -= 1;
            if still_fails(&candidate)? {
                items = candidate;
                parts = parts.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
            start = end;
        }
        if !reduced {
            if parts >= items.len() {
                break;
            }
            parts = (parts * 2).min(items.len());
        }
    }
    Ok(items)
}

// ---------------------------------------------------------------- 运行

/// 参加比对的一方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Side {
    Candidate,
    Peer,
    Reference,
}

impl Side {
    fn dir(self) -> &'static str {
        match self {
            Side::Candidate => "candidate",
            Side::Peer => "peer",
            Side::Reference => "reference",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Side::Candidate => t!("implementation", "实现"),
            Side::Peer => t!("shadow implementation", "对照实现"),
            Side::Reference => t!("reference software", "参考软件"),
        }
    }
}

struct Ran {
    out: PathBuf,
    timed_out: bool,
}

struct Exec {
    code: Option<i32>,
    timed_out: bool,
}

/// `max_file_bytes`：子进程写出的单个文件的大小上限。探测的输入是随机变异出来的，
/// 参考软件或实现在个别输入上会不停地写（例如坐标被换成极大的数），没有上限会把磁盘写满。
fn run_command(
    mut command: Command,
    stdout: &Path,
    stderr: &Path,
    timeout: f64,
    max_file_bytes: Option<u64>,
) -> Result<Exec> {
    #[cfg(not(unix))]
    let _ = max_file_bytes;
    command.stdin(Stdio::null()).stdout(File::create(stdout)?).stderr(File::create(stderr)?);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 独立的进程组：超时后连同它启动的子进程一起结束。
        command.process_group(0);
        if let Some(limit) = max_file_bytes {
            // SAFETY: 在 fork 之后、exec 之前只调用 setrlimit，它是异步信号安全的。
            unsafe {
                command.pre_exec(move || {
                    let limit = libc::rlimit { rlim_cur: limit as libc::rlim_t, rlim_max: limit as libc::rlim_t };
                    if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
    }
    let mut child = command.spawn().context(t!("Cannot start the child process", "无法启动子进程"))?;
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.1));
    let mut nap = Duration::from_millis(2);
    loop {
        if let Some(status) = child.try_wait()? {
            // STATUS_DLL_INIT_FAILED means even the shell could not start.
            // Two such failures must never count as matching program results.
            #[cfg(windows)]
            if status.code() == Some(0xc0000142u32 as i32) {
                bail!("{}", t!(
                    "Windows could not initialize the child process (0xc0000142). Check the shell environment and retry the probe.",
                    "Windows 无法初始化子进程（0xc0000142），请检查 shell 环境并重新运行探测。"
                ));
            }
            return Ok(Exec { code: status.code(), timed_out: false });
        }
        if Instant::now() >= deadline {
            #[cfg(unix)]
            // SAFETY: 只向刚才创建的进程组发信号。
            unsafe {
                libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Exec { code: None, timed_out: true });
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(40));
    }
}

struct Runner<'a> {
    evidence: PathBuf,
    candidate: PathBuf,
    peer: Option<PathBuf>,
    bin: &'a str,
    work: PathBuf,
    sandbox: Sandbox,
}

impl Runner<'_> {
    fn policy(&self, network: bool) -> Policy {
        let mut roots = vec![self.evidence.as_path()];
        roots.extend(self.peer.as_deref());
        eval::evidence_policy(&roots, &self.work, network)
    }

    fn root(&self, side: Side) -> &Path {
        match side {
            Side::Peer => self.peer.as_deref().unwrap_or(&self.candidate),
            Side::Candidate => &self.candidate,
            Side::Reference => &self.evidence,
        }
    }

    fn build(&self, side: Side, command: &str) -> Result<()> {
        let root = self.root(side);
        if !command.is_empty() {
            let logs = self.work.join(format!("_build-{}", side.dir()));
            fs::create_dir_all(&logs)?;
            let mut build = sandbox::command(self.sandbox, &self.policy(true), command);
            build.current_dir(root);
            let exec = run_command(build, &logs.join("stdout.log"), &logs.join("stderr.log"), 3600.0, None)?;
            if exec.code != Some(0) {
                bail!("{}", tf!("Building the {} failed: {}", "{}构建失败：{}", side.label(), eval::tail(&logs.join("stderr.log"), 400)));
            }
        }
        if !root.join(self.bin).is_file() {
            bail!("{}", tf!("{1} not found after building the {0}", "{0}构建后没有找到 {1}", side.label(), self.bin));
        }
        Ok(())
    }

    /// 在 `slot` 里运行一方。各方依次使用同一个 `{input}` 和 `{out}` 路径，
    /// 这样输出里即使带路径也不会造成虚假的分歧；每次运行前输入都从 `input0` 重新复制。
    fn run(&self, probe: &Probe, side: Side, slot: &Path) -> Result<Ran> {
        let (input, out, kept) = (slot.join("input"), slot.join("out"), slot.join(side.dir()));
        for dir in [&input, &out, &kept] {
            let _ = fs::remove_dir_all(dir);
        }
        eval::stage_tree(&slot.join("input0"), &input, &[])?;
        fs::create_dir_all(&out)?;
        let (stdout, stderr) = (slot.join("stdout.log"), slot.join("stderr.log"));
        let quote = eval::sh_quote;
        let exec = if side == Side::Reference {
            let script = probe.reference.replace("{input}", &quote(&input)).replace("{out}", &quote(&out));
            let mut command = crate::shell_command();
            command.arg("-c").arg(script).current_dir(&self.evidence);
            command.env(eval::veriport_trace_env(), out.join("stages.json"));
            run_command(command, &stdout, &stderr, probe.reference_timeout, probe.output_limit())?
        } else {
            let script = probe
                .run
                .replace("{bin}", &quote(&self.root(side).join(self.bin)))
                .replace("{input}", &quote(&input))
                .replace("{out}", &quote(&out))
                .replace("{threads}", &probe.threads.to_string());
            let mut command = sandbox::command(self.sandbox, &self.policy(false), &script);
            command.current_dir(self.root(side));
            command.env(eval::veriport_trace_env(), slot.join("trace.json"));
            run_command(command, &stdout, &stderr, probe.timeout, probe.output_limit())?
        };
        let _ = fs::copy(&stdout, out.join(STDOUT_FILE));
        let _ = fs::copy(&stderr, out.join(STDERR_FILE));
        if let Some(code) = exec.code {
            fs::write(out.join(EXIT_CODE_FILE), format!("{code}\n"))?;
        }
        fs::rename(&out, &kept)?;
        Ok(Ran { out: kept, timed_out: exec.timed_out })
    }
}

/// 一方超时、另一方没有时，分歧记在这个“输出”名下。它进入发现记录的 `source`，不随输出语言变。
const TIMEOUT_OUTPUT: &str = "超时";

/// 给人看的输出名：超时那一项按输出语言显示，其余是文件路径。
fn shown_output(path: &str) -> &str {
    if path == TIMEOUT_OUTPUT {
        t!("timeout", "超时")
    } else {
        path
    }
}

/// 两次运行在哪些输出上不同：`(输出, 说明)`。`expected` 一方的内容当作“期望”。
fn differences(probe: &Probe, expected: &Ran, actual: &Ran) -> Vec<(String, String)> {
    if expected.timed_out != actual.timed_out {
        let who = if actual.timed_out { t!("The latter", "后者") } else { t!("The former", "前者") };
        // 这个名字是发现记录 source 的一部分，要与以前写下的记录对得上，所以不随语言变；显示时用 shown_output。
        return vec![(TIMEOUT_OUTPUT.to_string(), tf!("{who} did not finish within the time limit", "{who}在限定时间内没有结束"))];
    }
    let mut diffs = Vec::new();
    for spec in probe.output_specs() {
        let read = |ran: &Ran| {
            compare::read_lines(&ran.out.join(&spec.path))
                .ok()
                .map(|lines| compare::without_prefixes(lines, &spec.ignore_prefixes))
        };
        match (read(expected), read(actual)) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                if let Some(diff) = compare::compare(spec.compare, spec.tolerance, &a, &b).first_diff {
                    diffs.push((spec.path.clone(), diff));
                }
            }
            (a, _) => {
                let who = if a.is_some() { t!("Only the former", "只有前者") } else { t!("Only the latter", "只有后者") };
                diffs.push((spec.path.clone(), tf!("{who} produced this file", "{who}生成了这个文件")));
            }
        }
    }
    diffs
}

// ---------------------------------------------------------------- 结果

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Agree,
    /// 参考软件裁决过：实现与参考软件不一致。
    CandidateWrong,
    /// 参考软件裁决过：实现是对的，对照实现不一致。不算本项目的发现。
    PeerWrong,
    /// 两份实现不一致，参考软件没有运行、超时，或者探测没有填参考命令。
    Unresolved,
}

impl Verdict {
    fn key(self) -> &'static str {
        match self {
            Verdict::Agree => "agree",
            Verdict::CandidateWrong => "candidate-wrong",
            Verdict::PeerWrong => "peer-wrong",
            Verdict::Unresolved => "unresolved",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProbeTally {
    pub id: String,
    pub milestone: String,
    pub inputs: usize,
    pub agree: usize,
    pub candidate_wrong: usize,
    pub peer_wrong: usize,
    pub unresolved: usize,
    /// 参考软件给出裁决的输入数。
    pub reference_ran: usize,
    /// 参考软件超时的输入数。
    pub reference_timeout: usize,
    /// 这次运行为它新建的发现记录。
    pub findings: Vec<String>,
}

impl ProbeTally {
    pub(crate) fn covered(&self, probe: &Probe) -> bool {
        self.reference_timeout == 0 && self.inputs >= probe.inputs()
    }

    /// 需要处理的分歧：实现不对，或者没有裁决。
    pub fn disagreements(&self) -> usize {
        self.candidate_wrong + self.unresolved
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Peer {
    pub path: String,
    /// 对照实现的代码指纹。
    pub candidate: String,
}

/// 一次交叉检验的记录。没有签名：它在本地运行，用来发现问题，不是验收证明。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub version: u32,
    pub ran_at: String,
    pub seed: u64,
    /// 被检验代码的指纹，见 [`attest::candidate_hash`]。代码改动后这份记录不再算数。
    pub candidate: String,
    pub contract: String,
    pub evidence: String,
    pub peer: Option<Peer>,
    pub sandbox: String,
    /// 全部探测达到声明的输入量，且所需的参考软件运行均未超时。
    pub complete: bool,
    pub probes: Vec<ProbeTally>,
    /// 对应的检查这次没有再出现分歧、等待核实后关闭的发现记录。
    pub now_passing: Vec<String>,
}

impl Record {
    pub fn inputs(&self) -> usize {
        self.probes.iter().map(|probe| probe.inputs).sum()
    }

    pub fn disagreements(&self) -> usize {
        self.probes.iter().map(ProbeTally::disagreements).sum()
    }

    pub fn peer_wrong(&self) -> usize {
        self.probes.iter().map(|probe| probe.peer_wrong).sum()
    }

    pub fn reference_ran(&self) -> usize {
        self.probes.iter().map(|probe| probe.reference_ran).sum()
    }

    pub fn created(&self) -> Vec<String> {
        self.probes.iter().flat_map(|probe| probe.findings.clone()).collect()
    }
}

pub fn load_records(project: &Project) -> Vec<Record> {
    let mut paths: Vec<PathBuf> = fs::read_dir(project.path(RESULTS_DIR))
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "json"));
    paths.sort();
    paths
        .iter()
        .filter_map(|path| serde_json::from_str(&fs::read_to_string(path).ok()?).ok())
        .collect()
}

/// 报告采信的一份：针对当前契约、探测全部跑过的记录里，优先取针对当前代码的最新一份。
/// 返回记录和它是否已经过期（代码在那之后有改动）。
pub fn current(project: &Project, candidate: &str, contract: &str) -> Option<(Record, bool)> {
    // Older releases set complete when all probe IDs ran, even with a
    // smaller --count. Recheck each declared sample size before using it.
    let probes = load(&project.root).ok()?;
    if probes.is_empty() {
        return None;
    }
    let records: Vec<Record> = load_records(project).into_iter().filter(|record| {
        if record.contract != contract || !record.complete || record.probes.len() != probes.len() {
            return false;
        }
        let by_id: BTreeMap<_, _> = record.probes.iter().map(|t| (&t.id, t)).collect();
        probes.iter().all(|probe| by_id.get(&probe.id).is_some_and(|t| t.covered(probe)))
    }).collect();
    let evidence = crate::inputs::evidence_hash(project).ok()?;
    let fresh = records.iter().rev().find(|record| {
        record.candidate == candidate && (record.version < 2 || record.evidence == evidence)
            && record.peer.as_ref().is_none_or(|peer| {
                let Ok(spec) = checks::candidate(&project.root) else {return false};
                attest::candidate_hash(Path::new(&peer.path), &spec.sources).is_ok_and(|hash| hash == peer.candidate)
            })
    }).cloned();
    match fresh {
        Some(record) => Some((record, false)),
        None => records.into_iter().last().map(|record| (record, true)),
    }
}

pub struct Options<'a> {
    pub root: PathBuf,
    /// 对照实现的根目录：另一个 VeriPort 项目，或者只有实现文件的目录。
    pub peer: Option<PathBuf>,
    pub seed: u64,
    /// 覆盖每个带 `mutate` 的探测的 `count`。
    pub count: Option<usize>,
    /// 只运行这些探测。
    pub only: Vec<String>,
    pub sandbox: String,
    pub keep_work: bool,
    pub minimize: bool,
    /// 每个探测跑完时调用一次。
    pub progress: &'a mut dyn FnMut(&ProbeTally),
}

/// 一类分歧里的第一份输入，留作复现。
struct Example {
    reduced: bool,
    index: usize,
    applied: Vec<String>,
    diffs: Vec<(String, String)>,
    count: usize,
    repro: String,
    compared_with: Side,
}

pub fn run(options: Options) -> Result<Record> {
    let project = Project::discover(&options.root)?;
    if crate::environment::route(&project.root)?.development()?.is_some() {
        return crate::jobs::crosscheck(&project, options);
    }
    run_here(options, None)
}

pub(crate) fn run_here(options: Options, due: Option<BTreeSet<String>>) -> Result<Record> {
    let project = Project::discover(&options.root)?;
    let evidence_hash = crate::inputs::evidence_hash(&project)?;
    let evidence = project.root.clone();
    let checks = checks::load(&evidence)?;
    if checks.candidate.bin.is_empty() {
        bail!("{}", tf!("{} does not set bin", "{} 没有填写 bin", checks::CANDIDATE_FILE));
    }
    let all = load(&evidence)?;
    if all.is_empty() {
        bail!("{}", tf!("No probes yet: the validator writes them under {PROBES_DIR} first", "还没有探测：先由验证 Agent 在 {PROBES_DIR} 下编写"));
    }
    if let Some(unknown) = options.only.iter().find(|id| !all.iter().any(|probe| &probe.id == *id)) {
        bail!("{}", tf!("No probe {unknown}", "没有探测 {unknown}"));
    }
    // 还没有合并的里程碑没有代码可比，两边都合并了才比。点名要跑的照跑。
    let mut later = due.unwrap_or_else(|| crate::branches::not_due(&project));
    if let Some(peer) = options.peer.as_ref().and_then(|path| fs::canonicalize(path).ok()).filter(|path| path.join(crate::project::GUARD).is_file()) {
        later.extend(crate::branches::not_due(&Project { root: peer }));
    }
    let probes: Vec<&Probe> = all
        .iter()
        .filter(|probe| if options.only.is_empty() { !later.contains(&probe.milestone) } else { options.only.contains(&probe.id) })
        .collect();
    if probes.is_empty() {
        bail!("{}", t!("Every probe belongs to a milestone that is not merged yet", "全部探测都属于还没有合并的里程碑"));
    }

    let peer = match &options.peer {
        Some(path) => {
            let root = fs::canonicalize(path).with_context(|| tf!("The directory of the shadow implementation does not exist: {}", "对照实现的目录不存在：{}", path.display()))?;
            if root == evidence {
                bail!("{}", t!("The shadow implementation cannot be the project itself", "对照实现不能是项目自己"));
            }
            Some(root)
        }
        None => None,
    };
    for probe in &probes {
        if peer.is_none() && (probe.reference.is_empty() || probe.adjudicate == Adjudicate::Never) {
            bail!(
                "{}",
                tf!(
                    "Probe {} has no usable reference command: without --peer the implementation can only be compared with the reference software",
                    "探测 {} 没有可用的参考命令：不带 --peer 运行时，实现只能与参考软件比",
                    probe.id
                )
            );
        }
    }

    let contract = attest::contract_hash(&project)?;
    let peer_info = match &peer {
        Some(root) => {
            if let Some(other) = Project::find_root(root).filter(|found| found == root) {
                let theirs = attest::contract_hash(&Project { root: other })?;
                if theirs != contract {
                    bail!(
                        "{}",
                        t!(
                            "The project of the shadow implementation has a different contract from this project: the two implementations were not written to the same contract",
                            "对照实现所在的项目与本项目的契约不同，两份实现不是按同一份契约写的"
                        )
                    );
                }
            }
            Some(Peer {
                path: root.to_string_lossy().into_owned(),
                candidate: attest::candidate_hash(root, &checks.candidate.sources)?,
            })
        }
        None => None,
    };

    let work = std::env::temp_dir().join(format!("veriport-xc-{}", crate::project::unique()));
    fs::create_dir_all(&work)?;
    let work = fs::canonicalize(&work)?;
    let runner = Runner {
        evidence: evidence.clone(),
        candidate: evidence.clone(),
        peer,
        bin: &checks.candidate.bin,
        work: work.clone(),
        sandbox: sandbox::detect(&options.sandbox)?,
    };

    // Cargo may generate Cargo.lock. Identify the submitted tree before any build.
    let candidate = attest::candidate_hash(&evidence, &checks.candidate.sources)?;
    let result = (|| -> Result<Record> {
        runner.build(Side::Candidate, &checks.candidate.build)?;
        if runner.peer.is_some() {
            runner.build(Side::Peer, &checks.candidate.build)?;
        }
        let mut record = Record {
            version: 2,
            evidence: evidence_hash,
            ran_at: attest::now(),
            seed: options.seed,
            candidate,
            contract,
            peer: peer_info,
            sandbox: runner.sandbox.label().to_string(),
            complete: probes.len() == all.len(),
            ..Default::default()
        };
        let existing = findings::load_all(&project)?;
        let progress = options.progress;
        for probe in probes {
            let view = View { count: options.count, seed: options.seed, minimize: options.minimize };
            let (tally, sources) = run_probe(&runner, &project, probe, &view, &existing)?;
            let covered = tally.covered(probe);
            record.complete &= covered;
            let prefix = format!("crosscheck:{}/", probe.id);
            record.now_passing.extend(
                existing
                    .iter()
                    .filter(|f| covered && f.status == Status::Open && f.source.starts_with(&prefix) && !sources.contains(&f.source))
                    .map(|f| f.id.clone()),
            );
            progress(&tally);
            record.probes.push(tally);
        }
        Ok(record)
    })();
    if !options.keep_work {
        let _ = fs::remove_dir_all(&work);
    }
    let record = result?;

    save(&project, &record)?;
    Ok(record)
}

pub(crate) fn save(project: &Project, record: &Record) -> Result<()> {
    let dir = project.path(RESULTS_DIR);
    fs::create_dir_all(&dir)?;
    let name = format!(
        "{}-{}.json",
        chrono::Local::now().format("%Y%m%d%H%M%S"),
        record.candidate.chars().take(12).collect::<String>()
    );
    crate::storage::atomic(&dir.join(name), &serde_json::to_vec_pretty(&record)?)
}

/// 试跑一个探测的结果：只运行参考软件，不建记录，不写发现。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DryRun {
    pub id: String,
    pub inputs: usize,
    /// 探测有没有填参考命令。
    pub has_reference: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub seconds: f64,
    /// 抽样运行了几份输入，其中参考软件超时几份。
    pub sampled: usize,
    pub timeouts: usize,
    /// 声明要比对的每个输出，以及参考软件有没有生成它（生成了多少行）。
    pub outputs: Vec<(String, Option<usize>)>,
    pub stderr: String,
}

/// 封存之前试跑探测：对每个探测的前 `samples` 份输入运行参考命令，报告第一份的退出码、用时和
/// 生成了哪些输出，以及抽样里参考软件超时了几份。
/// 探测封存后不能修改，参考命令写错会变成永久的误报，所以先在这里看一眼。
pub fn dry_run(root: &Path, only: &[String], seed: u64, samples: usize) -> Result<Vec<DryRun>> {
    if crate::environment::route(root)?.development()?.is_some() {
        return crate::jobs::dry_run(&Project {root:root.canonicalize()?},only,seed,samples);
    }
    dry_run_here(root,only,seed,samples)
}
pub(crate) fn dry_run_here(root: &Path, only: &[String], seed: u64, samples: usize) -> Result<Vec<DryRun>> {
    let evidence = root.canonicalize()?;
    let all = load(&evidence)?;
    if let Some(unknown) = only.iter().find(|id| !all.iter().any(|probe| &probe.id == *id)) {
        bail!("{}", tf!("No probe {unknown}", "没有探测 {unknown}"));
    }
    let work = std::env::temp_dir().join(format!("veriport-xc-dry-{}", crate::project::unique()));
    fs::create_dir_all(&work)?;
    let work = fs::canonicalize(&work)?;
    let runner = Runner {
        evidence: evidence.clone(),
        candidate: evidence.clone(),
        peer: None,
        bin: "",
        work: work.clone(),
        sandbox: Sandbox::None,
    };
    let result = (|| -> Result<Vec<DryRun>> {
        let mut runs = Vec::new();
        for probe in all.iter().filter(|probe| only.is_empty() || only.contains(&probe.id)) {
            let source_dir = evidence.join(&probe.input);
            if !source_dir.is_dir() {
                bail!("{}", tf!("The input directory of probe {} does not exist: {}", "探测 {} 的输入目录不存在：{}", probe.id, probe.input));
            }
            let original = match &probe.mutate {
                Some(spec) => {
                    let path = source_dir.join(&spec.file);
                    let gz = compare::is_gzip(&path).with_context(|| tf!("Probe {}: cannot read mutate.file", "探测 {}：mutate.file 无法读取", probe.id))?;
                    Some((spec, compare::read_bytes(&path)?, gz))
                }
                None => None,
            };
            let mut run = DryRun { id: probe.id.clone(), inputs: probe.inputs(), has_reference: !probe.reference.is_empty(), ..Default::default() };
            let samples = if run.has_reference { samples.clamp(1, probe.inputs()) } else { 0 };
            for index in 0..samples {
                let slot = work.join(&probe.id).join(index.to_string());
                eval::stage_tree(&source_dir, &slot.join("input0"), &[])?;
                if let Some((spec, bytes, gz)) = &original {
                    let (content, _) = mutate(spec, mix(seed, &probe.id, index), bytes);
                    fs::write(slot.join("input0").join(&spec.file), if *gz { transform::gzip(&content)? } else { content })?;
                }
                let started = Instant::now();
                let ran = runner.run(probe, Side::Reference, &slot)?;
                run.sampled += 1;
                run.timeouts += ran.timed_out as usize;
                if index == 0 {
                    run.seconds = started.elapsed().as_secs_f64();
                    run.timed_out = ran.timed_out;
                    run.exit_code = fs::read_to_string(ran.out.join(EXIT_CODE_FILE)).ok().and_then(|text| text.trim().parse().ok());
                    run.stderr = eval::tail(&ran.out.join(STDERR_FILE), 200);
                    run.outputs = probe
                        .output_specs()
                        .into_iter()
                        .map(|spec| {
                            let lines = compare::read_lines(&ran.out.join(&spec.path)).ok().map(|lines| lines.len());
                            (spec.path, lines)
                        })
                        .collect();
                }
                let _ = fs::remove_dir_all(&slot);
            }
            runs.push(run);
        }
        Ok(runs)
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

struct View {
    count: Option<usize>,
    seed: u64,
    minimize: bool,
}

/// 运行一个探测，返回统计和这次出现的分歧类别（发现记录的 `source`）。
fn run_probe(
    runner: &Runner,
    project: &Project,
    probe: &Probe,
    view: &View,
    existing: &[findings::Finding],
) -> Result<(ProbeTally, BTreeSet<String>)> {
    let source_dir = runner.evidence.join(&probe.input);
    if !source_dir.is_dir() {
        bail!("{}", tf!("The input directory of probe {} does not exist: {}", "探测 {} 的输入目录不存在：{}", probe.id, probe.input));
    }
    let inputs = match (&probe.mutate, view.count) {
        (Some(_), Some(count)) => count.max(1),
        _ => probe.inputs(),
    };
    let original = match &probe.mutate {
        Some(spec) => {
            let path = source_dir.join(&spec.file);
            let gz = compare::is_gzip(&path).with_context(|| tf!("Probe {}: cannot read mutate.file", "探测 {}：mutate.file 无法读取", probe.id))?;
            Some((compare::read_bytes(&path)?, gz))
        }
        None => None,
    };
    let has_peer = runner.peer.is_some();
    let can_adjudicate = !probe.reference.is_empty() && probe.adjudicate != Adjudicate::Never;

    let mut tally = ProbeTally { id: probe.id.clone(), milestone: probe.milestone.clone(), inputs, ..Default::default() };
    let mut examples: BTreeMap<String, Example> = BTreeMap::new();
    let mut sources = BTreeSet::new();

    for index in 0..inputs {
        let slot = runner.work.join(&probe.id).join(index.to_string());
        let staged = slot.join("input0");
        eval::stage_tree(&source_dir, &staged, &[])?;
        let write_input = |staged: &Path, content: &[u8]| -> Result<()> {
            let (Some(spec), Some((_, gz))) = (&probe.mutate, &original) else { return Ok(()) };
            let bytes = if *gz { transform::gzip(content)? } else { content.to_vec() };
            fs::write(staged.join(&spec.file), bytes).context(t!("Cannot write the mutated input", "无法写入变异后的输入"))
        };
        let mut applied = Vec::new();
        let mut content = Vec::new();
        if let (Some(spec), Some((bytes, _))) = (&probe.mutate, &original) {
            (content, applied) = mutate(spec, mix(view.seed, &probe.id, index), bytes);
            write_input(&staged, &content)?;
        }

        let candidate = runner.run(probe, Side::Candidate, &slot)?;
        let peer = if has_peer { Some(runner.run(probe, Side::Peer, &slot)?) } else { None };
        let pair = peer.as_ref().map(|peer| differences(probe, peer, &candidate)).unwrap_or_default();
        let ask = can_adjudicate && (!has_peer || probe.adjudicate == Adjudicate::Always || !pair.is_empty());
        let reference = if ask {
            let ran = runner.run(probe, Side::Reference, &slot)?;
            if ran.timed_out {
                tally.reference_timeout += 1;
                None
            } else {
                tally.reference_ran += 1;
                Some(ran)
            }
        } else {
            None
        };

        // A required reference timed out. Without a pairwise difference there is
        // no reproducible mismatch to file, but no evidence of agreement either.
        if ask && reference.is_none() && pair.is_empty() {
            tally.unresolved += 1;
            let _ = fs::remove_dir_all(&slot);
            continue;
        }
        // 判定，并决定缩减时拿实现和谁比。
        let (verdict, diffs, compared_with) = match &reference {
            Some(reference) => {
                let ours = differences(probe, reference, &candidate);
                let theirs = peer.as_ref().map(|peer| differences(probe, reference, peer)).unwrap_or_default();
                if !ours.is_empty() {
                    // 对照实现与参考软件一致时拿它来缩减：它比参考软件快得多。
                    let with = if has_peer && theirs.is_empty() { Side::Peer } else { Side::Reference };
                    (Verdict::CandidateWrong, ours, with)
                } else if !theirs.is_empty() {
                    (Verdict::PeerWrong, theirs, Side::Reference)
                } else {
                    (Verdict::Agree, Vec::new(), Side::Reference)
                }
            }
            None if !pair.is_empty() => (Verdict::Unresolved, pair, Side::Peer),
            None => (Verdict::Agree, Vec::new(), Side::Peer),
        };
        match verdict {
            Verdict::Agree => tally.agree += 1,
            Verdict::CandidateWrong => tally.candidate_wrong += 1,
            Verdict::PeerWrong => tally.peer_wrong += 1,
            Verdict::Unresolved => tally.unresolved += 1,
        }

        if matches!(verdict, Verdict::CandidateWrong | Verdict::Unresolved) {
            let mut paths: Vec<&str> = diffs.iter().map(|(path, _)| path.as_str()).collect();
            paths.sort_unstable();
            let source = format!("crosscheck:{}/{}/{}", probe.id, verdict.key(), paths.join("+"));
            sources.insert(source.clone());
            if let Some(example) = examples.get_mut(&source) {
                example.count += 1;
            } else if !existing.iter().any(|f| f.source == source && f.is_open()) {
                // 每一类分歧只缩减并保存第一份输入，其余的只计数。
                let saved_side = if verdict == Verdict::CandidateWrong { Side::Reference } else { Side::Peer };
                let mut saved_slot = slot.clone();
                let mut saved_diffs = diffs;
                let mut reduced = false;
                if let (true, Some(spec)) = (view.minimize, &probe.mutate) {
                    // Keep the original adjudication intact if shrinking changes
                    // the failure, times out, or only reproduces against the peer.
                    let trial = slot.join("trial");
                    let trial_input = trial.join("input0");
                    eval::stage_tree(&staged, &trial_input, &[])?;
                    let mut still_fails = |items: &[Vec<u8>]| -> Result<bool> {
                        write_input(&trial_input, &items.concat())?;
                        let other = runner.run(probe, compared_with, &trial)?;
                        if compared_with == Side::Reference && other.timed_out {
                            return Ok(false);
                        }
                        let ours = runner.run(probe, Side::Candidate, &trial)?;
                        Ok(differences(probe, &other, &ours).iter().map(|d| &d.0).eq(saved_diffs.iter().map(|d| &d.0)))
                    };
                    let items = records(&content, spec.record_lines);
                    let smallest = if still_fails(&[])? {
                        Vec::new()
                    } else {
                        shrink(items, probe.minimize_runs, &mut still_fails)?
                    };
                    // 最后按缩减后的输入再跑一遍，保存下来的输出与输入对得上。
                    let bytes = smallest.concat();
                    write_input(&trial_input, &bytes)?;
                    let other = runner.run(probe, saved_side, &trial)?;
                    let ours = runner.run(probe, Side::Candidate, &trial)?;
                    let again = differences(probe, &other, &ours);
                    if !(saved_side == Side::Reference && other.timed_out)
                        && again.iter().map(|d| &d.0).eq(saved_diffs.iter().map(|d| &d.0))
                    {
                        reduced = bytes.len() < content.len();
                        saved_slot = trial;
                        saved_diffs = again;
                    }
                }
                let repro = save_repro(project, probe, &saved_slot, saved_side)?;
                examples.insert(source, Example {
                    index, applied, diffs: saved_diffs, count: 1, repro, compared_with: saved_side, reduced,
                });
            }
        }
        let _ = fs::remove_dir_all(&slot);
    }

    for (source, example) in &examples {
        tally.findings.push(record_finding(project, probe, source, example, inputs, view.seed)?);
    }
    Ok((tally, sources))
}

fn copy_outputs(probe: &Probe, from: &Path, to: &Path) -> Result<()> {
    for spec in probe.output_specs() {
        let source = from.join(&spec.path);
        if source.is_file() {
            let target = to.join(&spec.path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

fn save_repro(project: &Project, probe: &Probe, slot: &Path, compared_with: Side) -> Result<String> {
    fs::create_dir_all(project.path(REPRO_DIR))?;
    let mut number = 1;
    let (repro, dir) = loop {
        let repro = format!("{REPRO_DIR}/xc-{}-{number}", probe.id);
        let dir = project.path(&repro);
        match fs::create_dir(&dir) {
            Ok(()) => break (repro, dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
            Err(e) => return Err(e.into()),
        }
    };
    eval::stage_tree(&slot.join("input0"), &dir.join("input"), &[])?;
    copy_outputs(probe, &slot.join(Side::Candidate.dir()), &dir.join("actual"))?;
    copy_outputs(probe, &slot.join(compared_with.dir()), &dir.join("expected"))?;
    Ok(repro)
}

fn record_finding(
    project: &Project,
    probe: &Probe,
    source: &str,
    example: &Example,
    inputs: usize,
    seed: u64,
) -> Result<String> {
    let adjudicated = source.contains("/candidate-wrong/");
    let paths: Vec<&str> = example.diffs.iter().map(|(path, _)| shown_output(path)).collect();
    let title = if adjudicated {
        tf!(
            "Cross-check {}: the implementation differs from the reference software ({})",
            "交叉检验 {}：实现与参考软件不一致（{}）",
            probe.id,
            paths.join(t!(", ", "、"))
        )
    } else {
        tf!(
            "Cross-check {}: the two implementations differ, no adjudication by the reference software ({})",
            "交叉检验 {}：两份实现不一致，参考软件没有裁决（{}）",
            probe.id,
            paths.join(t!(", ", "、"))
        )
    };
    let path = findings::create(project, &title, Class::Untriaged)?;
    let quote = |text: &str| serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    let mut text = fs::read_to_string(&path)?;
    for (key, value) in [
        ("source", quote(source)),
        ("milestone", quote(&probe.milestone)),
        ("affected", example.count.to_string()),
        ("total", inputs.to_string()),
        ("dataset", quote(&tf!("probe {}", "探测 {}", probe.id))),
        ("repro", quote(&example.repro)),
    ] {
        text = findings::set_field(&text, key, &value);
    }

    let mut body = String::from(t!("Recorded automatically by the cross-check. ", "由交叉检验自动记录。"));
    body += if adjudicated {
        t!(
            "The reference software was run on this input and the output of the implementation differs from it.",
            "参考软件在这份输入上运行过，实现的输出与它不同。"
        )
    } else {
        t!(
            "The outputs of two independent implementations differ and there is no adjudication by the reference software: this one may be wrong, or the shadow implementation may be. Run the reference software first to confirm.",
            "两份独立实现的输出不同，没有参考软件的裁决：可能是这一份错，也可能是对照实现错。先运行参考软件确认。"
        )
    };
    body += &tf!(
        "\n\n- Probe `{0}`, seed {seed}, input {1}; {2} of {inputs} inputs show this kind of divergence.\n",
        "\n\n- 探测 `{0}`，种子 {seed}，第 {1} 份输入；{inputs} 份输入里有 {2} 份出现这一类分歧。\n",
        probe.id,
        example.index + 1,
        example.count
    );
    if !example.applied.is_empty() {
        body += &tf!(
            "- Mutations applied to this input: {}.\n",
            "- 这份输入用到的变异：{}。\n",
            example.applied.join(t!(", ", "、"))
        );
        if example.reduced {
            body += t!("- The saved input was reduced.\n", "- 保存的是缩减之后的输入。\n");
        }
    }
    body += &tf!(
        "- The reproduction material is in `{}`: `input/` is the input, `expected/` is the output of the {}, `actual/` is the output of the implementation.\n\n",
        "- 复现材料在 `{}`：`input/` 是输入，`expected/` 是{}的输出，`actual/` 是实现的输出。\n\n",
        example.repro,
        example.compared_with.label()
    );
    for (path, diff) in &example.diffs {
        let path = shown_output(path);
        body += &tf!("`{path}`: {diff}\n\n", "`{path}`：{diff}\n\n");
    }
    text = crate::findings::under_symptom(&text, &body);
    fs::write(&path, text)?;
    Ok(path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_is_deterministic_and_respects_records() {
        let spec = Mutate {
            file: "x".into(),
            ops: MUTATIONS.iter().map(|op| op.to_string()).collect(),
            record_lines: 1,
            max_records: 5,
            rounds: 3,
        };
        let input: Vec<u8> = (0..40).flat_map(|n| format!("chr{n}\t{}\tACgt\n", n * 50).into_bytes()).collect();
        let mut distinct = BTreeSet::new();
        for seed in 0..200 {
            let (a, ops) = mutate(&spec, seed, &input);
            let (b, _) = mutate(&spec, seed, &input);
            assert_eq!(a, b, "同一个种子应当得到同样的输入");
            assert!(!ops.is_empty());
            distinct.insert(a);
        }
        assert!(distinct.len() > 150, "变异出的输入应当各不相同，实际 {} 种", distinct.len());

        // 以 4 行为一条记录时，抽取和打乱不拆开记录。
        let fastq: Vec<u8> = (0..30).flat_map(|n| format!("@r{n}\nACGT\n+\nIIII\n").into_bytes()).collect();
        let spec = Mutate { file: "x".into(), ops: vec!["shuffle-lines".into()], record_lines: 4, max_records: 7, rounds: 1 };
        let (out, _) = mutate(&spec, 3, &fastq);
        let lines: Vec<&[u8]> = out.split(|b| *b == b'\n').filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 28);
        assert!(lines.chunks(4).all(|record| record[0].starts_with(b"@r") && record[2] == b"+"));
    }

    #[test]
    fn shrink_finds_a_small_failing_input() {
        let items: Vec<Vec<u8>> = (0..64).map(|n| format!("line{n}\n").into_bytes()).collect();
        let mut runs = 0;
        let mut still_fails = |items: &[Vec<u8>]| {
            runs += 1;
            Ok(items.iter().any(|item| item == b"line37\n") && items.iter().any(|item| item == b"line5\n"))
        };
        let smallest = shrink(items, 200, &mut still_fails).unwrap();
        assert_eq!(smallest, vec![b"line5\n".to_vec(), b"line37\n".to_vec()]);
        assert!(runs <= 200);
    }
}
