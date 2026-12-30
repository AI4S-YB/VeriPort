//! 项目的版本记录：每到要紧的时候由工具存一份快照，研究者可以看改了什么、退回到哪一版。
//!
//! 快照是 git 提交，放在项目自己的仓库里、单独的分支 [`BRANCH`] 上：
//!
//! - 项目目录已经是仓库的，就用它：用户的分支、暂存区和工作区都不动，只多出这一条分支；
//! - 不是的，建一个。项目落在一个更大的仓库里面时也这样做：外层仓库里不提交任何东西；
//! - 提交用底层命令完成（自己的索引、固定的署名、不读用户的 git 配置、不运行钩子、内容逐字节原样），
//!   换一台机器、换一个用户，存下来的都一样。
//!
//! 快照里是项目的全部文件，除了：`.gitignore` 排除的、留出数据和其他有角色禁读的文件
//! （否则实现 Agent 看历史就能看到它们）、`references/`、运行记录，以及超过 [`LARGE`] 的非实现文件。
//!
//! 退回只动实现（契约里算作实现的那些文件）。验收标准、研究者的决定、发现记录和事件日志留在现在的样子：
//! 它们记的是“发生过什么、凭什么验收”，不随代码变回去。里程碑的“通过”是对代码的判断，所以只会被收回，不会被授予。

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use anyhow::{bail, Context, Result};
use globset::GlobSet;
use serde::{Deserialize, Serialize};

use crate::events::{self, EvalBrief};
use crate::guard::{self, Op};
use crate::owners::{self, canonical, Survey};
use crate::project::{self, Project, State};
use crate::{attest, branches, checks, launch, lock, shadow};

mod bootstrap;
pub use bootstrap::{check_worktrees, recover_git};

/// 快照所在的分支。
pub const BRANCH: &str = "veriport-snapshots";
const REF: &str = "refs/heads/veriport-snapshots";
/// 快照的署名。不用用户自己的：这些提交是工具做的。
pub const AUTHOR: &str = "VeriPort";
pub const EMAIL: &str = "snapshots@veriport.invalid";
/// 指定用哪个 git；指向不存在的文件等于没有 git。
pub const GIT_ENV: &str = "VERIPORT_GIT";
/// 不属于实现的文件超过这么大就不进快照，否则一次采集就能让仓库涨几个 GB。
pub const LARGE: u64 = 20 * 1024 * 1024;

/// 每条命令都会改的文件：存进快照，但不列在“改了什么”里，否则每一条都是它。
const QUIET: [&str; 1] = [events::EVENTS];
const LEDGER: &str = "veriport/ledger.md";

// ───────────────────────── git ─────────────────────────

/// 能用的 git。macOS 上 `/usr/bin/git` 总是在，没装命令行工具时它只会弹窗，所以先问一声。
pub fn find_git() -> Option<PathBuf> {
    if let Some(given) = std::env::var_os(GIT_ENV).filter(|given| !given.is_empty()) {
        let path = PathBuf::from(given);
        #[cfg(windows)]
        if let Some(git) = bootstrap::path_shim(&path) {
            return Some(git);
        }
        return path.is_file().then_some(path);
    }
    default_git()
}

pub(crate) fn default_git() -> Option<PathBuf> {
    #[cfg(windows)]
    let path = launch::which("git").or_else(|| {
        [("ProgramFiles", "Git/cmd/git.exe"), ("LOCALAPPDATA", "Programs/Git/cmd/git.exe")]
            .into_iter()
            .filter_map(|(base, rel)| std::env::var_os(base).map(|dir| PathBuf::from(dir).join(rel)))
            .find(|path| path.is_absolute() && path.is_file())
    })?;
    #[cfg(not(windows))]
    let path = launch::which("git")?;
    let placeholder = cfg!(target_os = "macos") && path == Path::new("/usr/bin/git") && !crate::setup::has_linker();
    (!placeholder).then_some(path)
}

/// 怎么装 git。
pub fn how_to_install() -> &'static str {
    if cfg!(target_os = "macos") {
        t!("it comes with Apple's command line tools: xcode-select --install", "它在苹果的命令行工具里：xcode-select --install")
    } else if cfg!(windows) {
        t!("install Git for Windows (https://git-scm.com)", "安装 Git for Windows（https://git-scm.com）")
    } else {
        t!("install it with the system's package manager, e.g. sudo apt-get install git", "用系统的包管理器安装，例如 sudo apt-get install git")
    }
}

pub(crate) struct Git {
    program: PathBuf,
    root: PathBuf,
    /// 这个目录的快照存在哪条分支上：项目是 [`REF`]，里程碑的 worktree 各有自己的一条。
    reference: String,
}

/// Git for Windows treats the extended-length prefix returned by
/// canonicalize as part of the repository name when passed in GIT_DIR.
pub(crate) fn git_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(name) = path.to_str() {
        if let Some(share) = name.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{share}"));
        }
        if let Some(drive) = name.strip_prefix(r"\\?\").filter(|s| s.as_bytes().get(1)==Some(&b':')) {
            return PathBuf::from(drive);
        }
    }
    path.to_owned()
}

impl Git {
    /// 项目自己的仓库；还没有就是空的。
    pub(crate) fn open(root: &Path) -> Result<Option<Git>> {
        let program = find_git().with_context(|| tf!("git is not installed; {}", "没有安装 git；{}", how_to_install()))?;
        let reference = branches::mark(root).map_or_else(|| REF.to_string(), |mark| branches::reference(&mark.milestone));
        let dir = root.join(".git");
        if dir.is_dir() && !dir.join("objects").try_exists()? && !dir.join("commondir").try_exists()? {
            bail!("{}", t!(
                "Incomplete Git repository (.git/objects missing). Inspect with veriport recover --git --dry-run before starting a milestone.",
                "Git 仓库不完整，缺少 .git/objects。开始里程碑前请运行 veriport recover --git --dry-run 检查。"
            ));
        }
        Ok(dir.try_exists()?.then(|| Git { program, root: root.to_path_buf(), reference }))
    }

    pub(crate) fn open_or_create(root: &Path) -> Result<Git> {
        if let Some(git) = Self::open(root)? {
            return Ok(git);
        }
        // Prepare the entire .git directory in isolation. A failed git init
        // must not leave a partial repository that all later snapshots inherit.
        let stage = crate::storage::Scratch::new(root)?;
        let mut git = Self::initialize(&stage.0)?;
        if let Err(error) = fs::rename(stage.0.join(".git"), root.join(".git")) {
            // Another command may have finished creating the repository.
            return Self::open(root)?.ok_or_else(|| error.into());
        }
        git.root = root.to_path_buf();
        Ok(git)
    }

    fn initialize(root: &Path) -> Result<Git> {
        let program = find_git().context("git")?;
        let git = Git { program, root: root.to_path_buf(), reference: REF.to_string() };
        // 空模板：不带示例钩子。HEAD 指向快照分支，`git log`、`git diff` 和图形客户端直接就能用。
        git.run(&["init", "-q", "--template="], None)?;
        git.run(&["symbolic-ref", "HEAD", REF], None)?;
        bootstrap::exclude(&root.join(".git"))?;
        Ok(git)
    }

    fn command(&self) -> std::process::Command {
        let mut command = crate::background_command(&self.program);
        // 调用者可能本身就在某个 git 钩子里，那些变量会把提交引到别的仓库去。
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NAMESPACE", "GIT_COMMON_DIR", "GIT_PREFIX", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT", "GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE"] {
            command.env_remove(name);
        }
        let nowhere = if cfg!(windows) { "NUL" } else { "/dev/null" };
        command
            .current_dir(git_path(&self.root))
            .env("GIT_DIR", ".git")
            .env("GIT_WORK_TREE", ".")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", nowhere)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C");
        for (role, name) in [("AUTHOR", AUTHOR), ("COMMITTER", AUTHOR)] {
            command.env(format!("GIT_{role}_NAME"), name).env(format!("GIT_{role}_EMAIL"), EMAIL);
        }
        // 仓库自己的配置里可以写要运行的程序（钩子、fsmonitor），这里一律不用。
        #[cfg(windows)]
        command.args(["-c", "core.longpaths=true"]);
        for setting in [
            format!("core.hooksPath={nowhere}"),
            format!("core.excludesFile={nowhere}"),
            "core.fsmonitor=false".into(),
            "core.quotePath=false".into(),
            "log.showSignature=false".into(),
            "log.showRoot=true".into(),
            "i18n.commitEncoding=UTF-8".into(),
            "i18n.logOutputEncoding=UTF-8".into(),
        ] {
            command.arg("-c").arg(setting);
        }
        command
    }

    pub(crate) fn run(&self, args: &[&str], input: Option<Vec<u8>>) -> Result<Vec<u8>> {
        self.run_with(args, input, None)
    }

    /// 运行一条 git 命令，返回标准输出。`index` 是临时索引；用户的暂存区不动。
    fn run_with(&self, args: &[&str], input: Option<Vec<u8>>, index: Option<&Path>) -> Result<Vec<u8>> {
        let mut command = self.command();
        if let Some(index) = index {
            command.env("GIT_INDEX_FILE", git_path(index));
        }
        let mut child = command
            .args(args)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| tf!("cannot run {}", "无法运行 {}", self.program.display()))?;
        // 边写边读：输入和输出都可能比管道的缓冲区大。
        let writer = input.and_then(|input| child.stdin.take().map(|mut stdin| std::thread::spawn(move || stdin.write_all(&input))));
        let output = child.wait_with_output()?;
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            bail!("git {}: {}", args.first().unwrap_or(&""), said.trim().lines().last().unwrap_or(t!("failed", "失败")));
        }
        Ok(output.stdout)
    }

    /// 运行一条用退出码说话的 git 命令，返回退出码和标准输出。
    pub(crate) fn ask(&self, args: &[&str]) -> Result<(Option<i32>, Vec<u8>)> {
        let output = self.command().args(args).stdin(Stdio::null()).output().with_context(|| tf!("cannot run {}", "无法运行 {}", self.program.display()))?;
        Ok((output.status.code(), output.stdout))
    }

    pub(crate) fn line(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.run(args, None)?).trim().to_string())
    }

    /// 最新的快照。
    fn head(&self) -> Option<String> {
        self.line(&["rev-parse", "--verify", "--quiet", &format!("{}^{{commit}}", self.reference)]).ok().filter(|id| !id.is_empty())
    }
}

/// 用完就删的索引文件。
struct TempIndex(PathBuf);

impl TempIndex {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("veriport-index-{}", project::unique())))
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// 项目外面有没有一个更大的仓库。
pub fn surrounding(root: &Path) -> Option<PathBuf> {
    root.ancestors().skip(1).find(|dir| dir.join(".git").exists()).map(Path::to_path_buf)
}

// ───────────────────────── 哪些文件 ─────────────────────────

/// 哪些文件算实现，哪些文件不进快照。
pub(crate) struct Scope {
    sources: GlobSet,
    /// 即使匹配了 `sources` 也不算实现：验收标准和各种记录。
    kept: GlobSet,
    /// 不进快照。
    private: GlobSet,
}

impl Scope {
    /// `strict` 时验收清单读不懂就报错；存快照时不为此失败，按默认的实现范围处理。
    pub(crate) fn new(project: &Project, strict: bool) -> Result<Self> {
        let rules = project.guard()?;
        let owned = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        let mut sources = checks::Candidate::default().sources;
        match checks::candidate(&project.root) {
            Ok(spec) => sources.extend(spec.sources),
            Err(error) if strict => return Err(error),
            Err(_) => {}
        }
        sources.extend(owned(&["rust-toolchain", "rust-toolchain.toml", ".cargo/**", "benches/**", "examples/**"]));
        let mut kept = owned(&["veriport/**", "decisions/**", "validation/**", "specs/**", "holdout/**", "references/**", "target/**"]);
        kept.extend(rules.lock.contract.iter().chain(&rules.lock.evidence).cloned());
        let mut private = owned(&["holdout/**", "references/**", "target/**", events::ACTOR_MARK, "veriport/.*.busy", branches::MARK, crate::effort::FILE]);
        for entry in fs::read_dir(&project.root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && shadow::is_venv(&entry.path()) {
                let pattern = format!("{}/**", globset::escape(&entry.file_name().to_string_lossy()));
                kept.push(pattern.clone());
                private.push(pattern);
            }
        }
        private.push(format!("{}/**", crate::inquiry::DIR));
        private.push(format!("{}/**", launch::RUNS_DIR));
        // 评估方的密钥，以及建在项目里面的评估方目录（里面有留出数据），任何角色都不能看。
        private.push(format!("**/{}", guard::KEY_FILE));
        if let Some(inside) = guard::local_evaluator_base(project).and_then(|base| base.strip_prefix(&project.root).ok().and_then(Path::to_str).map(str::to_string)).filter(|rel| !rel.is_empty()) {
            private.push(format!("{}/**", globset::escape(&inside)));
        }
        private.extend(rules.rules.iter().filter(|rule| rule.deny.contains(&Op::Read)).flat_map(|rule| rule.paths.iter().cloned()));
        Ok(Self { sources: lock::glob_set(&sources)?, kept: lock::glob_set(&kept)?, private: lock::glob_set(&private)? })
    }

    fn implementation(&self, rel: &str) -> bool {
        self.sources.is_match(rel) && !self.kept.is_match(rel)
    }

    /// 在里程碑分支和主项目之间来回带的文件：实现，以及随实现写的说明、许可证这些。
    /// 契约、验收标准和各种记录只认主项目里的，见 [`crate::branches`]。
    pub(crate) fn carried(&self, rel: &str) -> bool {
        !self.kept.is_match(rel) && !self.private.is_match(rel) && !rel.starts_with("benchmarks/runs/") && !rel.starts_with("tests/regression/")
    }
}

/// git 不收、或者交给它会读错的路径。
fn awkward(rel: &str) -> bool {
    rel.starts_with('"') || rel.contains('\n') || rel.split('/').any(|part| part.is_empty() || part.eq_ignore_ascii_case(".git"))
}

/// 把工作区现在的样子写成一棵树。返回树的编号和因为太大（或路径特殊）没有收进来的文件数。
pub(crate) fn write_tree(git: &Git, scope: &Scope) -> Result<(String, usize)> {
    let index = TempIndex::new();
    // 索引是空的，所以列出的是全部没有被 .gitignore 排除的文件。
    let listed = git.run_with(&["ls-files", "-z", "--others", "--exclude-standard"], None, Some(&index.0))?;
    let mut skipped = 0;
    let mut wanted = BTreeSet::new();
    let project = Project { root: git.root.clone() };
    let rules = project.guard()?;
    let evidence = lock::glob_set(&rules.lock.evidence)?;
    let sealed = lock::load(&project)?.evidence;
    for raw in listed.split(|byte| *byte == 0).filter(|raw| !raw.is_empty()) {
        match std::str::from_utf8(raw) {
            // 末尾带斜杠的是里面另有仓库的目录。
            Ok(rel) if rel.ends_with('/') || scope.private.is_match(rel) || rel.ends_with(".busy") => {}
            Ok(rel) if evidence.is_match(rel) && !sealed.contains_key(rel) => {
                if fs::symlink_metadata(git.root.join(rel)).is_ok_and(|m| m.len() > LARGE) {
                    skipped += 1;
                }
            }
            Ok(rel) => {
                wanted.insert(rel.to_string());
            }
            Err(_) => skipped += 1,
        }
    }
    // 实现文件不看 .gitignore：代码指纹算了它们，退回时少一个就对不上。
    wanted.extend(lock::walk(&git.root)?.into_iter().filter(|rel| scope.implementation(rel)));

    let (mut paths, mut modes, mut entries) = (Vec::new(), Vec::new(), Vec::new());
    for rel in wanted {
        let path = git.root.join(&rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| rel.clone()),
        };
        if awkward(&rel) || (meta.len() > LARGE && !scope.implementation(&rel)) {
            skipped += 1;
        } else if meta.is_symlink() {
            let target = fs::read_link(&path)?.to_string_lossy().replace('\\', "/");
            let id = git.run(&["hash-object", "-w", "--no-filters", "--stdin"], Some(target.into_bytes()))?;
            entries.push(format!("120000 {}\t{rel}\0", String::from_utf8_lossy(&id).trim()));
        } else if meta.is_file() {
            modes.push(if executable(&meta) { "100755" } else { "100644" });
            paths.push(rel);
        }
    }
    let ids = git.run(&["hash-object", "-w", "--no-filters", "--stdin-paths"], Some(paths.iter().map(|rel| format!("{rel}\n")).collect::<String>().into_bytes()))?;
    let ids = String::from_utf8_lossy(&ids);
    let ids: Vec<&str> = ids.lines().collect();
    if ids.len() != paths.len() {
        bail!("{}", t!("files changed while they were being read", "读取文件时它们正在变动"));
    }
    entries.extend(paths.iter().zip(&modes).zip(&ids).map(|((rel, mode), id)| format!("{mode} {id}\t{rel}\0")));
    git.run_with(&["update-index", "-z", "--index-info"], Some(entries.concat().into_bytes()), Some(&index.0))?;
    let tree = git.run_with(&["write-tree"], None, Some(&index.0))?;
    Ok((String::from_utf8_lossy(&tree).trim().to_string(), skipped))
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}

// ───────────────────────── 快照 ─────────────────────────

/// 为什么存了这份快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Init,
    Eval,
    Submit,
    Milestone,
    Approve,
    Relock,
    /// 研究者在界面里改文档之前（那时的内容还没有存过）和之后。
    BeforeEdit,
    Edit,
    BeforeRollback,
    Rollback,
    /// 为一个里程碑建立分支之前。
    Branch,
    /// 一个里程碑的分支并进来之后。
    Merge,
    /// 不是工具存的：有人在这个分支上自己提交了一次。
    Other,
}

impl Kind {
    const ALL: [Kind; 12] = [Kind::Init, Kind::Eval, Kind::Submit, Kind::Milestone, Kind::Approve, Kind::Relock, Kind::BeforeEdit, Kind::Edit, Kind::BeforeRollback, Kind::Rollback, Kind::Branch, Kind::Merge];

    pub fn key(self) -> &'static str {
        match self {
            Kind::Init => "init",
            Kind::Eval => "eval",
            Kind::Submit => "submit",
            Kind::Milestone => "milestone",
            Kind::Approve => "approve",
            Kind::Relock => "relock",
            Kind::BeforeEdit => "before-edit",
            Kind::Edit => "edit",
            Kind::BeforeRollback => "before-rollback",
            Kind::Rollback => "rollback",
            Kind::Branch => "branch",
            Kind::Merge => "merge",
            Kind::Other => "commit",
        }
    }
}

/// 存快照时那次评估的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    pub build_ok: bool,
    pub passed: usize,
    pub total: usize,
    pub failed: usize,
}

impl Tally {
    pub fn ok(&self) -> bool {
        self.build_ok && self.failed == 0
    }

    pub fn label(&self) -> String {
        if !self.build_ok {
            t!("build failed", "构建失败").to_string()
        } else if self.failed == 0 {
            tf!("all checks passed ({} / {})", "检查全部通过（{} / {}）", self.passed, self.total)
        } else {
            tf!("{} failed ({} / {} passed)", "{} 项检查未通过（通过 {} / {}）", plural(self.failed, "check"), self.passed, self.total)
        }
    }
}

impl From<&EvalBrief> for Tally {
    fn from(brief: &EvalBrief) -> Self {
        let (passed, total) = brief.totals();
        Self { build_ok: brief.build_ok, passed, total, failed: brief.failed.len() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Added,
    Modified,
    Deleted,
}

/// 一个有变化的文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub edit: Edit,
    /// 增加和删去的行数；二进制文件没有。
    pub lines: Option<(u64, u64)>,
    /// 属于实现：退回时会动的就是这些文件。
    pub implementation: bool,
    mode: String,
    blob: String,
}

impl Change {
    pub fn mark(&self) -> &'static str {
        match self.edit {
            Edit::Added => "A",
            Edit::Modified => "M",
            Edit::Deleted => "D",
        }
    }

    pub fn lines_text(&self) -> String {
        self.lines.map_or(t!("binary", "二进制").to_string(), |(added, removed)| format!("+{added} −{removed}"))
    }
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    /// 完整的提交编号。
    pub id: String,
    /// RFC 3339，本地时间。
    pub time: String,
    pub kind: Kind,
    /// 里程碑编号、批准人，或者退回到哪一份。
    pub subject: String,
    pub result: Option<Tally>,
    /// 因为太大没有收进来的文件数。
    pub skipped: usize,
    /// 相对上一份快照改了哪些文件（事件日志不列）。
    pub changes: Vec<Change>,
}

pub fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

impl Snapshot {
    pub fn title(&self) -> String {
        let result = self.result.map(|result| result.label()).unwrap_or_default();
        match self.kind {
            Kind::Init => t!("Project created", "建立项目").to_string(),
            Kind::Eval => tf!("Local evaluation: {result}", "本地评估：{result}"),
            Kind::Submit => tf!("Independent evaluation: {result}", "独立评估：{result}"),
            Kind::Milestone => tf!("Milestone {} passed", "里程碑 {} 通过", self.subject),
            Kind::Approve => tf!("Contract approved by {}", "契约由 {} 批准", self.subject),
            Kind::Relock => tf!("Acceptance criteria relocked by {}", "验收标准由 {} 重新锁定", self.subject),
            Kind::BeforeEdit => tf!("Just before the researcher changed {}", "研究者修改 {} 之前", self.subject),
            Kind::Edit => tf!("Researcher changed {}", "研究者修改了 {}", self.subject),
            Kind::BeforeRollback => tf!("Just before rolling back to {}", "退回到 {} 之前", short(&self.subject)),
            Kind::Rollback => tf!("Rolled back to {}", "已退回到 {}", short(&self.subject)),
            Kind::Branch => tf!("Branch started: {}", "建立分支：{}", self.subject),
            Kind::Merge => tf!("Milestone {} merged: {result}", "并入里程碑 {}：{result}", self.subject),
            Kind::Other => self.subject.clone(),
        }
    }

    /// `MM-DD HH:MM`。
    pub fn when(&self) -> String {
        self.time.get(5..16).unwrap_or(&self.time).replace('T', " ")
    }

    pub fn implementation_changes(&self) -> usize {
        self.changes.iter().filter(|change| change.implementation).count()
    }

    /// 例如 `12 files, 3 of the implementation`。
    pub fn changes_text(&self) -> String {
        changes_text(&self.changes)
    }

    fn message(&self) -> String {
        // 提交信息固定用英文：它跟着仓库走，不随界面语言变。界面上的文字由下面的字段重新拼出来。
        let result = self.result.map(|r| if !r.build_ok { "build failed".to_string() } else { format!("{} of {} checks passed, {} failed", r.passed, r.total, r.failed) });
        let head = [Some(self.subject.clone()).filter(|subject| !subject.is_empty()), result].into_iter().flatten().collect::<Vec<_>>().join(": ");
        let mut text = format!("{}{}{head}\n\nVeriPort-Snapshot: {}\n", self.kind.key(), if head.is_empty() { "" } else { ": " }, self.kind.key());
        if !self.subject.is_empty() {
            text += &format!("VeriPort-Subject: {}\n", self.subject);
        }
        if let Some(result) = self.result {
            let verdict = if !result.build_ok { "build-failed" } else if result.failed > 0 { "failed" } else { "passed" };
            text += &format!("VeriPort-Verdict: {verdict}\nVeriPort-Checks: {} {} {}\n", result.passed, result.total, result.failed);
        }
        if self.skipped > 0 {
            text += &format!("VeriPort-Left-Out: {}\n", self.skipped);
        }
        text
    }

    /// 从提交信息读回来。只认工具自己署名的提交。
    fn parse(id: &str, time: &str, email: &str, message: &str) -> Self {
        let field = |name: &str| message.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(": ")).unwrap_or_default();
        let kind = Kind::ALL.into_iter().find(|kind| email == EMAIL && kind.key() == field("VeriPort-Snapshot"));
        let mut snapshot = Self { id: id.into(), time: time.into(), kind: Kind::Other, subject: message.lines().next().unwrap_or_default().into(), result: None, skipped: 0, changes: Vec::new() };
        if let Some(kind) = kind {
            snapshot.kind = kind;
            snapshot.subject = field("VeriPort-Subject").to_string();
            snapshot.skipped = field("VeriPort-Left-Out").parse().unwrap_or(0);
            let counts: Vec<usize> = field("VeriPort-Checks").split(' ').filter_map(|n| n.parse().ok()).collect();
            if let [passed, total, failed] = counts[..] {
                snapshot.result = Some(Tally { build_ok: field("VeriPort-Verdict") != "build-failed", passed, total, failed });
            }
        }
        snapshot
    }
}

/// 只有英文用得到：`1 file`、`2 files`。中文只要数字，见 `tf!` 的两种写法。
fn plural(count: usize, noun: &str) -> String {
    match (crate::lang::current(), count) {
        (crate::lang::Lang::Zh, _) => count.to_string(),
        (_, 1) => format!("1 {noun}"),
        _ => format!("{count} {noun}s"),
    }
}

pub fn changes_text(changes: &[Change]) -> String {
    let own = changes.iter().filter(|change| change.implementation).count();
    match (changes.len(), own) {
        (0, _) => t!("no files changed", "没有文件变化").to_string(),
        (all, 0) => tf!("{} changed, none of the implementation", "改动 {} 个文件，不涉及实现", plural(all, "file")),
        (all, own) => tf!("{} changed, {own} of the implementation", "改动 {} 个文件，其中实现 {own} 个", plural(all, "file")),
    }
}

/// 存一份快照，返回它的编号。
pub fn snapshot(project: &Project, kind: Kind, subject: &str, result: Option<Tally>) -> Result<String> {
    let git = Git::open_or_create(&project.root)?;
    let scope = Scope::new(project, false)?;
    let subject = subject.split_whitespace().collect::<Vec<_>>().join(" ");
    // 别的命令或 Agent 可能正在写文件、也在存快照，撞上了就重来。
    let mut attempt = 0;
    loop {
        attempt += 1;
        match commit(&git, &scope, kind, &subject, result) {
            Err(_) if attempt < 3 => std::thread::sleep(std::time::Duration::from_millis(100)),
            done => return done,
        }
    }
}

fn commit(git: &Git, scope: &Scope, kind: Kind, subject: &str, result: Option<Tally>) -> Result<String> {
    let parent = git.head();
    let (tree, skipped) = write_tree(git, scope)?;
    let message = Snapshot { id: String::new(), time: String::new(), kind, subject: subject.into(), result, skipped, changes: Vec::new() }.message();
    let mut args = vec!["commit-tree", tree.as_str()];
    if let Some(parent) = &parent {
        args.extend(["-p", parent]);
    }
    let id = String::from_utf8_lossy(&git.run(&args, Some(message.into_bytes()))?).trim().to_string();
    // 最后一个参数是预期的旧值：期间有别人存了一份，这里就失败重来，不会盖掉它。
    git.run(&["update-ref", "-m", "veriport snapshot", &git.reference, &id, parent.as_deref().unwrap_or("")], None)?;
    // 用户没有自己的分支时，让 `git status` 和 `git diff` 相对最新的快照显示。
    if git.line(&["symbolic-ref", "--quiet", "HEAD"]).is_ok_and(|head| head == git.reference) {
        let _ = git.run(&["read-tree", &id], None).and_then(|_| git.run(&["update-index", "-q", "--refresh"], None));
    }
    Ok(id)
}

/// 在要紧的时候存一份快照。存不成不影响正在运行的命令，只说一声。
pub fn record(project: &Project, kind: Kind, subject: &str, result: Option<Tally>) -> Option<String> {
    match snapshot(project, kind, subject, result) {
        Ok(id) => Some(id),
        Err(error) => {
            eprintln!("{}", tf!("note: no snapshot of the project was made ({error:#})", "提示：没有存下项目的快照（{error:#}）"));
            None
        }
    }
}

// ───────────────────────── 看改了什么 ─────────────────────────

/// 解析 `--raw --numstat -z` 的输出。
fn parse_changes(raw: &[u8], scope: &Scope) -> Vec<Change> {
    let mut changes: Vec<Change> = Vec::new();
    let text = String::from_utf8_lossy(raw);
    let mut tokens = text.split('\0').map(|token| token.trim_start_matches('\n')).filter(|token| !token.is_empty());
    while let Some(token) = tokens.next() {
        if let Some(meta) = token.strip_prefix(':') {
            // <旧模式> <新模式> <旧编号> <新编号> <状态>，路径在下一段。
            let fields: Vec<&str> = meta.split(' ').collect();
            let Some(path) = tokens.next() else { break };
            let [_, mode, _, blob, status] = fields[..] else { continue };
            let edit = match status.chars().next() {
                Some('A') => Edit::Added,
                Some('D') => Edit::Deleted,
                _ => Edit::Modified,
            };
            if !QUIET.contains(&path) {
                changes.push(Change { path: path.into(), edit, lines: None, implementation: scope.implementation(path), mode: mode.into(), blob: blob.into() });
            }
        } else if let [added, removed, path] = token.splitn(3, '\t').collect::<Vec<_>>()[..] {
            if let Some(change) = changes.iter_mut().find(|change| change.path == path) {
                change.lines = added.parse().ok().zip(removed.parse().ok());
            }
        }
    }
    // 实现在前：看历史多半是为了看代码。
    changes.sort_by(|a, b| b.implementation.cmp(&a.implementation).then_with(|| a.path.cmp(&b.path)));
    changes
}

pub(crate) fn between(git: &Git, scope: &Scope, from: &str, to: &str) -> Result<Vec<Change>> {
    let raw = git.run(&["diff-tree", "-r", "--no-renames", "--no-ext-diff", "--no-textconv", "--no-abbrev", "--raw", "--numstat", "-z", from, to], None)?;
    Ok(parse_changes(&raw, scope))
}

/// 最新快照的编号，用来判断列表要不要重读。没有 git、没有仓库或没有快照时为空。
pub fn latest(project: &Project) -> Option<String> {
    // 界面每隔几秒问一次，能直接读到就不启动 git。
    if let Ok(id) = fs::read_to_string(project.root.join(".git").join(REF)) {
        return Some(id.trim().to_string()).filter(|id| !id.is_empty());
    }
    Git::open(&project.root).ok().flatten()?.head()
}

/// 全部快照，新的在前。`limit` 为 0 表示不限。没有 git 时出错；还没有快照时为空表。
pub fn list(project: &Project, limit: usize) -> Result<Vec<Snapshot>> {
    const START: &str = "\u{1}veriport\u{1}";
    let Some(git) = Git::open(&project.root)? else { return Ok(Vec::new()) };
    if git.head().is_none() {
        return Ok(Vec::new());
    }
    let scope = Scope::new(project, false)?;
    let count = format!("--max-count={}", if limit == 0 { -1 } else { limit as i64 });
    let raw = git.run(
        &["log", "--first-parent", &count, "--no-renames", "--no-ext-diff", "--no-textconv", "--no-abbrev", "--raw", "--numstat", "-z", "--format=%x01veriport%x01%H%x00%cI%x00%ce%x00%B%x00", &git.reference, "--"],
        None,
    )?;
    let text = String::from_utf8_lossy(&raw);
    let mut snapshots = Vec::new();
    for entry in text.split(START).skip(1) {
        let mut parts = entry.splitn(5, '\0');
        let (Some(id), Some(time), Some(email), Some(message)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        let mut snapshot = Snapshot::parse(id, time, email, message);
        snapshot.changes = parse_changes(parts.next().unwrap_or_default().as_bytes(), &scope);
        snapshots.push(snapshot);
    }
    Ok(snapshots)
}

/// 从最新的快照到现在，工作区改了什么。还没有快照时为空。
pub fn unsaved(project: &Project) -> Result<Option<Vec<Change>>> {
    let Some(git) = Git::open(&project.root)? else { return Ok(None) };
    let Some(head) = git.head() else { return Ok(None) };
    let scope = Scope::new(project, false)?;
    let (tree, _) = write_tree(&git, &scope)?;
    Ok(Some(between(&git, &scope, &head, &tree)?))
}

/// 从一份快照到现在的工作区改了什么。
pub fn since(project: &Project, from: &str) -> Result<Vec<Change>> {
    let git = repository(project)?;
    let scope = Scope::new(project, false)?;
    let (tree, _) = write_tree(&git, &scope)?;
    between(&git, &scope, &resolve(&git, from)?, &tree)
}

/// 两份快照之间改了什么。
pub fn compare(project: &Project, from: &str, to: &str) -> Result<Vec<Change>> {
    let git = repository(project)?;
    between(&git, &Scope::new(project, false)?, &resolve(&git, from)?, &resolve(&git, to)?)
}

/// 一份快照，编号可以只写开头几位。
pub fn find(project: &Project, id: &str) -> Result<Snapshot> {
    let git = repository(project)?;
    let id = resolve(&git, id)?;
    list(project, 0)?.into_iter().find(|snapshot| snapshot.id == id).with_context(|| no_such(&id))
}

fn no_such(id: &str) -> String {
    tf!("there is no snapshot {id} (veriport history lists them)", "没有编号为 {id} 的快照（veriport history 列出全部）")
}

fn repository(project: &Project) -> Result<Git> {
    Git::open(&project.root)?.context(t!("this project has no snapshots yet; the next veriport eval makes one", "这个项目还没有快照；下一次 veriport eval 会存一份"))
}

fn resolve(git: &Git, id: &str) -> Result<String> {
    // 只认编号：分支名、`HEAD~3` 这类写法在用户自己的分支上指的是别的东西。
    if id.len() < 4 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("{}", no_such(id));
    }
    let full = git.line(&["rev-parse", "--verify", "--quiet", &format!("{id}^{{commit}}")]).ok().with_context(|| no_such(id))?;
    let known = git.line(&["rev-list", "--first-parent", &git.reference, "--"])?;
    known.lines().find(|known| *known == full).map(str::to_string).with_context(|| no_such(id))
}

// ───────────────────────── 退回 ─────────────────────────

/// 记在 `veriport/state.json` 里：代码是退回来的，退回之前的评估不算数，要重新评估。
///
/// 代码指纹只看内容，退回之后它和当时评估过的一样，不记这一笔，旧的证明就会重新变成“当前代码的结果”，
/// 而验收清单在那之后可能已经加了新的检查。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mark {
    pub snapshot: String,
    pub at: String,
    /// 退回之后的代码指纹。
    pub candidate: String,
    /// 退回之前已有的、针对同一份代码的评估（各自的评估时间）。
    pub before: Vec<String>,
}

impl Mark {
    /// 这份评估是不是退回之前做的、已经不算数了。
    pub fn voids(&self, candidate: &str, evaluated_at: &str) -> bool {
        self.candidate == candidate && self.before.iter().any(|at| at == evaluated_at)
    }
}

#[derive(Debug, Clone)]
pub struct Rollback {
    pub target: Snapshot,
    /// 实现里要动的文件：`Added` 是会找回来的，`Deleted` 是会删掉的。
    pub changes: Vec<Change>,
    /// 收回“通过”的里程碑。
    pub withdrawn: Vec<String>,
    /// 退回之前和之后各存的一份快照。
    pub before: String,
    pub after: Option<String>,
}

/// 有运行正在（或者可能正要）往这个项目里写东西时，说明是哪一次。
fn live_run(project: &Project) -> Option<String> {
    let mut mine = vec![canonical(&project.root)];
    // 对照副本由原项目的那次运行一起管。
    mine.extend(shadow::origin(&project.root).map(|main| canonical(&main)));
    mine.push(canonical(&branches::home(project).root));
    let workdirs = [project.root.parent().map(Path::to_path_buf), Some(project.root.clone())];
    workdirs.into_iter().flatten().filter(|dir| dir.join(launch::RUNS_DIR).is_dir()).find_map(|dir| owners::busy(&Survey::new(&dir).ok()?, &mine))
}

/// 退回会动哪些文件，不真的动手。
pub fn preview(project: &Project, id: &str) -> Result<Rollback> {
    let git = repository(project)?;
    let scope = Scope::new(project, true)?;
    let target = find(project, id)?;
    let (tree, _) = write_tree(&git, &scope)?;
    let mut changes = between(&git, &scope, &tree, &target.id)?;
    changes.retain(|change| change.implementation);
    let withdrawn = withdrawn(&project.state()?, &state_at(&git, &target.id));
    Ok(Rollback { target, changes, withdrawn, before: String::new(), after: None })
}

/// 把实现退回到一份快照的样子。只由研究者自己操作的入口调用：终端里的 `veriport rollback`
/// （Agent 运行会被守卫拦下）和界面上的按钮。
pub fn rollback(project: &Project, actor: &str, id: &str) -> Result<Rollback> {
    let git = repository(project)?;
    // 先确认能读懂要动的范围，再动手。
    let scope = Scope::new(project, true)?;
    let target = find(project, id)?;
    if let Some(reason) = live_run(project) {
        bail!("{}", tf!("{reason}. Otherwise its agents would write over the restored files", "{reason}。否则它的 Agent 会改写退回来的文件"));
    }
    // 现在的样子必须先存好，存不成就不退。
    let before = snapshot(project, Kind::BeforeRollback, &target.id, None).context(t!("the current state could not be saved, so nothing was rolled back", "没能存下现在的样子，所以没有退回"))?;
    let mut changes = between(&git, &scope, &before, &target.id)?;
    changes.retain(|change| change.implementation);
    if changes.is_empty() {
        bail!("{}", tf!("the implementation is already the same as in {}", "实现已经和 {} 一样了", short(&target.id)));
    }
    restore(&git, &changes)
        .with_context(|| tf!("the rollback stopped halfway; veriport rollback {} brings back the state before it", "退回中途停下了；veriport rollback {} 可以恢复到退回之前", short(&before)))?;

    let mut state = project.state()?;
    let then = state_at(&git, &target.id);
    let withdrawn = withdrawn(&state, &then);
    for milestone in &withdrawn {
        state.milestones.insert(milestone.clone(), then.milestones.get(milestone).cloned().unwrap_or_else(|| "pending".to_string()));
    }
    let candidate = attest::candidate_hash(&project.root, &checks::load(&project.root)?.candidate.sources)?;
    let at = attest::now();
    let evaluated = attest::load_all(project)?.0.into_iter().filter(|item| item.body.candidate == candidate).map(|item| item.body.evaluated_at).collect();
    state.rollback = Some(Mark { snapshot: target.id.clone(), at: at.clone(), candidate, before: evaluated });
    project.save_state(&state)?;
    // 退掉的里程碑不再算已经合并，要重新做。
    branches::rolled_back(project, git.run(&["cat-file", "blob", &format!("{}:{}", target.id, branches::FILE)], None).ok().as_deref())?;
    crate::effort::forget(project)?;

    let mut outcome = Rollback { target, changes, withdrawn, before, after: None };
    outcome.write_ledger(project, &at);
    events::record_as(
        project,
        actor,
        "rollback",
        tf!("Rolled back the implementation to snapshot {}", "实现退回到快照 {}", short(&outcome.target.id)),
        outcome.summary(),
        None,
    );
    outcome.after = record(project, Kind::Rollback, &outcome.target.id, None);
    Ok(outcome)
}

impl Rollback {
    pub fn summary(&self) -> String {
        let mut parts = vec![
            tf!("{} ({})", "{}（{}）", self.target.title(), self.target.when()),
            tf!("{} changed", "实现文件变动 {} 个", plural(self.changes.len(), "implementation file")),
        ];
        if !self.withdrawn.is_empty() {
            parts.push(tf!("milestones no longer passed: {}", "里程碑收回“通过”：{}", self.withdrawn.join(t!(", ", "、"))));
        }
        parts.push(tf!("the state before it is snapshot {}", "退回之前的样子在快照 {}", short(&self.before)));
        parts.join(t!("; ", "；"))
    }

    /// 台账是监督者接着做时先读的东西，不写进去它不会知道代码变了。给 Agent 看的，用英文。
    fn write_ledger(&self, project: &Project, at: &str) {
        let withdrawn = if self.withdrawn.is_empty() { String::new() } else { format!(" Milestones no longer passed: {}.", self.withdrawn.join(", ")) };
        let entry = format!(
            "\n## {at} · rollback by the researcher\n\nThe implementation was put back as it was in snapshot {} ({}, {}). Files changed: {}.{withdrawn} \
             Acceptance criteria, decisions and findings were not rolled back. No evaluation covers the restored code: run `veriport eval` before going on.\n",
            short(&self.target.id),
            self.target.kind.key(),
            self.target.time,
            self.changes.len(),
        );
        let written = fs::OpenOptions::new().create(true).append(true).open(project.path(LEDGER)).and_then(|mut file| file.write_all(entry.as_bytes()));
        if let Err(error) = written {
            eprintln!("{}", tf!("note: {LEDGER} was not updated ({error})", "提示：{LEDGER} 没有更新（{error}）"));
        }
    }
}

/// 快照当时的里程碑状态。
fn state_at(git: &Git, id: &str) -> State {
    git.run(&["cat-file", "blob", &format!("{id}:{}", project::STATE)], None).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

/// 现在算通过、当时还没有通过的里程碑。反过来的不管：退回不能让里程碑变成通过。
fn withdrawn(now: &State, then: &State) -> Vec<String> {
    now.milestones.iter().filter(|(id, status)| *status == "passed" && then.milestones.get(*id).is_none_or(|status| status != "passed")).map(|(id, _)| id.clone()).collect()
}

/// 取出若干个文件的内容，顺序与 `blobs` 相同。
pub(crate) fn contents(git: &Git, blobs: &[&str]) -> Result<Vec<Vec<u8>>> {
    if blobs.is_empty() {
        return Ok(Vec::new());
    }
    let raw = git.run(&["cat-file", "--batch"], Some((blobs.join("\n") + "\n").into_bytes()))?;
    let mut rest = raw.as_slice();
    let mut out = Vec::new();
    for blob in blobs {
        // 每段是 `<编号> blob <长度>\n<内容>\n`。
        let broken = || tf!("the repository has no content for {blob}", "仓库里没有 {blob} 的内容");
        let end = rest.iter().position(|byte| *byte == b'\n').with_context(broken)?;
        let size: usize = std::str::from_utf8(&rest[..end])?.strip_prefix(&format!("{blob} blob ")).and_then(|size| size.parse().ok()).with_context(broken)?;
        rest = &rest[end + 1..];
        let mut content = vec![0; size];
        rest.read_exact(&mut content).with_context(broken)?;
        rest = rest.get(1..).unwrap_or_default();
        out.push(content);
    }
    Ok(out)
}

pub(crate) fn restore(git: &Git, changes: &[Change]) -> Result<()> {
    let root = &git.root;
    for change in changes {
        let path = Path::new(&change.path);
        if !path.components().all(|part| matches!(part, Component::Normal(name) if name != OsStr::new(".git"))) {
            bail!("{}", tf!("the snapshot has a path that is not allowed: {}", "快照里有不允许的路径：{}", change.path));
        }
    }
    // 先把要写的内容全部取出来：取不全就一个文件都不动。
    let writes: Vec<&Change> = changes.iter().filter(|change| change.edit != Edit::Deleted).collect();
    let contents = contents(git, &writes.iter().map(|change| change.blob.as_str()).collect::<Vec<_>>())?;

    // 先删再写：一个名字可能从文件变成目录，或者反过来。
    for change in changes.iter().filter(|change| change.edit == Edit::Deleted) {
        let path = root.join(&change.path);
        match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error).with_context(|| tf!("cannot delete {}", "无法删除 {}", change.path)),
            _ => {}
        }
        // 空下来的目录一并去掉；`remove_dir` 不会删有东西的目录。
        for dir in path.ancestors().skip(1).take_while(|dir| *dir != root) {
            if fs::remove_dir(dir).is_err() {
                break;
            }
        }
    }
    for (change, content) in writes.iter().zip(contents) {
        let path = root.join(&change.path);
        write_file(root, &path, &change.mode, &content).with_context(|| tf!("cannot write {}", "无法写入 {}", change.path))?;
    }
    Ok(())
}

pub(crate) fn write_file(root: &Path, path: &Path, mode: &str, content: &[u8]) -> Result<()> {
    // 上级目录里有链接的话，写进去的地方可能在项目外面。
    for dir in path.ancestors().skip(1).take_while(|dir| *dir != root) {
        if fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_symlink()) {
            bail!("{}", tf!("{} is a symbolic link", "{} 是符号链接", dir.display()));
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
        fs::remove_file(path)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if mode == "120000" {
            let _ = fs::remove_file(path);
            std::os::unix::fs::symlink(String::from_utf8_lossy(content).as_ref(), path)?;
            return Ok(());
        }
        fs::write(path, content)?;
        let old = fs::metadata(path)?.permissions().mode();
        let new = if mode == "100755" { old | 0o111 } else { old & !0o111 };
        if new != old {
            fs::set_permissions(path, fs::Permissions::from_mode(new))?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        fs::write(path, content)?;
    }
    Ok(())
}
