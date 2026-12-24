//! Stage counts: let a program state how many records each processing stage read in, how many it output, and how many it dropped for which reason.
//!
//! When the evaluator runs the program it sets the environment variable `VERIPORT_TRACE=<file path>`; when the program ends it writes the counts to that file,
//! and the evaluator then compares them stage by stage with the reference software's stage counts to find the first diverging stage.
//! When this environment variable is not set, counting goes on as usual; only the file is not written.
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
//! Stages can also be timed, to answer "which stage is the time spent in":
//!
//! ```
//! let trace = veriport_trace::Trace::from_env();
//! let align = trace.stage("align");
//! let batch = vec![1u64, 2, 3];
//! // Time a whole batch of records. Do not time single records: the cost of reading the clock twice would be larger than that of processing one record.
//! let total: u64 = align.time(|| batch.iter().sum());
//! assert_eq!(total, 6);
//! ```
//!
//! When several threads work in one stage at the same time, the threads' times are added up, so the sum of the stage times can be larger than the program's total time.
//!
//! Convention: every stage should satisfy `input == output + sum of drops over all reasons`, and adjacent stages should satisfy that the previous stage's
//! `output` equals the next stage's `input`. A stage in which one record expands into several is declared with [`Trace::expanding_stage`].

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Through this environment variable the evaluator tells the program where to write the stage counts.
pub const ENV: &str = "VERIPORT_TRACE";

struct Inner {
    name: String,
    expanding: bool,
    input: AtomicU64,
    output: AtomicU64,
    nanos: AtomicU64,
    dropped: Mutex<BTreeMap<String, u64>>,
}

/// The counters of one processing stage. Can be cloned and used across threads.
#[derive(Clone)]
pub struct Stage(Arc<Inner>);

impl Stage {
    /// Number of records entering this stage.
    pub fn input(&self, n: u64) {
        self.0.input.fetch_add(n, Ordering::Relaxed);
    }

    /// Number of records leaving this stage and handed to the next stage.
    pub fn output(&self, n: u64) {
        self.0.output.fetch_add(n, Ordering::Relaxed);
    }

    /// Times a piece of code and counts it toward this stage. Call it per batch, not per single record.
    pub fn time<R>(&self, work: impl FnOnce() -> R) -> R {
        let _timer = self.timer();
        work()
    }

    /// Starts timing; when the returned guard is dropped, the elapsed time is counted toward this stage.
    pub fn timer(&self) -> Timer {
        Timer { stage: self.clone(), started: std::time::Instant::now() }
    }

    /// Directly counts in a span of time that has already been measured.
    pub fn add_time(&self, elapsed: std::time::Duration) {
        self.0.nanos.fetch_add(elapsed.as_nanos().min(u64::MAX as u128) as u64, Ordering::Relaxed);
    }

    /// Number of records dropped in this stage, counted separately per reason.
    pub fn dropped(&self, reason: &str, n: u64) {
        let mut dropped = self.0.dropped.lock().unwrap_or_else(|e| e.into_inner());
        *dropped.entry(reason.to_string()).or_insert(0) += n;
    }
}

/// The guard returned by [`Stage::timer`].
pub struct Timer {
    stage: Stage,
    started: std::time::Instant,
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stage.add_time(self.started.elapsed());
    }
}

/// All stages of one run. Stages are output in the order they were first created.
pub struct Trace {
    path: Option<PathBuf>,
    stages: Mutex<Vec<Arc<Inner>>>,
    written: AtomicBool,
}

impl Trace {
    /// Reads `VERIPORT_TRACE`. When it is not set, counting still works; only [`Trace::finish`] does not write a file.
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

    /// Gets the stage named `name`; stages with the same name return the same counter.
    pub fn stage(&self, name: &str) -> Stage {
        self.get(name, false)
    }

    /// A stage in which one input produces several outputs (e.g. one read produces several alignments); it does not take part in the conservation check.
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

    /// The current counts as JSON text.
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

    /// Writes the counts file. Call it once before the program ends normally; if the call is forgotten, the destructor writes it too.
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
