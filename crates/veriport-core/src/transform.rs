//! 变形测试用的输入变换。每个变换都对应一条“输出应当怎样变化”的关系：
//!
//! | 变换 | 对输入做了什么 | 通常的期望 |
//! |---|---|---|
//! | `shuffle-fastq` | 打乱 FASTQ 记录的顺序 | 与顺序无关的统计量不变 |
//! | `shuffle-lines` | 打乱数据行的顺序，开头的 `#`、`@` 注释行不动 | 同上 |
//! | `gzip-multimember` | 内容不变，拆成多个 gzip 压缩块再拼接 | 输出完全不变 |
//! | `duplicate` | 内容重复一遍 | 计数类的量翻倍 |

use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{bail, Context, Result};
use flate2::write::GzEncoder;
use flate2::Compression;

use crate::checks::Metamorphic;
use crate::compare::{is_gzip, read_bytes};

/// 确定性的伪随机数（xorshift64*），保证同一个种子在任何机器上打乱出相同的顺序。
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub(crate) fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % bound as u64) as usize
    }

    pub(crate) fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

pub(crate) fn gzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    Ok(encoder.finish()?)
}

/// 把内容按行切开，保留每行的换行符。
fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|byte| *byte == b'\n').collect()
}

fn looks_like_fastq(path: &Path) -> bool {
    let name = path.to_string_lossy().to_lowercase();
    [".fq", ".fastq", ".fq.gz", ".fastq.gz"].iter().any(|suffix| name.ends_with(suffix))
}

/// 对 `source` 做变换，写到 `target`。输入是 gzip 时输出也是 gzip。
pub fn apply(spec: &Metamorphic, source: &Path, target: &Path) -> Result<()> {
    let compressed = is_gzip(source)?;
    let content = read_bytes(source)?;
    let lines = split_lines(&content);
    let mut rng = Rng::new(spec.seed);

    let output: Vec<u8> = match spec.transform.as_str() {
        "shuffle-fastq" => {
            if lines.len() % 4 != 0 {
                bail!("{}", tf!("The line count of {} is not a multiple of 4: it is not a complete FASTQ", "{} 的行数不是 4 的倍数，不是完整的 FASTQ", source.display()));
            }
            let mut records: Vec<&[&[u8]]> = lines.chunks(4).collect();
            rng.shuffle(&mut records);
            let plain = records.concat().concat();
            if compressed { gzip(&plain)? } else { plain }
        }
        "shuffle-lines" => {
            let header = lines.iter().take_while(|line| matches!(line.first(), Some(b'#' | b'@'))).count();
            let (head, body) = lines.split_at(header);
            let mut body = body.to_vec();
            rng.shuffle(&mut body);
            let plain = [head.concat(), body.concat()].concat();
            if compressed { gzip(&plain)? } else { plain }
        }
        "gzip-multimember" => {
            // 按记录边界切开，每一段单独压缩后首尾相接。解压后的内容与原文件逐字节相同。
            let unit = if looks_like_fastq(source) { 4 } else { 1 };
            let records: Vec<&[&[u8]]> = lines.chunks(unit).collect();
            let parts = spec.parts.clamp(2, records.len().max(2));
            let per_part = records.len().div_ceil(parts).max(1);
            let mut joined = Vec::new();
            for chunk in records.chunks(per_part) {
                joined.extend(gzip(&chunk.concat().concat())?);
            }
            joined
        }
        "duplicate" => {
            let plain = [content.as_slice(), content.as_slice()].concat();
            if compressed { gzip(&plain)? } else { plain }
        }
        other => bail!("{}", tf!("Unknown transform {other}", "未知变换 {other}")),
    };

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(target, output).with_context(|| tf!("Cannot write {}", "无法写入 {}", target.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fastq(n: usize) -> Vec<u8> {
        (0..n).flat_map(|i| format!("@r{i}\nACGT\n+\nIIII\n").into_bytes()).collect()
    }

    fn spec(transform: &str) -> Metamorphic {
        Metamorphic { transform: transform.to_string(), file: "r.fq.gz".to_string(), ..Default::default() }
    }

    fn workdir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("veriport-transform-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn multimember_keeps_content_but_changes_container() {
        let dir = workdir("multi");
        let source = dir.join("r.fq.gz");
        fs::write(&source, gzip(&fastq(10)).unwrap()).unwrap();
        let target = dir.join("out.fq.gz");
        apply(&spec("gzip-multimember"), &source, &target).unwrap();

        assert_eq!(read_bytes(&target).unwrap(), fastq(10));
        // 只读第一个压缩块的解压器会少读数据，这正是这个变换要暴露的错误。
        let mut first_member = Vec::new();
        std::io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(fs::File::open(&target).unwrap()),
            &mut first_member,
        )
        .unwrap();
        assert!(first_member.len() < fastq(10).len());
    }

    #[test]
    fn shuffle_keeps_records_intact_and_is_reproducible() {
        let dir = workdir("shuffle");
        let source = dir.join("r.fq");
        fs::write(&source, fastq(50)).unwrap();
        let (a, b) = (dir.join("a.fq"), dir.join("b.fq"));
        apply(&spec("shuffle-fastq"), &source, &a).unwrap();
        apply(&spec("shuffle-fastq"), &source, &b).unwrap();

        let shuffled = fs::read(&a).unwrap();
        assert_eq!(shuffled, fs::read(&b).unwrap(), "同一个种子必须得到相同的顺序");
        assert_ne!(shuffled, fastq(50));
        let mut records: Vec<String> =
            String::from_utf8(shuffled).unwrap().lines().collect::<Vec<_>>().chunks(4).map(|c| c.join("\n")).collect();
        records.sort();
        let mut original: Vec<String> = (0..50).map(|i| format!("@r{i}\nACGT\n+\nIIII")).collect();
        original.sort();
        assert_eq!(records, original);
    }

    #[test]
    fn duplicate_doubles_content() {
        let dir = workdir("dup");
        let source = dir.join("r.fq");
        fs::write(&source, fastq(3)).unwrap();
        let target = dir.join("d.fq");
        apply(&spec("duplicate"), &source, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), [fastq(3), fastq(3)].concat());
    }
}
