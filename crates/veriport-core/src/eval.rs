//! 评估器：按验证清单构建并运行 Rust 实现，在五个层次上与参考结果核对。
//!
//! 评估器是确定性的程序，不是 Agent。度量结果由它产生，Agent 不能自己填写。
//! 它既可以在开发机上就地运行（本地评估），也可以在另一台机器上对提交来的源码运行（独立评估）。

use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::checks::{self, Case, Checks, Compare, Metamorphic};
use crate::compare::{self, Comparison};
use crate::sandbox::{self, Policy, Sandbox};
use crate::stages;
use crate::transform;
pub mod validation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layer {
    Unit,
    Differential,
    Property,
    Metamorphic,
    Holdout,
    Science,
}

impl Layer {
    pub const REQUIRED: [Layer; 5] =
        [Layer::Unit, Layer::Differential, Layer::Property, Layer::Metamorphic, Layer::Holdout];
    pub const ALL: [Layer; 6] =
        [Layer::Unit, Layer::Differential, Layer::Property, Layer::Metamorphic, Layer::Holdout, Layer::Science];

    pub fn label(self) -> &'static str {
        match self {
            Layer::Unit => t!("unit", "单元"),
            Layer::Differential => t!("differential", "差分"),
            Layer::Property => t!("property", "属性"),
            Layer::Metamorphic => t!("metamorphic", "变形"),
            Layer::Holdout => t!("holdout", "留出数据"),
            Layer::Science => t!("scientific", "科学检验"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Layer::Unit => "unit",
            Layer::Differential => "differential",
            Layer::Property => "property",
            Layer::Metamorphic => "metamorphic",
            Layer::Holdout => "holdout",
            Layer::Science => "science",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckResult {
    pub case: String,
    pub milestone: String,
    pub layer: Layer,
    /// 这一项检查的名字：输出文件、性质或变换。
    pub name: String,
    pub passed: bool,
    pub matched: u64,
    pub total: u64,
    /// 第一个出现分歧的处理阶段（能定位时）。
    pub stage: String,
    /// 给实现 Agent 看的说明。留出数据上的检查不带任何数据内容。
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub science: Option<crate::science::Evidence>,
}

impl CheckResult {
    /// 同一项检查在多次评估之间保持不变的标识，用来对应发现记录。
    ///
    /// 检查的名字随输出语言变，标识不能跟着变：发现记录的 `source` 里存的就是它，
    /// 以前的记录又是按中文名写下的。所以标识里一律用中文名。
    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.case, self.layer.key(), stable_name(self.layer, &self.name))
    }

    /// 科学检验没有通过，但结果与参考软件完全相同：照原样复现了参考软件的错误，不是移植写错了。
    /// 它不挡实现和合并，仍然算没有通过，由研究者决定。
    pub fn inherited(&self) -> bool {
        self.science.as_ref().is_some_and(|evidence| evidence.inherited)
    }
}

/// “构建”这一项的标识（[`CheckResult::key`]）。只在构建失败时才有这一项。
pub const BUILD_KEY: &str = "/unit/构建";

/// 评估器自己起的检查名。名字进入检查的标识（[`CheckResult::key`]）：
/// 改这里的英文时，同时改 [`stable_name`] 里认英文名的地方；中文名不能改。
pub(crate) mod names {
    use super::Layer;

    pub fn build() -> &'static str {
        t!("build", "构建")
    }

    pub fn unit_tests() -> &'static str {
        t!("unit tests", "单元测试")
    }

    pub fn stage_counts() -> &'static str {
        t!("stage counts", "阶段计数")
    }

    /// 英文名不能改：签过名的旧评估里存的就是它，改了就和发现记录对不上。
    pub fn conserved() -> &'static str {
        t!("record counts conserved across stages", "各阶段记录数守恒")
    }

    pub fn deterministic() -> &'static str {
        t!("repeated runs give the same result", "重复运行结果一致")
    }

    pub fn thread_invariant(threads: u32, other: u32) -> String {
        tf!("{} and {} threads give the same result", "线程数 {} 与 {} 结果一致", threads, other)
    }

    pub fn metamorphic(transform: &str, file: &str) -> String {
        tf!("{} ({})", "{}（{}）", transform, file)
    }

    /// 留出层的名字里保留检查原来所在的层。
    pub fn holdout(layer: Layer, name: &str) -> String {
        format!("{} {name}", layer.label())
    }
}

/// 检查名在标识里的写法：不论名字是用哪种语言起的，都得到中文名。输出文件的路径原样返回。
fn stable_name(layer: Layer, name: &str) -> String {
    use crate::lang::{with, Lang};

    let fixed: &[fn() -> &'static str] = match layer {
        Layer::Unit => &[names::build, names::unit_tests],
        Layer::Differential => &[names::stage_counts],
        Layer::Property => &[names::conserved, names::deterministic],
        Layer::Metamorphic | Layer::Science => &[],
        Layer::Holdout => {
            for inner in [Layer::Differential, Layer::Property, Layer::Metamorphic] {
                let zh = with(Lang::Zh, || inner.label());
                for label in [with(Lang::En, || inner.label()), zh] {
                    if let Some(rest) = name.strip_prefix(label).and_then(|rest| rest.strip_prefix(' ')) {
                        return format!("{zh} {}", stable_name(inner, rest));
                    }
                }
            }
            return name.to_string();
        }
    };
    for fixed in fixed {
        if with(Lang::En, fixed) == name {
            return with(Lang::Zh, fixed).to_string();
        }
    }
    if layer == Layer::Property {
        let threads = name.strip_suffix(" threads give the same result").and_then(|rest| rest.split_once(" and "));
        if let Some((Ok(threads), Ok(other))) = threads.map(|(a, b)| (a.parse(), b.parse())) {
            return with(Lang::Zh, || names::thread_invariant(threads, other));
        }
    }
    if layer == Layer::Metamorphic {
        if let Some((transform, file)) = name.strip_suffix(')').and_then(|rest| rest.split_once(" (")) {
            return with(Lang::Zh, || names::metamorphic(transform, file));
        }
    }
    name.to_string()
}

/// 检查名换成当前语言的写法：评估结果里存的是评估那一刻的语言。
pub fn localized_name(layer: Layer, name: &str) -> String {
    shown_name(layer, &stable_name(layer, name))
}

/// [`stable_name`] 反过来：标识里的中文名，换成当前语言的写法，只用来显示。
pub fn shown_name(layer: Layer, stable: &str) -> String {
    use crate::lang::{with, Lang};

    let fixed: [fn() -> &'static str; 5] = [names::build, names::unit_tests, names::stage_counts, names::conserved, names::deterministic];
    if let Some(name) = fixed.into_iter().find(|name| with(Lang::Zh, *name) == stable) {
        return name().to_string();
    }
    match layer {
        Layer::Holdout => [Layer::Differential, Layer::Property, Layer::Metamorphic]
            .into_iter()
            .find_map(|inner| Some(names::holdout(inner, &shown_name(inner, stable.strip_prefix(with(Lang::Zh, || inner.label()))?.strip_prefix(' ')?))))
            .unwrap_or_else(|| stable.to_string()),
        Layer::Property => (|| {
            let (threads, other) = stable.strip_prefix("线程数 ")?.strip_suffix(" 结果一致")?.split_once(" 与 ")?;
            Some(names::thread_invariant(threads.parse().ok()?, other.parse().ok()?))
        })()
        .unwrap_or_else(|| stable.to_string()),
        Layer::Metamorphic => stable.strip_suffix('）').and_then(|rest| rest.split_once('（')).map_or_else(|| stable.to_string(), |(transform, file)| names::metamorphic(transform, file)),
        _ => stable.to_string(),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EvalMetrics {
    pub dev_concordance: Option<f64>,
    pub dev_records: u64,
    pub holdout_concordance: Option<f64>,
    pub holdout_records: u64,
    /// 实现用时 / 参考软件用时，只统计记录了参考用时的用例。
    pub time_ratio: Option<f64>,
    pub memory_ratio: Option<f64>,
    /// 计时的用例里参考软件一共用了多久。不到 [`SHORT_SECONDS`] 时，用时的倍数主要反映启动快慢。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_seconds: Option<f64>,
}

/// 参考软件用时短于这么多秒的用例，启动开销占得多，要重测，见 [`Runner::paired_seconds`]。
pub const SHORT_SECONDS: f64 = 1.0;
/// 短的用例两边各跑这么多次，取最快的一次。
const TIMED_RUNS: usize = 3;
/// 量沙箱启动开销时跑的次数。
const LAUNCH_RUNS: usize = 9;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EvalOutcome {
    pub build_ok: bool,
    pub results: Vec<CheckResult>,
    pub metrics: EvalMetrics,
    pub cases_run: usize,
    /// 因为本地没有留出数据或没有要求运行而跳过的留出用例数。
    pub holdout_skipped: usize,
    /// 属于还没有合并的里程碑、因此没有运行的用例数，见 [`crate::branches::not_due`]。
    #[serde(skip_serializing_if = "is_zero")]
    pub not_due: usize,
    pub sandbox: String,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl EvalOutcome {
    /// 这次评估里一项检查过了没有；没有运行到它时为空。
    pub fn status(&self, key: &str) -> Option<bool> {
        if key == BUILD_KEY {
            return Some(self.build_ok);
        }
        self.results.iter().find(|result| result.key() == key).map(|result| result.passed)
    }

    pub fn failed(&self) -> Vec<&CheckResult> {
        self.results.iter().filter(|result| !result.passed).collect()
    }

    /// 某一层通过的项数和总项数。
    pub fn tally(&self, layer: Layer) -> (usize, usize) {
        let in_layer = self.results.iter().filter(|result| result.layer == layer);
        (in_layer.clone().filter(|result| result.passed).count(), in_layer.count())
    }
}

#[derive(Debug, Clone)]
pub struct EvalOptions {
    /// 保存验收证据（清单、参考结果、留出数据）的项目目录。
    pub evidence: PathBuf,
    /// Rust 实现的根目录。本地评估时与 `evidence` 相同。
    pub candidate: PathBuf,
    pub include_holdout: bool,
    /// `auto`、`none`、`sandbox-exec` 或 `bwrap`。
    pub sandbox: String,
    pub keep_work: bool,
    /// 不运行这些里程碑的用例：它们的代码还没有合并进来。
    pub skip: std::collections::BTreeSet<String>,
}

/// 采集参考结果时的运行记录，保存为 `RUN.json`。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReferenceRun {
    pub command: String,
    pub captured_at: String,
    /// Nonempty only for explicitly portable captures. Binds future replay to
    /// the actual installed program rather than the user's original shell.
    pub program_sha256: String,
    pub host: String,
    pub platform: String,
    pub seconds: Option<f64>,
    pub peak_rss_bytes: Option<u64>,
    pub exit_code: Option<i32>,
    /// 参考软件运行了几次。旧的记录里没有，算 0。
    pub runs: u32,
    /// 两次运行内容不同的文件，相对输出目录。第二次的内容在 `_again/` 下。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub varies: Vec<String>,
}

/// 标准输出、标准错误和退出码在输出目录里的文件名。参考软件和被评估的程序两边都这样保存，
/// 所以验证清单可以像比对普通输出文件一样比对它们。
pub const STDOUT_FILE: &str = "stdout.txt";
pub const STDERR_FILE: &str = "stderr.txt";
pub const EXIT_CODE_FILE: &str = "exit_code.txt";

/// 运行参考软件并保存它的输出，作为参考结果。
///
/// `command` 里的 `{input}` 和 `{out}` 会替换成绝对路径；`VERIPORT_TRACE` 指向 `{out}/stages.json`，
/// 加了转储语句的参考软件可以把阶段计数写到那里。标准输出、标准错误和退出码分别存为
/// `{out}/stdout.txt`、`stderr.txt`、`exit_code.txt`，用时和峰值内存记入 `{out}/RUN.json`。
/// 退出码与 `expect_exit` 不符时不保存任何结果。
/// 输出目录必须是新的：参考结果一经采集就不能覆盖。
///
/// 除非 `once`，参考软件会运行两次。以第一次为准；第二次里内容不同的文件另存在 `{out}/_again/`，
/// 封存时据此判断用例比较的东西参考软件自己能不能复现，见 [`crate::steady`]。
pub fn capture(root: &Path, input: &str, out: &str, command: &str, expect_exit: i32, once: bool) -> Result<ReferenceRun> {
    capture_with_replay(root,input,out,command,expect_exit,once,false)
}

pub fn capture_with_replay(root: &Path, input: &str, out: &str, command: &str, expect_exit: i32, once: bool, replayable:bool) -> Result<ReferenceRun> {
    if root.join(crate::project::GUARD).is_file() && crate::environment::route(root)?.development()?.is_some() {
        return crate::jobs::capture(&crate::Project { root:root.canonicalize()? },input,out,command,expect_exit,once,replayable);
    }
    let input_dir = root.join(input);
    if !input_dir.is_dir() {
        bail!("{}", tf!("Input directory does not exist: {input}", "输入目录不存在：{input}"));
    }
    capture_to(root, out, |staging| capture_into(root, &input_dir, staging, command, expect_exit, once, replayable))
}

/// A reference run, including its retry, is never observable as a partially
/// populated oracle. The destination and lock are checked again at publication.
pub(crate) fn capture_to<T>(root: &Path, out: &str, run: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    use crate::{lock, storage, Project};
    let out = storage::relative(out)?;
    let project = Project { root: root.canonicalize()? };
    let managed = project.path(crate::project::GUARD).try_exists()? || project.path(crate::project::LOCK).try_exists()?;
    let _gate = managed.then(|| storage::capture_gate(&project, false)).transpose()?;
    let check_target = || -> Result<PathBuf> {
        let target = storage::check_path(&project.root, &out)?;
        if managed {
            let locked = lock::load(&project)?;
            let prefix = out.to_lowercase();
            let overlaps = |key: &String| {
                let key = key.to_lowercase();
                key == prefix || key.starts_with(&format!("{prefix}/")) || prefix.starts_with(&format!("{key}/"))
                    || key.strip_suffix("/run.json").is_some_and(|dir| prefix.starts_with(&format!("{dir}/")))
            };
            if locked.evidence.keys().chain(locked.contract.iter().flat_map(|group| group.files.keys())).any(overlaps) {
                bail!("{}", tf!("{out} is sealed, choose a new capture directory", "{out} 已封存，请使用新的采集目录"));
            }
        }
        if target.try_exists()? {
            bail!("{}", tf!("{out} already exists: a reference result cannot be overwritten, use another directory", "{out} 已存在：参考结果不能覆盖，换一个目录"));
        }
        Ok(target)
    };
    check_target()?;
    let scratch = storage::Scratch::new(project.root.parent().context("no parent for capture staging")?)?;
    let staging = scratch.0.join("result");
    fs::create_dir(&staging)?;
    let result = run(&staging)?;
    let _commit = managed.then(|| project.exclusive("lock")).transpose()?;
    let target = check_target()?;
    fs::create_dir_all(target.parent().context("missing destination parent")?)?;
    fs::rename(&staging, target).context("publishing completed reference capture")?;
    Ok(result)
}

pub(crate) fn capture_into(root: &Path, input: &Path, staging: &Path, command: &str, expect_exit: i32, once: bool, replayable:bool) -> Result<ReferenceRun> {
    let program_sha256=if replayable {crate::replay::program(command)?}else{String::new()};
    let (input_dir, out_dir) = (fs::canonicalize(input)?, fs::canonicalize(staging)?);
    let executable=if replayable {crate::replay::script(command,false)?}else{command.into()};
    let script = executable.replace("{input}", &sh_quote(&input_dir)).replace("{out}", &sh_quote(&out_dir));
    let captured_at = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    let (mut seconds, peak_rss) = run_reference(root, &script, &out_dir, expect_exit)?;
    let mut varies = Vec::new();
    if !once {
        // 第二次也写到同一个路径：输出里带着自己路径的软件不应该因此显得不稳定。
        let mut first = out_dir.clone().into_os_string();
        first.push(format!(".first-{}", crate::project::unique()));
        let first = PathBuf::from(first);
        fs::rename(&out_dir, &first)?;
        let again = fs::create_dir_all(&out_dir)
            .map_err(anyhow::Error::from)
            .and_then(|()| run_reference(root, &script, &out_dir, expect_exit))
            .and_then(|(again, _)| {
                // 第一次启动要把程序读进内存。实现那边也是取较快的一次。
                seconds = seconds.min(again);
                keep_differences(&first, &out_dir)
            });
        // 不论第二次怎样结束，都不能把第一次的结果留在临时名字下。
        let _ = fs::remove_dir_all(&out_dir);
        match again {
            Ok(files) => varies = files,
            Err(error) => {
                let _ = fs::remove_dir_all(&first);
                return Err(error.context(t!(
                    "The reference software ran once as expected but not when repeated; no result was saved",
                    "参考软件第一次运行正常，重复运行时出了问题，没有保存任何结果"
                )));
            }
        }
        fs::rename(&first, &out_dir)?;
    }
    let record = ReferenceRun {
        command: command.to_string(),
        captured_at,
        program_sha256,
        host:crate::attest::hostname(),
        platform:crate::proof::platform(),
        seconds: Some(seconds),
        peak_rss_bytes: (peak_rss > 0).then_some(peak_rss),
        exit_code: Some(expect_exit),
        runs: if once { 1 } else { 2 },
        varies,
    };
    fs::write(out_dir.join(crate::steady::RUN_FILE), serde_json::to_string_pretty(&record)? + "\n")?;
    Ok(record)
}

/// 运行一次参考软件，输出留在 `out_dir`。返回用时和峰值内存；退出码不符时删掉输出目录。
fn run_reference(root: &Path, script: &str, out_dir: &Path, expect_exit: i32) -> Result<(f64, u64)> {
    let started = Instant::now();
    let child = crate::shell_command()
        .arg("-c")
        .arg(script)
        .current_dir(root)
        .env(veriport_trace_env(), out_dir.join("stages.json"))
        .stdin(Stdio::null())
        .stdout(File::create(out_dir.join(STDOUT_FILE))?)
        .stderr(File::create(out_dir.join(STDERR_FILE))?)
        .spawn()
        .with_context(|| tf!("Cannot run: {script}", "无法执行：{script}"))?;
    let (code, peak_rss) = wait_with_usage(child)?;
    let seconds = started.elapsed().as_secs_f64();
    if code != Some(expect_exit) {
        let stderr = tail(&out_dir.join(STDERR_FILE), 400);
        let _ = fs::remove_dir_all(out_dir);
        bail!(
            "{}",
            tf!(
                "The reference software {}, expected exit code {expect_exit}; no result was saved{}",
                "参考软件{}，期望退出码 {expect_exit}，没有保存任何结果{}",
                code.map_or(t!("was killed by a signal", "被信号终止").to_string(), |c| tf!("exited with code {c}", "以退出码 {c} 结束")),
                if stderr.is_empty() { String::new() } else { tf!(": {stderr}", "：{stderr}") }
            )
        );
    }
    fs::write(out_dir.join(EXIT_CODE_FILE), format!("{expect_exit}\n"))?;
    Ok((seconds, peak_rss))
}

/// 找出两次运行里内容不同的文件，把第二次的内容存到第一次的 `_again/` 下。
fn keep_differences(first: &Path, again: &Path) -> Result<Vec<String>> {
    let mut files: std::collections::BTreeSet<String> = crate::lock::walk(first)?.into_iter().collect();
    files.extend(crate::lock::walk(again)?);
    let mut varies = Vec::new();
    for rel in files {
        let (a, b) = (first.join(&rel), again.join(&rel));
        if a.is_file() && b.is_file() && crate::lock::hash_file(&a)? == crate::lock::hash_file(&b)? {
            continue;
        }
        if b.is_file() {
            let kept = first.join(crate::steady::AGAIN_DIR).join(&rel);
            if let Some(parent) = kept.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&b, &kept)?;
        }
        varies.push(rel);
    }
    Ok(varies)
}

struct Run {
    ok: bool,
    code: Option<i32>,
    seconds: f64,
    peak_rss: u64,
    stderr: String,
}

impl Run {
    fn failure(&self) -> String {
        let code = self.code.map_or(t!("killed by a signal", "被信号终止").to_string(), |code| tf!("exit code {code}", "退出码 {code}"));
        tf!(
            "Run failed ({code}){}",
            "运行失败（{code}）{}",
            if self.stderr.is_empty() { String::new() } else { tf!(": {}", "：{}", self.stderr) }
        )
    }
}

/// 一次运行留下的东西。
struct Variant {
    run: Run,
    out: PathBuf,
    trace: PathBuf,
}

#[cfg(unix)]
fn wait_with_usage(child: Child) -> Result<(Option<i32>, u64)> {
    let pid = child.id() as libc::pid_t;
    let mut status: libc::c_int = 0;
    // SAFETY: rusage 是纯数据结构，全零是合法的初始值；wait4 只写入我们传入的两个指针。
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let reaped = unsafe { libc::wait4(pid, &mut status, 0, &mut usage) };
    if reaped < 0 {
        bail!("{}", tf!("Waiting for the child process failed: {}", "等待子进程失败：{}", std::io::Error::last_os_error()));
    }
    let code = libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status));
    // ru_maxrss 在 macOS 上以字节计，在 Linux 上以 KB 计。
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    Ok((code, usage.ru_maxrss.max(0) as u64 * unit))
}

#[cfg(not(unix))]
fn wait_with_usage(mut child: Child) -> Result<(Option<i32>, u64)> {
    Ok((child.wait()?.code(), 0))
}

pub(crate) fn sh_quote(path: &Path) -> String {
    let value = path.to_string_lossy();
    // Git Bash cannot open the verbatim paths returned by canonicalize()
    // on Windows. Convert drive letters and UNC roots before shell quoting.
    #[cfg(windows)]
    let value = if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
        format!("//{unc}").replace('\\', "/")
    } else {
        value.strip_prefix(r"\\?\").unwrap_or(&value).replace('\\', "/")
    };
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub(crate) fn tail(path: &Path, limit: usize) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let text = text.trim();
    let count = text.chars().count();
    let clipped: String = text.chars().skip(count.saturating_sub(limit)).collect();
    clipped.replace('\n', " ⏎ ")
}

/// 把目录树复制到 `target`。`skip` 是相对路径，对应的文件或目录不复制。
/// 不用硬链接：那样被评估的程序改写输入文件时会改到证据本身。在支持写时复制的文件系统上复制几乎没有开销。
pub(crate) fn stage_tree(source: &Path, target: &Path, skip: &[PathBuf]) -> Result<()> {
    fn visit(root: &Path, dir: &Path, target: &Path, skip: &[PathBuf]) -> Result<()> {
        fs::create_dir_all(target.join(dir.strip_prefix(root).unwrap_or(Path::new(""))))?;
        for entry in fs::read_dir(dir).with_context(|| tf!("Cannot read {}", "无法读取 {}", dir.display()))? {
            let entry=entry?;
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            if skip.contains(&rel) {
                continue;
            }
            let kind=entry.file_type()?;
            anyhow::ensure!(kind.is_dir()||kind.is_file(),"links or special files in a test input are not supported");
            if kind.is_dir() {
                visit(root, &path, target, skip)?;
            } else {
                fs::copy(&path, target.join(&rel)).with_context(|| tf!("Cannot copy {}", "无法复制 {}", path.display()))?;
            }
        }
        Ok(())
    }
    if !source.is_dir() {
        bail!("{}", tf!("Input directory does not exist: {}", "输入目录不存在：{}", source.display()));
    }
    visit(source, source, target, skip)
}

/// 被评估的程序能碰什么：读不到参考结果和留出数据，改不了验收证据，只能写工作目录。
pub(crate) fn evidence_policy(roots: &[&Path], work: &Path, network: bool) -> Policy {
    let mut policy = Policy { writable: vec![work.to_path_buf()], network, ..Default::default() };
    for root in roots {
        policy.deny_read.extend(["tests/oracle", "holdout"].map(|rel| root.join(rel)));
        policy.read_only.extend(
            ["tests/oracle", "tests/acceptance", "tests/fixtures", "holdout", "veriport", "validation", "specs"]
                .map(|rel| root.join(rel)),
        );
    }
    policy
}

struct Runner<'a> {
    checks: &'a Checks,
    evidence: PathBuf,
    candidate: PathBuf,
    work: PathBuf,
    sandbox: Sandbox,
    strict: bool,
    /// 沙箱启动比直接启动多花的秒数，用到时才量。
    launch: std::cell::OnceCell<f64>,
}

impl Runner<'_> {
    /// Give a case its own read-only input mount, including only the scripts
    /// selected by its declaration. A script must be sealed before execution.
    fn stage_input(&self, case: &Case, source: &Path, mount: PathBuf, skip: &[PathBuf]) -> Result<PathBuf> {
        let helpers = case.shared_helpers()?;
        if helpers.is_empty() {
            stage_tree(source, &mount, skip)?;
            return Ok(mount);
        }
        let locked = crate::lock::load(&crate::Project { root: self.evidence.clone() })?;
        let input = mount.join("data");
        stage_tree(source, &input, skip)?;
        for rel in helpers {
            let hash = locked.evidence.get(&rel)
                .with_context(|| format!("{}: unsealed shared fixture helper {rel}", case.id))?;
            anyhow::ensure!(
                !self.checks.cases.iter().flat_map(Case::references).any(|r| r.eq_ignore_ascii_case(&rel)),
                "reference result cannot be a shared fixture helper: {rel}"
            );
            let path = crate::storage::check_path(&self.evidence, &rel)?;
            anyhow::ensure!(path.is_file(), "missing shared fixture helper {rel}");
            let dest = if rel.ends_with(".rs") {
                let dest = mount.join(&rel);
                fs::create_dir_all(dest.parent().context("missing helper directory")?)?;
                dest
            } else {
                mount.join(path.file_name().context("missing script name")?)
            };
            fs::copy(&path, &dest)?;
            anyhow::ensure!(crate::lock::hash_file(&dest)? == *hash, "changed shared fixture helper {rel}");
        }
        Ok(input)
    }

    fn policy(&self, network: bool) -> Policy {
        evidence_policy(&[&self.evidence], &self.work, network)
    }

    fn exec(&self, script: &str, network: bool, envs: &[(&str, &OsStr)], logs: &Path) -> Result<Run> {
        self.exec_in(&self.candidate, script, network, envs, logs, None)
    }

    fn exec_in(&self, dir: &Path, script: &str, network: bool, envs: &[(&str, &OsStr)], logs: &Path, input: Option<&Path>) -> Result<Run> {
        fs::create_dir_all(logs)?;
        let stderr_log = logs.join("stderr.log");
        let mut command = if self.strict {
            crate::isolation::evaluation(&self.candidate, logs, input, script, dir==self.evidence,self.sandbox==Sandbox::None)?
        } else {
            sandbox::command(self.sandbox, &self.policy(network), script)
        };
        command
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(File::create(logs.join("stdout.log"))?)
            .stderr(File::create(&stderr_log)?);
        for (key, value) in envs {
            command.env(key, value);
        }
        let started = Instant::now();
        let child = command.spawn().with_context(|| tf!("Cannot run: {script}", "无法执行：{script}"))?;
        let (code, peak_rss) = wait_with_usage(child)?;
        if self.strict { crate::isolation::verify_outputs(logs)?; }
        Ok(Run {
            ok: code == Some(0),
            code,
            seconds: started.elapsed().as_secs_f64(),
            peak_rss,
            stderr: tail(&stderr_log, 400),
        })
    }

    fn run_case(&self, case: &Case, label: &str, input: &Path, threads: u32) -> Result<Variant> {
        let dir = self.work.join(&case.id).join(label);
        let out = dir.join("out");
        fs::create_dir_all(&out)?;
        let trace = dir.join("trace.json");
        let helpers = case.shared_helpers()?;
        let mount = if helpers.is_empty() {
            input
        } else {
            input.parent().context("missing case input mount")?
        };
        // A separate candidate checkout has no tests/fixtures directory.
        // Rewrite only complete driver arguments, never substrings or paths
        // under the candidate's control. Preserve separators and newlines.
        let mut command = String::new();
        for part in case.run.split_inclusive(|c: char| c.is_ascii_whitespace()) {
            let word = part.trim_end_matches(|c: char| c.is_ascii_whitespace());
            let arg = checks::helper_argument(word);
            if arg.ends_with(".rs") && helpers.contains(arg) {
                command.push_str(&sh_quote(&mount.join(arg)));
                command.push_str(&part[word.trim_end_matches([';', '|', '&']).len()..]);
            } else {
                command.push_str(part);
            }
        }
        let script = command
            .replace("{bin}", &sh_quote(&self.candidate.join(&self.checks.candidate.bin)))
            .replace("{input}", &sh_quote(input))
            .replace("{out}", &sh_quote(&out))
            .replace("{threads}", &threads.to_string());
        let mut run = self.exec_in(&self.candidate, &script, false, &[(veriport_trace_env(), trace.as_os_str())], &dir, Some(mount))?;
        // 与 capture 保存参考软件的方式一致，验证清单可以直接比对这三个文件。
        let _ = fs::copy(dir.join("stdout.log"), out.join(STDOUT_FILE));
        let _ = fs::copy(dir.join("stderr.log"), out.join(STDERR_FILE));
        if let Some(code) = run.code {
            fs::write(out.join(EXIT_CODE_FILE), format!("{code}\n"))?;
        }
        run.ok = run.code == Some(case.exit_code);
        Ok(Variant { run, out, trace })
    }

    /// 沙箱启动比直接启动多花多少秒。采集参考结果时没有沙箱，比较用时要把这一段补给参考软件。
    fn launch_cost(&self) -> f64 {
        *self.launch.get_or_init(|| {
            if self.sandbox == Sandbox::None {
                return 0.0;
            }
            let policy = self.policy(false);
            let time = |sandbox: Sandbox| {
                let started = Instant::now();
                let ran = sandbox::command(sandbox, &policy, ":").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
                ran.is_ok_and(|status| status.success()).then(|| started.elapsed().as_secs_f64())
            };
            // 轮流跑，机器忙闲对两边的影响相同；取中间的一次。
            let (mut inside, mut outside): (Vec<f64>, Vec<f64>) = (0..LAUNCH_RUNS).filter_map(|_| Some((time(self.sandbox)?, time(Sandbox::None)?))).unzip();
            let middle = |times: &mut Vec<f64>| {
                times.sort_by(f64::total_cmp);
                times.get(times.len() / 2).copied().unwrap_or(0.0)
            };
            (middle(&mut inside) - middle(&mut outside)).max(0.0)
        })
    }

    fn reference_variant(&self, case: &Case, reference: &ReferenceRun, input: &Path, label: &str) -> Option<Variant> {
        if !crate::replay::allowed(reference,self.strict) {
            return None;
        }
        let dir = self.work.join(&case.id).join(label);
        let out = dir.join("out");
        fs::create_dir_all(&out).ok()?;
        let trace = dir.join("trace.json");
        let template=if reference.program_sha256.is_empty(){reference.command.clone()}else{
            crate::replay::script(&reference.command,self.strict).ok()?
        };
        let script = template.replace("{input}", &sh_quote(input)).replace("{out}", &sh_quote(&out));
        let run = self.exec_in(&self.evidence, &script, false, &[(veriport_trace_env(), trace.as_os_str())], &dir, Some(input)).ok()?;
        fs::copy(dir.join("stdout.log"), out.join(STDOUT_FILE)).ok()?;
        fs::copy(dir.join("stderr.log"), out.join(STDERR_FILE)).ok()?;
        fs::write(out.join(EXIT_CODE_FILE), format!("{}\n", run.code?)).ok()?;
        (run.code==Some(case.exit_code) && run.code==Some(reference.exit_code.unwrap_or(0))).then_some(Variant{run,out,trace})
    }

    /// A replay must match every sealed answer before its timing can count.
    fn rerun_reference(&self, case: &Case, reference: &ReferenceRun, input: &Path, label: &str) -> Option<(f64,u64)> {
        let Variant{run,out,trace}=self.reference_variant(case,reference,input,label)?;
        let captured = Path::new(&case.reference_run).parent()?;
        let same = run.code == Some(reference.exit_code.unwrap_or(0)) && run.code==Some(case.exit_code)
            && ((!self.strict && reference.program_sha256.is_empty()) || case.stages.is_empty() ||
                stages::first_divergence(&stages::load(&self.evidence.join(&case.stages)).ok()?, &stages::load(&trace).ok()?).is_none())
            && case.outputs.iter().enumerate().all(|(index, spec)| {
                let Ok(rel) = Path::new(&spec.oracle).strip_prefix(captured) else { return false };
                let lines = compare::read_lines(&out.join(rel)).map(|lines| compare::without_prefixes(lines, &spec.ignore_prefixes));
                match (self.oracle_lines(case, index), lines) {
                    (Ok(sealed), Ok(lines)) => compare::compare(spec.compare, spec.tolerance, &sealed, &lines).passed(),
                    _ => false,
                }
            });
        same.then_some((run.seconds,run.peak_rss))
    }

    fn compare_relation(&self,case:&Case,spec:&Metamorphic,base:&Path,variant:&Path,expected:Option<&Path>,reference_only:bool)->Comparison{
        let mut result=Comparison::default();
        for (i,output) in case.outputs.iter().enumerate(){
            let against_reference=spec.reference_outputs.contains(&output.path);
            let from_reference=|dir:&Path|->Option<Vec<String>>{
                let capture=Path::new(&case.reference_run).parent()?;
                let name=Path::new(&output.oracle).strip_prefix(capture).ok()?;
                let lines=compare::read_lines(&dir.join(name)).ok()?;
                Some(compare::without_prefixes(lines,&output.ignore_prefixes))
            };
            let lines=|dir:&Path|if reference_only {from_reference(dir)}else{self.output_lines(case,i,dir)};
            let a=if against_reference{expected.and_then(from_reference)}else{lines(base)};
            let b=lines(variant);
            let pair=match (a,b){
                (Some(a),Some(b)) if against_reference=>compare::compare(output.compare,output.tolerance,&a,&b),
                (Some(a),Some(b))=>relation(spec,output.compare,output.tolerance,&a,&b),
                _=>Comparison{total:1,matched:0,first_diff:Some(t!("missing output or unavailable reference replay","缺少输出或参考重放不可用").into())},
            };
            result.matched+=pair.matched;
            result.total+=pair.total;
            if let Some(diff)=pair.first_diff{
                result.first_diff.get_or_insert_with(||format!("{}: {diff}",output.path));
            }
        }
        result
    }

    /// 两边在同样条件下的用时：（实现，参考软件）。`times` 是实现已经跑过的几次。
    ///
    /// 实现在沙箱里跑，采集参考结果时没有沙箱，所以封存的用时要加上沙箱的启动开销。几毫秒的命令光加还不够：
    /// 采集那次可能是第一次启动，也可能是在另一台机器上，所以两边在这里轮流再跑几次。参考软件取封存的和
    /// 重跑的里最快的：重跑用的程序不在封存范围内，它变慢了不能让实现占便宜。
    fn paired_seconds(&self, case: &Case, input: &Path, mut times: Vec<f64>, reference: &ReferenceRun, recorded: f64) -> Result<(f64, f64)> {
        let mut theirs = recorded + self.launch_cost();
        if recorded < SHORT_SECONDS {
            for round in 0..TIMED_RUNS {
                let Some((seconds,_)) = self.rerun_reference(case, reference, input, &format!("reference{round}")) else { break };
                theirs = theirs.min(seconds);
                if times.len() < TIMED_RUNS {
                    let ours = self.run_case(case, &format!("timed{round}"), input, case.threads)?.run;
                    if ours.ok {
                        times.push(ours.seconds);
                    }
                }
            }
        }
        Ok((times.into_iter().fold(f64::INFINITY, f64::min), theirs))
    }

    fn oracle_lines(&self, case: &Case, index: usize) -> Result<Vec<String>> {
        let spec = &case.outputs[index];
        let path = self.evidence.join(&spec.oracle);
        let lines = compare::read_lines(&path)
            .with_context(|| tf!("Cannot read reference result {1} of case {0}", "用例 {0} 的参考结果 {1} 无法读取", case.id, spec.oracle))?;
        Ok(compare::without_prefixes(lines, &spec.ignore_prefixes))
    }

    fn output_lines(&self, case: &Case, index: usize, out: &Path) -> Option<Vec<String>> {
        let spec = &case.outputs[index];
        let lines = compare::read_lines(&out.join(&spec.path)).ok()?;
        Some(compare::without_prefixes(lines, &spec.ignore_prefixes))
    }

    /// 两次运行的全部输出两两比较，合并成一个结果。
    fn compare_runs(
        &self,
        case: &Case,
        base: &Path,
        other: &Path,
        relation: impl Fn(Compare, f64, &[String], &[String]) -> Comparison,
    ) -> Comparison {
        let mut total = Comparison::default();
        for (index, spec) in case.outputs.iter().enumerate() {
            let result = match (self.output_lines(case, index, base), self.output_lines(case, index, other)) {
                (Some(a), Some(b)) => {
                    let mut result = relation(spec.compare, spec.tolerance, &a, &b);
                    result.first_diff = result.first_diff.map(|diff| tf!("{}: {diff}", "{}：{diff}", spec.path));
                    result
                }
                (a, _) => Comparison {
                    matched: 0,
                    total: a.map_or(1, |lines| lines.len().max(1) as u64),
                    first_diff: Some(tf!("{}: no output file was produced", "{}：没有生成输出文件", spec.path)),
                },
            };
            total.matched += result.matched;
            total.total += result.total;
            total.first_diff = total.first_diff.or(result.first_diff);
        }
        total
    }
}

pub(crate) fn veriport_trace_env() -> &'static str {
    "VERIPORT_TRACE"
}

/// 评估一个用例，把结果追加到 `results`，把一致率和性能数据记入 `tally`。
fn evaluate_case(runner: &Runner, case: &Case, results: &mut Vec<CheckResult>, tally: &mut Tally) -> Result<()> {
    let holdout = case.is_holdout();
    let withheld = checks::withheld(&runner.evidence, &runner.checks.cases, case);
    let input = runner.stage_input(case, &runner.evidence.join(&case.input), runner.work.join(&case.id).join("input"), &withheld)?;
    let base = runner.run_case(case, "base", &input, case.threads)?;
    // Read the full public outputs, independently of differential filters and tolerances.
    for rule in &case.science {
        let spec = case.outputs.iter().find(|o| o.path == rule.output).context("missing science output")?;
        let reference = compare::read_lines(&crate::storage::check_path(&runner.evidence, &spec.oracle)?)?;
        let actual = base.run.ok.then(|| {
            let path = crate::storage::check_path(&base.out, &rule.output).ok()?;
            compare::read_lines(&path).ok()
        }).flatten();
        results.push(rule.result(case, &reference, actual.as_deref()));
    }
    let mut push = |layer: Layer, name: String, passed: bool, matched: u64, total: u64, stage: String, detail: String| {
        let (layer, name) = if holdout {
            // 留出层：按数据归类，名字里保留检查的种类；不带任何数据内容。
            (Layer::Holdout, names::holdout(layer, &name))
        } else {
            (layer, name)
        };
        let detail = if holdout { String::new() } else { detail };
        let stage = if holdout { String::new() } else { stage };
        results.push(CheckResult {
            case: case.id.clone(),
            milestone: case.milestone.clone(),
            layer,
            name,
            passed,
            matched,
            total,
            stage,
            detail,
            science: None,
        });
    };

    // 差分：每个输出与参考结果比较。
    for (index, spec) in case.outputs.iter().enumerate() {
        let expected = runner.oracle_lines(case, index)?;
        let result = if !base.run.ok {
            Comparison { matched: 0, total: expected.len().max(1) as u64, first_diff: Some(base.run.failure()) }
        } else {
            match runner.output_lines(case, index, &base.out) {
                Some(actual) => compare::compare(spec.compare, spec.tolerance, &expected, &actual),
                None => Comparison {
                    matched: 0,
                    total: expected.len().max(1) as u64,
                    first_diff: Some(t!("No output file was produced", "没有生成输出文件").to_string()),
                },
            }
        };
        tally.record(holdout, &result);
        push(
            Layer::Differential,
            spec.path.clone(),
            result.passed(),
            result.matched,
            result.total,
            String::new(),
            result.first_diff.unwrap_or_default(),
        );
    }
    if !base.run.ok {
        // 基准运行都没成功，后面的检查没有意义。
        return Ok(());
    }

    let mut reference_run = None;
    if !case.reference_run.is_empty() {
        let path = runner.evidence.join(&case.reference_run);
        let text = fs::read_to_string(&path).with_context(|| tf!("Cannot read {}", "无法读取 {}", case.reference_run))?;
        let reference: ReferenceRun =
            serde_json::from_str(&text).with_context(|| tf!("{} is malformed", "{} 格式错误", case.reference_run))?;
        reference_run = Some(reference);
    }
    // 新构建的程序第一次启动会慢（系统要校验它），所以声明了“重复运行”时用两次里较快的一次计时。
    let mut times = vec![base.run.seconds];
    let mut candidate_peak = base.run.peak_rss;

    let base_stages = stages::load(&base.trace).ok();

    // 阶段计数：与参考软件逐级核对，定位第一个出现分歧的阶段。
    if !case.stages.is_empty() {
        let expected = stages::load(&runner.evidence.join(&case.stages))
            .with_context(|| tf!("Cannot read the reference stage counts of case {}", "用例 {} 的参考阶段计数无法读取", case.id))?;
        let issue = match &base_stages {
            Some(actual) => stages::first_divergence(&expected, actual),
            None => Some(stages::StageIssue {
                stage: String::new(),
                detail: t!(
                    "The implementation did not write stage counts (it must use veriport-trace and honor VERIPORT_TRACE)",
                    "实现没有写出阶段计数（需要使用 veriport-trace 并响应 VERIPORT_TRACE）"
                )
                .to_string(),
            }),
        };
        let (stage, detail) = issue.clone().map(|i| (i.stage, i.detail)).unwrap_or_default();
        push(Layer::Differential, names::stage_counts().to_string(), issue.is_none(), 0, 0, stage, detail);
    }

    // 属性：不依赖参考结果、对任何输入都应成立的性质。
    for property in &case.properties {
        match property.as_str() {
            "conserved" => {
                let issue = match &base_stages {
                    Some(actual) => stages::conservation(actual),
                    None => Some(stages::StageIssue {
                        stage: String::new(),
                        detail: t!("The implementation did not write stage counts", "实现没有写出阶段计数").to_string(),
                    }),
                };
                let (stage, detail) = issue.clone().map(|i| (i.stage, i.detail)).unwrap_or_default();
                push(Layer::Property, names::conserved().to_string(), issue.is_none(), 0, 0, stage, detail);
            }
            "deterministic" | "thread-invariant" => {
                let (label, name, threads) = if property == "deterministic" {
                    ("again", names::deterministic().to_string(), case.threads)
                } else {
                    let other = if case.threads == 1 { 4 } else { 1 };
                    ("threads", names::thread_invariant(case.threads, other), other)
                };
                let other = runner.run_case(case, label, &input, threads)?;
                if other.run.ok && property == "deterministic" {
                    times.push(other.run.seconds);
                    candidate_peak = candidate_peak.max(other.run.peak_rss);
                }
                let result = if other.run.ok {
                    runner.compare_runs(case, &base.out, &other.out, compare::compare)
                } else {
                    Comparison { matched: 0, total: 1, first_diff: Some(other.run.failure()) }
                };
                push(
                    Layer::Property,
                    name,
                    result.passed(),
                    result.matched,
                    result.total,
                    String::new(),
                    result.first_diff.unwrap_or_default(),
                );
            }
            _ => {}
        }
    }

    if let Some(reference) = &reference_run {
        if runner.strict || !reference.program_sha256.is_empty() {
            // A duration or RSS from the capture host is not an evaluator measurement.
            // Explicitly replayable captures use the same paired measurements during
            // local trials, including the exact same sandbox on both sides.
            let mut reference_times=Vec::new();
            let mut peak=0;
            let mut ours=candidate_peak;
            // Pair the original run and deterministic repeats with as many
            // reference runs. Discard partial timings if any replay disagrees.
            let mut repeats=times.len();
            for round in 0..TIMED_RUNS {
                let Some((seconds,rss))=runner.rerun_reference(case,reference,&input,&format!("paired{round}")) else {break};
                if round==0 && seconds<SHORT_SECONDS {repeats=TIMED_RUNS;}
                if round>=times.len(){
                    let another=runner.run_case(case,&format!("paired-candidate{round}"),&input,case.threads)?;
                    if !another.run.ok || !runner.compare_runs(case,&base.out,&another.out,compare::compare).passed(){break}
                    times.push(another.run.seconds);
                    ours=ours.max(another.run.peak_rss);
                }
                reference_times.push(seconds);
                peak=peak.max(rss);
                if reference_times.len()==repeats {break}
            }
            if reference_times.len()==repeats && peak>0 && ours>0{
                tally.seconds.0+=times.into_iter().fold(f64::INFINITY,f64::min);
                tally.seconds.1+=reference_times.into_iter().fold(f64::INFINITY,f64::min);
                tally.peak.0=tally.peak.0.max(ours);
                tally.peak.1=tally.peak.1.max(peak);
            }else{
                tally.incomplete=true;
            }
        } else if (!reference.host.is_empty() && reference.host != crate::attest::hostname())
            || (!reference.platform.is_empty() && reference.platform != crate::proof::platform())
        {
            // Keep old outputs usable, but do not divide measurements from different machines.
            tally.incomplete = true;
        } else {
            if let Some(recorded) = reference.seconds.filter(|seconds| *seconds > 0.0) {
                let (ours, theirs) = runner.paired_seconds(case, &input, times, reference, recorded)?;
                tally.seconds.0 += ours;
                tally.seconds.1 += theirs;
            }
            tally.memory(base.run.peak_rss, reference);
        }
    }

    // 变形：输入做特定变换后，输出应满足已知的关系。
    for (index, spec) in case.metamorphic.iter().enumerate() {
        let label = format!("mm{index}");
        let variant_input = runner.stage_input(case, &input, runner.work.join(&case.id).join(format!("{label}-input")), &[PathBuf::from(&spec.file)])?;
        transform::apply(spec, &input.join(&spec.file), &variant_input.join(&spec.file))
            .with_context(|| tf!("Case {}: transform {} failed", "用例 {}：变换 {} 失败", case.id, spec.transform))?;
        let variant = runner.run_case(case, &label, &variant_input, case.threads)?;

        let mut stage = String::new();
        let result = if variant.run.ok {
            let expected=reference_run.as_ref().filter(|run|!spec.reference_outputs.is_empty() &&
                crate::replay::permitted(run)).and_then(|run|
                    runner.reference_variant(case,run,&variant_input,&format!("mm-ref{index}")));
            let result=runner.compare_relation(case,spec,&base.out,&variant.out,expected.as_ref().map(|v|v.out.as_path()),false);
            // 关系是“输出不变”时，两次运行的阶段计数也应相同，据此定位出问题的阶段。
            if !result.passed() && spec.expect == "same" {
                if let (Some(before), Ok(after)) = (&base_stages, stages::load(&variant.trace)) {
                    stage = stages::first_divergence(before, &after).map(|issue| issue.stage).unwrap_or_default();
                }
            }
            result
        } else {
            Comparison { matched: 0, total: 1, first_diff: Some(variant.run.failure()) }
        };
        push(
            Layer::Metamorphic,
            case.relation_name(spec),
            result.passed(),
            result.matched,
            result.total,
            stage,
            result.first_diff.unwrap_or_default(),
        );
    }
    Ok(())
}

fn relation(spec: &Metamorphic, mode: Compare, tolerance: f64, base: &[String], variant: &[String]) -> Comparison {
    if spec.expect == "scaled" {
        compare::compare_scaled(base, variant, spec.factor, &spec.keys)
    } else {
        compare::compare(mode, tolerance, base, variant)
    }
}

#[derive(Default)]
struct Tally {
    incomplete: bool,
    dev: (u64, u64),
    holdout: (u64, u64),
    seconds: (f64, f64),
    peak: (u64, u64),
}

impl Tally {
    fn record(&mut self, holdout: bool, result: &Comparison) {
        let slot = if holdout { &mut self.holdout } else { &mut self.dev };
        slot.0 += result.matched;
        slot.1 += result.total;
    }

    fn memory(&mut self, peak_rss: u64, reference: &ReferenceRun) {
        if let Some(peak) = reference.peak_rss_bytes.filter(|p| *p > 0) {
            self.peak.0 = self.peak.0.max(peak_rss);
            self.peak.1 = self.peak.1.max(peak);
        }
    }

    fn metrics(&self) -> EvalMetrics {
        let ratio = |(matched, total): (u64, u64)| (total > 0).then(|| matched as f64 / total as f64);
        EvalMetrics {
            dev_concordance: ratio(self.dev),
            dev_records: self.dev.1,
            holdout_concordance: ratio(self.holdout),
            holdout_records: self.holdout.1,
            time_ratio: (!self.incomplete && self.seconds.1 > 0.0).then(|| self.seconds.0 / self.seconds.1),
            memory_ratio: (!self.incomplete && self.peak.1 > 0).then(|| self.peak.0 as f64 / self.peak.1 as f64),
            reference_seconds: (!self.incomplete && self.seconds.1 > 0.0).then_some(self.seconds.1),
        }
    }
}

pub fn run(options: &EvalOptions) -> Result<EvalOutcome> {
    run_with_policy(options, false)
}

pub(crate) fn run_with_policy(options: &EvalOptions, strict: bool) -> Result<EvalOutcome> {
    if strict && options.sandbox=="none" {
        crate::isolation::probe_dedicated()?;
    }else if strict {
        anyhow::ensure!(sandbox::detect(&options.sandbox)?==Sandbox::Bubblewrap,
            "this evaluation policy requires an isolated Linux service");
        crate::isolation::probe()?;
    }
    let evidence = fs::canonicalize(&options.evidence)
        .with_context(|| tf!("Evidence directory does not exist: {}", "证据目录不存在：{}", options.evidence.display()))?;
    let candidate = fs::canonicalize(&options.candidate)
        .with_context(|| tf!("Implementation directory does not exist: {}", "实现目录不存在：{}", options.candidate.display()))?;
    let checks = checks::load(&evidence)?;
    if checks.cases.is_empty() {
        bail!("{}", tf!("No acceptance cases yet: the validator writes them under {} first", "还没有验证用例：先由验证 Agent 在 {} 下编写", checks::CASES_DIR));
    }
    if checks.candidate.bin.is_empty() {
        bail!("{}", tf!("{} does not set bin", "{} 没有填写 bin", checks::CANDIDATE_FILE));
    }

    let work = std::env::temp_dir().join(format!("veriport-eval-{}", crate::project::unique()));
    fs::create_dir_all(&work)?;
    let work = fs::canonicalize(&work)?;

    let runner = Runner {
        checks: &checks,
        evidence,
        candidate,
        work: work.clone(),
        sandbox: sandbox::detect(&options.sandbox)?,
        strict,
        launch: Default::default(),
    };
    let result = evaluate(&runner, options);
    if !options.keep_work {
        let _ = fs::remove_dir_all(&work);
    }
    result
}

fn evaluate(runner: &Runner, options: &EvalOptions) -> Result<EvalOutcome> {
    let checks = runner.checks;
    let mut outcome = EvalOutcome {
        sandbox: runner.sandbox.label().to_string(),
        ..Default::default()
    };
    let step = |name: &str, passed: bool, detail: String| CheckResult {
        case: String::new(),
        milestone: String::new(),
        layer: Layer::Unit,
        science: None,
        name: name.to_string(),
        passed,
        matched: 0,
        total: 0,
        stage: String::new(),
        detail,
    };

    // 构建可以联网（下载依赖），但同样读不到参考结果和留出数据。
    if !checks.candidate.build.is_empty() {
        let build = runner.exec(&checks.candidate.build, true, &[], &runner.work.join("_build"))?;
        if !build.ok {
            outcome.results.push(step(names::build(), false, build.failure()));
            return Ok(outcome);
        }
    }
    outcome.build_ok = true;
    if runner.strict { crate::storage::check_path(&runner.candidate, &checks.candidate.bin)?; }
    if !runner.candidate.join(&checks.candidate.bin).is_file() {
        outcome.build_ok = false;
        outcome.results.push(step(names::build(), false, tf!("{} not found after the build", "构建后没有找到 {}", checks.candidate.bin)));
        return Ok(outcome);
    }

    if !checks.candidate.unit.is_empty() {
        let unit = runner.exec(&checks.candidate.unit, true, &[], &runner.work.join("_unit"))?;
        let detail = if unit.ok { String::new() } else { unit.failure() };
        outcome.results.push(step(names::unit_tests(), unit.ok, detail));
    }

    let mut tally = Tally::default();
    for case in &checks.cases {
        if options.skip.contains(&case.milestone) {
            outcome.not_due += 1;
            continue;
        }
        let available = runner.evidence.join(&case.input).is_dir();
        if case.is_holdout() && (!options.include_holdout || !available) {
            outcome.holdout_skipped += 1;
            continue;
        }
        let result=evaluate_case(runner, case, &mut outcome.results, &mut tally);
        if runner.strict && case.is_holdout() && result.is_err(){
            bail!("private evaluation could not complete for {}",case.id);
        }
        result?;
        outcome.cases_run += 1;
    }
    outcome.metrics = tally.metrics();
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{with, Lang};

    fn key(lang: Lang, layer: Layer, holdout: bool, name: &dyn Fn() -> String) -> String {
        with(lang, || CheckResult {
            case: "c1".to_string(),
            milestone: String::new(),
            layer: if holdout { Layer::Holdout } else { layer },
            science: None,
            name: if holdout { names::holdout(layer, &name()) } else { name() },
            passed: false,
            matched: 0,
            total: 0,
            stage: String::new(),
            detail: String::new(),
        }
        .key())
    }

    #[test]
    fn names_in_signed_evaluations_stay_recognised() {
        assert_eq!(stable_name(Layer::Property, "record counts conserved across stages"), "各阶段记录数守恒");
    }

    #[test]
    fn stable_names_are_shown_in_either_language() {
        use crate::lang::{with, Lang};
        for (layer, english) in [
            (Layer::Unit, "unit tests"),
            (Layer::Differential, "stage counts"),
            (Layer::Differential, "dump/options.jsonl"),
            (Layer::Property, "record counts conserved across stages"),
            (Layer::Property, "1 and 4 threads give the same result"),
            (Layer::Metamorphic, "shuffle-lines (in.txt)"),
            (Layer::Holdout, "property repeated runs give the same result"),
        ] {
            let stable = stable_name(layer, english);
            assert_eq!(with(Lang::En, || shown_name(layer, &stable)), english);
            assert_eq!(with(Lang::Zh, || shown_name(layer, &stable)), stable);
        }
    }

    #[test]
    fn check_key_is_the_same_in_every_language() {
        let checks: Vec<(Layer, Box<dyn Fn() -> String>)> = vec![
            (Layer::Unit, Box::new(|| names::build().to_string())),
            (Layer::Unit, Box::new(|| names::unit_tests().to_string())),
            (Layer::Differential, Box::new(|| "out/calls (final).tsv".to_string())),
            (Layer::Differential, Box::new(|| names::stage_counts().to_string())),
            (Layer::Property, Box::new(|| names::conserved().to_string())),
            (Layer::Property, Box::new(|| names::deterministic().to_string())),
            (Layer::Property, Box::new(|| names::thread_invariant(1, 4))),
            (Layer::Metamorphic, Box::new(|| names::metamorphic("shuffle-records", "reads (1).fq"))),
        ];
        for (layer, name) in &checks {
            for holdout in [false, *layer != Layer::Unit] {
                let zh = key(Lang::Zh, *layer, holdout, name);
                assert_eq!(key(Lang::En, *layer, holdout, name), zh);
                // 中文名就是以前写进发现记录的名字，标识里原样保留。
                let written = with(Lang::Zh, || if holdout { names::holdout(*layer, &name()) } else { name() });
                assert!(zh.ends_with(&written), "{zh}");
            }
        }
        assert_eq!(key(Lang::En, Layer::Property, false, &|| names::thread_invariant(8, 1)), "c1/property/线程数 8 与 1 结果一致");
        assert_eq!(
            key(Lang::En, Layer::Metamorphic, true, &|| names::metamorphic("scale", "counts.tsv")),
            "c1/holdout/变形 scale（counts.tsv）"
        );
    }
}
