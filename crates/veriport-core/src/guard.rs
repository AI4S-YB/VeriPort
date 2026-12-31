//! 写入防护：根据 `veriport/guard.json` 判断某个角色能否读写某个路径。
//! 由 Agent 工具调用前的 hook 触发（`veriport guard`）。
//!
//! 这一层拦的是编辑和读取工具。通过 shell 命令写文件拦不住，那部分靠哈希锁在验收时发现。

use std::path::{Component, Path, PathBuf};

use globset::Glob;
use serde::Deserialize;

use crate::lock;
use crate::project::Project;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Read,
    Write,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LockGroups {
    pub contract: Vec<String>,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rule {
    pub paths: Vec<String>,
    pub deny: Vec<Op>,
    /// 角色名列表，`*` 表示所有角色（包括主会话）。
    pub roles: Vec<String>,
    /// 为 true 时，规则只在契约批准之后生效。
    #[serde(default)]
    pub when_locked: bool,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GuardConfig {
    pub lock: LockGroups,
    /// 工作流定义的角色。不在此列的 Agent（包括通用子 Agent）一律按主会话 `main` 对待，
    /// 避免通过换一个 Agent 来绕开角色限制。
    pub known_roles: Vec<String>,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny(String),
}

impl Rule {
    fn applies(&self, role: &str, op: Op, locked: bool) -> bool {
        self.deny.contains(&op)
            && (!self.when_locked || locked)
            && self.roles.iter().any(|r| r == "*" || r == role)
    }

    fn matches(&self, rel: &str) -> bool {
        self.paths.iter().any(|pattern| {
            Glob::new(pattern)
                .map(|glob| glob.compile_matcher().is_match(rel))
                // 无效的模式按匹配处理：宁可多拦，不可漏放。
                .unwrap_or(true)
        })
    }

    fn deny(&self, rel: &str) -> Decision {
        let reason = if self.reason.is_empty() { t!("the guard rules forbid this operation", "防护规则禁止此操作") } else { &self.reason };
        Decision::Deny(tf!("veriport: {reason} ({rel})", "veriport：{reason}（{rel}）"))
    }
}

/// 路径模式中第一个通配符之前的部分，例如 `holdout/**` 得到 `holdout/`。
fn literal_prefix(pattern: &str) -> &str {
    let end = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
    &pattern[..end]
}

/// 命令里是否以路径的形式提到了 `name`（前后都不是标识符字符）。
fn mentions_path(command: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    #[cfg(windows)]
    let command = command.replace('\\', "/");
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    command.match_indices(name).any(|(start, _)| {
        let before = command[..start].chars().next_back();
        let after = command[start + name.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

/// 命令里调用的 veriport 子命令。只看 `veriport` 之后的第一个非选项词，
/// 引号里的自由文本（标题、说明）不算：`advice new --cost "需要研究者 relock"` 不是在运行 relock。
fn veriport_subcommands(command: &str) -> Vec<String> {
    veriport_calls(command).into_iter().map(|(sub, _)| sub).collect()
}

/// 同上，连同这条命令里子命令后面的全部词。
fn veriport_calls(command: &str) -> Vec<(String, Vec<String>)> {
    // Windows 的绝对路径也可能写成反斜杠形式。
    #[cfg(windows)]
    let command = command.replace('\\', "/");
    // 按 shell 的规则粗略切词：引号里的内容是一个词，并标记为“带引号”。
    let mut words: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    let flush = |current: &mut String, quoted: &mut bool, words: &mut Vec<(String, bool)>| {
        if !current.is_empty() || *quoted {
            words.push((std::mem::take(current), *quoted));
        }
        *quoted = false;
    };
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('"'), '\\') => current.extend(chars.next()),
            (Some(_), _) => current.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                quoted = true;
            }
            (None, '\\') => current.extend(chars.next()),
            (None, ';' | '|' | '&' | '(' | ')' | '\n') => {
                flush(&mut current, &mut quoted, &mut words);
                words.push((";".to_string(), false));
            }
            (None, _) if c.is_whitespace() => flush(&mut current, &mut quoted, &mut words),
            (None, _) => current.push(c),
        }
    }
    flush(&mut current, &mut quoted, &mut words);

    let mut found = Vec::new();
    let mut index = 0;
    while index < words.len() {
        // `veriport`、`/path/to/veriport`、`"$VERIPORT"`、`cargo run -p veriport-cli --` 都算。
        let name = words[index].0.rsplit('/').next().unwrap_or_default().trim_matches(['$', '{', '}']).to_lowercase();
        index += 1;
        if !matches!(name.as_str(), "veriport" | "veriport.exe" | "veriport-cli" | "veriport-cli.exe") {
            continue;
        }
        // 跳过全局选项（-C <目录>）和其他以 - 开头的词。
        while index < words.len() && words[index].0 != ";" {
            let (word, _) = &words[index];
            if word == "-C" || word == "--dir" {
                index += 2;
            } else if word.starts_with('-') {
                index += 1;
            } else {
                let rest = words[index + 1..].iter().take_while(|(word, _)| word != ";").map(|(word, _)| word.clone()).collect();
                found.push((word.clone(), rest));
                break;
            }
        }
    }
    found
}

// These commands also control transfers from uninitialized directories.
fn researcher_controls(commands: &[String]) -> Option<Decision> {
    commands.iter().any(|s| matches!(s.as_str(), "env" | "audit" | "backup-evidence" | "recover" | "worker" | "worker-process" | "hosted" | "route-question"))
        .then(|| Decision::Deny(t!("Environment, transfer and recovery controls are reserved for the researcher", "环境、传输与恢复操作由研究者控制").into()))
}

impl GuardConfig {
    pub fn decide(&self, locked: bool, role: &str, op: Op, rel: &str) -> Decision {
        if op == Op::Write && rel.eq_ignore_ascii_case(crate::rulings::ROUTES) {
            return Decision::Deny(t!("Only the researcher may reroute an existing question", "已有问题只能由研究者重新分类").into());
        }
        if op==Op::Write && rel.eq_ignore_ascii_case(crate::rulings::QUEUE) {
            return Decision::Deny(t!("Use veriport raise so the scheduler allocates a unique question ID", "请用 veriport raise，由调度器分配问题编号").into());
        }
        self.rules
            .iter()
            .find(|rule| rule.applies(role, op, locked) && rule.matches(rel))
            .map_or(Decision::Allow, |rule| rule.deny(rel))
    }

    /// 目录级搜索（Grep、Glob）。搜索范围落在禁读区内，或者包含了禁读区，都拒绝。
    pub fn decide_search(&self, locked: bool, role: &str, rel_dir: &str) -> Decision {
        let dir = match rel_dir.trim_matches('/') {
            "" => String::new(),
            trimmed => format!("{trimmed}/"),
        };
        if let Decision::Deny(reason) = self.decide(locked, role, Op::Read, &format!("{dir}_")) {
            return Decision::Deny(reason);
        }
        for rule in self.rules.iter().filter(|rule| rule.applies(role, Op::Read, locked)) {
            if let Some(pattern) = rule.paths.iter().find(|p| literal_prefix(p).starts_with(&dir)) {
                return Decision::Deny(tf!(
                    "veriport: the search scope includes {}, which the current role may not see; narrow the search to a specific directory (e.g. src/)",
                    "veriport：搜索范围包含对当前角色不可见的 {}，请把搜索限定到具体目录（如 src/）",
                    literal_prefix(pattern)
                ));
            }
        }
        Decision::Allow
    }

    /// shell 命令只做两项检查：relock 只能由研究者运行；命令中不得出现当前角色禁读的路径。
    pub fn decide_bash(&self, locked: bool, role: &str, command: &str) -> Decision {
        let subcommands = veriport_subcommands(command);
        let runs = |name: &str| subcommands.iter().any(|sub| sub == name);
        if let Some(deny) = researcher_controls(&subcommands) {
            return deny;
        }
        if runs("prepare") && role != "validator" && role != "main" {
            return Decision::Deny(t!("Only the validator may prepare evidence", "请由验证角色准备验收清单").into());
        }
        if runs("seal") && role != "main" {
            return Decision::Deny(t!("Return the completed evidence manifest to the supervisor for sealing", "请把完成的验收清单交给主会话封存").into());
        }
        let flat = command.replace('\\', "/").to_ascii_lowercase();
        if flat.contains(crate::rulings::QUEUE) && (flat.contains('>') ||
            flat.split_whitespace().any(|word|matches!(word,"tee"|"set-content"|"add-content"|"out-file"|"remove-item"|"mv"|"rm"|"-i"))) {
            return Decision::Deny(t!("Use veriport raise to submit a question","请用 veriport raise 登记问题").into());
        }
        if flat.contains("veriport/.publisher.busy") || flat.contains("veriport/.validations.busy")
            || ((flat.contains("tests/oracle") || flat.contains("veriport/lock.json"))
                && flat.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').any(|term|
                matches!(term, "rm" | "rmdir" | "del" | "unlink" | "mv" | "remove-item" | "move-item" | "rename-item"))) {
            return Decision::Deny(t!("Do not remove or move reference results. Capture into a new directory", "不可删除或移动参考结果，请采集到新目录").into());
        }
        if runs("relock") {
            return Decision::Deny(
                t!(
                    "veriport: relock rewrites the locked acceptance criteria; only the researcher may run it, in person, in a terminal",
                    "veriport：relock 会改写已锁定的验收标准，只能由研究者本人在终端运行"
                )
                .to_string(),
            );
        }
        if runs("decide") {
            return Decision::Deny(
                t!(
                    "veriport: decide records the researcher's decisions (whether to continue when the rewrite is not recommended, how to handle issues in the reference software, whether to accept advice); only the researcher may record them, in person, on the Decisions page of the app or in a terminal",
                    "veriport：decide 记录的是研究者的决定（不建议重写时是否继续、参考软件的问题怎么处理、建议是否采纳），只能由研究者本人在界面的“决定”页或终端里记录"
                )
                .to_string(),
            );
        }
        if runs("rollback") {
            return Decision::Deny(
                t!(
                    "veriport: rollback puts the implementation back to an earlier version; only the researcher may do it, in person, on the History page of the app or in a terminal. If going back looks right to you, say so, name the snapshot (veriport history) and give the reason",
                    "veriport：rollback 把实现退回到以前的版本，只能由研究者本人在界面的“历史”页或终端里做。你认为应该退回，就说明理由，并指出是哪一份快照（veriport history）"
                )
                .to_string(),
            );
        }
        if runs("worth") && mentions_path(command, "set") && role != "profiler" {
            return Decision::Deny(
                t!(
                    "veriport: the assessment of whether the rewrite is worth doing may only be recorded by the profiler, from the facts it found (veriport worth set); whether to continue when the rewrite is not recommended is decided by the researcher running veriport decide W",
                    "veriport：值不值得重写的评估只能由画像 Agent 按查到的事实记录（veriport worth set）；不建议重写时是否继续，由研究者运行 veriport decide W 决定"
                )
                .to_string(),
            );
        }
        if runs("drive") || runs("narrate") || runs("tty-host") {
            return Decision::Deny(
                t!(
                    "veriport: drive, narrate and tty-host are the launcher's own helpers; they are not run by hand or by an agent",
                    "veriport：drive、narrate 和 tty-host 是启动器自己用的，不由人或 Agent 运行"
                )
                .to_string(),
            );
        }
        if runs("ask") {
            return Decision::Deny(
                t!(
                    "veriport: ask is how the researcher looks into a decision before making it, and it spends their model quota; only the researcher may run it. What was asked and answered is in veriport/inquiries/",
                    "veriport：ask 是研究者做决定之前用来问清楚的，会花研究者的模型额度，只能由研究者本人运行。问过什么、答了什么在 veriport/inquiries/ 里"
                )
                .to_string(),
            );
        }
        if runs("launch") || runs("runs") {
            return Decision::Deny(
                t!(
                    "veriport: launch and runs start and stop another Claude Code process and spend the user's model quota; only the user may run them, in person, in a terminal or the app",
                    "veriport：launch 和 runs 启动、停止的是另一个 Claude Code 进程，会花用户的模型额度，只能由用户本人在终端或界面里操作"
                )
                .to_string(),
            );
        }
        if runs("web") {
            return Decision::Deny(
                t!(
                    "veriport: web opens the page where the researcher starts runs and records decisions; only the user may open it, in person, in a terminal",
                    "veriport：web 打开的网页用来启动运行、记录研究者的决定，只能由用户本人在终端里打开"
                )
                .to_string(),
            );
        }
        if runs("evaluate") || runs("keygen") {
            return Decision::Deny(
                t!(
                    "veriport: evaluate and keygen belong to the evaluator and may only be run by the researcher in the evaluation environment; to submit for evaluation use veriport submit",
                    "veriport：evaluate 和 keygen 属于评估方，只能由研究者在评估环境里运行；提交评估请用 veriport submit"
                )
                .to_string(),
            );
        }
        if runs("submit") && (command.contains("--remote") || command.contains("--ssh")) {
            return Decision::Deny(
                t!(
                    "veriport: the evaluator's address is set by the locked veriport/evaluator.yaml and cannot be given on the command line",
                    "veriport：评估方的地址由已锁定的 veriport/evaluator.yaml 决定，不能在命令行另行指定"
                )
                .to_string(),
            );
        }
        // 从探测库导入会新增验收证据，和手写验收检查一样，不能由写实现的角色来做。
        if runs("corpus") && mentions_path(command, "import") && matches!(role, "implementer" | "perf") {
            return Decision::Deny(
                t!(
                    "veriport: corpus import adds acceptance checks, so an agent that writes the implementation may not run it; hand it to the validator",
                    "veriport：corpus import 会新增验收检查，写实现的 Agent 不能运行；交给验证 Agent"
                )
                .to_string(),
            );
        }
        for (_, words) in veriport_calls(command).iter().filter(|(sub, _)| sub == "branch") {
            // 动作前面可能插着选项（`branch -C 目录 merge`），所以找第一个认得的词，不只看紧跟着的那个。
            let action = words.iter().find(|word| ["start", "update", "diff", "review", "merge", "drop"].contains(&word.as_str()));
            let owner = match action.map(String::as_str) {
                Some("review") => REVIEWER,
                Some("start" | "merge" | "drop") => "main",
                _ => continue,
            };
            if role != owner {
                return Decision::Deny(if owner == REVIEWER {
                    t!(
                        "veriport: only the reviewer may record a review (veriport branch review); the agent that wrote the code and the supervisor cannot pass it themselves",
                        "veriport：审查结论只能由审查 Agent 记录（veriport branch review），写代码的 Agent 和监督者都不能自己判通过"
                    )
                    .to_string()
                } else {
                    t!(
                        "veriport: branches are started, merged and dropped by the supervisor; report what you finished and end your turn",
                        "veriport：分支由监督者建立、合并和放弃；说明做完了什么，然后结束这一轮"
                    )
                    .to_string()
                });
            }
        }
        if command.contains(crate::branches::PARALLEL_ENV) || mentions_path(command, crate::branches::FILE) || mentions_path(command, crate::branches::MARK) || mentions_path(command, crate::effort::FILE) || command.contains(crate::effort::ROLE_MINUTES_ENV) {
            return branches_denied();
        }
        if command.contains(KEY_FILE) {
            return key_denied();
        }
        // 研究者的决定只能由 veriport decide 追加。编辑工具由规则拦，这里拦 shell 命令。
        if mentions_path(command, "question-routes.json") {
            return Decision::Deny(t!("Only the researcher may reroute an existing question", "已有问题只能由研究者重新分类").into());
        }
        if mentions_path(command, RULINGS_FILE) {
            return Decision::Deny(
                t!(
                    "veriport: decisions/rulings.json records the researcher's decisions and a command may not read or write it; to see who decided what, use veriport finding list, veriport issue list, veriport advice list and the report",
                    "veriport：decisions/rulings.json 记录的是研究者的决定，命令里不能读写它；谁决定了什么，看 veriport finding list、veriport issue list、veriport advice list 和报告"
                )
                .to_string(),
            );
        }
        for rule in self.rules.iter().filter(|rule| rule.applies(role, Op::Read, locked)) {
            for pattern in &rule.paths {
                let name = literal_prefix(pattern).trim_end_matches('/');
                if mentions_path(command, name) {
                    return rule.deny(name);
                }
            }
        }
        Decision::Allow
    }
}

impl GuardConfig {
    /// 命令里提到的路径，实现 Agent 看不到的，审查 Agent 也看不到。
    fn reads_like_implementer(&self, locked: bool, command: &str) -> Decision {
        let hidden = self.rules.iter().filter(|rule| rule.applies("implementer", Op::Read, locked));
        hidden
            .flat_map(|rule| rule.paths.iter().map(move |pattern| (rule, literal_prefix(pattern).trim_end_matches('/'))))
            .find(|(_, name)| mentions_path(command, name))
            .map_or(Decision::Allow, |(rule, name)| rule.deny(name))
    }
}

fn reserved_approval() -> bool {
    std::env::var_os(crate::launch::APPROVAL_ENV).is_some_and(|value| value == "1")
}

/// hook 输入中的 `agent_type` 形如 `veriport:implementer`，取最后一段作为角色名。
/// 主会话没有这个字段，角色记为 `main`。
pub fn role_from_agent_type(agent_type: Option<&str>) -> String {
    agent_type
        .and_then(|name| name.rsplit(':').next())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("main")
        .to_string()
}

/// 规范化一个可能尚不存在的路径：对已存在的最深一级祖先做 canonicalize，再拼回剩余部分。
fn canon_lossy(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other),
        }
    }
    let mut existing = normalized.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            return rest.iter().rev().fold(canonical, |acc, part| acc.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return normalized,
        }
    }
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<_> = rel.iter().map(|part| part.to_string_lossy()).collect();
    Some(parts.join("/"))
}

/// Agent 工具调用前 hook 的输入，只取需要的字段。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HookInput {
    pub cwd: String,
    pub tool_name: String,
    pub tool_input: serde_json::Value,
    pub agent_type: Option<String>,
    /// 角色 Agent 这一次调用的编号；主会话没有。
    pub agent_id: Option<String>,
    /// `PreToolUse` 或 `PostToolUse`。缺省按调用前处理。
    #[serde(default)]
    pub hook_event_name: Option<String>,
}

/// hook 对一次工具调用的判断，连同写事件日志需要的上下文。
#[derive(Debug, Clone)]
pub struct HookReport {
    pub decision: Decision,
    /// 这次调用落在哪个 veriport 项目里。不在任何项目里时为空。
    pub root: Option<PathBuf>,
    /// 发起调用的角色。
    pub role: String,
    /// 这次调用想做什么，例如 `Write tests/acceptance/cases/m1.yaml`。
    pub what: String,
}

/// 评估方签名密钥的文件名。任何 Agent 都不应该碰它。
pub(crate) const KEY_FILE: &str = "evaluator.key";

/// 研究者决定的记录文件名。
const RULINGS_FILE: &str = "rulings.json";

/// 只读的审查角色。规则写在这里而不只在 `guard.json` 里：契约批准之后规则文件就不能改了，
/// 以前建的项目也要能用它。
const REVIEWER: &str = "reviewer";
pub const AUDITOR: &str = "auditor";

/// 回答研究者追问的只读角色，见 [`crate::inquiry`]。它不在流程里，监督者叫不到它。
/// 和审查 Agent 一样写在这里，以前建的项目也认得它。
pub const INQUIRER: &str = "inquirer";

/// 只读的角色：什么都不能写，能看的和实现 Agent 一样多。它们说的话都会回到写实现的 Agent 手里，
/// 所以看不到留出数据。
fn only_reads(role: &str) -> bool {
    matches!(role, REVIEWER | INQUIRER | AUDITOR)
}

fn auditor_scope(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let path = lower.as_str();
    if path.split('/').any(|p| p.starts_with('.') || p == "holdout" || p.contains(':')) {
        return false;
    }
    matches!(path, "agents.md" | "cargo.toml" | "cargo.lock" | "build.rs"
        | "veriport/contract.yaml" | "veriport/milestones.yaml" | "veriport/ledger.md"
        | "veriport/profile.md" | "veriport/state.json" | "veriport/effort.json")
        || ["src", "specs", "tests/unit", "tests/acceptance", "tests/fixtures", "tests/oracle",
            "tests/regression", "validation/findings", "decisions/reference", "benchmarks/benches"]
            .iter().any(|dir| path == *dir || path.strip_prefix(dir).is_some_and(|s| s.starts_with('/')))
            && (path.starts_with("validation/") || path.starts_with("decisions/") || crate::inputs::public(path).is_ok())
}

/// Claude Code can keep the session one directory above the worktrees.
/// Allow the first Read of a direct child's AGENTS.md to select that tree
/// once for this agent call. A different child, a missing ID or a failed
/// binding never grants access. Only digests go into the guard's temp area.
fn auditor_child(input: &HookInput, cwd: &Path, root: Option<&Path>, target: Option<&Path>) -> Option<PathBuf> {
    use std::io::Write;
    let root = root?;
    let target = target?;
    let call = input.agent_id.as_deref().filter(|id| !id.is_empty())?;
    if root.parent() != Some(cwd) || !matches!(input.tool_name.as_str(), "Read" | "Grep" | "Glob") {
        return None;
    }
    let run = std::env::var(crate::events::RUN_ENV).unwrap_or_default();
    let key = lock::hash_bytes(format!("{run}\n{call}").as_bytes());
    let tree = lock::hash_bytes(root.as_os_str().as_encoded_bytes());
    let dir = std::env::temp_dir().join("veriport-calls");
    let binding = dir.join(format!("audit-{key}"));
    if input.tool_name == "Read" && target == root.join("AGENTS.md") && target.is_file() {
        std::fs::create_dir_all(&dir).ok()?;
        if let Ok(mut file) = std::fs::File::create_new(&binding) {
            file.write_all(tree.as_bytes()).ok()?;
        }
    }
    if binding.symlink_metadata().ok()?.is_file() && std::fs::read_to_string(binding).ok()? == tree {
        Some(root.to_owned())
    } else {
        None
    }
}

fn branches_denied() -> Decision {
    Decision::Deny(
        t!(
            "veriport: how many milestones run at the same time is set by the user, and the records of branches, review rounds and progress are kept by the tool; no agent may change them. veriport branch shows the current state",
            "veriport：同时做几个里程碑由用户设定，分支、审查轮数和有没有进展由工具记录，任何 Agent 都不能改。运行 veriport branch 看现在的情况"
        )
        .to_string(),
    )
}

/// 算作实现的文件：性能达标之后不能再改的就是它们。`benchmarks/` 和 `decisions/` 照常写。
fn implementation(rel: &str) -> bool {
    ["src/", "vendor/", ".cargo/"].iter().any(|dir| rel.starts_with(dir)) || matches!(rel, "Cargo.toml" | "Cargo.lock" | "build.rs")
}

/// 里程碑分支里不能写的：这些只认主项目里的，写了也不会合并。
fn branch_only_code(project: &Project, config: &GuardConfig, rel: &str) -> Decision {
    let Some(mark) = crate::branches::mark(&project.root) else { return Decision::Allow };
    let shared = ["veriport/", "specs/", "validation/", "tests/regression/", "references/"].iter().any(|dir| rel.starts_with(dir))
        || lock::glob_set(&config.lock.evidence).map_or(true, |set| set.is_match(rel));
    if !shared {
        return Decision::Allow;
    }
    Decision::Deny(tf!(
        "veriport: this directory is the branch of milestone {}, and only the implementation is merged from it. Specs, acceptance checks and records are written in the project itself: {} ({rel})",
        "veriport：这里是里程碑 {} 的分支，只有实现会合并回去。规格、验收检查和各种记录要写在项目本身里：{}（{rel}）",
        mark.milestone,
        mark.of
    ))
}

/// 已经封存的文件谁都不能改。守卫的规则只看角色和路径，验证 Agent 能写整个 `tests/acceptance/`，
/// 所以封存之后要另查清单。写错的地方由研究者看过再改，不能由写标准的 Agent 自己换掉。
fn sealed_denied(rel: &str) -> Decision {
    Decision::Deny(tf!(
        "veriport: {rel} is sealed, and sealed acceptance evidence is never changed. To check something more, add a new file. If the sealed file itself is wrong, write the corrected version under validation/, explain the difference, and submit the question with veriport raise: the researcher reviews it, puts it in place and runs veriport relock",
        "veriport：{rel} 已经封存，封存的验收证据不能改。要多查一项，就新增文件。如果封存的文件本身写错了，把改好的版本写到 validation/ 下，说明改了什么，用 veriport raise 提交问题：由研究者审阅、放到位并运行 veriport relock"
    ))
}

fn key_denied() -> Decision {
    Decision::Deny(
        t!("veriport: no agent may read or modify the evaluator's signing key", "veriport：评估方的签名密钥不允许任何 Agent 读取或改动").to_string(),
    )
}

fn evaluator_denied() -> Decision {
    Decision::Deny(
        t!(
            "veriport: no agent may read or modify the evaluator's directory (holdout data, reference results, key); when the holdout layer fails, look only at the counts and the first diverging stage that veriport status reports, and if a recapture is needed, write it in validation/holdout-request.md for the researcher",
            "veriport：评估方的目录（留出数据、参考结果、密钥）不允许任何 Agent 读取或改动；留出层未通过时只看 veriport status 回传的数量和首个分歧阶段，需要重新采集就写进 validation/holdout-request.md 交给研究者"
        )
        .to_string(),
    )
}

/// 本机评估方的目录：`veriport/evaluator.yaml` 里 `remote` 在 `{project}` 之前的部分。
/// 评估方在另一台机器上（填了 `ssh`）时没有本机目录可拦。
pub(crate) fn local_evaluator_base(project: &Project) -> Option<PathBuf> {
    let config = crate::attest::evaluator_config(project).ok()?;
    if !config.ssh.trim().is_empty() {
        return None;
    }
    let base = config.remote.split("{project}").next().unwrap_or("").trim().trim_end_matches('/');
    if base.is_empty() || !Path::new(base).is_absolute() {
        return None;
    }
    Some(canon_lossy(Path::new(base)))
}

/// 一次工具调用是否碰到了本机评估方的目录。命令里既认完整路径，也认路径末两级
/// （`cd` 到上级目录后用相对路径的写法）。
fn touches_evaluator(base: &Path, target: Option<&Path>, texts: &[&str]) -> bool {
    if target.is_some_and(|path| path.starts_with(base)) {
        return true;
    }
    let full = base.to_string_lossy().into_owned();
    let escaped = full.replace(' ', "\\ ");
    let parts: Vec<_> = base.iter().map(|part| part.to_string_lossy().into_owned()).collect();
    let tail = (parts.len() >= 3).then(|| parts[parts.len() - 2..].join("/"));
    texts.iter().any(|text| {
        text.contains(&full) || text.contains(&escaped) || tail.as_deref().is_some_and(|tail| mentions_path(text, tail))
    })
}

pub fn evaluate_hook(input: &HookInput) -> Decision {
    inspect_hook(input).decision
}

fn clip(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        text
    } else {
        format!("{}…", text.chars().take(limit).collect::<String>())
    }
}

/// 会话的当前目录是工作目录、项目在它下面一层时，这次调用针对的项目。
///
/// 不这样找，从工作目录发出的命令（`cd 项目 && veriport …`、`veriport -C 项目 …`）一条规则都对不上，
/// 也不会记进项目的事件日志。pi 的每条命令都从会话目录出发，这是它的常态；Claude Code 进项目之前也是这样。
/// 命令里点了名的项目优先（名字最长的先比，`x-rs-shadow` 不会被当成 `x-rs`），都没点名时取名字排在最前的。
fn nested_root(cwd: &Path, text: &str) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> =
        std::fs::read_dir(cwd).ok()?.flatten().map(|entry| entry.path()).filter(|dir| dir.join(crate::project::GUARD).is_file()).collect();
    found.sort();
    let name = |dir: &PathBuf| dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let mut named: Vec<&PathBuf> = found.iter().filter(|dir| text.contains(&name(dir))).collect();
    named.sort_by_key(|dir| std::cmp::Reverse(name(dir).len()));
    named.first().map(|dir| (*dir).clone()).or_else(|| found.first().cloned())
}

pub fn inspect_hook(input: &HookInput) -> HookReport {
    let cwd = canon_lossy(Path::new(&input.cwd));
    let arg = |key: &str| input.tool_input.get(key).and_then(|v| v.as_str());
    let resolve = |raw: &str| canon_lossy(&cwd.join(raw));
    let tool = input.tool_name.as_str();

    let (op, target) = match tool {
        "Write" | "Edit" | "MultiEdit" => (Some(Op::Write), arg("file_path").map(resolve)),
        "NotebookEdit" => (Some(Op::Write), arg("notebook_path").map(resolve)),
        "Read" => (Some(Op::Read), arg("file_path").map(resolve)),
        "Grep" | "Glob" => (None, Some(arg("path").map_or(cwd.clone(), resolve))),
        _ => (None, None),
    };

    // 以被操作的文件所在项目为准；其他调用没有目标文件，以当前目录为准。
    let anchor = target.as_deref().unwrap_or(&cwd);
    let root = Project::find_root(anchor).or_else(|| match tool {
        "Bash" | "PowerShell" => nested_root(&cwd, arg("command").unwrap_or("")),
        "Task" | "Agent" => nested_root(&cwd, arg("description").unwrap_or("")),
        _ => None,
    });
    let mut report = HookReport {
        decision: Decision::Allow,
        root: root.clone(),
        role: role_from_agent_type(input.agent_type.as_deref()),
        what: match (tool, &target, &root) {
            ("Bash" | "PowerShell", _, _) => tf!("{tool}: {}", "{tool}：{}", clip(arg("command").unwrap_or(""), 120)),
            (_, Some(path), Some(root)) => {
                format!("{tool} {}", relative(root, path).unwrap_or_else(|| path.to_string_lossy().into_owned()))
            }
            (_, Some(path), None) => format!("{tool} {}", path.display()),
            _ => tool.to_string(),
        },
    };

    // This also applies to old locked projects. An auditor must not switch
    // worktrees, delegate, edit or execute commands.
    if report.role == AUDITOR {
        let own = Project::find_root(&cwd)
            .or_else(|| auditor_child(input, &cwd, root.as_deref(), target.as_deref()));
        let within = own.as_ref().zip(target.as_ref())
            .and_then(|(base, path)| relative(base, path))
            .is_some_and(|rel| auditor_scope(&rel));
        if !matches!(tool, "Read" | "Grep" | "Glob") || !within || own != root ||
            (tool == "Glob" && arg("pattern").is_some_and(|s| s.contains("..") || s.starts_with(['/', '\\']) || s.contains(':'))) {
            report.root = own;
            report.decision = Decision::Deny(t!(
                "The auditor can only read public files in its own worktree. Return a proposed check to the supervisor.",
                "审计员只读当前工作树的公开资料。请把建议执行的检查交给监督者。"
            ).into());
            return report;
        }
    }
    if ["file_path", "notebook_path", "path", "pattern", "command"]
        .iter()
        .any(|key| arg(key).is_some_and(|value| value.contains(KEY_FILE)))
    {
        report.decision = key_denied();
        return report;
    }
    // A Unix path in a native Windows tool can silently hit the wrong file on
    // the current drive. Refuse it before execution, never rewrite a command
    // or approve a different target than the one the user saw.
    if cfg!(windows)
        && !matches!(input.hook_event_name.as_deref(), Some("PostToolUse" | "PostToolUseFailure"))
        && crate::host::ambiguous_path(tool, &input.tool_input)
    {
        let project = root.clone().or_else(|| Project::find_root(&cwd));
        if project.is_some() || std::env::var_os(crate::events::RUN_ENV).is_some() {
            report.root = project;
            report.decision = Decision::Deny(t!(
                "veriport: Windows native tools do not share Git Bash or WSL paths. Use a project-relative path in both tools, e.g. create target/veriport-tmp and use target/veriport-tmp/data.json. For an existing file, copy it there from the shell that created it.",
                "veriport: Windows 原生工具与 Git Bash、WSL 的路径不同。请让两个工具都用项目相对路径，例如先创建 target/veriport-tmp，然后使用 target/veriport-tmp/data.json。已有文件可用创建它的 Shell 复制到该目录。"
            ).into());
            return report;
        }
    }
    // 审查的轮数有上限：用完之后不再启动审查 Agent。
    if matches!(tool, "Task" | "Agent") && input.hook_event_name.as_deref() != Some("PostToolUse") && role_from_agent_type(arg("subagent_type")) == REVIEWER {
        if let Some(mark) = root.as_deref().and_then(crate::branches::mark) {
            if let Err(reason) = crate::branches::review_allowed(&Project { root: PathBuf::from(&mark.of) }, &mark.milestone) {
                report.decision = Decision::Deny(format!("veriport: {reason:#}"));
                return report;
            }
        }
    }
    if !matches!(tool, "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "Read" | "Grep" | "Glob" | "Bash" | "PowerShell") {
        return report;
    }
    // 评估方在本机时，它的目录对所有角色（包括主会话）都不可见。
    let texts: Vec<&str> = ["file_path", "notebook_path", "path", "command"].iter().filter_map(|key| arg(key)).collect();
    for candidate in [root.clone(), Project::find_root(&cwd)].into_iter().flatten() {
        let project = Project { root: candidate };
        if let Some(base) = local_evaluator_base(&project) {
            if touches_evaluator(&base, target.as_deref(), &texts) {
                report.root = Some(Project::find_root(&cwd).unwrap_or(project.root));
                report.decision = evaluator_denied();
                return report;
            }
        }
    }
    let Some(root) = root else {
        if matches!(tool, "Bash" | "PowerShell") {
            let calls = veriport_subcommands(arg("command").unwrap_or(""));
            report.decision = researcher_controls(&calls).unwrap_or(Decision::Allow);
        }
        return report;
    };
    let project = Project { root };
    let config = match project.guard() {
        Ok(config) => config,
        Err(error) => {
            report.decision = Decision::Deny(tf!(
                "veriport: the guard rules could not be loaded, so the operation was refused ({error:#})",
                "veriport：防护规则无法加载，已拒绝操作（{error:#}）"
            ));
            return report;
        }
    };
    let locked = lock::is_locked(&project);
    if !config.known_roles.contains(&report.role) && !only_reads(&report.role) {
        report.role = "main".to_string();
    }
    let role = report.role.as_str();
    // 锁文件读不出来时，由 `veriport check` 和各个命令报告，这里不猜。
    let evidence = lock::load(&project).map(|lock| lock.evidence).unwrap_or_default();

    report.decision = match (tool, op, target) {
        // 这次运行说好了契约由研究者本人批准。已经批准的不拦：再运行一次只会说明是谁批准的。
        ("Bash" | "PowerShell", _, _) if !locked && reserved_approval() && veriport_subcommands(arg("command").unwrap_or("")).iter().any(|sub| sub == "approve") => {
            Decision::Deny(
                t!(
                    "veriport: in this run the researcher approves the contract in person, on the Decisions page of the app or in a terminal. Explain the key points of the contract, say that it is waiting for approval, and end your turn. When they tell you to go on, run veriport approve again: once it reports who approved the contract, continue",
                    "veriport：这次运行的契约由研究者本人批准，在界面的“决定”页或终端里操作。说明契约的要点，告诉对方在等批准，然后结束这一轮。对方让你继续时再运行一次 veriport approve：看到契约已由谁批准，就往下做"
                )
                .to_string(),
            )
        }
        // 关掉科学检验的契约只能由研究者批准。契约读不出来时，由命令自己报错。
        ("Bash" | "PowerShell", _, _)
            if !locked
                && veriport_subcommands(arg("command").unwrap_or("")).iter().any(|sub| sub == "approve")
                && crate::relaxed::science_is_off(&project).unwrap_or(false) =>
        {
            Decision::Deny(format!("veriport: {}", crate::relaxed::science_denied()))
        }
        ("Bash" | "PowerShell", _, _) if role == INQUIRER => Decision::Deny(
            t!("veriport: this session only reads files; name the command that would settle the question instead", "veriport：这次会话只读文件；需要运行什么命令才能弄清，写在回答里").to_string(),
        ),
        ("Bash" | "PowerShell", _, _) => {
            let command = arg("command").unwrap_or("");
            let write = |rel: &str| config.decide(locked, role, Op::Write, rel);
            // 分支的版本记录存在主项目的仓库里，两边都要护住。
            let shared = crate::branches::mark(&project.root).map(|mark| crate::guard_git::decide(Path::new(&mark.of), &cwd, command, &write)).filter(|decision| *decision != Decision::Allow);
            match shared.unwrap_or_else(|| crate::guard_git::decide(&project.root, &cwd, command, &write)) {
                // 审查 Agent 能看的和实现 Agent 一样多：看不到留出数据。
                Decision::Allow => match config.decide_bash(locked, role, command) {
                    Decision::Allow if role == REVIEWER => config.reads_like_implementer(locked, command),
                    Decision::Allow => {
                        // 在分支目录里也能改到主项目的文件。
                        let main = crate::branches::mark(&project.root).map(|mark| Project { root: canon_lossy(Path::new(&mark.of)) });
                        let above = main.as_ref().and_then(|main| lock::load(main).ok()).map(|lock| lock.evidence).unwrap_or_default();
                        let hit = |root: &Path, evidence: &std::collections::BTreeMap<String, String>| {
                            crate::guard_git::changes_sealed(root, &cwd, command, &evidence.keys().map(String::as_str).collect::<Vec<_>>())
                        };
                        hit(&project.root, &evidence).or_else(|| hit(&main.as_ref()?.root, &above)).map_or(Decision::Allow, |rel| sealed_denied(&rel))
                    }
                    decided => decided,
                },
                denied => denied,
            }
        }
        (_, Some(op), Some(path)) => match relative(&project.root, &path) {
            Some(rel) if op == Op::Write && crate::guard_git::decide_edit(&rel) != Decision::Allow => crate::guard_git::decide_edit(&rel),
            Some(rel) if op == Op::Write && (rel == crate::branches::FILE || rel == crate::branches::MARK || rel == crate::effort::FILE) => branches_denied(),
            Some(rel) if op == Op::Write && (role == INQUIRER || rel.starts_with(crate::inquiry::DIR)) => Decision::Deny(tf!(
                "veriport: the questions the researcher asked before deciding, and the answers, are recorded by the tool; no agent may write them ({rel})",
                "veriport：研究者决定之前问过什么、得到什么回答，由工具记录，任何 Agent 都不能写（{rel}）"
            )),
            Some(rel) if op == Op::Write && role == REVIEWER => Decision::Deny(tf!(
                "veriport: the reviewer changes nothing; record what is unmet with veriport branch review ({rel})",
                "veriport：审查 Agent 什么都不改；不满足的需求用 veriport branch review 记录（{rel}）"
            )),
            Some(rel) if op == Op::Write && role == "perf" && implementation(&rel) && crate::effort::perf_done(&project).is_some() => {
                Decision::Deny(crate::effort::perf_done(&project).unwrap_or_default())
            }
            Some(rel) if op == Op::Write && branch_only_code(&project, &config, &rel) != Decision::Allow => branch_only_code(&project, &config, &rel),
            Some(rel) => match config.decide(locked, if only_reads(role) { "implementer" } else { role }, op, &rel) {
                Decision::Allow if op == Op::Write && evidence.contains_key(&rel) => sealed_denied(&rel),
                decided => decided,
            },
            None => Decision::Allow,
        },
        (_, None, Some(dir)) => match relative(&project.root, &dir) {
            Some(rel) => config.decide_search(locked, if only_reads(role) { "implementer" } else { role }, &rel),
            None => Decision::Allow,
        },
        _ => Decision::Allow,
    };
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_subcommand_counts_not_free_text() {
        assert_eq!(veriport_subcommands("veriport -C /p relock --by x"), ["relock"]);
        assert_eq!(veriport_subcommands("veriport.exe approve"), ["approve"]);
        #[cfg(windows)]
        assert_eq!(veriport_subcommands(r#""C:\Apps Dir\VeriPort.exe" relock"#), ["relock"]);
        assert_eq!(veriport_subcommands("cd /p && \"$VERIPORT\" decide R0001 --decision fix --by x"), ["decide"]);
        assert_eq!(veriport_subcommands("cargo run -q -p veriport-cli -- keygen"), ["keygen"]);
        assert_eq!(veriport_subcommands("./target/debug/veriport report; veriport submit"), ["report", "submit"]);
        // 标题和说明里出现这些词，不是在运行它们。
        let advice = "veriport advice new --title \"让研究者 decide\" --cost \"需要研究者 relock\"";
        assert_eq!(veriport_subcommands(advice), ["advice"]);
        assert_eq!(veriport_subcommands("veriport advice new --cost 需要 relock"), ["advice"]);
        assert!(veriport_subcommands("grep relock README.md").is_empty());
    }
}
