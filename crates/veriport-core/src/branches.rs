//! 并行推进里程碑：每个里程碑在自己的 git worktree 里实现，审查之后一个一个并回主项目。
//!
//! - **能不能开始**由工具算：[`Project::needs`] 里的里程碑都合并了、同时在做的还没到上限（默认 [`DEFAULT_PARALLEL`] 个，
//!   由用户设定），才建分支。
//! - **分支里只有实现算数**。契约、规格和验收标准是从主项目复制过去的，合并时一概不带回来；
//!   验收标准只在主项目里封存，正在编写、还没封存的不会进到分支里。
//! - **审查只回答“满足需求没有”**，每个里程碑一共最多 [`REVIEW_ROUNDS`] 轮，由这里计数。
//!   用完还有不满足的，记成主项目里的发现，由验收检查和分类决定去留，不再有下一轮。
//! - **合并**先把主项目的最新代码并进分支，在分支里重跑验收，全部通过才写回主项目。
//!   有冲突或检查不过，主项目一个文件都不动，分支留着接着改。一次只合并一个。
//!
//! 登记在主项目的 [`FILE`] 里；worktree 里只有一个指回来的记号 [`MARK`]。对照副本（[`crate::shadow`]）
//! 是另一个项目，有自己的分支和登记，两份实现互不相见；它不需要审查。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::attest::{self, Attestation, Trust};
use crate::eval::CheckResult;
use crate::events::{self, EvalBrief};
use crate::findings::{self, Class};
use crate::history::{self, Change, Git, Kind, Scope, Tally};
use crate::project::{self, Milestone, Project};
use crate::{checks, effort, launch, lock, shadow};

pub const FILE: &str = "veriport/branches.json";
pub const MARK: &str = "veriport/branch.json";
/// 同时做几个里程碑，由启动器按用户的设置传给这次运行。
pub const PARALLEL_ENV: &str = "VERIPORT_PARALLEL";
pub const DEFAULT_PARALLEL: usize = 2;
/// 一个里程碑一共最多审查几轮。
pub const REVIEW_ROUNDS: usize = 2;

/// 实现 Agent 在这里追加问题、写设计记录：随实现来回带，两边都加了行就都留下。
const DECISIONS: &str = "decisions/";

/// worktree 里的记号：它属于哪个项目、做的是哪个里程碑。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Mark {
    pub of: String,
    pub milestone: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    pub at: String,
    pub met: bool,
    /// 没有满足的需求，一条一项。
    pub unmet: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Branch {
    /// worktree 的目录；没有打开的分支时为空。
    pub dir: String,
    pub opened_at: String,
    /// 分支里已经包含主项目的哪一份快照。
    pub base: String,
    /// 分支里有哪些里程碑的代码（包括它自己）。
    pub due: Vec<String>,
    /// 与主项目冲突、写进了冲突标记的文件。
    pub conflicts: Vec<String>,
    /// 整个里程碑做过的审查，重新打开分支也不清零。
    pub reviews: Vec<Review>,
    /// 合并没有成功的次数。
    pub returned: u32,
    pub merged_at: String,
}

impl Branch {
    pub fn is_open(&self) -> bool {
        !self.dir.is_empty()
    }

    pub fn is_merged(&self) -> bool {
        !self.merged_at.is_empty()
    }

    /// 还要不要审查：满足了、轮数用完了，或者是合并之后回来修的，都不再审。
    pub fn needs_review(&self) -> bool {
        !self.is_merged() && self.reviews.len() < REVIEW_ROUNDS && !self.reviews.last().is_some_and(|review| review.met)
    }
}

type Registry = BTreeMap<String, Branch>;

// ───────────────────────── 登记 ─────────────────────────

pub fn mark(root: &Path) -> Option<Mark> {
    serde_json::from_str(&fs::read_to_string(root.join(MARK)).ok()?).ok()
}

/// 里程碑分支所属的主项目；不是分支就是它自己。
pub fn home(project: &Project) -> Project {
    mark(&project.root).map_or_else(|| project.clone(), |mark| Project { root: PathBuf::from(mark.of) })
}

/// 分支名。编号里 git 不收的字符换成横线。
pub fn reference(milestone: &str) -> String {
    format!("refs/heads/veriport-milestone/{}", slug(milestone))
}

fn slug(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }).collect()
}

pub fn load(project: &Project) -> Result<Registry> {
    match fs::read_to_string(project.path(FILE)) {
        Ok(text) => serde_json::from_str(&text).with_context(|| tf!("{FILE} is malformed", "{FILE} 格式错误")),
        Err(_) => Ok(Registry::new()),
    }
}

/// 改登记：占住文件，读出、改、写回。
fn edit<T>(project: &Project, change: impl FnOnce(&mut Registry) -> Result<T>) -> Result<T> {
    let _alone = project.exclusive("branches")?;
    let mut registry = load(project)?;
    let done = change(&mut registry)?;
    crate::storage::atomic(&project.path(FILE), (serde_json::to_string_pretty(&registry)? + "\n").as_bytes())?;
    Ok(done)
}

pub fn is_open(project: &Project, id: &str) -> bool {
    load(project).is_ok_and(|registry| registry.get(id).is_some_and(Branch::is_open))
}

/// 用户设定的上限；没有设定（或写错了）时是默认值。
pub fn limit() -> usize {
    std::env::var(PARALLEL_ENV).ok().and_then(|text| text.trim().parse().ok()).filter(|count| *count > 0).unwrap_or(DEFAULT_PARALLEL)
}

/// 受阻、没有分支记录，但代码已经直接写在主项目里的里程碑：有分支之前开始的项目会这样。
/// 凭据是评估里有它通过的检查；还没动手就标成受阻的不算。对照副本看自己的评估，状态看原项目的。
fn direct(project: &Project, registry: &Registry) -> Result<BTreeSet<String>> {
    let state = shadow::origin(&project.root).map_or_else(|| project.clone(), |root| Project { root }).state()?;
    let mut ids: BTreeSet<String> = state.milestones.into_iter().filter(|(id, status)| status == "blocked" && !registry.contains_key(id)).map(|(id, _)| id).collect();
    if !ids.is_empty() {
        let evaluations = attest::load_all(project)?.0;
        ids.retain(|id| evaluations.iter().any(|item| item.body.outcome.results.iter().any(|result| result.passed && result.milestone == *id)));
    }
    Ok(ids)
}

/// 主项目里已经有代码的里程碑。没有分支记录、但已经动过的，是直接在主项目里做的（以前的项目）。
fn landed(project: &Project, registry: &Registry) -> Result<BTreeSet<String>> {
    let state = project.state()?;
    let direct = direct(project, registry)?;
    let started = |id: &str| direct.contains(id) || state.milestones.get(id).is_some_and(|status| status != "pending" && status != "blocked");
    let passed = |id: &str| state.milestones.get(id).is_some_and(|status| status == "passed");
    Ok(project
        .milestones()?
        .into_iter()
        .map(|milestone| milestone.id)
        .filter(|id| passed(id) || registry.get(id).map_or_else(|| started(id), Branch::is_merged))
        .collect())
}

/// 这份代码里还没有的里程碑：它们的验收用例可能已经写好了，但现在跑一定不过，评估时跳过。
///
/// 没有用分支的项目不跳过任何东西，和以前一样。
pub fn not_due(project: &Project) -> BTreeSet<String> {
    let find = || -> Result<BTreeSet<String>> {
        let mark = mark(&project.root);
        let registry = load(&home(project))?;
        let have = match &mark {
            Some(mark) => registry.get(&mark.milestone).map(|branch| branch.due.iter().cloned().collect()).unwrap_or_default(),
            None if registry.is_empty() => return Ok(BTreeSet::new()),
            None => landed(project, &registry)?,
        };
        Ok(project.milestones()?.into_iter().map(|milestone| milestone.id).filter(|id| !have.contains(id)).collect())
    };
    find().unwrap_or_default()
}

/// 退回之后：快照当时还没有合并的里程碑，现在也不算合并。开着的分支不动。
pub(crate) fn rolled_back(project: &Project, then: Option<&[u8]>) -> Result<()> {
    if !project.path(FILE).is_file() {
        return Ok(());
    }
    let then: Registry = then.and_then(|text| serde_json::from_slice(text).ok()).unwrap_or_default();
    edit(project, |registry| {
        for (id, branch) in registry.iter_mut().filter(|(_, branch)| branch.is_merged()) {
            if !then.get(id).is_some_and(Branch::is_merged) {
                branch.merged_at.clear();
            }
        }
        Ok(())
    })
}

// ───────────────────────── 现在能做什么 ─────────────────────────

#[derive(Debug, Clone)]
pub struct Waiting {
    pub milestone: Milestone,
    /// 还没有合并的依赖。
    pub on: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub limit: usize,
    pub open: Vec<(Milestone, Branch)>,
    /// 合并了，还没有通过。
    pub merged: Vec<Milestone>,
    pub ready: Vec<Milestone>,
    pub waiting: Vec<Waiting>,
    /// 接下来要做、还没有封存任何验收用例的里程碑：验证 Agent 现在就可以准备。
    pub prepare: Vec<String>,
    /// First review these pending handoffs before preparing dependent stages.
    pub review: Vec<String>,
    /// 现在还能再开几个。
    pub free: usize,
}

/// 依赖算不算做好了：合并了或通过了。对照副本不记录“通过”，看原项目的。
fn satisfied(project: &Project, registry: &Registry, direct: &BTreeSet<String>, id: &str) -> bool {
    if direct.contains(id) {
        return true;
    }
    let passed = |project: &Project| project.state().is_ok_and(|state| state.milestones.get(id).is_some_and(|status| status == "passed"));
    registry.get(id).map_or_else(
        || passed(project) || shadow::origin(&project.root).is_some_and(|root| passed(&Project { root })),
        |branch| branch.is_merged() || passed(project),
    )
}

pub fn plan(project: &Project, limit: usize) -> Result<Plan> {
    let registry = load(project)?;
    let state = project.state()?;
    let direct = direct(project, &registry)?;
    let mut plan = Plan { limit, ..Default::default() };
    let mut occupied = 0;
    for (milestone, needs) in project.needs()? {
        let branch = registry.get(&milestone.id);
        let status = state.milestones.get(&milestone.id).map(String::as_str).unwrap_or("pending");
        if let Some(branch) = branch.filter(|branch| branch.is_open()) {
            occupied += (status != "blocked") as usize;
            plan.open.push((milestone, branch.clone()));
        } else if satisfied(project, &registry, &direct, &milestone.id) {
            if status != "passed" {
                plan.merged.push(milestone);
            }
        } else if status != "blocked" {
            let on: Vec<String> = needs.into_iter().filter(|need| !satisfied(project, &registry, &direct, need)).collect();
            if on.is_empty() {
                plan.ready.push(milestone);
            } else {
                plan.waiting.push(Waiting { milestone, on });
            }
        }
    }
    plan.free = limit.saturating_sub(occupied);
    // 只为可开始的工作和下一层依赖准备验收。并行度不能让这条边界一直向后移动。
    let locked = lock::load(project)?;
    let sealed = sealed_cases(project, &locked)?;
    let ahead = crate::environment::route(&project.root)?.profile.validation_lookahead;
    let window = preparation_window(&plan, ahead);
    let pending = plan.ready.iter().chain(plan.waiting.iter().map(|w| &w.milestone))
        .map(|m| m.id.clone()).filter(|id| window.contains(id) && !sealed.contains(id)).collect::<Vec<_>>();
    plan.review = pending.iter().filter(|id| crate::evidence::pending_handoff(project, id, &locked)).cloned().collect();
    // A dependent may already have been prepared by an earlier version.
    // Preserve that handoff, but only offer it when its prerequisites clear.
    let window = preparation_window(&plan, ahead);
    plan.review.retain(|id| window.contains(id));
    plan.prepare = pending.into_iter().filter(|id| window.contains(id) && !plan.review.contains(id)).take(limit).collect();
    Ok(plan)
}

/// A validator may still repair the handoff itself. Do not spend the
/// lookahead budget on its dependents until it has actually been sealed.
pub(crate) fn preparation_window(plan: &Plan, ahead: usize) -> BTreeSet<String> {
    let mut available: BTreeSet<_> = plan.open.iter().map(|(m, _)| m.id.clone())
        .chain(plan.ready.iter().chain(&plan.merged).map(|m| m.id.clone())).collect();
    for _ in 0..ahead {
        let more: Vec<_> = plan.waiting.iter().filter(|w| w.on.iter().all(|id| available.contains(id) && !plan.review.contains(id)))
            .map(|w| w.milestone.id.clone()).collect();
        available.extend(more);
    }
    available
}

fn sealed_cases(project: &Project, locked: &lock::LockFile) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for rel in locked.evidence.keys().filter(|rel| rel.starts_with(checks::CASES_DIR)) {
        let Ok(text) = fs::read_to_string(project.path(rel)) else { continue };
        let Ok(value) = serde_yaml_ng::from_str::<serde_json::Value>(&text) else { continue };
        let cases = value.get("cases").and_then(|cases| cases.as_array()).cloned().unwrap_or_default();
        ids.extend(cases.iter().filter_map(|case| case.get("milestone")?.as_str().map(str::to_string)));
    }
    ids.retain(|id| !locked.control_only.contains(id));
    Ok(ids)
}

// ───────────────────────── 建立 ─────────────────────────

fn main_only(project: &Project) -> Result<()> {
    if let Some(mark) = mark(&project.root) {
        bail!("{}", tf!("this is the branch of milestone {}; run the command on the project itself: {}", "这里是里程碑 {} 的分支；请对项目本身运行这条命令：{}", mark.milestone, mark.of));
    }
    Ok(())
}

fn open_branch(project: &Project, id: &str) -> Result<Branch> {
    let branch = load(project)?.remove(id).filter(Branch::is_open);
    branch.with_context(|| tf!("milestone {id} has no open branch (veriport branch lists them)", "里程碑 {id} 没有打开的分支（veriport branch 列出全部）"))
}

/// 为一个里程碑建立 worktree，返回它的目录。
pub fn start(project: &Project, id: &str, limit: usize) -> Result<PathBuf> {
    main_only(project)?;
    if !lock::is_locked(project) {
        bail!("{}", t!("the contract is not approved yet", "契约尚未批准"));
    }
    let locked = lock::load(project)?;
    if locked.control_only.contains(id) || (crate::evidence::pending_handoff(project, id, &locked)
        && !sealed_cases(project, &locked)?.contains(id)) {
        bail!("{}", tf!("Finish validating and sealing the acceptance cases for {id} before starting its branch (veriport branch).",
            "请先按 veriport branch 的提示完成 {id} 自身验收用例的验证和封存，再创建分支。"));
    }
    if let Some(reason) = effort::over_budget(project)?.map_or_else(|| effort::halted(project, id), |reason| Ok(Some(reason)))? {
        bail!("{reason}");
    }
    let name = project.root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let target = project.root.with_file_name(format!("{name}-{}", slug(id)));
    let dir = edit(project, |registry| {
        let needs = project.needs()?;
        let Some((milestone, needs)) = needs.into_iter().find(|(milestone, _)| milestone.id == id) else {
            bail!("{}", tf!("there is no milestone {id} in {}", "{} 中没有里程碑 {id}", project::MILESTONES));
        };
        if let Some(branch) = registry.get(id).filter(|branch| branch.is_open()) {
            bail!("{}", tf!("milestone {id} already has a branch: {}. To bring in newly sealed checks and merged code, run veriport branch update {id}", "里程碑 {id} 已经有分支：{}。要带入新封存的检查和已合并的代码，运行 veriport branch update {id}", branch.dir));
        }
        let state = project.state()?;
        if state.milestones.get(id).is_some_and(|status| status == "passed") {
            bail!("{}", tf!("milestone {id} has already passed; to work on it again, set it to in_progress first", "里程碑 {id} 已经通过；要重新做，先把它改成 in_progress"));
        }
        let direct = direct(project, registry)?;
        let missing: Vec<String> = needs.into_iter().filter(|need| !satisfied(project, registry, &direct, need)).collect();
        if !missing.is_empty() {
            bail!("{}", tf!("milestone {id} builds on {}, which is not merged yet", "里程碑 {id} 依赖的 {} 还没有合并", missing.join(t!(", ", "、"))));
        }
        let working: Vec<&String> = registry.iter().filter(|(other, branch)| branch.is_open() && state.milestones.get(*other).is_none_or(|status| status != "blocked")).map(|(other, _)| other).collect();
        if working.len() >= limit {
            bail!(
                "{}",
                tf!(
                    "{} milestones are being worked on already ({}) and the limit set by the user is {limit}: finish and merge one first",
                    "已经有 {} 个里程碑在做（{}），用户设定的上限是 {limit} 个：先做完、合并一个",
                    working.len(),
                    working.iter().map(|id| id.as_str()).collect::<Vec<_>>().join(t!(", ", "、"))
                )
            );
        }
        if target.exists() {
            bail!("{}", tf!("{} already exists", "{} 已存在", target.display()));
        }

        let mut branch = registry.remove(id).unwrap_or_default();
        if direct.contains(id) {
            // 它的代码本来就在主项目里：和合并过的一样，再开分支是为了修。
            branch.merged_at = attest::now();
        }
        branch.due = landed(project, registry)?.into_iter().collect();
        if !branch.due.iter().any(|due| due == id) {
            branch.due.push(id.to_string());
        }
        // 先把主项目现在的样子存好：它就是分支的起点。
        branch.base = history::snapshot(project, Kind::Branch, id, None)?;
        if let Err(error) = check_out(project, id, &branch.base, &target) {
            let _ = clear(project, &target);
            return Err(error);
        }
        branch.dir = target.to_string_lossy().into_owned();
        branch.opened_at = attest::now();
        branch.conflicts.clear();
        registry.insert(id.to_string(), branch);
        events::record(project, "branch", tf!("Milestone {id} started on its own branch", "里程碑 {id} 开始在自己的分支上做"), format!("{} · {}", milestone.title, target.display()));
        Ok(target.clone())
    })?;
    crate::environment::inherit(&project.root, &dir)?;
    project.set_milestone(id, "in_progress")?;
    Ok(dir)
}

/// 建 worktree，并把主项目工作区里的文件原样放进去。
fn check_out(project: &Project, id: &str, base: &str, target: &Path) -> Result<()> {
    let git = Git::open_or_create(&project.root)?;
    let reference = reference(id);
    // 上一次留下的同名分支改名留着，不丢。
    if let Ok(old) = git.line(&["rev-parse", "--verify", "--quiet", &reference]) {
        let free = (1..).map(|n| format!("{reference}.{n}")).find(|name| git.line(&["rev-parse", "--verify", "--quiet", name]).is_err()).unwrap_or_default();
        git.run(&["update-ref", &free, &old, ""], None)?;
        git.run(&["update-ref", "-d", &reference, &old], None)?;
    }
    git.run(&["worktree", "prune"], None)?;
    git.run(&["update-ref", &reference, base, ""], None)?;
    // 不让 git 检出文件：用户的 .gitattributes 可能改写换行，参考结果必须逐字节原样。
    git.run(&["worktree", "add", "--no-checkout", "--quiet", &history::git_path(target).to_string_lossy(), reference.trim_start_matches("refs/heads/")], None)?;

    let guard = project.guard()?;
    let evidence = lock::glob_set(&guard.lock.evidence)?;
    let sealed = lock::load(project)?.evidence;
    for rel in shadow::files(&project.root)? {
        // 还没封存的验收文件是写到一半的。
        let own = private(&rel) || (evidence.is_match(&rel) && !sealed.contains_key(&rel));
        if !own {
            shadow::copy(&project.root, target, &rel)?;
        }
    }
    let mark = Mark { of: project.root.to_string_lossy().into_owned(), milestone: id.to_string() };
    fs::write(target.join(MARK), serde_json::to_string_pretty(&mark)? + "\n")?;
    let own = Git::open(target)?.context("git worktree")?;
    // 让 `git status`、`git diff` 从这里开始算。
    own.run(&["read-tree", base], None)?;
    let _ = own.run(&["update-index", "-q", "--refresh"], None);
    // 没带过来的那几个不算“删掉了”。
    if let Ok(left_out) = own.run(&["ls-files", "-d", "-z"], None) {
        let _ = own.run(&["update-index", "-z", "--skip-worktree", "--stdin"], Some(left_out));
    }
    Ok(())
}

/// 主项目自己的记录和构建产物，不带进分支。
fn private(rel: &str) -> bool {
    ["target/", ".git/", "validation/attestations/", "validation/crosscheck/", "benchmarks/runs/", crate::inquiry::DIR].iter().any(|dir| rel.starts_with(dir))
        || rel.strip_prefix(launch::RUNS_DIR).is_some_and(|rest| rest.starts_with('/'))
        || rel.ends_with(".busy")
        || rel.rsplit('/').next() == Some(crate::guard::KEY_FILE)
        || matches!(rel, "validation/REPORT.md" | events::EVENTS | events::ACTOR_MARK | FILE | effort::FILE | MARK | shadow::MARK)
}

/// 删掉一个 worktree。只删带着我们的记号、指回这个项目的目录，以及建到一半的。
fn clear(project: &Project, dir: &Path) -> Result<()> {
    if let Some(mark) = mark(dir) {
        if Path::new(&mark.of) != project.root {
            bail!("{}", tf!("{} belongs to another project", "{} 属于另一个项目", dir.display()));
        }
    }
    let git = Git::open(&project.root)?.context("git")?;
    if dir.join(".git").is_file() {
        let _ = git.run(&["worktree", "remove", "--force", "--force", &history::git_path(dir).to_string_lossy()], None);
        if dir.exists() {
            fs::remove_dir_all(dir).with_context(|| tf!("cannot delete {}", "无法删除 {}", dir.display()))?;
        }
    }
    let _ = git.run(&["worktree", "prune"], None);
    Ok(())
}

// ───────────────────────── 三方合并 ─────────────────────────

type Listing = BTreeMap<String, (String, String)>;

/// 一棵树里会来回带的文件：路径 → （模式，内容编号）。
fn listing(git: &Git, scope: &Scope, tree: &str) -> Result<Listing> {
    let raw = git.run(&["ls-tree", "-r", "-z", "--full-tree", tree], None)?;
    Ok(String::from_utf8_lossy(&raw)
        .split('\0')
        .filter_map(|line| {
            let (meta, path) = line.split_once('\t')?;
            let mut meta = meta.split(' ');
            let (mode, _, blob) = (meta.next()?, meta.next()?, meta.next()?);
            brought(scope, path).then(|| (path.to_string(), (mode.to_string(), blob.to_string())))
        })
        .collect())
}

/// 在分支和主项目之间来回带的文件。研究者的决定只有主项目里的算数。
fn brought(scope: &Scope, path: &str) -> bool {
    scope.carried(path) || (path.starts_with(DECISIONS) && path != crate::rulings::RULINGS)
}

/// 合并之后要写的文件；内容为空表示删掉。
struct Write {
    path: String,
    mode: String,
    content: Option<Vec<u8>>,
}

#[derive(Default)]
struct Merged {
    writes: Vec<Write>,
    conflicts: Vec<String>,
}

/// 把 `theirs` 相对 `base` 的改动并进 `ours`。两边改了同一处时，文件里留下冲突标记。
fn three_way(git: &Git, scope: &Scope, base: &str, ours: &str, theirs: &str) -> Result<Merged> {
    let (base, ours, theirs) = (listing(git, scope, base)?, listing(git, scope, ours)?, listing(git, scope, theirs)?);
    let blob = |entry: Option<&(String, String)>| -> Result<Vec<u8>> {
        Ok(match entry {
            Some((_, blob)) => history::contents(git, &[blob])?.remove(0),
            None => Vec::new(),
        })
    };
    let mut merged = Merged::default();
    let paths: BTreeSet<&String> = base.keys().chain(ours.keys()).chain(theirs.keys()).collect();
    for path in paths {
        let (b, o, t) = (base.get(path), ours.get(path), theirs.get(path));
        if o == t || b == t {
            continue;
        }
        let take = |entry: Option<&(String, String)>| -> Result<Write> {
            Ok(Write { path: path.clone(), mode: entry.map(|(mode, _)| mode.clone()).unwrap_or_default(), content: entry.map(|_| blob(entry)).transpose()? })
        };
        if b == o {
            merged.writes.push(take(t)?);
            continue;
        }
        let (Some(mine), Some(other)) = (o, t) else {
            // 一边删了、另一边改了：留下改过的，由实现 Agent 决定。
            merged.conflicts.push(path.clone());
            if o.is_none() {
                merged.writes.push(take(t)?);
            }
            continue;
        };
        let mode = if b.is_some_and(|b| b.0 == mine.0) { other.0.clone() } else { mine.0.clone() };
        if mine.1 == other.1 {
            merged.writes.push(Write { path: path.clone(), mode, content: Some(blob(o)?) });
            continue;
        }
        let dir = Scratch::new()?;
        let mut names = Vec::new();
        for (name, content) in [("ours", blob(o)?), ("base", blob(b)?), ("theirs", blob(t)?)] {
            fs::write(dir.0.join(name), content)?;
            names.push(history::git_path(&dir.0.join(name)).to_string_lossy().into_owned());
        }
        let mut args = vec!["merge-file", "-p", "-L", "this branch", "-L", "before", "-L", "main project"];
        if path.starts_with(DECISIONS) {
            args.push("--union");
        }
        args.extend(names.iter().map(String::as_str));
        let (code, content) = git.ask(&args)?;
        match code {
            Some(0) => merged.writes.push(Write { path: path.clone(), mode, content: Some(content) }),
            // 退出码是冲突的处数，最多 127；再大是出错（多半是二进制文件），留下自己这边的。
            Some(count) => {
                merged.conflicts.push(path.clone());
                if count < 128 {
                    merged.writes.push(Write { path: path.clone(), mode, content: Some(content) });
                }
            }
            None => bail!("git merge-file: {path}"),
        }
    }
    Ok(merged)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("veriport-merge-{}", project::unique()));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn apply(root: &Path, writes: &[Write]) -> Result<()> {
    for write in writes {
        let path = root.join(&write.path);
        match &write.content {
            Some(content) => history::write_file(root, &path, &write.mode, content).with_context(|| tf!("cannot write {}", "无法写入 {}", write.path))?,
            None => {
                let _ = fs::remove_file(&path);
                for dir in path.ancestors().skip(1).take_while(|dir| *dir != root) {
                    if fs::remove_dir(dir).is_err() {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

/// 还留着冲突标记的文件。
fn unresolved(root: &Path, branch: &Branch) -> Vec<String> {
    let marked = |rel: &&String| fs::read(root.join(rel)).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).lines().any(|line| line.starts_with("<<<<<<< this branch") || line.starts_with(">>>>>>> main project")));
    branch.conflicts.iter().filter(marked).cloned().collect()
}

fn still_marked(files: &[String]) -> anyhow::Error {
    anyhow::anyhow!("{}", tf!("conflict markers are still in {}: the implementer has to resolve them first", "{} 里还有冲突标记：先由实现 Agent 解决", files.join(t!(", ", "、"))))
}

/// 契约、规格、已封存的验收证据、发现和设计记录：主项目里新增或改过的，带进分支。
fn sync_evidence(project: &Project, dir: &Path) -> Result<usize> {
    let locked = lock::load(project)?;
    let mut wanted: Vec<String> = locked.evidence.keys().cloned().collect();
    wanted.extend(locked.contract.iter().flat_map(|contract| contract.files.keys().cloned()));
    wanted.extend(shadow::files(&project.root)?.into_iter().filter(|rel| {
        ["specs/", "validation/findings/", "tests/regression/"].iter().any(|dir| rel.starts_with(dir))
    }));
    wanted.extend([project::LOCK, crate::rulings::RULINGS].map(str::to_string));
    let mut copied = 0;
    for rel in wanted {
        if project.path(&rel).is_file() && shadow::copy(&project.root, dir, &rel)? {
            copied += 1;
        }
    }
    Ok(copied)
}

#[derive(Debug, Default)]
pub struct Update {
    /// 更新的验收证据和规格。
    pub evidence: usize,
    /// 带进来的代码文件。
    pub files: usize,
    pub conflicts: Vec<String>,
    /// 这次并进来的是主项目的哪一份。
    pub base: String,
}

/// 把主项目里新封存的检查和已合并的代码带进分支。
pub fn update(project: &Project, id: &str) -> Result<Update> {
    main_only(project)?;
    let _alone = project.exclusive(&format!("branch-{}", slug(id)))?;
    bring_in(project, id)
}

fn bring_in(project: &Project, id: &str) -> Result<Update> {
    let branch = open_branch(project, id)?;
    let own = Project { root: PathBuf::from(&branch.dir) };
    let left = unresolved(&own.root, &branch);
    if !left.is_empty() {
        return Err(still_marked(&left));
    }
    let git = Git::open(&project.root)?.context("git")?;
    let scope = Scope::new(project, true)?;
    let evidence = sync_evidence(project, &own.root)?;
    let due = landed(project, &load(project)?)?;
    let base = history::snapshot(project, Kind::Branch, id, None)?;
    // 并之前先存好分支现在的样子。
    let ours = history::snapshot(&own, Kind::Branch, id, None)?;
    let merged = three_way(&git, &scope, &branch.base, &ours, &base)?;
    apply(&own.root, &merged.writes)?;
    let update = Update { evidence, files: merged.writes.len(), conflicts: merged.conflicts, base };
    edit(project, |registry| {
        let branch = registry.get_mut(id).with_context(|| id.to_string())?;
        branch.base = update.base.clone();
        branch.due = due.into_iter().chain([id.to_string()]).collect::<BTreeSet<_>>().into_iter().collect();
        branch.conflicts = update.conflicts.clone();
        Ok(())
    })?;
    if !update.conflicts.is_empty() {
        events::record(project, "branch", tf!("Milestone {id} conflicts with the main project", "里程碑 {id} 与主项目有冲突"), update.conflicts.join(t!(", ", "、")));
    }
    Ok(update)
}

// ───────────────────────── 审查 ─────────────────────────

/// 审查之后该做什么。
#[derive(Debug, Clone)]
pub struct Verdict {
    pub round: usize,
    pub met: bool,
    /// 轮数用完、仍不满足时，记进主项目的发现。
    pub findings: Vec<String>,
}

/// 现在还能不能审查；不能的话是为什么。hook 也问它：轮数用完之后，审查 Agent 不会再被启动。
pub fn review_allowed(project: &Project, id: &str) -> Result<()> {
    main_only(project)?;
    if shadow::origin(&project.root).is_some() {
        bail!("{}", t!("the shadow implementation is not reviewed: the cross-check compares it with the reference software", "对照实现不审查：交叉检验会拿它和参考软件比"));
    }
    let branch = open_branch(project, id)?;
    if branch.is_merged() || branch.reviews.last().is_some_and(|review| review.met) {
        bail!("{}", tf!("milestone {id} does not need another review; merge it: veriport branch merge {id}", "里程碑 {id} 不需要再审查，可以合并：veriport branch merge {id}"));
    }
    if branch.reviews.len() >= REVIEW_ROUNDS {
        bail!(
            "{}",
            tf!(
                "milestone {id} has had its {REVIEW_ROUNDS} review rounds and there is no further one. What was still unmet is on record as findings; have the implementer fix it, then merge: the acceptance checks decide (veriport branch merge {id})",
                "里程碑 {id} 的 {REVIEW_ROUNDS} 轮审查已经用完，不再有下一轮。仍不满足的已记成发现；让实现 Agent 修好后合并，由验收检查决定（veriport branch merge {id}）"
            )
        );
    }
    Ok(())
}

/// 记下一轮审查的结论。`unmet` 为空表示满足需求。
pub fn review(project: &Project, id: &str, unmet: &[String]) -> Result<Verdict> {
    review_allowed(project, id)?;
    let unmet: Vec<String> = unmet.iter().map(|item| item.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|item| !item.is_empty()).collect();
    let met = unmet.is_empty();
    let round = edit(project, |registry| {
        let branch = registry.get_mut(id).with_context(|| id.to_string())?;
        // 两次审查同时到：后到的按登记里的轮数再判断一次。
        if !branch.needs_review() {
            bail!("{}", tf!("milestone {id} has already been reviewed", "里程碑 {id} 已经审查过了"));
        }
        branch.reviews.push(Review { at: attest::now(), met, unmet: unmet.clone() });
        Ok(branch.reviews.len())
    })?;
    effort::reviewed(project, id)?;
    let mut verdict = Verdict { round, met, findings: Vec::new() };
    if !met && round >= REVIEW_ROUNDS {
        for (index, item) in unmet.iter().enumerate() {
            let path = findings::create(project, &tf!("Review of {id}: {item}", "{id} 的审查：{item}"), Class::Untriaged)?;
            let mut text = fs::read_to_string(&path)?;
            text = findings::set_field(&text, "source", &serde_json::to_string(&format!("review:{id}/{}", index + 1))?);
            text = findings::set_field(&text, "milestone", &serde_json::to_string(id)?);
            text = findings::under_symptom(&text, &tf!("Still unmet after the last review round. {item}", "最后一轮审查之后仍不满足。{item}"));
            fs::write(&path, text)?;
            verdict.findings.push(path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default());
        }
    }
    let title = if met {
        tf!("Review of {id}, round {round} of {REVIEW_ROUNDS}: the requirements are met", "{id} 第 {round} / {REVIEW_ROUNDS} 轮审查：满足需求")
    } else {
        tf!("Review of {id}, round {round} of {REVIEW_ROUNDS}: {} requirements not met", "{id} 第 {round} / {REVIEW_ROUNDS} 轮审查：{} 项需求没有满足", unmet.len())
    };
    events::record(project, "review", title, unmet.join(t!("; ", "；")));
    Ok(verdict)
}

// ───────────────────────── 合并 ─────────────────────────

pub enum Merge {
    /// 和主项目冲突，标记已写进分支里的这些文件。
    Conflicts(Vec<String>),
    /// 合在一起之后有检查不过。主项目没有动。
    Failed { attestation: Box<Attestation>, findings: Vec<String>, attempts: u32 },
    Done { attestation: Box<Attestation>, changes: Vec<Change>, snapshot: Option<String> },
}

/// 把一个里程碑并回主项目。
pub fn merge(project: &Project, id: &str, sandbox: &str) -> Result<Merge> {
    main_only(project)?;
    let _alone = project.exclusive(&format!("branch-{}", slug(id)))?;
    let merging = project.exclusive("merge")?;
    crate::lock::require_intact(project)?;
    let branch = open_branch(project, id)?;
    if branch.needs_review() && shadow::origin(&project.root).is_none() {
        bail!(
            "{}",
            tf!(
                "milestone {id} has to be reviewed first (round {} of {REVIEW_ROUNDS}): call the reviewer",
                "里程碑 {id} 要先审查（第 {} / {REVIEW_ROUNDS} 轮）：调用审查 Agent",
                branch.reviews.len() + 1
            )
        );
    }
    let own = Project { root: PathBuf::from(&branch.dir) };
    let update = bring_in(project, id)?;
    if !update.conflicts.is_empty() {
        returned(project, id)?;
        project.tick()?;
        effort::conflicted(project, id)?;
        return Ok(Merge::Conflicts(update.conflicts));
    }

    let base_evidence = crate::inputs::evidence_hash(project)?;
    let base_contract = attest::contract_hash(project)?;
    drop(merging);
    crate::oversight::require_portable_code(&own)?;
    let attestation = attest::evaluate_local(&own, sandbox, false)?;
    let body = attestation.body()?;
    let brief = EvalBrief::from_attestation(&attestation, Trust::Local)?;
    effort::observe(&own, &body.outcome)?;
    let blocking = blocking(project, id, &body.outcome.failed(), sandbox)?;
    let _publishing = project.exclusive("merge")?;
    let _evidence = project.exclusive("lock")?;
    lock::require_intact(project)?;
    lock::require_intact(&own)?;
    anyhow::ensure!(base_evidence == crate::inputs::evidence_hash(project)?
        && base_contract == attest::contract_hash(project)?
        && base_contract == body.contract
        && body.candidate == attest::candidate_hash(&own.root, &checks::candidate(&own.root)?.sources)?,
        "the code, contract or evidence changed while {id} was being checked, run the merge again");
    if !body.outcome.build_ok || !blocking.is_empty() {
        attest::save(&own, &attestation)?;
        if let Ok(unsettled) = effort::unsettled(project, &body.outcome.failed()) {
            for signal in crate::oversight::checks_to_signals(body.outcome.build_ok, unsettled) {
                crate::oversight::record(&own, &signal);
            }
        }
        // 有检查的说法不对时，出路是由分类 Agent 归类，所以记成发现。
        let sync = findings::sync_due(project, &body.outcome, &BTreeSet::new())?;
        let attempts = returned(project, id)?;
        project.tick()?;
        let detail = if body.outcome.build_ok { blocking.join(t!("; ", "；")) } else { t!("the merged code does not build", "合并后的代码无法构建").to_string() };
        events::record_as(project, &events::current_actor(project), "merge", tf!("Milestone {id} was not merged: checks fail on the combined code", "里程碑 {id} 没有合并：合在一起的代码有检查不过"), detail, Some(brief));
        return Ok(Merge::Failed { attestation: Box::new(attestation), findings: sync.created, attempts });
    }

    // 通过了，写回主项目。评估期间主项目被别人改过就不算数。
    let git = Git::open(&project.root)?.context("git")?;
    let scope = Scope::new(project, true)?;
    let ours = history::snapshot(&own, Kind::Branch, id, None)?;
    let (now, _) = history::write_tree(&git, &scope)?;
    let code = |tree: &str| -> Result<Listing> { Ok(listing(&git, &scope, tree)?.into_iter().filter(|(path, _)| scope.carried(path)).collect()) };
    if code(&update.base)? != code(&now)? {
        bail!("{}", tf!("the main project changed while {id} was being checked; run the merge again", "检查 {id} 期间主项目有改动，请重新合并"));
    }
    let mut changes = history::between(&git, &scope, &now, &ours)?;
    changes.retain(|change| scope.carried(&change.path));
    // 代码两边一致（刚查过），这里等于整份换成分支里的；设计记录可能在这期间又加了行，两边都留。
    apply(&project.root, &three_way(&git, &scope, &update.base, &now, &ours)?.writes)?;
    let sources = checks::candidate(&own.root)?.sources;
    if attest::candidate_hash(&project.root, &sources)? != body.candidate {
        // 写回去的和评估过的不一样：恢复原样，不留半成品。
        let (after, _) = history::write_tree(&git, &scope)?;
        let mut undo = history::between(&git, &scope, &after, &now)?;
        undo.retain(|change| brought(&scope, &change.path));
        history::restore(&git, &undo)?;
        bail!("{}", tf!("the code of {id} could not be carried over completely, so nothing was merged", "{id} 的代码没能完整带过来，所以没有合并"));
    }
    edit(project, |registry| {
        let branch = registry.get_mut(id).with_context(|| id.to_string())?;
        branch.merged_at = attest::now();
        branch.dir.clear();
        branch.conflicts.clear();
        Ok(())
    })?;
    project.tick()?;
    attest::save(project, &attestation)?;
    findings::sync_from_eval(project, &body.outcome)?;
    effort::merged(project, id, !branch.is_merged())?;
    effort::observe(project, &body.outcome)?;
    let own_files = changes.iter().filter(|change| change.implementation).count();
    let tally = Tally::from(&brief);
    events::record_as(project, &events::current_actor(project), "merge", tf!("Milestone {id} merged: {}", "里程碑 {id} 已合并：{}", tally.label()), tf!("{own_files} implementation files changed", "实现改动 {own_files} 个文件"), Some(brief));
    let snapshot = history::record(project, Kind::Merge, id, Some(tally));
    // 分支上的内容都在 git 里了，目录可以删。删不掉不影响合并。
    if let Err(error) = clear(project, &own.root) {
        eprintln!("{}", tf!("note: {} was not removed ({error:#})", "提示：{} 没有删掉（{error:#}）", own.root.display()));
    }
    Ok(Merge::Done { attestation: Box::new(attestation), changes, snapshot })
}

fn returned(project: &Project, id: &str) -> Result<u32> {
    edit(project, |registry| {
        let branch = registry.get_mut(id).with_context(|| id.to_string())?;
        branch.returned += 1;
        Ok(branch.returned)
    })
}

/// 哪些没通过的检查挡住合并。不挡的有两种：已经归类、确认不是实现的错；
/// 以及别的里程碑的检查，在主项目现在的代码上本来就不过（那是另一条发现的事）。
fn blocking(project: &Project, id: &str, failed: &[&CheckResult], sandbox: &str) -> Result<Vec<String>> {
    if failed.is_empty() {
        return Ok(Vec::new());
    }
    let open = effort::unsettled(project, failed)?;
    let foreign = |result: &CheckResult| !result.milestone.is_empty() && result.milestone != id;
    let mut before: Option<BTreeMap<String, bool>> = None;
    let mut blocking = Vec::new();
    for result in open {
        if foreign(result) {
            // 主项目现在的代码过不过这一项，实际跑一次才知道；已有的评估里有就不用再跑。
            if before.as_ref().is_none_or(|known| !known.contains_key(&result.key())) {
                before = Some(on_main(project, &result.key(), sandbox)?);
            }
            if before.as_ref().and_then(|known| known.get(&result.key())) == Some(&false) {
                continue;
            }
        }
        let place = [&result.milestone, &result.case].into_iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
        blocking.push(format!("{place} · {}", result.name).trim_start_matches(" · ").to_string());
    }
    Ok(blocking)
}

/// 主项目现在的代码在各项检查上的结果：检查 → 通过没有。
fn on_main(project: &Project, wanted: &str, sandbox: &str) -> Result<BTreeMap<String, bool>> {
    let results = |outcome: &crate::eval::EvalOutcome| outcome.results.iter().map(|result| (result.key(), result.passed)).collect::<BTreeMap<_, _>>();
    let sources = checks::candidate(&project.root)?.sources;
    let candidate = attest::candidate_hash(&project.root, &sources)?;
    let known = attest::load_all(project)?.0.into_iter().filter(|item| item.body.candidate == candidate && item.body.contract == attest::contract_hash(project).unwrap_or_default()
        && crate::proof::applicable(project, &item.body, item.trust).is_ok()).map(|item| results(&item.body.outcome)).find(|known| known.contains_key(wanted));
    if let Some(known) = known {
        return Ok(known);
    }
    Ok(results(&attest::evaluate_local(project, sandbox, false)?.body()?.outcome))
}

/// 放弃一个里程碑的分支：目录删掉，内容留在 git 里。返回最后一份快照。
pub fn drop_branch(project: &Project, id: &str) -> Result<String> {
    main_only(project)?;
    let _alone = project.exclusive(&format!("branch-{}", slug(id)))?;
    let branch = open_branch(project, id)?;
    let own = Project { root: PathBuf::from(&branch.dir) };
    let last = if own.path(MARK).is_file() { history::snapshot(&own, Kind::Branch, id, None)? } else { branch.base.clone() };
    clear(project, &own.root)?;
    edit(project, |registry| {
        let branch = registry.get_mut(id).with_context(|| id.to_string())?;
        branch.dir.clear();
        branch.conflicts.clear();
        Ok(())
    })?;
    if !branch.is_merged() && project.state()?.milestones.get(id).is_some_and(|status| status == "in_progress") {
        project.set_milestone(id, "pending")?;
    }
    events::record(project, "branch", tf!("Dropped the branch of milestone {id}", "放弃里程碑 {id} 的分支"), tf!("its last state is {} on {}", "最后的样子是 {}，在 {} 上", history::short(&last), reference(id).trim_start_matches("refs/heads/")));
    Ok(last)
}

/// 分支相对它起点改了哪些实现文件，给审查 Agent 看。
pub fn changes(project: &Project, id: &str) -> Result<Vec<Change>> {
    main_only(project)?;
    let branch = open_branch(project, id)?;
    let git = Git::open(Path::new(&branch.dir))?.context("git")?;
    let scope = Scope::new(&Project { root: PathBuf::from(&branch.dir) }, true)?;
    let (tree, _) = history::write_tree(&git, &scope)?;
    let mut changes = history::between(&git, &scope, &branch.base, &tree)?;
    changes.retain(|change| scope.carried(&change.path));
    Ok(changes)
}

impl Branch {
    /// 这个分支下一步该做什么。
    pub fn next_step(&self, id: &str, reviewed: bool) -> String {
        if !unresolved(Path::new(&self.dir), self).is_empty() {
            return tf!("resolve the conflicts in {}", "解决 {} 里的冲突", self.conflicts.join(t!(", ", "、")));
        }
        if !reviewed || !self.needs_review() {
            return tf!("make veriport eval pass, then veriport branch merge {id}", "让 veriport eval 通过，然后 veriport branch merge {id}");
        }
        match self.reviews.last() {
            None => tf!("make veriport eval pass, then review round 1 of {REVIEW_ROUNDS}", "让 veriport eval 通过，然后第 1 / {REVIEW_ROUNDS} 轮审查"),
            Some(review) => tf!(
                "fix what the review found unmet, then review round {} of {REVIEW_ROUNDS}: {}",
                "修好审查指出的问题，然后第 {} / {REVIEW_ROUNDS} 轮审查：{}",
                self.reviews.len() + 1,
                review.unmet.join(t!("; ", "；"))
            ),
        }
    }
}
