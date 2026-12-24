//! 比对器。目前按行处理文本文件（gzip 压缩的会先解压），整个文件读入内存。
//! 二进制格式（BAM 等）需要先由运行命令转成文本。

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result};
use flate2::read::MultiGzDecoder;

use crate::checks::Compare;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Comparison {
    /// 一致的记录数。
    pub matched: u64,
    /// 参与比较的记录数（两边行数的较大者）。
    pub total: u64,
    /// 第一处不一致的说明。
    pub first_diff: Option<String>,
}

impl Comparison {
    pub fn passed(&self) -> bool {
        self.matched == self.total
    }
}

pub fn is_gzip(path: &Path) -> Result<bool> {
    let mut magic = [0u8; 2];
    let mut file = File::open(path).with_context(|| tf!("Cannot read {}", "无法读取 {}", path.display()))?;
    Ok(file.read(&mut magic)? == 2 && magic == [0x1f, 0x8b])
}

/// 读取文本文件的全部内容，gzip（包括多个压缩块拼接的）自动解压。
pub fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = File::open(path).with_context(|| tf!("Cannot read {}", "无法读取 {}", path.display()))?;
    if is_gzip(path)? {
        MultiGzDecoder::new(file)
            .read_to_end(&mut bytes)
            .with_context(|| tf!("Cannot decompress {}", "无法解压 {}", path.display()))?;
    } else {
        BufReader::new(file).read_to_end(&mut bytes)?;
    }
    Ok(bytes)
}

pub fn read_lines(path: &Path) -> Result<Vec<String>> {
    let bytes = read_bytes(path)?;
    // 宽松解码：非 UTF-8 的字节不应该让整个比对失败。
    Ok(String::from_utf8_lossy(&bytes).lines().map(str::to_string).collect())
}

pub fn without_prefixes(lines: Vec<String>, prefixes: &[String]) -> Vec<String> {
    if prefixes.is_empty() {
        return lines;
    }
    lines
        .into_iter()
        .filter(|line| !prefixes.iter().any(|prefix| line.starts_with(prefix.as_str())))
        .collect()
}

fn clip(text: &str) -> String {
    const LIMIT: usize = 160;
    if text.chars().count() <= LIMIT {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(LIMIT).collect::<String>())
    }
}

fn numbers_close(a: f64, b: f64, tolerance: f64) -> bool {
    if a == b {
        return true;
    }
    (a - b).abs() <= tolerance * a.abs().max(b.abs()).max(1.0)
}

fn numeric_line_eq(expected: &str, actual: &str, tolerance: f64) -> bool {
    let mut left = expected.split_whitespace();
    let mut right = actual.split_whitespace();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) => {
                let same = match (a.parse::<f64>(), b.parse::<f64>()) {
                    (Ok(x), Ok(y)) => numbers_close(x, y, tolerance),
                    _ => a == b,
                };
                if !same {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

fn positional(expected: &[String], actual: &[String], eq: impl Fn(&str, &str) -> bool) -> Comparison {
    let total = expected.len().max(actual.len()) as u64;
    let mut matched = 0;
    let mut first_diff = None;
    for index in 0..total as usize {
        match (expected.get(index), actual.get(index)) {
            (Some(e), Some(a)) if eq(e, a) => matched += 1,
            (e, a) => {
                if first_diff.is_none() {
                    let show = |line: Option<&String>| line.map_or(t!("(no such line)", "（没有这一行）").to_string(), |l| clip(l));
                    first_diff = Some(tf!("line {}: expected {}, actual {}", "第 {} 行：期望 {}，实际 {}", index + 1, show(e), show(a)));
                }
            }
        }
    }
    Comparison { matched, total, first_diff }
}

fn multiset(expected: &[String], actual: &[String]) -> Comparison {
    let mut left: Vec<&String> = expected.iter().collect();
    let mut right: Vec<&String> = actual.iter().collect();
    left.sort();
    right.sort();
    let (mut i, mut j, mut matched) = (0, 0, 0u64);
    let mut first_diff = None;
    while i < left.len() && j < right.len() {
        match left[i].cmp(right[j]) {
            std::cmp::Ordering::Equal => {
                matched += 1;
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => {
                first_diff.get_or_insert_with(|| tf!("Missing from the actual output: {}", "实际输出缺少：{}", clip(left[i])));
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                first_diff.get_or_insert_with(|| tf!("Extra in the actual output: {}", "实际输出多出：{}", clip(right[j])));
                j += 1;
            }
        }
    }
    if first_diff.is_none() {
        if let Some(line) = left.get(i) {
            first_diff = Some(tf!("Missing from the actual output: {}", "实际输出缺少：{}", clip(line)));
        } else if let Some(line) = right.get(j) {
            first_diff = Some(tf!("Extra in the actual output: {}", "实际输出多出：{}", clip(line)));
        }
    }
    Comparison {
        matched,
        total: expected.len().max(actual.len()) as u64,
        first_diff,
    }
}

pub fn compare(mode: Compare, tolerance: f64, expected: &[String], actual: &[String]) -> Comparison {
    match mode {
        Compare::Exact => positional(expected, actual, |e, a| e == a),
        Compare::Sorted => multiset(expected, actual),
        Compare::Numeric => positional(expected, actual, |e, a| numeric_line_eq(e, a, tolerance)),
    }
}

/// 变形关系 `scaled`：`variant` 的数值列应当是 `base` 的 `factor` 倍。
/// `keys` 非空时只有第一列是这些键的行按倍数变化，其余行必须完全一致。
pub fn compare_scaled(base: &[String], variant: &[String], factor: f64, keys: &[String]) -> Comparison {
    positional(base, variant, |b, v| {
        let key = b.split_whitespace().next().unwrap_or("");
        if !keys.is_empty() && !keys.iter().any(|k| k == key) {
            return b == v;
        }
        let mut left = b.split_whitespace();
        let mut right = v.split_whitespace();
        loop {
            match (left.next(), right.next()) {
                (None, None) => return true,
                (Some(x), Some(y)) => {
                    let same = match (x.parse::<f64>(), y.parse::<f64>()) {
                        (Ok(x), Ok(y)) => numbers_close(x * factor, y, 1e-9),
                        _ => x == y,
                    };
                    if !same {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn exact_counts_matching_positions() {
        crate::lang::set_for_thread(crate::lang::Lang::Zh);
        let result = compare(Compare::Exact, 0.0, &lines(&["a", "b", "c"]), &lines(&["a", "x"]));
        assert_eq!((result.matched, result.total), (1, 3));
        assert!(result.first_diff.unwrap().starts_with("第 2 行"));
    }

    #[test]
    fn sorted_ignores_order_but_not_multiplicity() {
        let same = compare(Compare::Sorted, 0.0, &lines(&["a", "b", "b"]), &lines(&["b", "a", "b"]));
        assert!(same.passed());
        let fewer = compare(Compare::Sorted, 0.0, &lines(&["a", "b", "b"]), &lines(&["b", "a"]));
        assert_eq!((fewer.matched, fewer.total), (2, 3));
    }

    #[test]
    fn numeric_tolerates_small_relative_error_only() {
        let expected = lines(&["mean\t10.0000001\tx"]);
        assert!(compare(Compare::Numeric, 1e-6, &expected, &lines(&["mean\t10.0\tx"])).passed());
        assert!(!compare(Compare::Numeric, 1e-6, &expected, &lines(&["mean\t10.1\tx"])).passed());
        assert!(!compare(Compare::Numeric, 1e-6, &expected, &lines(&["mean\t10.0\ty"])).passed());
    }

    #[test]
    fn scaled_applies_to_selected_keys() {
        let base = lines(&["reads\t10", "mean_len\t50"]);
        let keys = vec!["reads".to_string()];
        assert!(compare_scaled(&base, &lines(&["reads\t20", "mean_len\t50"]), 2.0, &keys).passed());
        assert!(!compare_scaled(&base, &lines(&["reads\t20", "mean_len\t100"]), 2.0, &keys).passed());
        assert!(!compare_scaled(&base, &lines(&["reads\t10", "mean_len\t50"]), 2.0, &keys).passed());
    }
}
