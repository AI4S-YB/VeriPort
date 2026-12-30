//! 哈希锁。分两组：
//!
//! - 契约组（契约、里程碑、防护规则）：首次批准时锁定，之后任何改动都需要研究者 relock。
//! - 证据组（参考结果、验收检查、留出数据）：只增不改。新文件用 seal 封存，
//!   已封存的文件被修改或删除都会让 check 失败。

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use anyhow::{bail, Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::project::{Project, LOCK};

/// 遍历项目时跳过的顶层目录。
const SKIP_DIRS: [&str; 3] = [".git", "target", "references"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LockFile {
    pub version: u32,
    pub contract: Option<ContractLock>,
    pub evidence: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub milestones: BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Only supporting science controls have been sealed for these milestones.
    /// Their own acceptance suites are still due when their turn comes.
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub control_only: std::collections::BTreeSet<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContractLock {
    pub approved_by: String,
    pub approved_at: String,
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    /// 批准人和批准时间；未批准时为空。
    pub approved: Option<(String, String)>,
    /// 已锁定但内容发生变化的文件。
    pub modified: Vec<String>,
    /// 已锁定但被删除的文件。
    pub missing: Vec<String>,
    /// 属于证据组但尚未封存的文件。
    pub unsealed: Vec<String>,
    /// 已封存的证据文件数。
    pub sealed: usize,
}

impl CheckReport {
    pub fn intact(&self) -> bool {
        self.modified.is_empty() && self.missing.is_empty()
    }
}

pub fn glob_set(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(Glob::new(pattern).with_context(|| tf!("invalid path pattern: {pattern}", "无效的路径模式：{pattern}"))?);
    }
    Ok(builder.build()?)
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| tf!("cannot read {}", "无法读取 {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn hash_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// 项目内所有文件的相对路径（正斜杠分隔），按字典序。
pub fn walk(root: &Path) -> Result<Vec<String>> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(dir).with_context(|| tf!("cannot read directory {}", "无法读取目录 {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                let top_level = dir == root;
                let name = entry.file_name();
                if top_level && SKIP_DIRS.iter().any(|skip| name == *skip) {
                    continue;
                }
                visit(root, &path, out)?;
            } else if kind.is_file() {
                if let Ok(rel) = path.strip_prefix(root) {
                    let rel: Vec<_> = rel.iter().map(|part| part.to_string_lossy()).collect();
                    out.push(rel.join("/"));
                }
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

pub(crate) fn evidence_files(project: &Project) -> Result<Vec<String>> {
    let patterns = glob_set(&project.guard()?.lock.evidence)?;
    Ok(walk(&project.root)?
        .into_iter()
        .filter(|rel| patterns.is_match(rel))
        .collect())
}

pub fn load(project: &Project) -> Result<LockFile> {
    match fs::read(crate::storage::check_path(&project.root, LOCK)?) {
        Ok(bytes) => decode(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !project.path("veriport/.locked.busy").try_exists()? => Ok(LockFile::default()),
        Err(e) => Err(e).with_context(|| tf!("cannot read {LOCK}", "无法读取 {LOCK}")),
    }
}

/// Missing fields deserialize to defaults for old records. Never mistake an
/// empty JSON object or a newer lock format for an unapproved project.
pub(crate) fn decode(bytes: &[u8]) -> Result<LockFile> {
    let lock: LockFile = serde_json::from_slice(bytes).with_context(|| tf!("{LOCK} is malformed", "{LOCK} 格式错误"))?;
    anyhow::ensure!(lock.version == 1 && (lock.contract.is_some() || !lock.evidence.is_empty()),
        "{}", tf!("{LOCK} is empty or unsupported", "{LOCK} 内容为空或版本不支持"));
    if let Some(contract) = &lock.contract {
        anyhow::ensure!(!contract.files.is_empty(), "empty contract in {LOCK}");
    }
    for (path, hash) in lock.evidence.iter().chain(lock.contract.iter().flat_map(|c| &c.files)) {
        anyhow::ensure!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()), "bad hash for {path} in {LOCK}");
    }
    Ok(lock)
}

pub(crate) fn save(project: &Project, lock: &LockFile) -> Result<()> {
    let text = serde_json::to_string_pretty(lock)? + "\n";
    crate::storage::claim(project)?;
    crate::storage::atomic(&project.path(LOCK), text.as_bytes())?;
    let marker = project.path("veriport/.locked.busy");
    if !marker.try_exists()? {
        crate::storage::atomic(&marker, b"1\n")?;
    }
    Ok(())
}

/// 契约是否已批准。锁文件损坏时按已锁定处理，避免借此绕过防护。
pub fn is_locked(project: &Project) -> bool {
    match load(project) {
        Ok(lock) => lock.contract.is_some(),
        Err(_) => true,
    }
}

fn hash_contract_group(project: &Project) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    for rel in &project.guard()?.lock.contract {
        files.insert(rel.clone(), hash_file(&project.path(rel))?);
    }
    // 重写价值的评估随契约一起锁定：批准之后不能把“不建议重写”改成“值得”。
    let worth = project.path(crate::worth::FILE);
    if worth.is_file() {
        files.insert(crate::worth::FILE.to_string(), hash_file(&worth)?);
    }
    Ok(files)
}

fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// 首次批准契约。已批准过则拒绝，修改必须走 relock。
pub fn approve(project: &Project, by: &str) -> Result<LockFile> {
    let _alone = project.exclusive("lock")?;
    let mut lock = load(project)?;
    if let Some(existing) = &lock.contract {
        bail!(
            "{}",
            tf!(
                "the contract was approved by {} at {}. Changing it requires the researcher to run veriport relock",
                "契约已由 {} 于 {} 批准。修改契约需要研究者运行 veriport relock",
                existing.approved_by,
                existing.approved_at
            )
        );
    }
    // 第一道关口：画像判断不建议重写时，只有研究者决定继续才批准。
    match crate::worth::gate(project)? {
        crate::worth::Gate::Hold => {
            let because = crate::worth::load(project)?.map(|worth| worth.because()).unwrap_or_default();
            bail!(
                "{}",
                tf!("the profiler judged the rewrite not recommended: {because}. {}", "画像判断不建议重写：{because}。{}", crate::worth::how_to_decide())
            );
        }
        crate::worth::Gate::Stopped(ruling) => {
            bail!(
                "{}",
                tf!(
                    "the researcher {} decided not to rewrite at {}; the contract can no longer be approved",
                    "研究者 {} 已于 {} 决定不重写，契约不再批准",
                    ruling.by,
                    ruling.at
                )
            );
        }
        _ => {}
    }
    // 契约必须能解析，并且至少写明了参考软件，才值得锁定。
    let contract = project.contract()?;
    if contract.reference.name.is_empty() {
        bail!("{}", t!("reference.name is empty in the contract; finish the contract before approving", "契约中 reference.name 为空，先完成契约再批准"));
    }
    if project.milestones()?.is_empty() {
        bail!(
            "{}",
            t!("the milestone ladder is empty; finish veriport/milestones.yaml before approving", "里程碑阶梯为空，先完成 veriport/milestones.yaml 再批准")
        );
    }
    // 依赖写错了，批准之后就改不了了。
    project.needs()?;
    crate::sources::require_collected(project)?;
    lock.version = 1;
    lock.contract = Some(ContractLock {
        approved_by: by.to_string(),
        approved_at: now(),
        files: hash_contract_group(project)?,
    });
    crate::evidence::preserve(project, &lock)?;
    save(project, &lock)?;
    Ok(lock)
}

/// 研究者修改契约或验收标准后重新锁定：契约组和全部证据文件都按当前内容重算。
pub fn relock(project: &Project, by: &str) -> Result<LockFile> {
    let _gate = crate::storage::capture_gate(project, true)?;
    let _alone = project.exclusive("lock")?;
    let mut evidence = BTreeMap::new();
    for rel in evidence_files(project)? {
        let hash = hash_file(&project.path(&rel))?;
        evidence.insert(rel, hash);
    }
    let previous = load(project)?;
    let lock = LockFile {
        version: 1,
        contract: Some(ContractLock {
            approved_by: by.to_string(),
            approved_at: now(),
            files: hash_contract_group(project)?,
        }),
        evidence,
        milestones: previous.milestones,
        control_only: previous.control_only,
    };
    crate::evidence::preserve(project, &lock)?;
    save(project, &lock)?;
    Ok(lock)
}

/// 封存新增的证据文件，返回本次新封存的路径。已封存的条目不会被更新。
pub fn seal(project: &Project) -> Result<Vec<String>> {
    Ok(crate::evidence::publish(project, None, false)?.0)
}

/// Used before seal, submit, merge and resume. Avoid walking unsealed inputs.
pub fn require_intact(project: &Project) -> Result<()> {
    let report = verify(project, &load(project)?)?;
    if !report.intact() {
        let paths = report.modified.iter().chain(&report.missing).cloned().collect::<Vec<_>>().join(", ");
        bail!("{}", tf!("Locked files changed or missing: {paths}. Run veriport recover --dry-run before continuing",
            "已锁定文件被修改或缺失：{paths}。请先运行 veriport recover --dry-run 查看恢复方案"));
    }
    Ok(())
}

pub(crate) fn verify(project: &Project, lock: &LockFile) -> Result<CheckReport> {
    let mut report = CheckReport {
        sealed: lock.evidence.len(),
        ..Default::default()
    };

    let mut locked: Vec<(&String, &String)> = lock.evidence.iter().collect();
    if let Some(contract) = &lock.contract {
        report.approved = Some((contract.approved_by.clone(), contract.approved_at.clone()));
        locked.extend(contract.files.iter());
    }
    for (rel, expected) in locked {
        let path = crate::storage::check_path(&project.root, rel)?;
        if !path.is_file() {
            report.missing.push(rel.clone());
        } else if &hash_file(&path)? != expected {
            report.modified.push(rel.clone());
        }
    }

    Ok(report)
}

pub fn check(project: &Project) -> Result<CheckReport> {
    let lock = load(project)?;
    let mut report = verify(project, &lock)?;
    report.unsealed = evidence_files(project)?
        .into_iter()
        .filter(|rel| !lock.evidence.contains_key(rel))
        .collect();
    report.modified.sort();
    report.missing.sort();
    Ok(report)
}
