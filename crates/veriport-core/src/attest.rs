//! 评估证明：评估器把“评估的是哪份代码、在什么环境、结果如何”写成一份记录并签名。
//!
//! 报告只采信证明里的数字。签名用的私钥留在独立评估环境里，开发机上的任何 Agent 都拿不到，
//! 所以它们无法伪造一份“独立评估通过”的证明。本地评估产生的证明没有签名，报告会如实标注。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::checks;
use crate::eval::{self, EvalOptions, EvalOutcome};
use crate::lock;
use crate::project::{self, Project};

pub const ATTESTATIONS_DIR: &str = "validation/attestations";
pub const EVALUATOR: &str = "veriport/evaluator.yaml";

/// 独立评估环境的配置，由研究者填写，随契约一起锁定。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EvaluatorConfig {
    /// 受信任的评估方公钥（十六进制）。
    pub public_keys: Vec<String>,
    /// 评估服务器的 SSH 地址，例如 `eval@server`。留空表示评估方在本机的另一个目录。
    pub ssh: String,
    /// 评估方保存验收证据的目录。`{project}` 会替换成项目目录名。
    pub remote: String,
    pub policy_version: u32,
    pub sandbox: String,
    pub platform: String,
    pub holdout_version: String,
}

pub fn evaluator_config(project: &Project) -> Result<EvaluatorConfig> {
    match fs::read_to_string(project.path(EVALUATOR)) {
        Ok(text) => serde_yaml_ng::from_str(&text).with_context(|| tf!("{EVALUATOR} is malformed", "{EVALUATOR} 格式错误")),
        Err(e) if e.kind()==std::io::ErrorKind::NotFound => Ok(EvaluatorConfig::default()),
        Err(e) => Err(e.into()),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment {
    pub host: String,
    pub sandbox: String,
    /// 被评估的代码是否由提交方打包送来（而不是就地评估）。
    pub submitted: bool,
    /// 评估方是否是经 SSH 调用的另一台机器。
    pub remote: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Body {
    pub version: u32,
    pub snapshot: crate::proof::Snapshot,
    /// 被评估代码的指纹，见 [`candidate_hash`]。
    pub candidate: String,
    /// 评估所依据的契约的指纹，见 [`contract_hash`]。
    pub contract: String,
    pub evaluated_at: String,
    pub environment: Environment,
    /// 评估方自己的验收证据是否完好（哈希锁校验）。
    pub evidence_intact: bool,
    pub evidence_sealed: usize,
    pub outcome: EvalOutcome,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Attestation {
    /// [`Body`] 的 JSON 文本。签名针对这段文本的原始字节。
    pub payload: String,
    pub signature: String,
    pub public_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trust {
    /// 没有签名，或签名的公钥不在受信任列表里。
    Local,
    /// 由受信任的独立评估环境签名。
    Independent,
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn from_hex<const N: usize>(text: &str) -> Result<[u8; N]> {
    let text = text.trim();
    if text.len() != N * 2 || !text.is_ascii() {
        bail!("{}", tf!("expected {} hexadecimal characters", "长度应为 {} 个十六进制字符", N * 2));
    }
    let mut out = [0u8; N];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).context(t!("not hexadecimal", "不是十六进制"))?;
    }
    Ok(out)
}

impl Attestation {
    pub fn body(&self) -> Result<Body> {
        serde_json::from_str(&self.payload).context(t!("the attestation's content cannot be parsed", "评估证明的内容无法解析"))
    }

    /// 校验签名。签名存在但不匹配时返回错误，这样的证明应当整份丢弃。
    pub fn trust(&self, trusted_keys: &[String]) -> Result<Trust> {
        if self.signature.is_empty() {
            return Ok(Trust::Local);
        }
        let key = VerifyingKey::from_bytes(&from_hex::<32>(&self.public_key).context(t!("malformed public key", "公钥格式错误"))?)
            .context(t!("invalid public key", "公钥无效"))?;
        let signature = Signature::from_bytes(&from_hex::<64>(&self.signature).context(t!("malformed signature", "签名格式错误"))?);
        key.verify(self.payload.as_bytes(), &signature).context(t!("the signature does not match the content", "签名与内容不符"))?;
        let trusted = trusted_keys.iter().any(|k| k.trim().eq_ignore_ascii_case(self.public_key.trim()));
        Ok(if trusted { Trust::Independent } else { Trust::Local })
    }
}

/// 属于实现的文件：匹配 `sources` 的全部文件，相对路径按字典序。
pub fn candidate_files(root: &Path, sources: &[String]) -> Result<Vec<String>> {
    let patterns = lock::glob_set(sources)?;
    Ok(lock::walk(root)?.into_iter().filter(|rel| patterns.is_match(rel)).collect())
}

/// 代码指纹：对每个实现文件的路径和内容哈希再做一次哈希。提交方和评估方各算一遍，必须相同。
pub fn candidate_hash(root: &Path, sources: &[String]) -> Result<String> {
    let mut hasher = Sha256::new();
    for rel in candidate_files(root, sources)? {
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        hasher.update(lock::hash_file(&root.join(&rel))?.as_bytes());
        hasher.update([b'\n']);
    }
    Ok(to_hex(&hasher.finalize()))
}

/// 契约指纹：锁文件里契约组各文件的路径和哈希。提交方和评估方的契约必须相同。
pub fn contract_hash(project: &Project) -> Result<String> {
    let Some(contract) = lock::load(project)?.contract else {
        return Ok(String::new());
    };
    let mut hasher = Sha256::new();
    for (rel, hash) in &contract.files {
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        hasher.update(hash.as_bytes());
        hasher.update([b'\n']);
    }
    Ok(to_hex(&hasher.finalize()))
}

/// 打包一次提交：`candidate/` 下是实现文件，`evidence/` 下是已锁定的契约和已封存的验收证据。
/// 留出数据不在其中，它只存在于评估方。
pub fn pack_submission(project: &Project, sources: &[String]) -> Result<Vec<u8>> {
    let root = &project.root;
    let files = candidate_files(root, sources)?;
    if files.is_empty() {
        bail!("{}", tf!("no implementation files found ({})", "没有找到任何实现文件（{}）", sources.join(t!(", ", "、"))));
    }
    lock::require_intact(project)?;
    crate::oversight::check_submission(project, &files)?;
    let files = files.into_iter().collect::<std::collections::BTreeSet<_>>();
    for rel in &files { crate::inputs::source(rel)?; }
    let lock = crate::inputs::public_lock(project)?;
    let contract = lock.contract.context(t!("the contract is not approved yet, so nothing can be submitted for evaluation", "契约尚未批准，不能提交评估"))?;
    let evidence: std::collections::BTreeSet<String> = contract.files.keys().chain(lock.evidence.keys()).cloned().chain([project::LOCK.into()]).collect();
    let route=crate::environment::route(root)?;
    if let Some(host)=&route.evaluator {route.require("evaluation",host,files.iter().chain(evidence.iter()))?;}
    Ok(crate::inputs::archive(&[(project,&files,"candidate/"),(project,&evidence,"evidence/")])?.bytes)
}

/// 解开提交来的包。只接受普通文件和目录，拒绝链接和越出目标目录的路径。
pub fn unpack(bytes: &[u8], dir: &Path) -> Result<()> {
    crate::inputs::extract(bytes,dir,None)?;
    Ok(())
}

/// 评估方接收提交方送来的验收证据。规则是只增不改：
///
/// - 评估方还没有这个项目时，整体采用第一次提交的契约和证据；
/// - 之后契约必须逐字节相同，已有的证据不能变，只接受新增的证据文件；
/// - 提交方永远不能提供留出数据。
///
/// 返回新增的文件。
pub fn merge_evidence(home: &Path, staged: &Path) -> Result<Vec<String>> {
    let files = if staged.is_dir() { lock::walk(staged)? } else { Vec::new() };
    if let Some(rel) = files.iter().find(|rel| rel.starts_with("holdout/")) {
        bail!(
            "{}",
            tf!(
                "the submission contains holdout data {rel}: holdout data can only be placed on the evaluator by the researcher directly",
                "提交里包含留出数据 {rel}：留出数据只能由研究者直接放到评估方"
            )
        );
    }
    let copy = |rel: &String| -> Result<()> {
        let target = home.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(staged.join(rel), &target).with_context(|| tf!("cannot write {}", "无法写入 {}", target.display()))?;
        Ok(())
    };

    if !home.join(project::GUARD).is_file() {
        if !files.iter().any(|rel| rel == project::LOCK) {
            bail!(
                "{}",
                tf!(
                    "the evaluator {} does not have this project yet, and the submission has no approved contract either",
                    "评估方 {} 还没有这个项目，提交里也没有已批准的契约",
                    home.display()
                )
            );
        }
        for rel in &files {
            copy(rel)?;
        }
        // 提交方的锁文件里还登记着它那边 holdout/ 下的文件（例如说明文档），这些没有随提交送来。
        // 评估方的留出数据由研究者另行放入并在这里封存，所以把这些条目去掉。
        let adopted = Project { root: home.to_path_buf() };
        let mut lock_file = lock::load(&adopted)?;
        lock_file.evidence.retain(|rel, _| !rel.starts_with("holdout/"));
        lock::save(&adopted, &lock_file)?;
        return Ok(files);
    }

    let groups = Project { root: home.to_path_buf() }.guard()?.lock;
    let contract = lock::glob_set(&groups.contract)?;
    let evidence = lock::glob_set(&groups.evidence)?;
    let mut added = Vec::new();
    for rel in &files {
        if rel == project::LOCK {
            continue; // 评估方有自己的锁文件（多出留出数据的条目）。
        }
        let target = home.join(rel);
        if target.is_file() {
            if lock::hash_file(&target)? != lock::hash_file(&staged.join(rel))? {
                bail!(
                    "{}",
                    tf!(
                        "the submitted {rel} differs from the version the evaluator already has: the contract and sealed evidence cannot be modified",
                        "提交的 {rel} 与评估方已有的版本不同：契约和已封存的证据不能修改"
                    )
                );
            }
        } else if contract.is_match(rel) {
            bail!(
                "{}",
                tf!(
                    "the submitted contract file {rel} does not exist on the evaluator: the contracts differ",
                    "提交的契约文件 {rel} 在评估方不存在：契约不一致"
                )
            );
        } else if evidence.is_match(rel) {
            copy(rel)?;
            added.push(rel.clone());
        }
    }
    Ok(added)
}

/// 评估方的入口：接收一次提交，合并证据，在沙箱里评估，返回签名的证明。
pub fn evaluate_submission(home: &Path, submission: &[u8], key: &Path, sandbox: &str) -> Result<Attestation> {
    evaluate_inner(home,submission,key,sandbox,None)
}

pub(crate) fn evaluate_restricted(home:&Path,submission:&[u8],key:&Path,pinned:&str,version:&str)->Result<Attestation>{
    evaluate_inner(home,submission,key,"bwrap",Some((pinned,version)))
}

fn evaluate_inner(home:&Path,submission:&[u8],key:&Path,preference:&str,service:Option<(&str,&str)>)->Result<Attestation>{
    use crate::{proof,inputs,storage};
    use anyhow::ensure;
    ensure!(key.is_file(),"signing key missing, run veriport keygen on the evaluator");
    storage::private_dir(home)?;
    let home=fs::canonicalize(home)?;
    let stage=storage::Scratch::new(&std::env::temp_dir())?;
    unpack(submission,&stage.0)?;
    proof::validate_package(&stage.0)?;
    let incoming=Project{root:stage.0.join("evidence")};
    let config=evaluator_config(&incoming)?;
    let strict=service.is_some()||proof::strict(&config);
    if strict{
        let (pinned,_)=service.context("a restricted evaluation service is required for this contract")?;
        ensure!(pinned==contract_hash(&incoming)?,"unapproved evaluator contract");
        ensure!(config.platform.is_empty() || config.platform==proof::platform(),"evaluator platform mismatch");
        ensure!(config.sandbox!="sandbox-exec","sandbox policy mismatch");
        if config.sandbox=="none" {
            crate::isolation::probe_dedicated()?;
        }else{
            crate::isolation::probe()?;
        }
    }
    let project=Project{root:home.clone()};
    // Hold the evaluator's own project transaction, never the client's.
    let serial=fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(home.join(".evaluation.busy"))?;
    serial.lock()?;
    if home.join(project::GUARD).is_file(){
        lock::require_intact(&project).context(t!("damaged evaluator evidence, refusing to evaluate","评估方证据被改动，拒绝评估"))?;
    }
    merge_evidence(&home,&incoming.root)?;
    lock::seal(&project).map_err(|err|anyhow::anyhow!(tf!("cannot seal the evaluator's evidence, refusing to evaluate: {err:#}", "评估方证据无法封存，拒绝评估：{err:#}")))?;
    let check=lock::check(&project)?;
    ensure!(check.approved.is_some()&&check.intact(),"the evaluator's contract or evidence is invalid");
    ensure!(contract_hash(&incoming)?==contract_hash(&project)?&&inputs::evidence_hash(&incoming)?==inputs::evidence_hash(&project)?,
        "the evaluator has a different public evidence snapshot");
    let candidate=stage.0.join("candidate");
    let spec=checks::candidate(&home)?;
    let hash=candidate_hash(&candidate,&spec.sources)?;
    let mut snapshot=proof::snapshot(&project,&candidate,&Default::default(),true)?;
    let version=service.map_or("",|(_,version)|version);
    if strict{
        proof::check_holdout(&project,version)?;
        snapshot.policy_version=2;
        snapshot.holdout_version=version.into();
        snapshot.restricted_service=true;
        snapshot.isolation_tested=true;
        snapshot.dedicated_runner=config.sandbox=="none";
    }
    for rel in inputs::fixtures(&home,&spec)?{
        let target=storage::check_path(&candidate,&rel)?;
        ensure!(!target.try_exists()?,"fixture conflicts with source {rel}");
        storage::atomic(&target,&fs::read(storage::check_path(&home,&rel)?)?)?;
        let mut mode=fs::metadata(&target)?.permissions();
        mode.set_readonly(true);
        fs::set_permissions(target,mode)?;
    }
    let outcome=eval::run_with_policy(&EvalOptions{
        evidence:home.clone(),candidate,include_holdout:true,
        sandbox:if snapshot.dedicated_runner{"none".into()}else{preference.to_owned()},
        keep_work:false,skip:Default::default()
    },strict)?;
    ensure!(!strict||outcome.holdout_skipped==0,"incomplete holdout coverage");
    lock::require_intact(&project)?;
    let body=Body{
        version:2,snapshot,candidate:hash,contract:contract_hash(&project)?,evaluated_at:now(),
        environment:Environment{host:hostname(),sandbox:outcome.sandbox.clone(),submitted:true,
            remote:std::env::var_os("SSH_CONNECTION").is_some()},
        evidence_intact:true,evidence_sealed:check.sealed,outcome,
    };
    sign(&body,Some(key))
}

/// 就地评估：不打包、不签名。给开发循环用，结果不算独立评估。
pub fn evaluate_local(project: &Project, sandbox: &str, keep_work: bool) -> Result<Attestation> {
    if crate::environment::route(&project.root)?.development()?.is_some() {
        return crate::jobs::development_eval(project, sandbox);
    }
    let check = lock::check(project)?;
    let sources = checks::load(&project.root)?.candidate.sources;
    let hash = candidate_hash(&project.root, &sources)?;
    let skip = crate::branches::not_due(project);
    let snapshot=crate::proof::snapshot(project,&project.root,&skip,false)?;
    let outcome = eval::run(&EvalOptions {
        evidence: project.root.clone(),
        candidate: project.root.clone(),
        include_holdout: true,
        sandbox: sandbox.to_string(),
        keep_work,
        skip,
    })?;
    let body = Body {
        version: 2,
        snapshot,
        candidate: hash,
        contract: contract_hash(project)?,
        evaluated_at: now(),
        environment: Environment {
            host: hostname(),
            sandbox: outcome.sandbox.clone(),
            submitted: false,
            remote: false,
        },
        evidence_intact: check.intact(),
        evidence_sealed: check.sealed,
        outcome,
    };
    sign(&body, None)
}

/// 用户级配置目录：默认 `~/.config/veriport`，可用环境变量 `VERIPORT_HOME` 指到别处。
pub fn config_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("VERIPORT_HOME") {
        return PathBuf::from(path);
    }
    let home = std::env::home_dir().unwrap_or_default();
    home.join(".config/veriport")
}

pub fn default_key_path() -> PathBuf {
    if let Some(path) = std::env::var_os("VERIPORT_EVALUATOR_KEY") {
        return PathBuf::from(path);
    }
    config_dir().join("evaluator.key")
}

/// 生成评估方的签名密钥，写到 `path`（仅所有者可读），返回公钥。
pub fn keygen(path: &Path) -> Result<String> {
    if path.exists() {
        bail!(
            "{}",
            tf!(
                "{} already exists. Deleting it invalidates every earlier attestation; confirm, then handle it by hand",
                "{} 已存在。删除它会让以前的评估证明全部失效，请确认后手工处理",
                path.display()
            )
        );
    }
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed)
        .context(t!("cannot read system randomness", "无法读取系统随机数"))?;
    let key = SigningKey::from_bytes(&seed);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = crate::storage::private_new(path)?;
    writeln!(file,"{}",to_hex(&seed))?;
    file.sync_all()?;
    Ok(to_hex(key.verifying_key().as_bytes()))
}

pub fn public_key(path: &Path) -> Result<String> {
    let text = fs::read_to_string(path).with_context(|| tf!("cannot read key {}", "无法读取密钥 {}", path.display()))?;
    let key = SigningKey::from_bytes(&from_hex::<32>(&text).context(t!("malformed key", "密钥格式错误"))?);
    Ok(to_hex(key.verifying_key().as_bytes()))
}

/// 生成证明。`key` 为空时不签名（本地评估）。
pub fn sign(body: &Body, key: Option<&Path>) -> Result<Attestation> {
    let payload = serde_json::to_string(body)?;
    let Some(path) = key else {
        return Ok(Attestation { payload, ..Default::default() });
    };
    let text = fs::read_to_string(path).with_context(|| tf!("cannot read key {}", "无法读取密钥 {}", path.display()))?;
    let key = SigningKey::from_bytes(&from_hex::<32>(&text).context(t!("malformed key", "密钥格式错误"))?);
    let signature = key.sign(payload.as_bytes());
    Ok(Attestation {
        payload,
        signature: to_hex(&signature.to_bytes()),
        public_key: to_hex(key.verifying_key().as_bytes()),
    })
}

pub fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

pub fn hostname() -> String {
    // A read-only audit must not launch a program found in the checkout.
    #[cfg(unix)]
    {
        let mut bytes = [0u8; 256];
        // SAFETY: the writable buffer and its exact length are passed together.
        if unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } == 0 {
            let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
            if end > 0 { return String::from_utf8_lossy(&bytes[..end]).into_owned(); }
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GetComputerNameExW, ComputerNameDnsHostname};
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        // SAFETY: len is in UTF-16 code units, the result excludes the terminator.
        if unsafe { GetComputerNameExW(ComputerNameDnsHostname, name.as_mut_ptr(), &mut len) } != 0 && len > 0 {
            return String::from_utf16_lossy(&name[..len as usize]);
        }
    }
    "unknown".into()
}

/// 把证明存入项目，返回文件路径。
pub fn save(project: &Project, attestation: &Attestation) -> Result<PathBuf> {
    let body = attestation.body()?;
    let stamp: String = body.evaluated_at.chars().filter(char::is_ascii_digit).take(14).collect();
    let kind = if attestation.signature.is_empty() { "local" } else { "signed" };
    let short: String = body.candidate.chars().filter(char::is_ascii_hexdigit).take(12).collect();
    let _writer = project.exclusive("attestations")?;
    let dir = crate::storage::check_path(&project.root, ATTESTATIONS_DIR)?;
    fs::create_dir_all(&dir)?;
    let mut path = dir.join(format!("{stamp}-{short}-{kind}.json"));
    // More than one evaluation can finish in the same second. Never replace
    // an existing proof (even when the source digest did not change).
    if path.try_exists()? {
        path = dir.join(format!("{stamp}-{short}-{}-{kind}.json", project::unique()));
        anyhow::ensure!(!path.try_exists()?, "attestation already exists");
    }
    crate::storage::atomic(&path, (serde_json::to_string_pretty(attestation)? + "\n").as_bytes())
        .with_context(|| tf!("cannot write {}", "无法写入 {}", path.display()))?;
    Ok(path)
}

/// 一份通过了校验的证明。
#[derive(Debug, Clone)]
pub struct Verified {
    /// 证明文件的名字。
    pub file: String,
    pub body: Body,
    pub trust: Trust,
    pub public_key: String,
}

/// 读取项目中的全部证明。签名不符或无法解析的会被丢弃，并在第二个返回值里说明。
pub fn load_all(project: &Project) -> Result<(Vec<Verified>, Vec<String>)> {
    let trusted = evaluator_config(project)?.public_keys;
    let mut verified = Vec::new();
    let mut rejected = Vec::new();
    let Ok(entries) = fs::read_dir(project.path(ATTESTATIONS_DIR)) else {
        return Ok((verified, rejected));
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let parsed = crate::storage::check_path(&project.root, &format!("{ATTESTATIONS_DIR}/{name}"))
            .and_then(|safe| Ok(fs::read_to_string(safe)?))
            .and_then(|text| Ok(serde_json::from_str::<Attestation>(&text)?))
            .and_then(|attestation| {
                let trust = attestation.trust(&trusted)?;
                Ok(Verified { file: name.clone(), body: attestation.body()?, trust, public_key: attestation.public_key })
            });
        match parsed {
            Ok(item) => verified.push(item),
            Err(error) => rejected.push(tf!("{name}: {error:#}", "{name}：{error:#}")),
        }
    }
    Ok((verified, rejected))
}
