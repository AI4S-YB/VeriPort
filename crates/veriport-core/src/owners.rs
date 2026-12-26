//! 哪个任务做的是哪个项目。
//!
//! 看项目自己的事件日志：每条事件带着运行编号（[`events::RUN_ENV`]）。旧的事件没有编号，按它发生的时间
//! 落在哪次运行里算。同一个工作目录里可以有好几个任务，所以不能拿“最近有动静的项目”当答案。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, FixedOffset, Local};

use crate::events;
use crate::launch::{self, Run, State, RUNS_DIR};
use crate::{shadow, Project};

type Window = Option<(DateTime<FixedOffset>, DateTime<FixedOffset>)>;

pub(crate) fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// 能放心当文件名用的编号。
pub(crate) fn plain(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// 一次运行从什么时候到什么时候。
pub(crate) fn window(runs: &Path, run: &Run) -> Window {
    let start = DateTime::parse_from_rfc3339(&run.started_at).ok()?;
    let end = if run.state() == State::Running {
        Local::now().fixed_offset()
    } else {
        // 结束时间没有单独记，取几个记录文件里最后写入的那一个。
        ["jsonl", "err", "exit", "screen"]
            .iter()
            .filter_map(|kind| fs::metadata(runs.join(format!("{}.{kind}", run.id))).ok()?.modified().ok())
            .map(|time| DateTime::<Local>::from(time).fixed_offset())
            .max()?
    };
    Some((start, end))
}

pub(crate) fn within(at: &str, window: &Window) -> bool {
    match (DateTime::parse_from_rfc3339(at), window) {
        (Ok(at), Some((start, end))) => at >= *start && at <= *end,
        _ => false,
    }
}

/// 一个项目，和做过它的运行（在 [`Survey::runs`] 里的位置）各留下多少条事件：写明编号的、按时间算的。
pub(crate) struct Port {
    pub root: PathBuf,
    pub users: BTreeMap<usize, (usize, usize)>,
}

/// 工作目录里的全部运行和项目，以及谁做了谁。项目按最近有动静的在前。
pub(crate) struct Survey {
    pub workdir: PathBuf,
    pub runs: Vec<Run>,
    pub ports: Vec<Port>,
}

impl Survey {
    pub fn new(workdir: &Path) -> Result<Self> {
        let workdir = workdir.canonicalize().with_context(|| workdir.display().to_string())?;
        let folder = workdir.join(RUNS_DIR);
        // 编号要拼成文件名：记录文件在模型能写的目录里，只认和文件名对得上的。
        let runs: Vec<Run> = launch::list(&workdir).into_iter().filter(|run| plain(&run.id) && folder.join(format!("{}.run.json", run.id)).is_file()).collect();
        let windows: Vec<_> = runs.iter().map(|run| window(&folder, run)).collect();
        let conversations: Vec<_> = runs.iter().map(Run::conversation).collect();
        let ports = launch::projects(&workdir)
            .into_iter()
            // 对照副本跟着原项目走，不单独算一个项目。
            .filter(|root| !shadow::origin(root).is_some_and(|main| main.is_dir()))
            .map(|root| {
                let root = canonical(&root);
                let mut users: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
                let events = events::load(&Project { root: root.clone() });
                let during = |event: &events::Event| -> Vec<usize> { (0..runs.len()).filter(|index| within(&event.time, &windows[*index])).collect() };
                // 建项目的那次运行：同时有几次在进行时，取任务和建项目时写下的一样的，再取最后启动的。
                let maker = events.iter().find(|event| event.kind == "init").and_then(|event| match event.run.is_empty() {
                    true => during(event).into_iter().max_by_key(|index| (runs[*index].config.request.trim() == event.detail.trim(), runs[*index].started_at.clone())),
                    false => runs.iter().position(|run| run.id == event.run),
                });
                let same = |index: usize| maker.is_some_and(|maker| index == maker || (conversations[index].is_some() && conversations[index] == conversations[maker]));
                for event in &events {
                    if !event.run.is_empty() {
                        if let Some(index) = runs.iter().position(|run| run.id == event.run) {
                            users.entry(index).or_default().0 += 1;
                        }
                    } else if event.actor != "terminal" || event.kind == "init" {
                        // 研究者自己在界面和终端里做的不算运行做的，建项目那一条除外（那时还没有角色可署名）。
                        // 几次运行同时在进行时，光看时间分不清，算给建这个项目的那一次。
                        let mut during = during(event);
                        if during.iter().any(|index| same(*index)) {
                            during.retain(|index| same(*index));
                        }
                        for index in during {
                            users.entry(index).or_default().1 += 1;
                        }
                    }
                }
                Port { root, users }
            })
            .collect();
        Ok(Self { workdir, runs, ports })
    }

    /// 同一条对话的各次运行：它们是一个任务。最新的在前。
    pub fn attempts(&self, id: &str) -> Result<Vec<usize>> {
        let run = self.runs.iter().find(|run| run.id == id).with_context(|| tf!("no run with id {id}", "没有编号为 {id} 的运行"))?;
        let conversation = run.conversation();
        Ok((0..self.runs.len()).filter(|index| self.runs[*index].id == id || (conversation.is_some() && self.runs[*index].conversation() == conversation)).collect())
    }

    /// 这个任务做的项目；还看不出来时为空。碰过不止一个时取它留下事件最多的，写明编号的优先。
    fn project(&self, attempts: &[usize]) -> Option<&Path> {
        let share = |port: &Port| attempts.iter().filter_map(|index| port.users.get(index)).fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1));
        // max_by_key 取最后一个最大的，倒过来数就是最近有动静的那个。
        self.ports.iter().rev().filter(|port| share(port) != (0, 0)).max_by_key(|port| share(port)).map(|port| port.root.as_path())
    }

    /// 正在做 `roots` 里某个项目的运行。第二项为假表示它刚启动，还看不出做的是哪个：可能正是这一个。
    pub fn live(&self, roots: &[PathBuf]) -> Option<(&Run, bool)> {
        self.runs.iter().filter(|run| run.state() == State::Running).find_map(|run| {
            let attempts: BTreeSet<usize> = self.attempts(&run.id).unwrap_or_default().into_iter().collect();
            let mut mine = self.ports.iter().filter(|port| port.users.keys().any(|index| attempts.contains(index))).peekable();
            if mine.peek().is_none() {
                return Some((run, false));
            }
            mine.any(|port| roots.contains(&port.root)).then_some((run, true))
        })
    }
}

/// 工作目录里每次运行（按编号）做的是哪个项目。还看不出来的不在里面。
pub fn projects_of_runs(workdir: &Path) -> BTreeMap<String, PathBuf> {
    let Ok(survey) = Survey::new(workdir) else { return BTreeMap::new() };
    survey
        .runs
        .iter()
        .filter_map(|run| {
            let root = survey.project(&survey.attempts(&run.id).ok()?)?;
            // 路径照调用者给的写法，不换成解开链接之后的。
            let shown = root.strip_prefix(&survey.workdir).ok().map(|rest| if rest.as_os_str().is_empty() { workdir.to_path_buf() } else { workdir.join(rest) });
            Some((run.id.clone(), shown.unwrap_or_else(|| root.to_path_buf())))
        })
        .collect()
}

/// 能在界面上切换着看的项目，按名字排：位置不随动静变，免得点错。
pub fn choices(workdir: &Path) -> Vec<PathBuf> {
    let mut found = launch::projects(workdir);
    found.sort();
    found
}

/// 界面该换过去看的项目：最近启动、还在进行的那次运行做的。`followed` 是上一次换过去的那次运行。
/// 每次运行只换一次，之后使用者自己切到别处就不再动。返回运行编号和项目。
pub fn to_follow<'a>(running: impl Iterator<Item = &'a Run>, projects: &BTreeMap<String, PathBuf>, followed: &str) -> Option<(String, PathBuf)> {
    let newest = running.max_by(|a, b| a.started_at.cmp(&b.started_at))?;
    let project = projects.get(&newest.id).filter(|_| newest.id != followed)?;
    Some((newest.id.clone(), project.clone()))
}

/// 项目在界面上的名字：它的文件夹名。
pub fn name(root: &Path) -> String {
    canonical(root).file_name().map_or_else(|| root.display().to_string(), |name| name.to_string_lossy().into_owned())
}

/// 有运行正在用（或者可能正要用）`roots` 里的项目时，说明是哪一次、该怎么办。
pub(crate) fn busy(survey: &Survey, roots: &[PathBuf]) -> Option<String> {
    survey.live(roots).map(|(run, sure)| match sure {
        true => tf!("a run is working on it ({}); stop it first", "有一次运行正在做它（{}），先停下", run.id),
        false => tf!("a run in this directory has not yet shown which project it works on ({}); wait for it or stop it", "这个目录里有一次运行还看不出做的是哪个项目（{}），等它开始或先停下", run.id),
    })
}
