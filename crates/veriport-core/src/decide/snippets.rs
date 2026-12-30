//! Read only the local source and output cited by a decision. Evidence is
//! free text from a project, never a file path supplied by a web client.
use std::fs;
use std::io::Read;
use std::path::Path;

use serde::Serialize;

use crate::{inputs, storage, Project};

const UPSTREAM: &str = "references/upstream/";
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_FILES: usize = 6;
const MAX_LINES: usize = 80;
const CONTEXT: usize = 3;

#[derive(Debug, Clone, Serialize)]
pub struct Snippet {
    pub path: String,
    pub kind: &'static str,
    pub lines: Vec<Line>,
    pub notice: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub number: usize,
    pub text: String,
    pub cited: bool,
}

struct Citation {
    path: String,
    kind: &'static str,
    ranges: Vec<(usize, usize)>,
    field: Option<String>,
}

fn public(path: &str) -> bool {
    let rel = path.strip_prefix(UPSTREAM).unwrap_or(path);
    inputs::public(rel).is_ok()
        && !rel.to_ascii_lowercase().split('/').any(|part| {
            part.starts_with('.')
                || matches!(part.split('.').next(), Some("private" | "credentials" | "secrets" | "secret" | "password" | "tokens"))
        })
}

fn kind(path: &str) -> Option<&'static str> {
    const SOURCE: &[&str] = &[
        "py", "pyx", "r", "jl", "sh", "pl", "rb", "m", "rs", "go", "java", "js", "ts", "cpp", "cc", "cxx", "c", "h", "hpp", "cu", "f",
        "f90", "f95",
    ];
    let ext = path.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default();
    if path.starts_with("tests/oracle/") {
        return (matches!(ext.as_str(), "json" | "jsonl" | "txt" | "log" | "out" | "tsv" | "csv")
            || path.ends_with("/stderr")
            || path.ends_with("/stdout"))
        .then_some("output");
    }
    SOURCE.contains(&ext.as_str()).then_some("source")
}

fn range(text: &str) -> Option<(usize, usize)> {
    let number = |s: &str| s.trim_start_matches('L').parse::<usize>().ok();
    let (a, b) = text.split_once(['-', '–']).unwrap_or((text, text));
    let (a, b) = (number(a)?, number(b)?);
    (a > 0 && a <= b).then_some((a, b))
}

/// Accept file:10-15 and 20-25, file#L10-L15 and api.json field_name.
fn citations(evidence: &str) -> Vec<Citation> {
    let mut found: Vec<Citation> = Vec::new();
    let evidence = evidence.replace('\\', "/").replace([',', '，', '、'], " , ");
    for clause in evidence.split([';', '；', '\n']) {
        let words = clause
            .split(|c: char| c.is_whitespace() || "`'\"()[]（）。：".contains(c))
            .map(|s| s.trim_end_matches('.'))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        for (i, word) in words.iter().enumerate() {
            let (path, lines) = word.split_once([':', '#']).unwrap_or((word, ""));
            let path = path.strip_prefix("./").unwrap_or(path);
            let Some(kind) = kind(path) else { continue };
            if path.len() > 512 || !public(path) {
                continue;
            }
            let mut ranges = Vec::new();
            let mut field = None;
            if !lines.is_empty() {
                let Some(first) = range(lines) else { continue };
                ranges.push(first);
                for pair in words[i + 1..].chunks_exact(2) {
                    if !matches!(pair[0], "and" | "," | "和" | "及") {
                        break;
                    }
                    let Some(next) = range(pair[1]) else { break };
                    ranges.push(next);
                }
            } else if path.ends_with(".json") {
                field = words
                    .get(i + 1)
                    .filter(|key| key.len() <= 96 && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
                    .map(|key| format!("\"{key}\""));
            }
            if let Some(same) = found.iter_mut().find(|c| c.path == path && c.field == field) {
                same.ranges.extend(ranges);
            } else {
                found.push(Citation { path: path.to_owned(), kind, ranges, field });
            }
        }
    }
    found.sort_by_key(|c| c.kind != "source");
    found
}

/// Resolve abbreviated paths only against the reference tree. An incomplete
/// traversal cannot prove uniqueness, so require a full path in that case.
fn upstream(project: &Project) -> Option<Vec<String>> {
    let mut pending = vec![UPSTREAM.trim_end_matches('/').to_owned()];
    let mut files = Vec::new();
    let mut left = 10_000usize;
    while let Some(dir) = pending.pop() {
        let root = storage::check_path(&project.root, &dir).ok()?;
        for entry in fs::read_dir(root).ok()? {
            left = left.checked_sub(1)?;
            let entry = entry.ok()?;
            let Ok(name) = entry.file_name().into_string() else { continue };
            let path = format!("{dir}/{name}");
            if !public(&path) {
                continue;
            }
            let ty = entry.file_type().ok()?;
            if ty.is_dir() {
                if path.matches('/').count() > 16 {
                    return None;
                }
                pending.push(path);
            } else if ty.is_file() {
                files.push(path);
            }
        }
    }
    Some(files)
}

fn read(project: &Project, path: &str) -> Result<String, &'static str> {
    let unavailable = t!("File missing or unsafe to open.", "文件不存在或无法安全打开。");
    let path = storage::check_path(&project.root, path).map_err(|_| unavailable)?;
    if !path.is_file() {
        return Err(unavailable);
    }
    let file = fs::File::open(path).map_err(|_| unavailable)?;
    let meta = file.metadata().map_err(|_| unavailable)?;
    if !meta.is_file() {
        return Err(unavailable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            return Err(unavailable);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the opened file owns the handle throughout this call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 || info.nNumberOfLinks > 1 {
            return Err(unavailable);
        }
    }
    let too_large = t!("Files larger than 4 MiB cannot be previewed.", "文件超过 4 MiB，无法预览。");
    if meta.len() > MAX_BYTES {
        return Err(too_large);
    }
    let mut text = String::new();
    let binary = t!("Preview requires UTF-8 text.", "仅支持预览 UTF-8 文本。");
    file.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|_| binary)?;
    if text.len() as u64 > MAX_BYTES {
        return Err(too_large);
    }
    if text.contains('\0') {
        return Err(binary);
    }
    Ok(text)
}

fn excerpt(cite: &mut Citation, text: &str, out: &mut Snippet) {
    let total = text.lines().count();
    if total == 0 {
        out.notice = t!("The file is empty.", "文件为空。").to_owned();
        return;
    }
    // Keep the original line numbers and indentation even for JSON.
    if let Some(field) = &cite.field {
        if let Some(i) = text.lines().position(|s| s.match_indices(field).any(|(i, _)| s[i + field.len()..].trim_start().starts_with(':')))
        {
            cite.ranges.push((i + 1, i + 1));
        } else if field.contains('_') {
            out.notice = tf!("Could not locate the JSON field {field}.", "未定位到 JSON 字段 {field}。");
        }
    }
    let mut partial = cite.ranges.len() > 8;
    cite.ranges.truncate(8);
    let outside = cite.ranges.iter().any(|&(_, end)| end > total);
    if cite.ranges.is_empty() {
        // Exceptions are usually at the end of stderr.
        let tail = cite.path.rsplit('/').next().is_some_and(|file| file.starts_with("stderr"));
        let start = if tail { total.saturating_sub(32) } else { 0 };
        partial |= total > 32;
        for (i, line) in text.lines().enumerate().skip(start).take(32) {
            partial |= push_line(out, i + 1, line, false, None);
        }
    } else {
        for (i, line) in text.lines().enumerate() {
            let n = i + 1;
            if !cite.ranges.iter().any(|&(a, b)| a <= total && n >= a.saturating_sub(CONTEXT) && n <= b.saturating_add(CONTEXT)) {
                continue;
            }
            if out.lines.len() == MAX_LINES {
                partial = true;
                break;
            }
            let cited = cite.ranges.iter().any(|&(a, b)| (a..=b).contains(&n));
            partial |= push_line(out, n, line, cited, cite.field.as_deref());
        }
    }
    if outside {
        out.notice = tf!("Cited lines exceed the current file length ({total} lines).", "引用的行号超出当前文件范围（共 {total} 行）。");
    }
    if partial {
        out.notice.push_str(t!("Showing a partial preview.", "仅显示部分内容。"));
    }
}

fn push_line(out: &mut Snippet, number: usize, line: &str, cited: bool, field: Option<&str>) -> bool {
    let pos = field.and_then(|key| line.find(key)).unwrap_or_default();
    let start = line.floor_char_boundary(pos.saturating_sub(100));
    let end = line.floor_char_boundary(start + 512);
    let mut text = line[start..end].to_owned();
    if start > 0 {
        text.insert(0, '…');
    }
    if end < line.len() {
        text.push('…');
    }
    out.lines.push(Line { number, text, cited });
    start > 0 || end < line.len()
}

pub(super) fn load(project: &Project, evidence: &str) -> Vec<Snippet> {
    let end = evidence.floor_char_boundary(16_384);
    let refs = citations(&evidence[..end]);
    let more = end < evidence.len() || refs.len() > MAX_FILES;
    let mut index = None;
    let mut snippets = Vec::new();
    for mut cite in refs.into_iter().take(MAX_FILES) {
        let mut out = Snippet { path: cite.path.clone(), kind: cite.kind, lines: vec![], notice: String::new() };
        if cite.kind == "source" && ![UPSTREAM, "src/", "tests/unit/"].iter().any(|prefix| cite.path.starts_with(prefix)) {
            let files = index.get_or_insert_with(|| upstream(project));
            let mut matches = files.iter().flatten().filter(|p| Path::new(p).ends_with(&cite.path));
            match (matches.next(), matches.next()) {
                (Some(path), None) => out.path = path.clone(),
                (None, _) => {
                    out.notice = t!(
                        "Cannot locate the file. Specify its full path under references/upstream/.",
                        "无法定位文件，请提供 references/upstream/ 下的完整路径。"
                    )
                    .to_owned()
                }
                _ => {
                    out.notice =
                        t!("Multiple files match. Specify the full project path.", "有多个同名文件，请提供完整项目路径。").to_owned()
                }
            }
        }
        if out.notice.is_empty() {
            match read(project, &out.path) {
                Ok(text) => excerpt(&mut cite, &text, &mut out),
                Err(reason) => out.notice = reason.to_owned(),
            }
        }
        snippets.push(out);
    }
    if let Some(last) = snippets.last_mut().filter(|_| more) {
        last.notice.push_str(t!(" Some references were omitted.", "部分引用未展示。"));
    }
    snippets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Scratch;

    fn fixture() -> (Scratch, Project) {
        let root = Scratch::new(&std::env::temp_dir()).unwrap();
        let project = Project { root: root.0.clone() };
        for path in ["references/upstream/lib", "tests/oracle/run", "src"] {
            fs::create_dir_all(project.path(path)).unwrap();
        }
        (root, project)
    }

    #[test]
    fn mixed_evidence_preserves_locations_and_prioritizes_source() {
        let (_temp, project) = fixture();
        let code = "  example()\r\n".repeat(330);
        fs::write(project.path("references/upstream/lib/ParseTrans.py"), code).unwrap();
        fs::write(project.path("tests/oracle/run/stderr.txt"), "error\n").unwrap();
        let json = format!("{{\"padding\":\"{}\",\"structure_exception\":\"Error\"}}", "示例".repeat(200));
        fs::write(project.path("tests/oracle/run/api.json"), json).unwrap();
        let found =
            load(&project, "tests/oracle/run/stderr.txt; tests/oracle/run/api.json structure_exception; ParseTrans.py:282-302 and 306-313");
        assert_eq!(found.len(), 3);
        let source = &found[0];
        assert_eq!(source.path, "references/upstream/lib/ParseTrans.py");
        assert_eq!(source.kind, "source");
        assert_eq!(source.lines[0].number, 279);
        assert_eq!(source.lines[0].text, "  example()");
        assert_eq!(source.lines.last().unwrap().number, 316);
        let cited: Vec<_> = source.lines.iter().filter(|l| l.cited).map(|l| l.number).collect();
        assert_eq!(cited, (282..=302).chain(306..=313).collect::<Vec<_>>());
        assert_eq!(found[1].kind, "output");
        assert_eq!(found[1].lines[0].text, "error");
        assert!(found[2].lines[0].cited);
        assert!(found[2].lines[0].text.contains("\"structure_exception\":\"Error\""));
        assert!(!found[2].notice.is_empty());
    }

    #[test]
    fn never_guess_on_ambiguous_missing_or_outdated_references() {
        let (_temp, project) = fixture();
        fs::write(project.path("references/upstream/lib/x.py"), "version A\nsecond\nthird").unwrap();
        fs::write(project.path("references/upstream/x.py"), "version B").unwrap();
        let found = load(&project, "x.py:1; missing.py:2; lib/x.py:100; `references/upstream/lib/x.py#L2-L3`");
        assert_eq!(found.len(), 4);
        assert!(found[..3].iter().all(|s| s.lines.is_empty() && !s.notice.is_empty()));
        assert_eq!(found[3].lines[1].text, "second");
        assert!(!found[3].lines[0].cited);
        assert!(found[3].lines[1].cited && found[3].lines[2].cited);
    }

    #[test]
    fn no_private_binary_or_oversized_files() {
        let (_temp, project) = fixture();
        let unsafe_paths = r"holdout/a.py; /etc/f.py; ../src/a.rs; src/.config/f.rs; tests/oracle/run/credentials.json; tests/oracle/../secret.txt; C:\tmp\a.py; src/evil.rs:2-1";
        assert!(load(&project, unsafe_paths).is_empty());
        fs::write(project.path("src/bin.rs"), "data\0more").unwrap();
        fs::File::create(project.path("src/huge.rs")).unwrap().set_len(MAX_BYTES + 1).unwrap();
        let found = load(&project, "src/bin.rs:1, src/huge.rs:1");
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|s| s.lines.is_empty() && !s.notice.is_empty()));
    }

    #[test]
    fn truncation_and_missing_fields_are_visible() {
        let (_temp, project) = fixture();
        fs::write(project.path("src/main.rs"), "abc\n".repeat(100)).unwrap();
        fs::write(project.path("tests/oracle/run/api.json"), "{}").unwrap();
        let found = load(&project, "src/main.rs:1-100; tests/oracle/run/api.json structure_exception");
        assert_eq!(found[0].lines.len(), MAX_LINES);
        assert!(!found[0].notice.is_empty());
        assert!(!found[1].lines[0].cited);
        assert!(found[1].notice.contains("structure_exception"));
    }

    #[test]
    fn hard_links_are_refused_where_supported() {
        let (_temp, project) = fixture();
        fs::write(project.path("outside.rs"), "secret").unwrap();
        if let Err(error) = fs::hard_link(project.path("outside.rs"), project.path("src/b.rs")) {
            // Sandboxes can forbid even same-directory hard links.
            assert!(matches!(error.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported), "{error}");
            return;
        }
        let found = load(&project, "src/b.rs:1");
        assert!(found[0].lines.is_empty() && !found[0].notice.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn links_including_parent_directories_are_refused() {
        use std::os::unix::fs::symlink;
        let (_temp, project) = fixture();
        fs::write(project.path("outside.rs"), "private").unwrap();
        symlink(&project.root, project.path("src/sub")).unwrap();
        symlink(project.path("outside.rs"), project.path("src/link.rs")).unwrap();
        let found = load(&project, "src/sub/outside.rs:1; src/link.rs:1");
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|s| s.lines.is_empty() && !s.notice.is_empty()));
    }
}
