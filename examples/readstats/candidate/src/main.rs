//! Rust rewrite of readstats: statistics of the reads in a FASTQ file that pass the filters.
//! Usage: readstats [--min-len N] [--threads N] <input directory> <output directory>

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

use flate2::read::GzDecoder;
use veriport_trace::{Stage, Trace};

#[derive(Default)]
struct Stats {
    reads_in: u64,
    reads_kept: u64,
    bases_kept: u64,
    gc: u64,
}

fn observe(stats: &mut Stats, filter: &Stage, seq: &[u8], min_len: usize) {
    stats.reads_in += 1;
    filter.input(1);
    if seq.len() < min_len {
        filter.dropped("too_short", 1);
        return;
    }
    if seq.contains(&b'N') {
        filter.dropped("has_n", 1);
        return;
    }
    filter.output(1);
    stats.reads_kept += 1;
    stats.bases_kept += seq.len() as u64;
    stats.gc += seq.iter().filter(|base| matches!(base, b'G' | b'C')).count() as u64;
}

fn render(stats: &Stats) -> String {
    let mean = if stats.reads_kept > 0 { stats.bases_kept as f64 / stats.reads_kept as f64 } else { 0.0 };
    let gc = if stats.bases_kept > 0 { stats.gc as f64 / stats.bases_kept as f64 } else { 0.0 };
    format!(
        "reads_in\t{}\nreads_kept\t{}\nbases_kept\t{}\nmean_len\t{mean:.4}\ngc_fraction\t{gc:.6}\n",
        stats.reads_in, stats.reads_kept, stats.bases_kept
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut min_len = 20usize;
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--min-len" => min_len = args.next().ok_or("--min-len needs a value")?.parse()?,
            "--threads" => {
                args.next();
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    let [input, out] = paths.as_slice() else {
        return Err("usage: readstats [--min-len N] [--threads N] <input directory> <output directory>".into());
    };

    let trace = Trace::from_env();
    let read = trace.stage("read");
    let filter = trace.stage("filter");

    let reader = BufReader::new(GzDecoder::new(File::open(input.join("reads.fq.gz"))?));
    let mut lines = reader.split(b'\n');
    let mut stats = Stats::default();
    // Work in batches: a batch of records is read first, then filtered together. Stages are timed per batch, not per record.
    let mut batch: Vec<Vec<u8>> = Vec::with_capacity(4096);
    let mut index = 0usize;
    loop {
        batch.clear();
        let finished = read.time(|| -> std::io::Result<bool> {
            while batch.len() < 4096 {
                match lines.next() {
                    Some(line) => {
                        let line = line?;
                        if index % 4 == 1 {
                            batch.push(line);
                        }
                        index += 1;
                    }
                    None => return Ok(true),
                }
            }
            Ok(false)
        })?;
        read.input(batch.len() as u64);
        read.output(batch.len() as u64);
        filter.time(|| {
            for seq in &batch {
                observe(&mut stats, &filter, seq, min_len);
            }
        });
        if finished {
            break;
        }
    }

    fs::create_dir_all(out)?;
    File::create(out.join("stats.tsv"))?.write_all(render(&stats).as_bytes())?;
    trace.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_and_counts() {
        let trace = Trace::to(None);
        let filter = trace.stage("filter");
        let mut stats = Stats::default();
        for seq in ["ACGTACGTACGTACGTACGTAAAA", "ACGT", "ACGTACGTACGTNCGTACGTAAAA"] {
            observe(&mut stats, &filter, seq.as_bytes(), 20);
        }
        assert_eq!((stats.reads_in, stats.reads_kept, stats.bases_kept, stats.gc), (3, 1, 24, 10));
        assert_eq!(render(&stats).lines().nth(3), Some("mean_len\t24.0000"));
    }
}
