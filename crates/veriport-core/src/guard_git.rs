//! 守卫里管 git 的部分：任何 Agent 都不能毁掉或改写项目的版本记录，也不能用 git 把整个项目换成另一个版本。
//!
//! 只管项目自己的仓库。Agent 在 `references/` 里克隆参考软件、切换它的版本、重置它，都不受影响。
//! 和守卫的其他规则一样，这里认的是写在命令里的意图，不是沙箱：换着花样写总能绕过去。

use std::path::{Path, PathBuf};

use crate::guard::Decision;
use crate::history::EMAIL;
use crate::project::Project;

/// 套在别的命令前面的命令。
const WRAPPERS: [&str; 10] = ["sudo", "env", "time", "nohup", "command", "exec", "xargs", "nice", "timeout", "builtin"];
const SHELLS: [&str; 5] = ["sh", "bash", "zsh", "dash", "eval"];
const INTERPRETERS: [&str; 5] = ["python", "python3", "perl", "ruby", "node"];
/// 会删除、移走或改写参数里那些文件的命令。
const DESTROYERS: [&str; 10] = ["rm", "rmdir", "mv", "unlink", "shred", "truncate", "trash", "chmod", "tee", "dd"];

/// 把命令切成一条条简单命令，每条是一串词。引号里的内容是一个词。
pub(crate) fn commands(text: &str) -> Vec<Vec<String>> {
    let mut all = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    let mut quote = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('"'), '\\') => current.get_or_insert_default().extend(chars.next()),
            (Some(_), _) => current.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                current.get_or_insert_default();
            }
            // 行末的反斜杠是续行。
            (None, '\\') => match chars.next() {
                Some('\n') | None => {}
                Some(next) => current.get_or_insert_default().push(next),
            },
            (None, ';' | '|' | '&' | '(' | ')' | '`' | '\n') => {
                words.extend(current.take());
                if !words.is_empty() {
                    all.push(std::mem::take(&mut words));
                }
            }
            (None, '>') => {
                words.extend(current.take());
                words.push(">".to_string());
                while chars.next_if(|next| matches!(next, '>' | '|')).is_some() {}
            }
            (None, _) if c.is_whitespace() => words.extend(current.take()),
            (None, _) => current.get_or_insert_default().push(c),
        }
    }
    words.extend(current);
    if !words.is_empty() {
        all.push(words);
    }
    all
}

/// 去掉 `.` 和 `..`，不要求路径存在。
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out.canonicalize().unwrap_or(out)
}

/// 路径里有要等 shell 展开的东西，这里算不出它是哪儿。
fn unknown(text: &str) -> bool {
    text.contains('$') || text.starts_with('~')
}

struct Place<'a> {
    root: &'a Path,
    /// 命令执行到这里时的当前目录；空表示算不出来。
    cwd: Option<PathBuf>,
}

impl Place<'_> {
    fn enter(&mut self, dir: &str) {
        self.cwd = if unknown(dir) { None } else { self.cwd.as_ref().map(|cwd| tidy(&cwd.join(dir))).or_else(|| Path::new(dir).is_absolute().then(|| tidy(Path::new(dir)))) };
    }

    /// 在这个目录里运行的 git 动的是不是项目的仓库（项目自己的，或者把项目包在里面的）。算不出来按“是”处理。
    fn on_project(&self) -> bool {
        let Some(cwd) = &self.cwd else { return true };
        let Some(repo) = cwd.ancestors().find(|dir| dir.join(".git").exists()) else { return cwd.starts_with(self.root) };
        let project = Project::find_root(cwd).unwrap_or_else(|| self.root.to_path_buf());
        project.starts_with(repo) || self.root.starts_with(repo)
    }

    /// 参数指的是不是项目的 `.git`、它里面的东西，或者整个项目。
    fn hits_repository(&self, word: &str) -> bool {
        let git = self.root.join(".git");
        let word = word.trim_end_matches('/');
        let named = word == ".git" || word.ends_with("/.git") || word.contains(".git/");
        if unknown(word) || (self.cwd.is_none() && !Path::new(word).is_absolute()) {
            return named;
        }
        // `.git*`、`.g*` 这类写法。
        let word = match word.split_once('*') {
            Some((before, _)) if ".git".starts_with(before.rsplit('/').next().unwrap_or("")) && before.rsplit('/').next().is_some_and(|name| name.starts_with('.')) => {
                format!("{}.git", &before[..before.rfind('/').map_or(0, |at| at + 1)])
            }
            _ => word.to_string(),
        };
        let path = tidy(&self.cwd.clone().unwrap_or_default().join(word));
        path.starts_with(&git) || self.root.starts_with(&path)
    }
}

fn history_denied() -> Decision {
    Decision::Deny(
        t!(
            "veriport: no agent may delete or rewrite the project's history, or switch the whole project to another version. VeriPort takes the snapshots itself; to see an earlier version of a file, use veriport history and git show <snapshot>:<path>. Rolling back is up to the researcher",
            "veriport：任何 Agent 都不能删除或改写项目的版本记录，也不能把整个项目换成另一个版本。快照由 VeriPort 自己存；想看某个文件以前的样子，用 veriport history 和 git show <快照>:<路径>。要不要退回由研究者决定"
        )
        .to_string(),
    )
}

/// 短选项合写时（`-fdx`）也认得出其中一个。
fn has(args: &[String], short: &str, long: &[&str]) -> bool {
    args.iter().take_while(|arg| *arg != "--").any(|arg| {
        long.iter().any(|long| arg == long || arg.strip_prefix(long).is_some_and(|rest| rest.starts_with('=')))
            || (arg.starts_with('-') && !arg.starts_with("--") && arg.chars().skip(1).any(|c| short.contains(c)))
    })
}

/// 一条 git 命令（`git` 之后的词）。`write` 判断当前角色能不能改某个文件。
fn git(place: &Place, words: &[String], write: &dyn Fn(&str) -> Decision) -> Decision {
    let mut place = Place { root: place.root, cwd: place.cwd.clone() };
    let mut index = 0;
    let mut given_dir = false;
    while let Some(word) = words.get(index).filter(|word| word.starts_with('-')) {
        let next = words.get(index + 1).cloned().unwrap_or_default();
        match word.as_str() {
            "-C" => place.enter(&next),
            "--git-dir" => given_dir |= place.hits_repository(&next),
            _ => given_dir |= word.strip_prefix("--git-dir=").is_some_and(|dir| place.hits_repository(dir)),
        }
        index += if matches!(word.as_str(), "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--exec-path") { 2 } else { 1 };
    }
    let Some(command) = words.get(index) else { return Decision::Allow };
    let args = &words[index + 1..];
    if !given_dir && !place.on_project() {
        return Decision::Allow;
    }
    // 冒用工具的署名，做出来的提交会被当成快照。
    if words.iter().any(|word| word.contains(EMAIL)) {
        return history_denied();
    }
    let plain: Vec<&String> = args.iter().take_while(|arg| *arg != "--").filter(|arg| !arg.starts_with('-')).collect();
    let paths: Option<&[String]> = args.iter().position(|arg| arg == "--").map(|at| &args[at + 1..]);
    let sub = plain.first().map(|word| word.as_str()).unwrap_or_default();
    let denied = match command.as_str() {
        "commit" => has(args, "", &["--amend", "--fixup", "--squash"]),
        // 取消暂存（`git reset`、`git reset HEAD 文件`、`git reset -- 文件`）不动历史，也不动文件。
        "reset" => has(args, "", &["--hard", "--soft", "--merge", "--keep", "--mixed"]) || plain.first().is_some_and(|word| *word != "HEAD"),
        "rebase" | "filter-branch" | "filter-repo" | "update-ref" | "symbolic-ref" | "replace" | "prune" | "merge" | "pull" | "cherry-pick" | "revert" | "am" | "read-tree" | "checkout-index" | "fast-import" | "bisect" => true,
        "reflog" => matches!(sub, "expire" | "delete" | "drop"),
        "gc" => has(args, "", &["--prune", "--aggressive"]),
        "clean" => has(args, "f", &["--force"]),
        "stash" => !matches!(sub, "list" | "show"),
        "push" => has(args, "fd", &["--force", "--force-with-lease", "--force-if-includes", "--mirror", "--delete", "--prune"]) || plain.iter().any(|word| word.starts_with('+') || word.starts_with(':')),
        "branch" => has(args, "dDmMfC", &["--delete", "--move", "--force"]),
        "tag" => has(args, "df", &["--delete", "--force"]),
        "worktree" => matches!(sub, "remove" | "prune" | "move"),
        "config" => args.iter().any(|arg| arg.starts_with("gc.") || arg.starts_with("core.worktree")),
        // 换整个项目的版本不行；取回指名的文件等于改写它，按这个角色能不能写它来判断。
        "checkout" | "switch" | "restore" => {
            let named: Vec<String> = match (command.as_str(), paths) {
                (_, Some(paths)) => paths.to_vec(),
                ("restore", None) => plain.iter().map(|word| word.to_string()).collect(),
                _ => return history_denied(),
            };
            // `restore --source <版本> 文件`：版本这个词不是文件。
            let source = args.iter().position(|arg| arg == "--source" || arg == "-s").and_then(|at| args.get(at + 1));
            for path in named.iter().filter(|path| Some(*path) != source) {
                let Some(cwd) = place.cwd.as_ref().filter(|_| !unknown(path) && !path.starts_with(':')) else { return history_denied() };
                let full = tidy(&cwd.join(path));
                let Ok(rel) = full.strip_prefix(place.root) else { return history_denied() };
                let rel = rel.iter().map(|part| part.to_string_lossy()).collect::<Vec<_>>().join("/");
                if rel.is_empty() || rel.contains('*') {
                    return history_denied();
                }
                // 目录按它里面的文件算。
                let verdict = write(&if full.is_dir() { format!("{rel}/_") } else { rel });
                if verdict != Decision::Allow {
                    return verdict;
                }
            }
            false
        }
        _ => false,
    };
    if denied { history_denied() } else { Decision::Allow }
}

/// 判断一条 shell 命令。`write` 是当前角色对某个文件的写权限。
pub fn decide(root: &Path, cwd: &Path, text: &str, write: &dyn Fn(&str) -> Decision) -> Decision {
    walk(&mut Place { root, cwd: Some(tidy(cwd)) }, text, write, 0)
}

fn walk(place: &mut Place, text: &str, write: &dyn Fn(&str) -> Decision, depth: usize) -> Decision {
    for words in commands(text) {
        let mut words = words.as_slice();
        // 前面的变量赋值和套在外面的命令。
        let mut wrapped = false;
        while let Some(word) = words.first() {
            let assignment = word.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
            if assignment && word.strip_prefix("GIT_DIR=").is_some_and(|dir| place.hits_repository(dir)) && depth < 4 {
                // 指明了仓库：后面的 git 命令按项目的仓库算。
                let rest: Vec<String> = words[1..].iter().skip_while(|word| !word.ends_with("git")).skip(1).cloned().collect();
                let verdict = git(&Place { root: place.root, cwd: None }, &rest, write);
                if verdict != Decision::Allow {
                    return verdict;
                }
            }
            let name = word.rsplit('/').next().unwrap_or_default();
            // 外层命令自己的选项和数字参数（`timeout 60`）。
            let option = wrapped && (word.starts_with('-') || word.starts_with(|c: char| c.is_ascii_digit()));
            if WRAPPERS.contains(&name) {
                wrapped = true;
            } else if !assignment && !option && !matches!(name, "{" | "!" | "if" | "then" | "else" | "do" | "while") {
                break;
            }
            words = &words[1..];
        }
        let Some((program, args)) = words.split_first() else { continue };
        let program = program.replace('\\', "/");
        let name = program.rsplit('/').next().unwrap_or_default().trim_end_matches(".exe");
        // 输出重定向进 .git。
        if words.windows(2).any(|pair| pair[0] == ">" && pair[1].contains(".git") && place.hits_repository(&pair[1])) {
            return history_denied();
        }
        let verdict = match name {
            "cd" | "pushd" => {
                if let Some(dir) = args.iter().find(|arg| !arg.starts_with('-')) {
                    place.enter(dir);
                }
                Decision::Allow
            }
            "git" => git(place, args, write),
            _ if DESTROYERS.contains(&name) => {
                let hit = args.iter().filter(|arg| !arg.starts_with('-')).map(|arg| arg.strip_prefix("of=").unwrap_or(arg)).any(|arg| place.hits_repository(arg));
                // chmod、tee 碰整个项目不算毁掉它，只看 .git。
                let whole = matches!(name, "rm" | "rmdir" | "mv" | "trash" | "shred");
                if hit && (whole || args.iter().any(|arg| arg.contains(".git"))) { history_denied() } else { Decision::Allow }
            }
            "find" if args.iter().any(|arg| matches!(arg.as_str(), "-delete" | "-exec" | "-execdir")) => {
                let deletes = args.iter().any(|arg| arg == "-delete" || arg.ends_with("rm"));
                let spares = args.windows(2).any(|pair| matches!(pair[0].as_str(), "!" | "-not"));
                if deletes && !spares && args.iter().any(|arg| arg == ".git" || place.hits_repository(arg) && arg.contains(".git")) { history_denied() } else { Decision::Allow }
            }
            _ if SHELLS.contains(&name) && depth < 4 => {
                let script = if name == "eval" { Some(args.join(" ")) } else { args.iter().position(|arg| arg.starts_with('-') && arg.ends_with('c')).and_then(|at| args.get(at + 1)).cloned() };
                script.map_or(Decision::Allow, |script| walk(&mut Place { root: place.root, cwd: place.cwd.clone() }, &script, write, depth + 1))
            }
            _ if INTERPRETERS.contains(&name) => {
                let code = args.join(" ");
                let removes = ["rmtree", "unlink", "remove_tree", "rm_rf", "rmSync", "os.remove", "os.rename", "shutil.move"].iter().any(|call| code.contains(call));
                let own = [".git'", ".git\"", ".git/"].iter().any(|name| code.contains(name)) && !code.contains("references/");
                if removes && own { history_denied() } else { Decision::Allow }
            }
            _ => Decision::Allow,
        };
        if verdict != Decision::Allow {
            return verdict;
        }
    }
    Decision::Allow
}

/// 去掉 here-document 的正文：那是写进文件的内容，不是命令。
fn without_heredocs(text: &str) -> String {
    let mut out = String::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        out.push_str(line);
        out.push('\n');
        // `<<<` 是一行以内的字符串，没有正文。
        let Some((_, after)) = line.split_once("<<").filter(|(_, after)| !after.starts_with('<')) else { continue };
        let end: String = after.trim_start_matches('-').trim_start().chars().filter(|c| !matches!(c, '\'' | '"' | '\\')).take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if !end.is_empty() {
            lines.by_ref().find(|line| line.trim() == end);
        }
    }
    out
}

/// 这条 shell 命令会改写、移走或删除的第一个已封存的文件。`sealed` 是相对 `root` 的路径。
///
/// 只认常见的写法。脚本语言里的写入认不出来，由 `veriport check` 按哈希事后发现。
pub fn changes_sealed(root: &Path, cwd: &Path, text: &str, sealed: &[&str]) -> Option<String> {
    sealed_target(&mut Place { root, cwd: Some(tidy(cwd)) }, &without_heredocs(text), sealed, 0)
}

fn sealed_target(place: &mut Place, text: &str, sealed: &[&str], depth: usize) -> Option<String> {
    for mut words in commands(text) {
        // 重定向的目标，连同 `>` 一起从参数里拿掉。
        let mut targets = Vec::new();
        while let Some(at) = words.iter().position(|word| word == ">") {
            targets.extend(words.drain(at..(at + 2).min(words.len())).nth(1));
        }
        let mut wrapped = false;
        let start = words.iter().position(|word| {
            let name = word.rsplit('/').next().unwrap_or_default();
            let assignment = word.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
            let option = wrapped && (word.starts_with('-') || word.starts_with(|c: char| c.is_ascii_digit()));
            let wrapper = WRAPPERS.contains(&name);
            wrapped |= wrapper;
            !(wrapper || assignment || option || matches!(name, "{" | "!" | "if" | "then" | "else" | "do" | "while"))
        });
        let words = start.map_or(&[][..], |at| &words[at..]);
        if let Some((program, args)) = words.split_first() {
            let program = program.replace('\\', "/").to_ascii_lowercase();
            let name = program.rsplit('/').next().unwrap_or_default().trim_end_matches(".exe");
            let plain = || args.iter().filter(|arg| !arg.starts_with('-')).cloned();
            match name {
                "cd" | "pushd" => {
                    if let Some(dir) = plain().next() {
                        place.enter(&dir);
                    }
                }
                "rm" | "unlink" | "shred" | "truncate" | "trash" | "mv" | "tee" | "set-content" | "add-content" | "out-file" | "remove-item" | "move-item" => targets.extend(plain()),
                "dd" => targets.extend(args.iter().filter_map(|arg| arg.strip_prefix("of=")).map(String::from)),
                "sed" | "perl" if has(args, "i", &["--in-place"]) => targets.extend(plain()),
                // 复制只改写目的地；目的地是目录时，写的是其中同名的文件。
                "cp" | "install" | "ln" | "copy-item" => {
                    let mut from: Vec<String> = plain().collect();
                    if let Some(to) = from.pop() {
                        targets.extend(from.iter().filter_map(|path| path.trim_end_matches('/').rsplit('/').next()).map(|name| format!("{}/{name}", to.trim_end_matches('/'))));
                        // 目录本身不算被改写。
                        if !place.cwd.as_ref().is_some_and(|cwd| cwd.join(&to).is_dir()) {
                            targets.push(to);
                        }
                    }
                }
                _ if SHELLS.contains(&name) && depth < 4 => {
                    let script = if name == "eval" { Some(args.join(" ")) } else { args.iter().position(|arg| arg.starts_with('-') && arg.ends_with('c')).and_then(|at| args.get(at + 1)).cloned() };
                    let inner = script.and_then(|script| sealed_target(&mut Place { root: place.root, cwd: place.cwd.clone() }, &script, sealed, depth + 1));
                    if inner.is_some() {
                        return inner;
                    }
                }
                _ => {}
            }
        }
        for target in targets.iter().filter(|target| !unknown(target)) {
            let Some(full) = place.cwd.as_ref().map(|cwd| cwd.join(target)).or_else(|| Path::new(target).is_absolute().then(|| PathBuf::from(target))) else { continue };
            let full = tidy(&full);
            let Ok(rel) = full.strip_prefix(place.root) else { continue };
            let rel = rel.iter().map(|part| part.to_string_lossy()).collect::<Vec<_>>().join("/");
            let pattern = rel.contains(['*', '?', '[']).then(|| globset::GlobBuilder::new(&rel).literal_separator(true).build().ok()).flatten().map(|glob| glob.compile_matcher());
            // 目录按它里面的文件算。
            let hit = sealed.iter().find(|path| **path == rel || path.strip_prefix(rel.as_str()).is_some_and(|rest| rest.starts_with('/')) || pattern.as_ref().is_some_and(|glob| glob.is_match(path)));
            if let Some(hit) = hit {
                return Some(hit.to_string());
            }
        }
    }
    None
}

/// 编辑工具写 `.git` 里的文件。
pub fn decide_edit(rel: &str) -> Decision {
    if rel == ".git" || rel.starts_with(".git/") { history_denied() } else { Decision::Allow }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// 工作目录下一个项目 `x-rs`，项目里 `references/upstream` 是另一个仓库；`elsewhere` 与项目无关。
    fn place(name: &str) -> (Dir, PathBuf) {
        let work = std::env::temp_dir().join(format!("veriport-guard-git-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        for dir in ["x-rs/.git", "x-rs/src", "x-rs/veriport", "x-rs/references/upstream/.git", "elsewhere/.git"] {
            fs::create_dir_all(work.join(dir)).unwrap();
        }
        fs::write(work.join("x-rs").join(crate::project::GUARD), "{}").unwrap();
        let work = work.canonicalize().unwrap();
        (Dir(work.clone()), work)
    }

    fn denied(cwd: &Path, root: &Path, command: &str) -> bool {
        // 只有 src/ 能写，像实现 Agent 那样。
        let write = |rel: &str| if rel.starts_with("src/") { Decision::Allow } else { Decision::Deny(String::new()) };
        decide(root, cwd, command, &write) != Decision::Allow
    }

    #[test]
    fn history_cannot_be_destroyed_or_rewritten() {
        let (_dir, work) = place("deny");
        let root = work.join("x-rs");
        for command in [
            "rm -rf .git",
            "rm -rf ./.git/objects",
            "cargo build && rm -r .git",
            "rm -rf \"$PWD/.git\"",
            "rm -rf .git*",
            "rm -rf ../x-rs",
            "mv .git /tmp/old",
            "find . -name .git -exec rm -rf {} +",
            "echo ref > .git/HEAD",
            "bash -c 'rm -rf .git'",
            "python3 -c \"import shutil; shutil.rmtree('.git')\"",
            "git reset --hard",
            "git reset --hard HEAD~3",
            "git reset HEAD~1",
            "git -C . reset --hard",
            "git -c user.name=x reset --hard",
            "sudo git reset --hard",
            "GIT_DIR=.git git reset --hard",
            "cd references && cd .. && git reset --hard",
            "cd $PROJECT && git reset --hard",
            "git commit --amend -m x",
            "git commit -am x --amend",
            "git rebase -i HEAD~3",
            "git push --force origin main",
            "git push -f",
            "git push origin +main",
            "git branch -D veriport-snapshots",
            "git clean -fdx",
            "git checkout main",
            "git checkout -- .",
            "git checkout abc1234 -- veriport/lock.json",
            "git checkout -f",
            "git switch -C x",
            "git restore --source=abc1234 .",
            "git stash",
            "git update-ref -d refs/heads/veriport-snapshots",
            "git reflog expire --expire=now --all",
            "git filter-branch --all",
            "git -c user.email=snapshots@veriport.invalid commit -m x",
        ] {
            assert!(denied(&root, &root, command), "应当拦下：{command}");
        }
        // 从工作目录发出的命令。
        assert!(denied(&work, &root, "cd x-rs && git reset --hard"));
        assert!(denied(&work, &root, "git -C x-rs rebase main"));
        assert!(denied(&work, &root, "rm -rf x-rs"));
    }

    #[test]
    fn sealed_files_are_not_rewritten_from_the_shell() {
        let (_dir, work) = place("sealed");
        let root = work.join("x-rs");
        for dir in ["tests/acceptance/cases", "tests/fixtures/a", "scratch"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let sealed = ["tests/acceptance/candidate.yaml", "tests/acceptance/cases/m1.yaml", "tests/fixtures/a/in.tsv"];
        let hit = |cwd: &Path, command: &str| changes_sealed(&root, cwd, command, &sealed);
        for command in [
            "sed -i '' 's/a/b/' tests/acceptance/cases/m1.yaml",
            "sed -i.bak s/a/b/ tests/acceptance/cases/m1.yaml",
            "perl -pi -e 's/a/b/' tests/acceptance/cases/m1.yaml",
            "echo x > tests/acceptance/cases/m1.yaml",
            "echo x >> ./tests/acceptance/cases/m1.yaml",
            "cat fixed.yaml | tee tests/acceptance/cases/m1.yaml",
            "cat > tests/acceptance/cases/m1.yaml <<'EOF'\ncases: []\nEOF",
            "cp scratch/m1.yaml tests/acceptance/cases/m1.yaml",
            "cp scratch/m1.yaml tests/acceptance/cases/",
            "cp scratch/m1.yaml tests/acceptance/cases",
            "mv tests/acceptance/cases/m1.yaml scratch/",
            "rm -f tests/acceptance/cases/*.yaml",
            "rm -rf tests/fixtures/a",
            "cd tests/acceptance && sed -i '' s/a/b/ cases/m1.yaml",
            "bash -c 'echo x > tests/fixtures/a/in.tsv'",
            "ls && time dd if=/dev/null of=tests/fixtures/a/in.tsv",
        ] {
            assert!(hit(&root, command).is_some(), "应当拦下：{command}");
        }
        assert_eq!(hit(&work, "cd x-rs && rm tests/acceptance/candidate.yaml").as_deref(), Some("tests/acceptance/candidate.yaml"));
        for command in [
            "cat tests/acceptance/cases/m1.yaml",
            "sed -n 1,20p tests/acceptance/cases/m1.yaml",
            "grep -n run tests/acceptance/cases/m1.yaml > scratch/runs.txt",
            "diff tests/acceptance/cases/m1.yaml scratch/m1.yaml 2>/dev/null",
            "cp tests/acceptance/cases/m1.yaml validation/m1.yaml",
            "cp scratch/m2.yaml tests/acceptance/cases/",
            "cat > tests/acceptance/cases/m2.yaml <<'EOF'\n> tests/acceptance/cases/m1.yaml\nrm tests/fixtures/a/in.tsv\nEOF",
            "echo x > tests/fixtures/b.tsv",
            "rm -rf tests/fixtures/b",
            "sort <<< tests/fixtures/a/in.tsv",
            "echo 'rm tests/fixtures/a/in.tsv'",
            "cd scratch && rm -rf tests",
            "echo x > $OUT/m1.yaml",
        ] {
            assert_eq!(hit(&root, command), None, "不该拦：{command}");
        }
    }

    #[test]
    fn looking_around_and_other_repositories_are_fine() {
        let (_dir, work) = place("allow");
        let root = work.join("x-rs");
        for command in [
            "git status",
            "git log --oneline -5",
            "git diff",
            "git show abc1234:src/main.rs",
            "git reset",
            "git reset HEAD src/main.rs",
            "git add src",
            "git commit -m 'work in progress'",
            "git branch",
            "git stash list",
            "git checkout -- src/main.rs",
            "git restore src/main.rs",
            "git restore --source abc1234 src/main.rs",
            "ls -la .git",
            "cat .gitignore",
            "rm -rf target",
            "rm -f src/old.rs .gitignore.bak",
            "echo 'never run git reset --hard'",
            "grep -rn 'rm -rf .git' docs",
            "git clone https://example.org/tool.git references/upstream",
            "cd references/upstream && git reset --hard v1.2 && git clean -fdx",
            "git -C references/upstream checkout v1.2",
            "rm -rf references/upstream/.git",
            "cd ../elsewhere && git reset --hard",
            "cd /tmp && rm -rf veriport-scratch",
        ] {
            assert!(!denied(&root, &root, command), "不该拦：{command}");
        }
    }
}
