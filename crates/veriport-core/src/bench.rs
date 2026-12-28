//! 性能证据：基准。
//!
//! 五层验证回答“结果对不对”，这里回答“慢在哪、为什么慢、改了之后有没有变快”。
//! 性能 Agent 在 `benchmarks/benches/*.yaml` 声明基准：一条运行实现的命令，可选的基线命令
//! （参考软件、已有的更快实现），可选的输出校验。`veriport bench` 重复运行它们，记录用时、
//! 峰值内存、硬件计数器和各阶段用时，存成 `benchmarks/runs/` 下的一条记录，并与同一台机器上
//! 上一版代码的记录比较。
//!
//! 这些数字是证据，不是验收：计入报告结论的用时和内存倍数仍由评估器在评估方的机器上测量。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;
#[cfg(unix)]
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::checks::{self, Compare};
use crate::project::{Contract, Project};
use crate::{attest, compare, eval, stages};

/// 基准的声明所在的目录。
pub const BENCH_DIR: &str = "benchmarks/benches";
/// 基准记录所在的目录。
pub const RUNS_DIR: &str = "benchmarks/runs";

fn one() -> u64 {
    1
}
fn five() -> usize {
    5
}
fn default_timeout() -> f64 {
    600.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// 输出目录里的文件。
    pub path: String,
    /// 用来核对的文件，相对项目根目录，通常是已封存的参考结果。
    /// 留空表示与这次运行里参考软件基线（`reference: true`）的同名输出比。
    #[serde(default)]
    pub oracle: String,
    #[serde(default)]
    pub compare: Compare,
    #[serde(default)]
    pub tolerance: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
    pub name: String,
    /// 运行基线的命令，在项目根目录执行，可用 `{root}`、`{input}`、`{out}`、`{threads}`。
    pub run: String,
    /// 这条基线自己的重复次数和预热次数；不写时与基准相同。基线很慢时可以设成 1 和 0。
    #[serde(default)]
    pub repeat: Option<usize>,
    #[serde(default)]
    pub warmup: Option<u64>,
    /// 这条基线是不是契约里的参考软件。
    #[serde(default)]
    pub reference: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bench {
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// 这条基准针对哪个内核；空表示整个程序。
    #[serde(default)]
    pub kernel: String,
    /// 输入目录，相对项目根目录。不复制，直接使用。
    pub input: String,
    /// 运行实现的命令，在项目根目录执行，可用 `{bin}`、`{root}`、`{input}`、`{out}`、`{threads}`。
    /// 标准输出存为 `{out}/stdout.txt`，可以像普通输出文件一样校验。
    pub run: String,
    #[serde(default = "one")]
    pub threads: u64,
    /// 计入结果的运行次数。
    #[serde(default = "five")]
    pub repeat: usize,
    /// 不计入结果的预热次数。
    #[serde(default = "one")]
    pub warmup: u64,
    /// 单次运行的时限，秒。
    #[serde(default = "default_timeout")]
    pub timeout: f64,
    /// 校验实现的输出。基准不校验输出时，变快可能只是因为算错了。
    #[serde(default)]
    pub expect: Vec<Expect>,
    #[serde(default)]
    pub baselines: Vec<Baseline>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct BenchFile {
    benches: Vec<Bench>,
}

/// 读取全部基准声明。
pub fn load(root: &Path) -> Result<Vec<Bench>> {
    let dir = root.join(BENCH_DIR);
    let mut benches: Vec<Bench> = Vec::new();
    if !dir.is_dir() {
        return Ok(benches);
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "yaml" || ext == "yml"))
        .collect();
    files.sort();
    for path in files {
        let text = fs::read_to_string(&path)?;
        let file: BenchFile =
            serde_yaml_ng::from_str(&text).with_context(|| tf!("{} is malformed", "{} 格式错误", path.display()))?;
        for bench in file.benches {
            let ok = !bench.id.is_empty() && bench.id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
            if !ok {
                bail!("{}", tf!("{}: benchmark id \"{}\" may only use letters, digits, -, _ and .", "{}：基准编号 “{}” 只能用字母、数字、-、_、.", path.display(), bench.id));
            }
            if benches.iter().any(|other| other.id == bench.id) {
                bail!("{}", tf!("Duplicate benchmark id {}", "基准编号 {} 重复", bench.id));
            }
            if bench.repeat == 0 {
                bail!("{}", tf!("Benchmark {}: repeat must be at least 1", "基准 {}：repeat 至少为 1", bench.id));
            }
            benches.push(bench);
        }
    }
    Ok(benches)
}

/// 一次运行的硬件计数器。拿不到的项为空。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Counters {
    pub instructions: Option<u64>,
    pub cycles: Option<u64>,
    pub cache_references: Option<u64>,
    pub cache_misses: Option<u64>,
    pub branches: Option<u64>,
    pub branch_misses: Option<u64>,
    /// 用户态和内核态的 CPU 时间，秒。
    pub user_seconds: Option<f64>,
    pub sys_seconds: Option<f64>,
}

impl Counters {
    /// 每周期指令数。
    pub fn ipc(&self) -> Option<f64> {
        match (self.instructions, self.cycles) {
            (Some(instructions), Some(cycles)) if cycles > 0 => Some(instructions as f64 / cycles as f64),
            _ => None,
        }
    }

    /// 缓存未命中占缓存访问的比例。
    pub fn cache_miss_rate(&self) -> Option<f64> {
        match (self.cache_misses, self.cache_references) {
            (Some(misses), Some(references)) if references > 0 => Some(misses as f64 / references as f64),
            _ => None,
        }
    }

    /// 分支预测失败占分支的比例。
    pub fn branch_miss_rate(&self) -> Option<f64> {
        match (self.branch_misses, self.branches) {
            (Some(misses), Some(branches)) if branches > 0 => Some(misses as f64 / branches as f64),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StageTime {
    pub name: String,
    pub seconds: f64,
}

/// 一条命令（实现，或一条基线）重复运行的结果。计数器和阶段用时取自最快的那一次。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Series {
    pub name: String,
    /// 是不是契约里的参考软件。
    pub reference: bool,
    pub runs: usize,
    pub seconds_min: f64,
    pub seconds_median: f64,
    pub peak_rss_bytes: u64,
    pub counters: Counters,
    pub stages: Vec<StageTime>,
    /// 运行失败或超时的说明；为空表示全部成功。
    pub failed: String,
}

impl Series {
    pub fn ok(&self) -> bool {
        self.failed.is_empty() && self.runs > 0
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BenchResult {
    pub id: String,
    pub title: String,
    pub kernel: String,
    pub threads: u64,
    pub input: String,
    /// 输出校验：没有声明校验时为空。
    pub verified: Option<bool>,
    pub verify_detail: String,
    pub candidate: Series,
    pub baselines: Vec<Series>,
}

impl BenchResult {
    pub fn reference(&self) -> Option<&Series> {
        self.baselines.iter().find(|series| series.reference && series.ok())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Machine {
    pub host: String,
    pub os: String,
    pub arch: String,
    pub cpu: String,
    pub cores: usize,
    /// 与性能有关的指令集。
    pub features: Vec<String>,
    /// 硬件计数器的来源；空表示这台机器上拿不到。
    pub counters: String,
}

impl Machine {
    pub fn label(&self) -> String {
        let features = if self.features.is_empty() { String::new() } else { tf!(", {}", "，{}", self.features.join(" ")) };
        tf!("{} ({} {}{features}, {} cores)", "{}（{} {}{features}，{} 核）", self.cpu, self.os, self.arch, self.cores)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub version: u32,
    pub ran_at: String,
    /// 被测代码的指纹。
    pub candidate: String,
    pub machine: Machine,
    pub inputs: String,
    pub benches: Vec<BenchResult>,
}

/// 与同一台机器上一版代码的记录相比，一条基准的变化。
#[derive(Debug, Clone)]
pub struct Change {
    pub id: String,
    pub before: f64,
    pub after: f64,
    pub ipc_before: Option<f64>,
    pub ipc_after: Option<f64>,
}

impl Change {
    /// 用时变成了原来的多少倍。
    pub fn factor(&self) -> f64 {
        if self.before > 0.0 {
            self.after / self.before
        } else {
            1.0
        }
    }
}

fn shell_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CounterSource {
    None,
    /// macOS 的 `/usr/bin/time -l`：指令数、周期数、CPU 时间。
    TimeL,
    /// Linux 的 `perf stat`：另有缓存和分支。
    PerfStat,
}

impl CounterSource {
    fn detect() -> Self {
        if cfg!(target_os = "macos") && Path::new("/usr/bin/time").exists() {
            return CounterSource::TimeL;
        }
        if cfg!(target_os = "linux") {
            let works = Command::new("perf")
                .args(["stat", "-x,", "-o", "/dev/null", "-e", "instructions", "true"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if works {
                return CounterSource::PerfStat;
            }
        }
        CounterSource::None
    }

    fn label(self) -> &'static str {
        match self {
            CounterSource::None => "",
            CounterSource::TimeL => t!(
                "/usr/bin/time -l (instruction and cycle counts; no cache or branch counters)",
                "/usr/bin/time -l（指令数、周期数；没有缓存和分支计数）"
            ),
            CounterSource::PerfStat => "perf stat",
        }
    }
}

/// 这台机器的描述。
pub fn machine() -> Machine {
    let source = CounterSource::detect();
    let cpu = if cfg!(target_os = "macos") {
        shell_output("sysctl", &["-n", "machdep.cpu.brand_string"])
    } else {
        fs::read_to_string("/proc/cpuinfo").ok().and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("model name"))
                .and_then(|line| line.split(':').nth(1))
                .map(|name| name.trim().to_string())
        })
    };
    #[allow(unused_mut)]
    let mut features: Vec<String> = Vec::new();
    #[cfg(target_arch = "x86_64")]
    {
        for (name, present) in [
            ("sse4.2", std::arch::is_x86_feature_detected!("sse4.2")),
            ("avx2", std::arch::is_x86_feature_detected!("avx2")),
            ("bmi2", std::arch::is_x86_feature_detected!("bmi2")),
            ("avx512f", std::arch::is_x86_feature_detected!("avx512f")),
            ("avx512bw", std::arch::is_x86_feature_detected!("avx512bw")),
        ] {
            if present {
                features.push(name.to_string());
            }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        features.push("neon".to_string());
    }
    Machine {
        host: shell_output("hostname", &[]).unwrap_or_default(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu: cpu.unwrap_or_else(|| t!("unknown CPU", "未知 CPU").to_string()),
        cores: std::thread::available_parallelism().map_or(0, |n| n.get()),
        features,
        counters: source.label().to_string(),
    }
}

struct Timed {
    code: Option<i32>,
    timed_out: bool,
    seconds: f64,
    peak_rss: u64,
}

/// 运行一条命令：阻塞等待以免轮询影响计时，另起一个线程负责超时后结束整个进程组。
#[cfg(unix)]
fn run_timed(mut command: Command, stdout: &Path, stderr: &Path, timeout: f64) -> Result<Timed> {
    use std::os::unix::process::CommandExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};

    command.stdin(Stdio::null()).stdout(File::create(stdout)?).stderr(File::create(stderr)?);
    command.process_group(0);
    let started = Instant::now();
    let child = command.spawn().context(t!("Cannot start the benchmark command", "无法启动基准命令"))?;
    let pid = child.id() as libc::pid_t;
    let (done, wait) = mpsc::channel::<()>();
    let killed = Arc::new(AtomicBool::new(false));
    let flag = killed.clone();
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(Duration::from_secs_f64(timeout.max(0.1))).is_err() {
            flag.store(true, Ordering::SeqCst);
            // SAFETY: 只向刚才创建的进程组发信号。
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
    });
    let mut status: libc::c_int = 0;
    // SAFETY: rusage 是纯数据结构，全零是合法的初始值；wait4 只写入传入的两个指针。
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let reaped = unsafe { libc::wait4(pid, &mut status, 0, &mut usage) };
    let seconds = started.elapsed().as_secs_f64();
    let _ = done.send(());
    let _ = watchdog.join();
    if reaped < 0 {
        bail!("{}", tf!("Waiting for the benchmark command failed: {}", "等待基准命令失败：{}", std::io::Error::last_os_error()));
    }
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    Ok(Timed {
        code: libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status)),
        timed_out: killed.load(Ordering::SeqCst),
        seconds,
        peak_rss: usage.ru_maxrss.max(0) as u64 * unit,
    })
}

#[cfg(not(unix))]
fn run_timed(mut command: Command, stdout: &Path, stderr: &Path, _timeout: f64) -> Result<Timed> {
    command.stdin(Stdio::null()).stdout(File::create(stdout)?).stderr(File::create(stderr)?);
    let started = Instant::now();
    let status = command.status().context(t!("Cannot start the benchmark command", "无法启动基准命令"))?;
    Ok(Timed { code: status.code(), timed_out: false, seconds: started.elapsed().as_secs_f64(), peak_rss: 0 })
}

/// 解析 `/usr/bin/time -l` 追加在标准错误末尾的统计。
fn parse_time_l(stderr: &str) -> Counters {
    let mut counters = Counters::default();
    for line in stderr.lines().rev().take(40) {
        let line = line.trim();
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else { continue };
        let rest: Vec<&str> = words.collect();
        match rest.as_slice() {
            ["instructions", "retired"] => counters.instructions = first.parse().ok(),
            ["cycles", "elapsed"] => counters.cycles = first.parse().ok(),
            ["real", user, "user", sys, "sys"] => {
                counters.user_seconds = user.parse().ok();
                counters.sys_seconds = sys.parse().ok();
            }
            _ => {}
        }
    }
    counters
}

/// 解析 `perf stat -x,` 的输出：每行 `数值,单位,事件名,…`。
fn parse_perf_stat(text: &str) -> Counters {
    let mut counters = Counters::default();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(',').collect();
        if fields.len() < 3 {
            continue;
        }
        let Ok(value) = fields[0].trim().parse::<f64>() else { continue };
        let event = fields[2].trim().trim_end_matches(":u").trim_end_matches(":k");
        let count = Some(value as u64);
        match event {
            "instructions" => counters.instructions = count,
            "cycles" | "cpu-cycles" => counters.cycles = count,
            "cache-references" => counters.cache_references = count,
            "cache-misses" => counters.cache_misses = count,
            "branches" | "branch-instructions" => counters.branches = count,
            "branch-misses" => counters.branch_misses = count,
            "task-clock" => counters.user_seconds = Some(value / 1000.0),
            _ => {}
        }
    }
    counters
}

struct Sample {
    seconds: f64,
    peak_rss: u64,
    counters: Counters,
    stages: Vec<StageTime>,
    out: PathBuf,
}

struct Session<'a> {
    root: &'a Path,
    work: PathBuf,
    source: CounterSource,
    bin: String,
}

impl Session<'_> {
    /// 运行一条命令一次。失败时返回说明。
    fn once(&self, bench: &Bench, slot: &str, script: &str) -> Result<std::result::Result<Sample, String>> {
        let dir = self.work.join(&bench.id).join(slot);
        let out = dir.join("out");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&out)?;
        let trace = dir.join("stages.json");
        let perf_file = dir.join("perf.csv");
        let input = self.root.join(&bench.input);
        let script = script
            .replace("{bin}", &self.bin)
            .replace("{root}", &eval::sh_quote(self.root))
            .replace("{input}", &eval::sh_quote(&input))
            .replace("{out}", &eval::sh_quote(&out))
            .replace("{threads}", &bench.threads.to_string());
        let mut command = match self.source {
            CounterSource::TimeL => {
                let mut command = Command::new("/usr/bin/time");
                command.args(["-l", "sh", "-c", &script]);
                command
            }
            CounterSource::PerfStat => {
                let mut command = Command::new("perf");
                command
                    .args(["stat", "-x,", "-o"])
                    .arg(&perf_file)
                    .args(["-e", "cycles,instructions,cache-references,cache-misses,branches,branch-misses,task-clock"])
                    .args(["sh", "-c", &script]);
                command
            }
            CounterSource::None => {
                let mut command = crate::shell_command();
                command.args(["-c", &script]);
                command
            }
        };
        command.current_dir(self.root).env(eval::veriport_trace_env(), &trace);
        let stderr = dir.join("stderr.txt");
        let timed = run_timed(command, &out.join(eval::STDOUT_FILE), &stderr, bench.timeout)?;
        if timed.timed_out {
            return Ok(Err(tf!("exceeded the time limit of {} seconds", "超过 {} 秒的时限", bench.timeout)));
        }
        if timed.code != Some(0) {
            let code = timed.code.map_or(t!("killed by a signal", "被信号终止").to_string(), |code| tf!("exit code {code}", "退出码 {code}"));
            // time -l 的统计占了末尾二十来行，程序自己的报错在它前面。
            let text = fs::read_to_string(&stderr).unwrap_or_default();
            let own: Vec<&str> = text
                .lines()
                .filter(|line| self.source != CounterSource::TimeL || !line.starts_with("  "))
                .collect();
            let tail = own.iter().rev().take(3).rev().copied().collect::<Vec<_>>().join(" / ");
            return Ok(Err(format!("{code}{}", if tail.is_empty() { String::new() } else { tf!(": {tail}", "：{tail}") })));
        }
        let counters = match self.source {
            CounterSource::TimeL => parse_time_l(&fs::read_to_string(&stderr).unwrap_or_default()),
            CounterSource::PerfStat => parse_perf_stat(&fs::read_to_string(&perf_file).unwrap_or_default()),
            CounterSource::None => Counters::default(),
        };
        let stages = stages::load(&trace)
            .unwrap_or_default()
            .into_iter()
            .filter(|stage| stage.seconds > 0.0)
            .map(|stage| StageTime { name: stage.name, seconds: stage.seconds })
            .collect();
        Ok(Ok(Sample { seconds: timed.seconds, peak_rss: timed.peak_rss, counters, stages, out }))
    }

    /// 预热后重复运行，汇总成一个序列；同时返回最快那次的输出目录。
    fn series(
        &self,
        bench: &Bench,
        slot: &str,
        name: &str,
        reference: bool,
        script: &str,
        repeat: usize,
        warmup: u64,
    ) -> Result<(Series, Option<PathBuf>)> {
        let mut series = Series { name: name.to_string(), reference, ..Default::default() };
        let mut samples: Vec<Sample> = Vec::new();
        for round in 0..(warmup as usize + repeat) {
            // 每次运行用各自的目录，最快那次的输出留到校验时还在。
            match self.once(bench, &format!("{slot}-{round}"), script)? {
                Ok(sample) if round >= warmup as usize => samples.push(sample),
                Ok(_) => {}
                Err(reason) => {
                    series.failed = reason;
                    return Ok((series, None));
                }
            }
        }
        let mut times: Vec<f64> = samples.iter().map(|sample| sample.seconds).collect();
        times.sort_by(|a, b| a.total_cmp(b));
        series.runs = samples.len();
        series.seconds_min = times[0];
        series.seconds_median = times[times.len() / 2];
        series.peak_rss_bytes = samples.iter().map(|sample| sample.peak_rss).max().unwrap_or(0);
        let best = samples.into_iter().min_by(|a, b| a.seconds.total_cmp(&b.seconds)).expect(t!("at least one run", "至少运行一次"));
        series.counters = best.counters;
        series.stages = best.stages;
        Ok((series, Some(best.out)))
    }
}

fn verify(root: &Path, bench: &Bench, out: &Path, reference_out: Option<&Path>) -> (Option<bool>, String) {
    if bench.expect.is_empty() {
        return (None, String::new());
    }
    for expect in &bench.expect {
        let (oracle, label) = if expect.oracle.is_empty() {
            match reference_out {
                Some(dir) => (dir.join(&expect.path), tf!("{} from this run of the reference software", "参考软件这次运行的 {}", expect.path)),
                None => return (Some(false), t!(
                    "expect names no oracle, and there is no successful reference software baseline to compare against",
                    "expect 没有写 oracle，也没有跑成功的参考软件基线可比"
                )
                .to_string()),
            }
        } else {
            (root.join(&expect.oracle), expect.oracle.clone())
        };
        let want = match compare::read_lines(&oracle) {
            Ok(lines) => lines,
            Err(_) => return (Some(false), tf!("cannot read the file to verify against: {label}", "核对用的文件读不到：{label}")),
        };
        let got = match compare::read_lines(&out.join(&expect.path)) {
            Ok(lines) => lines,
            Err(_) => return (Some(false), tf!("the implementation did not produce {}", "实现没有生成 {}", expect.path)),
        };
        let result = compare::compare(expect.compare, expect.tolerance, &want, &got);
        if !result.passed() {
            return (Some(false), tf!(
                "{} differs from {}",
                "{} 与{}不一致",
                expect.path,
                if expect.oracle.is_empty() {
                    t!("the output of this run of the reference software", "参考软件这次运行的输出").to_string()
                } else {
                    tf!("{label}", " {label} ")
                }
            ));
        }
    }
    (Some(true), String::new())
}

pub struct Options<'a> {
    pub root: &'a Path,
    /// 只运行这些基准；空表示全部。
    pub only: &'a [String],
    /// 覆盖每条基准声明的重复次数。
    pub repeat: Option<usize>,
    /// 不运行基线，只测实现。
    pub skip_baselines: bool,
    pub keep_work: bool,
    pub progress: &'a mut dyn FnMut(&BenchResult),
}

/// 构建实现，运行基准，保存记录。
pub fn run(options: Options) -> Result<Record> {
    let project = Project::discover(options.root)?;
    if crate::environment::route(&project.root)?.development()?.is_some() {
        return crate::jobs::bench(&project,options);
    }
    run_here(options)
}

pub(crate) fn fingerprint(project:&Project)->Result<String>{
    let root=&project.root;
    let mut names=std::collections::BTreeSet::new();
    if project.path(BENCH_DIR).exists(){names.extend(crate::inputs::tree(root,BENCH_DIR)?);}
    if project.path(checks::CANDIDATE_FILE).exists(){names.insert(checks::CANDIDATE_FILE.to_owned());}
    for bench in load(root)? {
        names.extend(crate::inputs::tree(root,&bench.input)?);
        names.extend(bench.expect.into_iter().map(|item|item.oracle).filter(|s|!s.is_empty()));
    }
    let mut values=BTreeMap::new();
    for path in names{
        values.insert(path.clone(),crate::lock::hash_file(&crate::storage::check_path(root,&path)?)?);
    }
    Ok(crate::lock::hash_bytes(&serde_json::to_vec(&values)?))
}

pub(crate) fn run_here(options: Options) -> Result<Record> {
    let project = Project::discover(options.root)?;
    let root = project.root.clone();
    let all = load(&root)?;
    if all.is_empty() {
        bail!("{}", tf!("No benchmarks yet: declare them under {BENCH_DIR}/ (see benchmarks/README.md for the format)", "还没有基准：在 {BENCH_DIR}/ 下声明（写法见 benchmarks/README.md）"));
    }
    if let Some(unknown) = options.only.iter().find(|id| !all.iter().any(|bench| &bench.id == *id)) {
        bail!("{}", tf!("No benchmark {unknown}", "没有基准 {unknown}"));
    }
    let checks = checks::load(&root)?;
    if checks.candidate.bin.is_empty() {
        bail!("{}", t!("tests/acceptance/candidate.yaml does not yet say how to build and run the implementation", "tests/acceptance/candidate.yaml 还没有写明怎么构建和运行实现"));
    }
    let candidate = attest::candidate_hash(&root, &checks.candidate.sources)?;
    let inputs = fingerprint(&project)?;
    if !checks.candidate.build.is_empty() {
        let status = crate::shell_command()
            .args(["-c", &checks.candidate.build])
            .current_dir(&root)
            .stdin(Stdio::null())
            .status()
            .context(t!("Cannot run the build command", "无法执行构建命令"))?;
        if !status.success() {
            bail!("{}", tf!("Build failed: {}", "构建失败：{}", checks.candidate.build));
        }
    }
    let bin = root.join(&checks.candidate.bin);
    if !bin.is_file() {
        bail!("{}", tf!("{} not found after the build", "构建之后没有找到 {}", checks.candidate.bin));
    }
    let stamp = chrono::Local::now().format("%Y%m%d%H%M%S").to_string();
    let work = std::env::temp_dir().join(format!("veriport-bench-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&work)?;
    let session = Session { root: &root, work: fs::canonicalize(&work)?, source: CounterSource::detect(), bin: eval::sh_quote(&bin) };

    let mut record = Record {
        version: 2,
        inputs,
        ran_at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        candidate,
        machine: machine(),
        benches: Vec::new(),
    };
    let outcome = (|| -> Result<()> {
        for bench in all.iter().filter(|bench| options.only.is_empty() || options.only.contains(&bench.id)) {
            if !root.join(&bench.input).exists() {
                bail!("{}", tf!("Benchmark {}: input {} does not exist", "基准 {}：输入 {} 不存在", bench.id, bench.input));
            }
            let repeat = options.repeat.unwrap_or(bench.repeat).max(1);
            let (candidate, out) = session.series(bench, "candidate", t!("implementation", "实现"), false, &bench.run, repeat, bench.warmup)?;
            let mut baselines = Vec::new();
            let mut reference_out: Option<PathBuf> = None;
            if !options.skip_baselines {
                for (index, baseline) in bench.baselines.iter().enumerate() {
                    let slot = format!("baseline{index}");
                    let (series, baseline_out) = session.series(
                        bench,
                        &slot,
                        &baseline.name,
                        baseline.reference,
                        &baseline.run,
                        baseline.repeat.unwrap_or(repeat).max(1),
                        baseline.warmup.unwrap_or(bench.warmup),
                    )?;
                    if baseline.reference && reference_out.is_none() {
                        reference_out = baseline_out;
                    }
                    baselines.push(series);
                }
            }
            let (verified, verify_detail) = match &out {
                Some(out) => verify(&root, bench, out, reference_out.as_deref()),
                None => (None, String::new()),
            };
            let result = BenchResult {
                id: bench.id.clone(),
                title: bench.title.clone(),
                kernel: bench.kernel.clone(),
                threads: bench.threads,
                input: bench.input.clone(),
                verified,
                verify_detail,
                candidate,
                baselines,
            };
            (options.progress)(&result);
            record.benches.push(result);
        }
        Ok(())
    })();
    if !options.keep_work {
        let _ = fs::remove_dir_all(&work);
    }
    outcome?;

    save(&project,&record)?;
    Ok(record)
}

pub(crate) fn save(project:&Project,record:&Record)->Result<()> {
    let dir=project.path(RUNS_DIR);
    let stamp=chrono::Local::now().format("%Y%m%d%H%M%S%f");
    let short:String=record.candidate.chars().take(12).collect();
    crate::storage::atomic(&dir.join(format!("{stamp}-{short}.json")),&serde_json::to_vec_pretty(&record)?)
}

/// 全部基准记录，按时间先后。
pub fn load_records(project: &Project) -> Vec<Record> {
    let dir = project.path(RUNS_DIR);
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map(|entries| entries.filter_map(|entry| entry.ok().map(|entry| entry.path())).collect())
        .unwrap_or_default();
    files.retain(|path| path.extension().is_some_and(|ext| ext == "json"));
    files.sort();
    files
        .into_iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .filter_map(|text| serde_json::from_str::<Record>(&text).ok())
        .collect()
}

/// 报告采信的性能证据：每条基准取针对当前代码的最近一次结果；当前代码没有测过的，取最近一次并标为过期。
#[derive(Debug, Clone, Default)]
pub struct Evidence {
    pub machine: Machine,
    /// 基准结果，以及它是不是旧代码的。
    pub benches: Vec<(BenchResult, bool)>,
    /// 与上一版代码相比的变化。
    pub changes: Vec<Change>,
}

impl Evidence {
    pub fn stale(&self) -> bool {
        self.benches.iter().any(|(_, stale)| *stale)
    }
}

pub fn evidence(project: &Project, candidate: &str) -> Option<Evidence> {
    let records = load_records(project);
    let latest = records.last()?;
    let machine = latest.machine.clone();
    // 只在同一台机器的记录之间比较。
    let inputs = fingerprint(project).ok();
    let matches = |record:&Record| record.version<2 || inputs.as_ref()==Some(&record.inputs);
    let same: Vec<&Record> = records.iter().filter(|record| record.machine.cpu == machine.cpu
        && record.machine.host == machine.host && record.machine.os == machine.os && record.machine.arch == machine.arch
        && record.machine.cores == machine.cores && record.machine.features == machine.features).collect();
    let mut newest: BTreeMap<String, (&Record, &BenchResult)> = BTreeMap::new();
    let mut current: BTreeMap<String, (&Record, &BenchResult)> = BTreeMap::new();
    for record in &same {
        for bench in &record.benches {
            newest.insert(bench.id.clone(), (record, bench));
            if record.candidate == candidate && matches(record) {
                current.insert(bench.id.clone(), (record, bench));
            }
        }
    }
    let mut benches = Vec::new();
    let mut changes = Vec::new();
    for (id, (_, bench)) in &newest {
        let (used, stale) = match current.get(id) {
            Some((_, bench)) => (*bench, false),
            None => (*bench, true),
        };
        benches.push((used.clone(), stale));
        if stale || !used.candidate.ok() {
            continue;
        }
        // 上一版代码在这条基准上最近的一次成功结果。
        let before = same
            .iter()
            .rev()
            .filter(|record| record.candidate != candidate && matches(record))
            .find_map(|record| record.benches.iter().find(|other| &other.id == id && other.candidate.ok()));
        if let Some(before) = before {
            changes.push(Change {
                id: id.clone(),
                before: before.candidate.seconds_min,
                after: used.candidate.seconds_min,
                ipc_before: before.candidate.counters.ipc(),
                ipc_after: used.candidate.counters.ipc(),
            });
        }
    }
    Some(Evidence { machine, benches, changes })
}

fn times(value: f64) -> String {
    if value >= 10.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

/// 根据性能证据给出的提示。只陈述数字能支持的事，判断留给性能 Agent 和研究者。
pub fn hints(evidence: Option<&Evidence>, contract: &Contract, measured_time_ratio: Option<f64>) -> Vec<String> {
    let mut hints = Vec::new();
    let Some(evidence) = evidence else {
        if measured_time_ratio.is_some_and(|ratio| ratio > contract.acceptance.time_ratio) {
            hints.push(
                t!(
                    "Run time misses the contract target and there is no benchmark record yet: declare benchmarks and run veriport bench to find out which stage the time goes to before touching the code.",
                    "用时没有达到契约目标，而且还没有任何基准记录：先声明基准并运行 veriport bench，弄清时间花在哪个阶段，再动代码。"
                )
                .to_string(),
            );
        } else {
            hints.push(
                t!(
                    "No benchmark record yet (veriport bench). The time ratio in the report is a single overall number and cannot say where the time goes.",
                    "还没有基准记录（veriport bench）。报告里的用时倍数只有一个整体数字，说不清时间花在哪。"
                )
                .to_string(),
            );
        }
        return hints;
    };
    if evidence.stale() {
        hints.push(
            t!(
                "Some benchmarks were measured on old code; rerun veriport bench after the code changes.",
                "部分基准是在旧代码上测的，代码改动之后需要重新运行 veriport bench。"
            )
            .to_string(),
        );
    }
    if evidence.machine.counters.is_empty() {
        hints.push(
            t!(
                "Hardware counters are not available on this machine, so it cannot tell whether the slowness comes from waiting on memory or from doing more work. Measure again on a Linux machine with perf.",
                "这台机器上拿不到硬件计数器，无法判断慢的原因是等内存还是算得多。请在装有 perf 的 Linux 机器上重测。"
            )
            .to_string(),
        );
    } else if !evidence.benches.iter().any(|(bench, _)| bench.candidate.counters.cache_misses.is_some()) {
        hints.push(
            t!(
                "This machine only provides instruction and cycle counts, with no cache-miss or branch-prediction counters: when IPC is low it cannot confirm whether the code is waiting on memory. Measure again on a Linux machine with perf.",
                "这台机器只能拿到指令数和周期数，没有缓存未命中和分支预测的计数：IPC 偏低时无法确认是不是在等内存。请在装有 perf 的 Linux 机器上重测。"
            )
            .to_string(),
        );
    }
    let platform = &contract.performance.platform;
    if !platform.is_empty() {
        let lowered = platform.to_lowercase();
        let machine = &evidence.machine;
        let x86 = ["x86", "amd64", "avx", "sse", "intel"].iter().any(|word| lowered.contains(word));
        let arm = ["arm", "aarch64", "neon", "apple"].iter().any(|word| lowered.contains(word));
        if (x86 && machine.arch != "x86_64") || (arm && !x86 && machine.arch != "aarch64") {
            hints.push(tf!(
                "The contract's target platform is \"{platform}\" but the benchmarks were measured on {}: the instruction sets differ, so the conclusions here may not hold on the target platform.",
                "契约的目标平台是“{platform}”，基准是在 {} 上测的：指令集不同，这里的结论到目标平台上可能不成立。",
                machine.label()
            ));
        }
    }
    for (bench, _) in &evidence.benches {
        let name = if bench.kernel.is_empty() {
            tf!("Benchmark {}", "基准 {}", bench.id)
        } else {
            tf!("Benchmark {} (kernel {})", "基准 {}（内核 {}）", bench.id, bench.kernel)
        };
        let candidate = &bench.candidate;
        if !candidate.ok() {
            hints.push(tf!("{name}: the implementation did not finish ({}).", "{name}：实现没有跑完（{}）。", candidate.failed));
            continue;
        }
        if bench.verified == Some(false) {
            hints.push(tf!(
                "{name}: output verification failed ({}); the timing of this benchmark cannot be trusted.",
                "{name}：输出校验没有通过（{}），这条基准的用时不能采信。",
                bench.verify_detail
            ));
            continue;
        }
        if bench.verified.is_none() {
            hints.push(tf!(
                "{name}: no output verification (expect) is declared; a speedup could also come from wrong results.",
                "{name}：没有声明输出校验（expect），变快也可能是因为算错了。"
            ));
        }
        for baseline in bench.baselines.iter().filter(|series| series.ok()) {
            let ratio = candidate.seconds_min / baseline.seconds_min;
            if ratio > 1.05 {
                hints.push(tf!(
                    "{name}: the implementation is slower than {}, taking {}x its time ({:.3} s vs {:.3} s).",
                    "{name}：实现比 {} 慢，用时是它的 {} 倍（{:.3} 秒对 {:.3} 秒）。",
                    baseline.name,
                    times(ratio),
                    candidate.seconds_min,
                    baseline.seconds_min
                ));
                if let (Some(mine), Some(theirs)) = (candidate.counters.instructions, baseline.counters.instructions) {
                    let work = mine as f64 / theirs as f64;
                    match (candidate.counters.ipc(), baseline.counters.ipc()) {
                        (Some(a), Some(b)) if work < 1.2 && a < b * 0.8 => hints.push(tf!(
                            "{name}: the instruction count is close to that of {} ({}x), but IPC is only {a:.2} (theirs {b:.2}). The same number of instructions runs slower, so it is waiting: check memory access (cache misses) first, then branch prediction.",
                            "{name}：指令数与 {} 相近（{} 倍），但 IPC 只有 {a:.2}（对方 {b:.2}）。同样多的指令跑得慢，是在等：先查内存访问（缓存未命中），再查分支预测。",
                            baseline.name,
                            times(work)
                        )),
                        _ if work >= 1.2 => hints.push(tf!(
                            "{name}: it executes {1}x the instructions of {0}. It does more work: check whether the algorithm and data structures match theirs first, then SIMD.",
                            "{name}：执行的指令数是 {0} 的 {1} 倍。多做了工作：先看算法和数据结构是否与对方一致，再看 SIMD。",
                            baseline.name,
                            times(work)
                        )),
                        _ => {}
                    }
                }
            }
        }
        let total: f64 = candidate.stages.iter().map(|stage| stage.seconds).sum();
        if total > 0.0 {
            if let Some(top) = candidate.stages.iter().max_by(|a, b| a.seconds.total_cmp(&b.seconds)) {
                let share = top.seconds / total;
                if share >= 0.4 && candidate.stages.len() > 1 {
                    hints.push(tf!(
                        "{name}: stage {} takes {:.0}% of the summed stage time, so start optimizing here; if it has no kernel benchmark of its own yet, add one first.",
                        "{name}：阶段 {} 占各阶段用时之和的 {:.0}%，优化先从这里开始；它还没有单独的内核基准时先补一个。",
                        top.name,
                        share * 100.0
                    ));
                }
            }
        } else if bench.kernel.is_empty() {
            hints.push(tf!(
                "{name}: the implementation does not report per-stage time (Stage::time in veriport-trace); only the total time is known.",
                "{name}：实现没有报告各阶段的用时（veriport-trace 的 Stage::time），只知道总用时。"
            ));
        }
        if let Some(rate) = candidate.counters.cache_miss_rate() {
            if rate > 0.2 {
                hints.push(tf!(
                    "{name}: cache miss rate {:.0}%, which means waiting on memory. The remedy is to change the data layout, interleave independent lookups and prefetch ahead.",
                    "{name}：缓存未命中率 {:.0}%，属于等内存。办法是改数据布局，并把独立的查询交错进行、提前预取。",
                    rate * 100.0
                ));
            }
        }
        if let Some(rate) = candidate.counters.branch_miss_rate() {
            if rate > 0.05 {
                hints.push(tf!(
                    "{name}: branch misprediction rate {:.1}%; the hot loop has branches that are hard to predict.",
                    "{name}：分支预测失败率 {:.1}%，热循环里有难以预测的分支。",
                    rate * 100.0
                ));
            }
        }
    }
    for change in &evidence.changes {
        let factor = change.factor();
        if factor > 1.1 {
            hints.push(tf!(
                "Benchmark {}: slower than the previous version of the code, time went from {:.3} s to {:.3} s.",
                "基准 {}：比上一版代码慢了，用时从 {:.3} 秒变为 {:.3} 秒。",
                change.id, change.before, change.after
            ));
        }
    }
    hints
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_time_l() {
        let text = "程序自己的输出\n        0.04 real         0.03 user         0.01 sys\n             1507328  maximum resident set size\n          1381264654  instructions retired\n           181484450  cycles elapsed\n             1196296  peak memory footprint\n";
        let counters = parse_time_l(text);
        assert_eq!(counters.instructions, Some(1381264654));
        assert_eq!(counters.cycles, Some(181484450));
        assert_eq!(counters.user_seconds, Some(0.03));
        assert!((counters.ipc().unwrap() - 7.61).abs() < 0.01);
    }

    #[test]
    fn parses_perf_stat() {
        let text = "# started on Wed\n\n1200000,,cycles:u,1000,100.00,,\n3000000,,instructions:u,1000,100.00,2.50,insn per cycle\n5000,,cache-references:u,1000,100.00,,\n1500,,cache-misses:u,1000,100.00,30.0,of all cache refs\n<not supported>,,branches:u,0,100.00,,\n12.5,msec,task-clock:u,12500000,100.00,,\n";
        let counters = parse_perf_stat(text);
        assert_eq!(counters.cycles, Some(1200000));
        assert_eq!(counters.instructions, Some(3000000));
        assert_eq!(counters.branches, None);
        assert!((counters.cache_miss_rate().unwrap() - 0.3).abs() < 1e-9);
        assert!((counters.ipc().unwrap() - 2.5).abs() < 1e-9);
    }
}
