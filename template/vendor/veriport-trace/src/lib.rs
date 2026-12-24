//! 阶段计数：让程序说清楚每个处理阶段读进多少条记录、输出多少条、因为什么原因丢弃了多少条。
//!
//! 评估器运行程序时会设置环境变量 `VERIPORT_TRACE=<文件路径>`，程序结束时把计数写到这个文件，
//! 评估器再拿它和参考软件的阶段计数逐级比较，找到第一个出现分歧的阶段。
//! 没有设置这个环境变量时，计数照常进行，只是不写文件。
//!
//! ```
//! let trace = veriport_trace::Trace::from_env();
//! let read = trace.stage("read");
//! let filter = trace.stage("filter");
//! for record in ["ACGT", "AC"] {
//!     read.input(1);
//!     read.output(1);
//!     filter.input(1);
//!     if record.len() < 3 {
//!         filter.dropped("too_short", 1);
//!     } else {
//!         filter.output(1);
//!     }
//! }
//! trace.finish().unwrap();
//! ```
//!
//! 阶段还可以计时，用来回答“时间花在哪个阶段”：
//!
//! ```
//! let trace = veriport_trace::Trace::from_env();
//! let align = trace.stage("align");
//! let batch = vec![1u64, 2, 3];
//! // 给一整批记录计时。不要给单条记录计时：读两次时钟的开销会比处理一条记录还大。
//! let total: u64 = align.time(|| batch.iter().sum());
//! assert_eq!(total, 6);
//! ```
//!
//! 多个线程同时在一个阶段里工作时，各线程的用时相加，所以阶段用时之和可以大于程序的总用时。
//!
//! 约定：每个阶段应满足 `input == output + 各原因丢弃之和`，相邻阶段应满足上一级的
//! `output` 等于下一级的 `input`。一条记录会展开成多条的阶段用 [`Trace::expanding_stage`] 声明。

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 评估器通过这个环境变量告诉程序把阶段计数写到哪里。
pub const ENV: &str = "VERIPORT_TRACE";

struct Inner {
    name: String,
    expanding: bool,
    input: AtomicU64,
    output: AtomicU64,
    nanos: AtomicU64,
    dropped: Mutex<BTreeMap<String, u64>>,
}

/// 一个处理阶段的计数器。可以克隆，可以跨线程使用。
#[derive(Clone)]
pub struct Stage(Arc<Inner>);

impl Stage {
    /// 进入这个阶段的记录数。
    pub fn input(&self, n: u64) {
        self.0.input.fetch_add(n, Ordering::Relaxed);
    }

    /// 离开这个阶段、交给下一阶段的记录数。
    pub fn output(&self, n: u64) {
        self.0.output.fetch_add(n, Ordering::Relaxed);
    }

    /// 给一段代码计时，计入这个阶段。按批调用，不要按单条记录调用。
    pub fn time<R>(&self, work: impl FnOnce() -> R) -> R {
        let _timer = self.timer();
        work()
    }

    /// 开始计时，返回的守卫析构时把经过的时间计入这个阶段。
    pub fn timer(&self) -> Timer {
        Timer { stage: self.clone(), started: std::time::Instant::now() }
    }

    /// 直接计入一段已经量好的时间。
    pub fn add_time(&self, elapsed: std::time::Duration) {
        self.0.nanos.fetch_add(elapsed.as_nanos().min(u64::MAX as u128) as u64, Ordering::Relaxed);
    }

    /// 在这个阶段被丢弃的记录数，按原因分别统计。
    pub fn dropped(&self, reason: &str, n: u64) {
        let mut dropped = self.0.dropped.lock().unwrap_or_else(|e| e.into_inner());
        *dropped.entry(reason.to_string()).or_insert(0) += n;
    }
}

/// [`Stage::timer`] 返回的守卫。
pub struct Timer {
    stage: Stage,
    started: std::time::Instant,
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stage.add_time(self.started.elapsed());
    }
}

/// 一次运行的全部阶段。阶段按首次创建的顺序输出。
pub struct Trace {
    path: Option<PathBuf>,
    stages: Mutex<Vec<Arc<Inner>>>,
    written: AtomicBool,
}

impl Trace {
    /// 读取 `VERIPORT_TRACE`。未设置时仍可计数，只是 [`Trace::finish`] 不写文件。
    pub fn from_env() -> Self {
        Self::to(std::env::var_os(ENV).map(PathBuf::from))
    }

    pub fn to(path: Option<PathBuf>) -> Self {
        Self {
            path,
            stages: Mutex::new(Vec::new()),
            written: AtomicBool::new(false),
        }
    }

    /// 取得名为 `name` 的阶段；同名阶段返回同一个计数器。
    pub fn stage(&self, name: &str) -> Stage {
        self.get(name, false)
    }

    /// 一条输入会产生多条输出的阶段（例如一条 read 产生多个比对），不参与守恒检查。
    pub fn expanding_stage(&self, name: &str) -> Stage {
        self.get(name, true)
    }

    fn get(&self, name: &str, expanding: bool) -> Stage {
        let mut stages = self.stages.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = stages.iter().find(|stage| stage.name == name) {
            return Stage(existing.clone());
        }
        let inner = Arc::new(Inner {
            name: name.to_string(),
            expanding,
            input: AtomicU64::new(0),
            output: AtomicU64::new(0),
            nanos: AtomicU64::new(0),
            dropped: Mutex::new(BTreeMap::new()),
        });
        stages.push(inner.clone());
        Stage(inner)
    }

    /// 当前计数的 JSON 文本。
    pub fn to_json(&self) -> String {
        let stages = self.stages.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = String::from("{\"stages\":[");
        for (index, stage) in stages.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "\n  {{\"name\":{},\"input\":{},\"output\":{},\"expanding\":{},\"seconds\":{:.9},\"dropped\":{{",
                quote(&stage.name),
                stage.input.load(Ordering::Relaxed),
                stage.output.load(Ordering::Relaxed),
                stage.expanding,
                stage.nanos.load(Ordering::Relaxed) as f64 / 1e9
            );
            let dropped = stage.dropped.lock().unwrap_or_else(|e| e.into_inner());
            for (i, (reason, count)) in dropped.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{}:{}", quote(reason), count);
            }
            out.push_str("}}");
        }
        out.push_str("\n]}\n");
        out
    }

    /// 写出计数文件。程序正常结束前调用一次；忘记调用时，析构也会写。
    pub fn finish(&self) -> std::io::Result<()> {
        self.written.store(true, Ordering::Relaxed);
        match &self.path {
            Some(path) => std::fs::write(path, self.to_json()),
            None => Ok(()),
        }
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        if !self.written.load(Ordering::Relaxed) {
            let _ = self.finish();
        }
    }
}

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_reported_in_creation_order() {
        let trace = Trace::to(None);
        let read = trace.stage("read");
        let filter = trace.stage("filter");
        read.input(5);
        read.output(5);
        filter.input(5);
        filter.output(3);
        filter.dropped("too \"short\"", 2);
        trace.stage("read").input(1);

        let json = trace.to_json();
        assert!(json.find("\"read\"").unwrap() < json.find("\"filter\"").unwrap());
        assert!(json.contains("\"name\":\"read\",\"input\":6,\"output\":5"));
        assert!(json.contains("\"too \\\"short\\\"\":2"));
    }

    #[test]
    fn stage_time_accumulates() {
        let trace = Trace::to(None);
        let stage = trace.stage("work");
        assert_eq!(stage.time(|| 7), 7);
        stage.add_time(std::time::Duration::from_millis(1500));
        {
            let _timer = stage.timer();
        }
        let json = trace.to_json();
        let seconds: f64 = json.split("\"seconds\":").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
        assert!((1.5..1.6).contains(&seconds), "{json}");
    }
}
