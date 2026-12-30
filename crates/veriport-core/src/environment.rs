//! Authoring, scheduling, development and evaluation are independent roles.
//! Routing and transmission grants live exclusively in the user's store.
//! No host, SSH argument or grant is taken from an untrusted checkout.
use crate::{attest, launch, lock, sandbox, storage};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const PROTOCOL: u32 = 1;
pub const LOCAL: &str = "local";
const FILE: &str = "environments.yaml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Host {
    pub ssh: String,
    pub workdir: String,
    pub platform: String,
    pub parallel: usize,
    pub timeout_secs: u64,
    pub memory_mb: u64,
    pub disk_mb: u64,
    pub cpus: u32,
}

impl Default for Host {
    fn default() -> Self {
        Self {
            ssh: String::new(),
            workdir: "default".into(),
            platform: "linux".into(),
            parallel: 2,
            timeout_secs: 1800,
            memory_mb: 8192,
            disk_mb: 4096,
            cpus: 4,
        }
    }
}

pub fn alias(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 253
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@.-_".contains(&b))
            && name.matches('@').count() <= 1,
        "expected an OpenSSH alias, got {name:?}"
    );
    Ok(())
}

impl Host {
    pub fn validate(&self) -> Result<()> {
        alias(&self.ssh)?;
        ensure!(
            self.workdir == "default"
                || (self.workdir.starts_with('/')
                    && !self.workdir.contains('\\')
                    && storage::relative(&self.workdir[1..]).is_ok()),
            "expected default or an absolute Linux worker directory"
        );
        ensure!(
            (1..=64).contains(&self.parallel)
                && (1..=86400).contains(&self.timeout_secs)
                && (64..=1048576).contains(&self.memory_mb)
                && (1..=1048576).contains(&self.disk_mb)
                && (1..=1024).contains(&self.cpus),
            "invalid worker resource limit for {}",
            self.ssh
        );
        ensure!(
            matches!(
                self.platform.as_str(),
                "linux" | "linux-x86_64" | "linux-aarch64"
            ),
            "unsupported worker platform"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Evaluation {
    pub host: String,
    pub sandbox: String,
}
impl Default for Evaluation {
    fn default() -> Self {
        Self {
            host: LOCAL.into(),
            sandbox: "required".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub authoring: String,
    pub scheduler: String,
    pub execution: String,
    pub evaluation: Evaluation,
    pub validation_lookahead: usize,
    pub max_parallel_validators: usize,
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            authoring: LOCAL.into(),
            scheduler: LOCAL.into(),
            execution: LOCAL.into(),
            evaluation: Evaluation::default(),
            validation_lookahead: 1,
            max_parallel_validators: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Binding {
    profile: String,
    // Child copies are registered by VeriPort itself, never by a project marker.
    parent: String,
    grants: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub version: u32,
    pub hosts: BTreeMap<String, Host>,
    pub profiles: BTreeMap<String, Profile>,
    bindings: BTreeMap<String, Binding>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            hosts: BTreeMap::new(),
            profiles: BTreeMap::new(),
            bindings: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Route {
    pub name: String,
    pub preset: String,
    pub project: String,
    pub profile: Profile,
    pub execution: Option<Host>,
    pub scheduler: Option<Host>,
    pub evaluator: Option<Host>,
    #[serde(skip)]
    grants: BTreeMap<String, BTreeSet<String>>,
}

impl Route {
    pub fn summary(&self) -> String {
        if let Some(server) = &self.scheduler {
            return tf!(
                "Edit here · scheduled on {} · build and evaluation set on the server",
                "本机编辑 · {} 托管调度 · 构建和验收在服务器项目中配置",
                server.ssh
            );
        }
        let host = |v: &Option<Host>| {
            v.as_ref()
                .map(|h| h.ssh.clone())
                .unwrap_or_else(|| t!("local", "本机").into())
        };
        let build = host(&self.execution);
        let eval = if self.evaluator.is_some() {
            host(&self.evaluator)
        } else {
            t!("project policy", "按项目契约").into()
        };
        if std::env::var("VERIPORT_SERVICE").as_deref() == Ok("scheduler") {
            let server = attest::hostname();
            let build = if self.execution.is_some() {
                build
            } else {
                server.clone()
            };
            return tf!(
                "Scheduler {server} · build {build} · evaluate {eval}",
                "调度服务器 {server} · 构建 {build} · 验收 {eval}"
            );
        }
        tf!(
            "Edit and schedule here · build {build} · evaluate {eval}",
            "本机编辑和调度 · 构建 {build} · 验收 {eval}"
        )
    }
    pub fn development(&self) -> Result<Option<&Host>> {
        ensure!(
            self.scheduler.is_none(),
            "{}",
            t!(
                "Use the hosted scheduler to run this task",
                "请连接托管服务器，在服务器端调度此任务"
            )
        );
        Ok(self.execution.as_ref())
    }
    pub fn unapproved<'a>(
        &self,
        role: &str,
        host: &Host,
        files: impl IntoIterator<Item = &'a String>,
    ) -> Result<Vec<String>> {
        let granted = self.grants.get(&destination(role, host)?);
        Ok(files
            .into_iter()
            .filter(|s| !granted.is_some_and(|set| set.contains(*s)))
            .cloned()
            .collect())
    }
    pub fn require<'a>(
        &self,
        role: &str,
        host: &Host,
        files: impl IntoIterator<Item = &'a String>,
    ) -> Result<()> {
        let pending = self.unapproved(role, host, files)?;
        if !pending.is_empty() {
            bail!("{}: {} files need permission for {role} ({}). Run veriport env preview before authorizing",host.ssh,pending.len(),pending.iter().take(5).cloned().collect::<Vec<_>>().join(", "));
        }
        Ok(())
    }
}

fn destination(role: &str, host: &Host) -> Result<String> {
    Ok(lock::hash_bytes(&serde_json::to_vec(&(role, host))?))
}

fn identity(root: &Path) -> Result<String> {
    Ok(lock::hash_bytes(
        fs::canonicalize(root)?
            .to_str()
            .context("project path must be UTF-8")?
            .as_bytes(),
    ))
}

pub fn path() -> PathBuf {
    attest::config_dir().join(FILE)
}

pub fn settings() -> Result<Settings> {
    let settings: Settings = match fs::read(path()) {
        Ok(bytes) => serde_yaml_ng::from_slice(&bytes)
            .with_context(|| format!("invalid {}", path().display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        settings.version == 1,
        "unsupported environments.yaml version {}",
        settings.version
    );
    Ok(settings)
}

fn edit<T>(f: impl FnOnce(&mut Settings) -> Result<T>) -> Result<T> {
    let dir = attest::config_dir();
    storage::private_dir(&dir)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.join(".env.lock"))?;
    file.lock()?;
    let mut current = settings()?;
    let result = f(&mut current)?;
    storage::atomic(&path(), serde_yaml_ng::to_string(&current)?.as_bytes())?;
    Ok(result)
}

impl Settings {
    fn route(&self, root: &Path) -> Result<Route> {
        let project = identity(root)?;
        let mut key = &project;
        let mut binding = self.bindings.get(key);
        if let Some(parent) = binding.map(|b| &b.parent).filter(|s| !s.is_empty()) {
            key = parent;
            binding = Some(
                self.bindings
                    .get(key)
                    .context("parent environment is unavailable")?,
            );
        }
        let name = binding.map(|b| b.profile.as_str()).unwrap_or(LOCAL);
        let profile = if name == LOCAL {
            Profile::default()
        } else {
            self.profiles
                .get(name)
                .with_context(|| format!("missing environment {name}"))?
                .clone()
        };
        ensure!(
            profile.authoring == LOCAL
                && profile.validation_lookahead <= 1
                && profile.max_parallel_validators == 1,
            "expected local editing, 0 or 1 layer ahead and a single validator"
        );
        ensure!(
            matches!(
                profile.evaluation.sandbox.as_str(),
                "auto" | "required" | "bwrap" | "sandbox-exec" | "none"
            ),
            "invalid sandbox policy"
        );
        let lookup = |id: &str| -> Result<Option<Host>> {
            if id == LOCAL {
                return Ok(None);
            }
            let host = self
                .hosts
                .get(id)
                .with_context(|| format!("unknown host {id} in {name}"))?;
            host.validate()?;
            Ok(Some(host.clone()))
        };
        let execution = lookup(&profile.execution)?;
        let scheduler = lookup(&profile.scheduler)?;
        let evaluator = lookup(&profile.evaluation.host)?;
        let preset = if scheduler.is_some() {
            "hosted"
        } else if execution.is_some() {
            "windows-linux"
        } else {
            "local"
        };
        Ok(Route {
            name: name.into(),
            project: key.clone(),
            preset: preset.into(),
            execution,
            scheduler,
            evaluator,
            profile,
            grants: binding.map(|b| b.grants.clone()).unwrap_or_default(),
        })
    }
}

pub fn route(root: &Path) -> Result<Route> {
    settings()?.route(root)
}
pub fn select(root: &Path, name: &str) -> Result<Route> {
    edit(|cfg| {
        cfg.bindings.insert(
            identity(root)?,
            Binding {
                profile: name.into(),
                ..Default::default()
            },
        );
        cfg.route(root)
    })
}

/// Only a newly initialized child gets a copy of the parent's routing
/// preferences. Grants and identity never pass between distinct projects.
pub(crate) fn seed(child: &Path) -> Result<()> {
    if !path().try_exists()? {
        return Ok(());
    }
    let absolute = child.canonicalize()?;
    let Some(parent) = absolute.parent() else {
        return Ok(());
    };
    let key = identity(&absolute)?;
    let settings = settings()?;
    if settings.bindings.contains_key(&key) || !settings.bindings.contains_key(&identity(parent)?) {
        return Ok(());
    }
    edit(|cfg| {
        if cfg.bindings.contains_key(&key) {
            return Ok(());
        }
        let from = cfg.route(parent)?;
        from.development()?;
        if from.name != LOCAL {
            cfg.bindings.insert(
                key,
                Binding {
                    profile: from.name,
                    ..Default::default()
                },
            );
        }
        Ok(())
    })
}

/// Used only when creating a new branch or shadow from an authenticated root.
/// A forged branch.json never gives access to a different project's grant.
pub(crate) fn inherit(root: &Path, child: &Path) -> Result<()> {
    if !path().try_exists()? {
        return Ok(());
    }
    edit(|cfg| {
        let key = identity(child)?;
        let origin = cfg.route(root)?;
        if origin.name == LOCAL {
            cfg.bindings.remove(&key);
        } else {
            ensure!(key != origin.project, "invalid environment inheritance");
            cfg.bindings.insert(
                key,
                Binding {
                    parent: origin.project,
                    ..Default::default()
                },
            );
        }
        Ok(())
    })
}

/// An editable preset. Named hosts can also be shared across profiles in YAML.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preset {
    pub preset: String,
    pub scheduler: Option<Host>,
    pub execution: Option<Host>,
    pub evaluator: Option<Host>,
    pub sandbox: String,
}

pub fn configure(root: &Path, preset: Preset) -> Result<Route> {
    ensure!(
        preset.scheduler.is_none() || (preset.execution.is_none() && preset.evaluator.is_none()),
        "configure the execution and evaluation hosts on the scheduler itself"
    );
    ensure!(
        matches!(
            (
                preset.preset.as_str(),
                preset.scheduler.is_some(),
                preset.execution.is_some()
            ),
            ("local", false, false) | ("windows-linux", false, true) | ("hosted", true, _)
        ),
        "invalid preset or missing SSH alias"
    );
    edit(|cfg| {
        let id = identity(root)?;
        let name = format!("{}-{}", preset.preset, &id[..16]);
        let mut add = |role: &str, host: Option<Host>| -> Result<String> {
            let Some(host) = host else {
                return Ok(LOCAL.into());
            };
            host.validate()?;
            let label = format!("{name}-{role}");
            cfg.hosts.insert(label.clone(), host);
            Ok(label)
        };
        let profile = Profile {
            scheduler: add("scheduler", preset.scheduler)?,
            execution: add("build", preset.execution)?,
            evaluation: Evaluation {
                host: add("eval", preset.evaluator)?,
                sandbox: if preset.sandbox.is_empty() {
                    "required".into()
                } else {
                    preset.sandbox
                },
            },
            ..Default::default()
        };
        cfg.profiles.insert(name.clone(), profile);
        cfg.bindings.insert(
            id,
            Binding {
                profile: name,
                ..Default::default()
            },
        );
        cfg.route(root)
    })
}

pub(crate) fn grant(root: &Path, role: &str, host: &Host, paths: BTreeSet<String>) -> Result<()> {
    edit(|cfg| {
        let route = cfg.route(root)?;
        let selected = match role {
            "development" => &route.execution,
            "evaluation" => &route.evaluator,
            "hosted" => &route.scheduler,
            _ => bail!("unknown role"),
        };
        ensure!(
            selected.as_ref() == Some(host),
            "destination changed, review again"
        );
        cfg.bindings
            .get_mut(&route.project)
            .context("no profile selected")?
            .grants
            .entry(destination(role, host)?)
            .or_default()
            .extend(paths);
        Ok(())
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Probe {
    pub role: String,
    pub workdir: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Capabilities {
    pub protocol: u32,
    pub version: String,
    pub host: String,
    pub os: String,
    pub arch: String,
    pub directory: PathBuf,
    pub free_mb: Option<u64>,
    pub cargo: Option<String>,
    pub rustc: Option<String>,
    pub linker: bool,
    pub git: bool,
    pub shell: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_tools: Option<crate::host::ReferenceTools>,
    pub sandbox: String,
    /// The development service can have bwrap installed but still run jobs
    /// without it. Report the enforced worker policy separately.
    #[serde(default)]
    pub worker_sandbox: Option<String>,
    pub evaluator_key: Option<String>,
    #[serde(default)]
    pub isolation_tested: bool,
    #[serde(default)]
    pub dedicated_runner: bool,
    pub gateway_reachable: Option<bool>,
    pub agents: Vec<String>,
    pub plugin: bool,
    pub service: String,
}

pub(crate) fn root(request: &str) -> Result<PathBuf> {
    let dir = std::env::var_os("VERIPORT_WORKER_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| attest::config_dir().join("worker"));
    ensure!(
        dir.is_absolute() && (request == "default" || Path::new(request) == dir),
        "worker directory must match the server's VERIPORT_WORKER_ROOT ({})",
        dir.display()
    );
    Ok(dir)
}

pub(crate) fn capabilities(probe: &Probe) -> Result<Capabilities> {
    let directory = root(&probe.workdir)?;
    let service = std::env::var("VERIPORT_SERVICE").unwrap_or_else(|_| "development".into());
    let scheduling = probe.role == "scheduler" || probe.role == "authoring";
    let version = |tool: &str| -> Option<String> {
        let output = crate::background_command(tool)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        output.status.success().then(|| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .unwrap_or_default()
                .to_string()
        })
    };
    let free_mb = directory.ancestors().find(|p| p.is_dir()).and_then(|p| {
        let out = crate::background_command("df")
            .arg("-Pk")
            .arg(p)
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .last()?
            .split_whitespace()
            .nth(3)?
            .parse::<u64>()
            .ok()
            .map(|n| n / 1024)
    });
    let build = matches!(probe.role.as_str(), "execution" | "evaluation");
    let linker = build && crate::setup::has_linker();
    let agents = if scheduling {
        launch::AGENTS
            .into_iter()
            .filter(|id| {
                if *id == "pi" {
                    crate::shim::find("pi").is_some()
                } else {
                    launch::which(id).is_some()
                }
            })
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };
    Ok(Capabilities {
        protocol: PROTOCOL,
        version: env!("CARGO_PKG_VERSION").into(),
        host: attest::hostname(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        directory,
        free_mb,
        cargo: build.then(|| version("cargo")).flatten(),
        rustc: build.then(|| version("rustc")).flatten(),
        linker,
        git: scheduling && crate::history::find_git().is_some(),
        shell: crate::local_sh().is_some(),
        reference_tools: (probe.role == "execution").then(|| crate::host::ReferenceTools::detect(linker)),
        sandbox: if build {
            sandbox::detect("auto")?.label().into()
        } else {
            "n/a".into()
        },
        worker_sandbox: (probe.role == "execution" && service == "development")
            .then(|| std::env::var("VERIPORT_WORKER_SANDBOX").unwrap_or_else(|_| "none".into())),
        isolation_tested: build
            && (probe.role == "evaluation"
                || std::env::var("VERIPORT_WORKER_SANDBOX").as_deref() == Ok("required"))
            && crate::isolation::probe().is_ok(),
        dedicated_runner: probe.role == "evaluation"
            && service == "evaluation"
            && crate::isolation::probe_dedicated().is_ok(),
        evaluator_key: if probe.role == "evaluation" {
            attest::public_key(&attest::default_key_path()).ok()
        } else {
            None
        },
        gateway_reachable: if probe.role == "scheduler" {
            Some(
                launch::probe_gateway(&launch::default_gateway(), &launch::blocked_models())
                    .reachable,
            )
        } else {
            None
        },
        agents,
        plugin: scheduling && launch::plugin_dir().is_some(),
        service,
    })
}

pub fn probe(host: &Host, role: &str) -> Result<Capabilities> {
    use crate::transport::{self, Packet};
    let req = Probe {
        role: role.into(),
        workdir: host.workdir.clone(),
    };
    let response = transport::call(host, Packet::new("check", req, Vec::new())?)?;
    let caps: Capabilities = serde_json::from_value(response.header.data)?;
    ensure!(caps.protocol == PROTOCOL, "incompatible VeriPort protocol");
    ensure!(
        caps.os == "linux"
            && (host.platform == "linux" || host.platform == format!("{}-{}", caps.os, caps.arch)),
        "{} expected {}, got {}-{}",
        host.ssh,
        host.platform,
        caps.os,
        caps.arch
    );
    Ok(caps)
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub role: String,
    pub host: String,
    pub detected: Option<Capabilities>,
    pub problems: Vec<String>,
    /// Missing model dependencies affect Agent runs, not plain builds.
    pub agent_problems: Vec<String>,
}

pub fn check(root: &Path) -> Result<Vec<Check>> {
    let route = route(root)?;
    let mut result = Vec::new();
    let inspect = |role: &str, host: Option<&Host>| {
        let mut problems = Vec::new();
        let mut agent_problems = Vec::new();
        let detected = match host {
            None => capabilities(&Probe {
                role: role.into(),
                workdir: "default".into(),
            }),
            Some(h) => probe(h, role),
        };
        let label = host.map(|h| h.ssh.clone()).unwrap_or_else(|| LOCAL.into());
        let detected = match detected {
            Err(e) => {
                problems.push(format!("{e:#}"));
                None
            }
            Ok(c) => {
                if matches!(role, "execution" | "evaluation") {
                    if c.cargo.is_none() {
                        problems.push("cargo".into())
                    }
                    if c.rustc.is_none() {
                        problems.push("rustc".into())
                    }
                    if !c.linker {
                        problems.push("linker".into())
                    }
                    if !c.shell {
                        problems.push("sh".into())
                    }
                    if c.free_mb == Some(0) {
                        problems.push("disk full".into())
                    }
                }
                if role == "execution" && host.is_some() {
                    match c.worker_sandbox.as_deref() {
                        Some("required") if !c.isolation_tested => {
                            problems.push("required worker isolation unavailable".into())
                        }
                        Some("required" | "none") => (),
                        Some(_) => problems.push("unknown worker sandbox policy".into()),
                        None => problems.push("worker did not report its sandbox policy".into()),
                    }
                }
                if role == "evaluation" {
                    if c.service != "evaluation" {
                        problems.push("expected restricted evaluation service".into());
                    }
                    if route.profile.evaluation.sandbox == "none" {
                        if !c.dedicated_runner {
                            problems.push("dedicated isolation runner unavailable".into());
                        }
                    } else if !c.isolation_tested {
                        problems.push("isolated evaluation unavailable".into());
                    }
                    if c.evaluator_key.is_none() {
                        problems.push("no evaluator key".into())
                    }
                    if root.join(crate::project::GUARD).is_file() {
                        let project = crate::Project { root: root.into() };
                        let policy = storage::check_path(root, attest::EVALUATOR)
                            .and_then(|_| attest::evaluator_config(&project));
                        match policy {
                            Err(e) => problems.push(format!("{e:#}")),
                            Ok(config) => {
                                if let Err(e) = crate::proof::validate_config(&config) {
                                    problems.push(e.to_string());
                                }
                                if config.ssh != label || config.remote.trim().is_empty() {
                                    problems.push(
                                        "review SSH alias and remote in veriport/evaluator.yaml"
                                            .into(),
                                    );
                                }
                                if c.evaluator_key.as_ref().is_some_and(|key| {
                                    !config
                                        .public_keys
                                        .iter()
                                        .any(|s| s.eq_ignore_ascii_case(key))
                                }) {
                                    problems.push("untrusted evaluator public key".into());
                                }
                                if !config.platform.is_empty()
                                    && config.platform != format!("{}-{}", c.os, c.arch)
                                {
                                    problems.push(
                                        "evaluator platform differs from project policy".into(),
                                    );
                                }
                                let requested = &route.profile.evaluation.sandbox;
                                if (config.sandbox == "none") != (requested == "none")
                                    || config.sandbox == "sandbox-exec"
                                    || requested == "sandbox-exec"
                                {
                                    problems.push(
                                        "evaluator isolation differs from project policy".into(),
                                    );
                                }
                            }
                        }
                    }
                    if c.sandbox == "none"
                        && !matches!(route.profile.evaluation.sandbox.as_str(), "auto" | "none")
                    {
                        problems.push("sandbox unavailable".into())
                    }
                }
                if host.is_some()
                    && matches!(role, "execution" | "scheduler")
                    && c.service
                        != if role == "execution" {
                            "development"
                        } else {
                            "scheduler"
                        }
                {
                    problems.push(format!("incorrect worker role: {}", c.service));
                }
                if role == "scheduler" || role == "authoring" {
                    if !c.git {
                        problems.push("git".into())
                    }
                    if !c.plugin {
                        agent_problems.push("VeriPort plugin".into())
                    }
                    if c.agents.is_empty() {
                        agent_problems.push("pi or claude".into())
                    }
                    if c.gateway_reachable == Some(false) {
                        agent_problems.push("gateway unreachable from scheduler".into())
                    }
                }
                Some(c)
            }
        };
        Check {
            role: role.into(),
            host: label,
            detected,
            problems,
            agent_problems,
        }
    };
    if let Some(scheduler) = &route.scheduler {
        result.push(inspect("scheduler", Some(scheduler)));
    } else {
        result.push(inspect("authoring", None));
        result.push(inspect("execution", route.execution.as_ref()));
        if let Some(host) = &route.evaluator {
            result.push(inspect("evaluation", Some(host)));
        }
    }
    Ok(result)
}

/// Resume must never silently take over an environment configured for hosting.
pub fn require_scheduler(root: &Path) -> Result<()> {
    if root.is_dir() {
        route(root)?.development()?;
    }
    Ok(())
}
