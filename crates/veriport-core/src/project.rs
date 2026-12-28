//! 项目目录的定位，以及契约、里程碑、状态和指标的读取。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::guard::GuardConfig;
use crate::loose;

pub const CONTRACT: &str = "veriport/contract.yaml";
pub const MILESTONES: &str = "veriport/milestones.yaml";
pub const STATE: &str = "veriport/state.json";
pub const GUARD: &str = "veriport/guard.json";
pub const LOCK: &str = "veriport/lock.json";
pub const METRICS: &str = "validation/metrics.json";
pub const FINDINGS_DIR: &str = "validation/findings";
pub const REPORT: &str = "validation/REPORT.md";

/// 里程碑的合法状态。
pub const MILESTONE_STATUSES: [&str; 4] = ["pending", "in_progress", "passed", "blocked"];

/// 临时目录名里的唯一部分。时钟在 macOS 上只到微秒，同一进程里并行的两次评估会取到同一个时间，所以再加一个序号。
pub(crate) fn unique() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}-{time}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Contract {
    #[serde(deserialize_with = "loose::string")]
    pub request: String,
    pub reference: Reference,
    #[serde(rename = "target", deserialize_with = "target_label")]
    pub target_label: String,
    pub scope: Scope,
    pub acceptance: Acceptance,
    pub performance: Performance,
    pub rationale: Rationale,
    pub budget: Budget,
}

// Older projects did not constrain the target field. Keep accepting them.
fn target_label<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let target = serde_yaml_ng::Value::deserialize(d)?;
    Ok(["label", "language"].iter()
        .filter_map(|key| target.get(*key)?.as_str())
        .map(str::trim)
        .find(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .unwrap_or_default().to_owned())
}

/// 花多少为止。0 表示不限。费用没有可靠的来源，工具不判断，所以这里不读 `max_cost_usd`。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Budget {
    /// 最多几轮：每次合并（成功或不成功）算一轮。
    #[serde(deserialize_with = "loose::count")]
    pub max_iterations: u64,
}

/// 为什么值得重写：效率低，还是没人维护。来自画像，写进契约，显示在报告开头。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Rationale {
    /// 效率：慢在哪、有多大的余地（依据画像的测量）。
    #[serde(deserialize_with = "loose::string")]
    pub efficiency: String,
    /// 维护：最近一次发布或提交、积压的 issue、所依赖的语言或运行环境是否过时。
    #[serde(deserialize_with = "loose::string")]
    pub maintenance: String,
    /// 画像的判断：strong | moderate | weak。weak 表示参考软件既不慢也有人维护。
    #[serde(deserialize_with = "loose::string")]
    pub value: String,
}

impl Rationale {
    pub fn value_label(&self) -> &'static str {
        match self.value.as_str() {
            "strong" => t!("strong case", "理由充分"),
            "moderate" => t!("moderate case", "理由一般"),
            "weak" => t!("weak case: the reference software is neither slow nor unmaintained", "理由不足：参考软件既不慢，也有人维护"),
            _ => t!("not assessed", "未评估"),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.efficiency.is_empty() && self.maintenance.is_empty() && self.value.is_empty()
    }
}

/// 性能条件：用时和内存倍数在什么条件下比。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Performance {
    #[serde(deserialize_with = "loose::string")]
    pub platform: String,
    #[serde(deserialize_with = "loose::count")]
    pub threads: u64,
    #[serde(deserialize_with = "loose::string")]
    pub dataset: String,
    /// 允许改变结果的优化。为空表示任何优化都不得改变输出。
    pub allowed_result_changes: Vec<String>,
}

impl Performance {
    /// 报告里的一行说明；什么都没填时为空。
    pub fn text(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.platform.is_empty() {
            parts.push(tf!("target platform {}", "目标平台 {}", self.platform));
        }
        if self.threads > 0 {
            parts.push(tf!("{} threads", "{} 线程", self.threads));
        }
        if !self.dataset.is_empty() {
            parts.push(tf!("dataset {}", "数据集 {}", self.dataset));
        }
        (!self.platform.is_empty() || !self.dataset.is_empty()).then(|| parts.join(t!(", ", "，")))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Reference {
    #[serde(deserialize_with = "loose::string")]
    pub name: String,
    #[serde(deserialize_with = "loose::string")]
    pub version: String,
    #[serde(deserialize_with = "loose::string")]
    pub license: String,
    /// 参考软件的代码行数，由画像填写。验收清单的厚度拿它当分母。
    #[serde(deserialize_with = "loose::count")]
    pub lines: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Scope {
    pub included: Vec<String>,
    pub excluded: Vec<String>,
    #[serde(deserialize_with = "loose::count")]
    pub options_total: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Acceptance {
    pub holdout_concordance: f64,
    pub max_open_bugs: usize,
    pub max_untriaged: usize,
    pub time_ratio: f64,
    pub memory_ratio: f64,
    /// 是否必须有独立评估环境签名的结果才算达标。
    pub require_independent: bool,
    /// 是否必须对当前代码做过交叉检验才算达标。
    pub require_crosscheck: bool,
    pub require_science: bool,
    /// 验收清单的厚度下限。全为 0 表示不设下限。
    pub thickness: crate::thickness::Floors,
}

impl Default for Acceptance {
    fn default() -> Self {
        Self {
            holdout_concordance: 1.0,
            max_open_bugs: 0,
            max_untriaged: 0,
            time_ratio: 1.0,
            memory_ratio: 1.0,
            require_independent: true,
            require_crosscheck: false,
            require_science: false,
            thickness: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Milestone {
    #[serde(deserialize_with = "loose::string")]
    pub id: String,
    #[serde(deserialize_with = "loose::string")]
    pub title: String,
    #[serde(deserialize_with = "loose::string")]
    pub oracle: String,
    #[serde(deserialize_with = "loose::string")]
    pub acceptance: String,
    /// 要先合并好哪些里程碑才能开始做这一个。没有写时是前一个（以前建的项目都没有写，仍然一个接一个做）；
    /// 写成空表示不依赖任何里程碑。
    #[serde(deserialize_with = "loose::names")]
    pub needs: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MilestoneFile {
    milestones: Vec<Milestone>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub milestones: BTreeMap<String, String>,
    pub iteration: u64,
    /// Language of `validation/REPORT.md`: `en` or `zh`. Absent in projects created before the setting existed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_lang: Option<String>,
    /// 最近一次退回，见 [`crate::history`]。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback: Option<crate::history::Mark>,
}

/// 报告用的度量结果。一致率、用时和内存来自评估证明，不读文件；
/// `validation/metrics.json` 里只有 `options_supported`（参数覆盖数）仍然有效。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Metrics {
    pub holdout_concordance: Option<f64>,
    pub holdout_records: Option<u64>,
    pub options_supported: Option<u64>,
    pub time_ratio: Option<f64>,
    pub memory_ratio: Option<f64>,
    /// 计时的用例里参考软件一共用了几秒。
    pub reference_seconds: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
}

pub(crate) fn parse_contract(text: &str) -> Result<Contract> {
    serde_yaml_ng::from_str(text).with_context(|| tf!("{CONTRACT} is malformed", "{CONTRACT} 格式错误"))
}

pub(crate) fn parse_milestones(text: &str) -> Result<Vec<Milestone>> {
    let file: MilestoneFile = serde_yaml_ng::from_str(text).with_context(|| tf!("{MILESTONES} is malformed", "{MILESTONES} 格式错误"))?;
    // 模板里的占位项没有标题，不算真正的里程碑。
    Ok(file.milestones.into_iter().filter(|m| !m.id.is_empty() && !m.title.is_empty()).collect())
}

/// 每个里程碑要先等哪些做完，没写的按前一个补齐，顺序同 `milestones.yaml`。
/// 写了不存在的编号、重复的编号或者互相等待时出错：那样的阶梯永远做不完。
pub(crate) fn order(milestones: Vec<Milestone>) -> Result<Vec<(Milestone, Vec<String>)>> {
    let ids: Vec<String> = milestones.iter().map(|m| m.id.clone()).collect();
    let mut all = Vec::new();
    for (index, milestone) in milestones.into_iter().enumerate() {
        let id = &milestone.id;
        if ids[..index].contains(id) {
            bail!("{}", tf!("{MILESTONES}: the id {id} is used twice", "{MILESTONES}：编号 {id} 用了两次"));
        }
        let needs = milestone.needs.clone().unwrap_or_else(|| index.checked_sub(1).map(|before| ids[before].clone()).into_iter().collect());
        if let Some(unknown) = needs.iter().find(|need| !ids.contains(need)) {
            bail!("{}", tf!("{MILESTONES}: {id} needs {unknown}, which is not a milestone", "{MILESTONES}：{id} 依赖的 {unknown} 不是里程碑"));
        }
        all.push((milestone, needs));
    }
    // 反复划掉依赖都已划掉的；剩下的就是互相等待的。
    let mut done: Vec<&str> = Vec::new();
    while let Some((next, _)) = all.iter().find(|(m, needs)| !done.contains(&m.id.as_str()) && needs.iter().all(|need| done.contains(&need.as_str()))) {
        done.push(&next.id);
    }
    let stuck: Vec<&str> = ids.iter().map(String::as_str).filter(|id| !done.contains(id)).collect();
    if !stuck.is_empty() {
        bail!("{}", tf!("{MILESTONES}: these milestones wait for each other and can never start: {}", "{MILESTONES}：这些里程碑互相等待，永远开始不了：{}", stuck.join(t!(", ", "、"))));
    }
    Ok(all)
}

impl Project {
    /// 从 `start` 向上查找包含 `veriport/guard.json` 的目录。
    pub fn find_root(start: &Path) -> Option<PathBuf> {
        start
            .ancestors()
            .find(|dir| dir.join(GUARD).is_file())
            .map(Path::to_path_buf)
    }

    pub fn discover(start: &Path) -> Result<Self> {
        let start = fs::canonicalize(start)
            .with_context(|| tf!("directory does not exist: {}", "目录不存在：{}", start.display()))?;
        match Self::find_root(&start) {
            Some(root) => Ok(Self { root }),
            None => bail!(
                "{}",
                tf!(
                    "{} is not inside a veriport project (no {} in it or any parent directory); run veriport init first",
                    "{} 不在 veriport 项目内（向上找不到 {}），先运行 veriport init",
                    start.display(),
                    GUARD
                )
            ),
        }
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub(crate) fn read(&self, rel: &str) -> Result<String> {
        fs::read_to_string(self.path(rel)).with_context(|| tf!("cannot read {rel}", "无法读取 {rel}"))
    }

    pub fn contract(&self) -> Result<Contract> {
        parse_contract(&self.read(CONTRACT)?)
    }

    pub fn milestones(&self) -> Result<Vec<Milestone>> {
        parse_milestones(&self.read(MILESTONES)?)
    }

    /// 每个里程碑要先等哪些做完，见 [`order`]。
    pub fn needs(&self) -> Result<Vec<(Milestone, Vec<String>)>> {
        order(self.milestones()?)
    }

    pub fn guard(&self) -> Result<GuardConfig> {
        serde_json::from_str(&self.read(GUARD)?).with_context(|| tf!("{GUARD} is malformed", "{GUARD} 格式错误"))
    }

    /// 状态文件缺失时视为全新项目；格式错误则报错，避免把进度悄悄清零。
    pub fn state(&self) -> Result<State> {
        match fs::read_to_string(self.path(STATE)) {
            Ok(text) => serde_json::from_str(&text).with_context(|| tf!("{STATE} is malformed", "{STATE} 格式错误")),
            Err(_) => Ok(State::default()),
        }
    }

    /// The language of the report: the project's setting, or failing that the language of the request.
    pub fn report_lang(&self) -> crate::lang::Lang {
        use crate::lang::Lang;
        let setting = self.state().ok().and_then(|state| state.report_lang).and_then(|code| Lang::parse(&code));
        setting.unwrap_or_else(|| Lang::of_text(&self.contract().map(|contract| contract.request).unwrap_or_default()))
    }

    pub fn tick(&self) -> Result<u64> {
        let _alone = self.exclusive("state")?;
        let mut state = self.state()?;
        state.iteration += 1;
        self.save_state(&state)?;
        Ok(state.iteration)
    }

    pub fn set_report_lang(&self, lang: crate::lang::Lang) -> Result<()> {
        let _alone = self.exclusive("state")?;
        let mut state = self.state()?;
        state.report_lang = Some(lang.code().to_string());
        self.save_state(&state)
    }

    pub fn save_state(&self, state: &State) -> Result<()> {
        let text = serde_json::to_string_pretty(state)? + "\n";
        crate::storage::atomic(&self.path(STATE), text.as_bytes())
    }

    /// 改动共用文件（状态、锁、分支登记）之前先占住：几个 Agent 会同时运行 veriport 命令，
    /// 各自“读出、改、写回”会丢掉别人刚写的。返回值放手时释放；进程被杀，系统也会释放。
    pub(crate) fn exclusive(&self, what: &str) -> Result<fs::File> {
        crate::storage::claim(self)?;
        let rel = format!("veriport/.{what}.busy");
        let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.path(&rel)).with_context(|| tf!("cannot write {rel}", "无法写入 {rel}"))?;
        file.lock().with_context(|| rel)?;
        Ok(file)
    }

    pub fn metrics(&self) -> Result<Metrics> {
        match fs::read_to_string(self.path(METRICS)) {
            Ok(text) => serde_json::from_str(&text).with_context(|| tf!("{METRICS} is malformed", "{METRICS} 格式错误")),
            Err(_) => Ok(Metrics::default()),
        }
    }

    pub fn set_milestone(&self, id: &str, status: &str) -> Result<()> {
        if !MILESTONE_STATUSES.contains(&status) {
            bail!(
                "{}",
                tf!("unknown status {status}; choose one of: {}", "未知状态 {status}，可选：{}", MILESTONE_STATUSES.join(" | "))
            );
        }
        if !self.milestones()?.iter().any(|m| m.id == id) {
            bail!("{}", tf!("there is no milestone {id} in {MILESTONES}", "{MILESTONES} 中没有里程碑 {id}"));
        }
        if status == "passed" && crate::branches::is_open(self, id) {
            bail!(
                "{}",
                tf!(
                    "milestone {id} still has a branch that is not merged: merge it first (veriport branch merge {id}) or drop it (veriport branch drop {id})",
                    "里程碑 {id} 还有没合并的分支：先合并（veriport branch merge {id}），或者放弃它（veriport branch drop {id}）"
                )
            );
        }
        let _alone = self.exclusive("state")?;
        let mut state = self.state()?;
        state.milestones.insert(id.to_string(), status.to_string());
        self.save_state(&state)
    }
}
