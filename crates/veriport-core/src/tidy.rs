//! 删除任务、清理它留下的文件夹。
//!
//! - 先由 [`plan`] 列出会动什么、各占多大，研究者看过、选过，[`delete`] 才动手。
//! - 删掉的东西移到废纸篓（[`crate::trash`]），可以找回；只有能重新编译出来的构建缓存（[`clean`]）是直接删除的。
//! - 正在运行的任务不能删；正被某次运行使用的项目，文件夹不能动。
//! - 评估方那边的留出数据不归这里管，一概不碰。
//!
//! 任务做的是哪个项目，见 [`crate::owners`]。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::launch::{self, Run, State, RUNS_DIR};
use crate::owners::{self, canonical, plain, window, within, Survey};
use crate::prefs::short_path;
use crate::{attest, branches, shadow, trash};

/// 一个文件夹是项目的哪一部分。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Main,
    /// 对照实现的副本。
    Shadow,
    /// 一个里程碑的分支，写着里程碑编号。
    Branch(String),
}

impl Part {
    pub fn label(&self) -> String {
        match self {
            Part::Main => t!("project", "项目").to_string(),
            Part::Shadow => t!("second implementation", "对照实现").to_string(),
            Part::Branch(milestone) => tf!("branch of {milestone}", "{milestone} 的分支"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Folder {
    pub path: PathBuf,
    pub part: Part,
    pub bytes: u64,
    /// 其中构建缓存占多少。
    pub cache: u64,
}

/// 任务做过的一个项目，连同它的对照副本和里程碑分支。
#[derive(Debug, Clone)]
pub struct Port {
    pub root: PathBuf,
    /// 第一个是项目本身。
    pub folders: Vec<Folder>,
    /// 也做过这个项目的其他任务，各写着它的要求。
    pub others: Vec<String>,
    /// 正被使用的原因；空表示没有人在用。
    pub busy: String,
    /// 项目就是工作目录本身（或在它上面）：运行记录也在里面，不能从这里删。
    pub fixed: bool,
}

impl Port {
    pub fn bytes(&self) -> u64 {
        self.folders.iter().map(|folder| folder.bytes).sum()
    }

    pub fn cache(&self) -> u64 {
        self.folders.iter().map(|folder| folder.cache).sum()
    }

    /// 为什么不能删；空表示可以。
    pub fn problem(&self) -> String {
        if !self.busy.is_empty() {
            return self.busy.clone();
        }
        if self.fixed {
            return t!("this is the working directory itself; delete it by hand if you no longer need it", "这就是工作目录本身，不需要时请自己删除").to_string();
        }
        String::new()
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub id: String,
    pub request: String,
    /// 这个任务一共运行过几次，记录一起删。
    pub attempts: usize,
    pub running: bool,
    pub records: u64,
    pub ports: Vec<Port>,
}

impl Plan {
    /// 现在能清掉的构建缓存。
    pub fn cache(&self) -> u64 {
        self.ports.iter().filter(|port| port.busy.is_empty()).map(Port::cache).sum()
    }
}

/// 给人看的大小，和访达一样按 1000 进位。
pub fn size_text(bytes: u64) -> String {
    match bytes as f64 {
        b if b >= 1e9 => format!("{:.1} GB", b / 1e9),
        b if b >= 1e6 => format!("{:.0} MB", b / 1e6),
        b if b >= 1e3 => format!("{:.0} KB", b / 1e3),
        _ => format!("{bytes} B"),
    }
}

/// 真的目录，不是指向别处的链接。
fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn children(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path())
}

/// 占多大。不跟着链接走。
fn size(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => children(path).map(|child| size(&child)).sum(),
        Ok(meta) => meta.len(),
        Err(_) => 0,
    }
}

/// 项目的构建缓存。只认 cargo 自己标了“这是缓存”的目录。
fn cache_dir(folder: &Path) -> Option<PathBuf> {
    let dir = folder.join("target");
    (real_dir(&dir) && dir.join("CACHEDIR.TAG").is_file()).then_some(dir)
}

impl Survey {
    /// 项目和跟着它的文件夹：指回它的对照副本，和两边的里程碑分支。
    fn folders(root: &Path) -> Vec<(PathBuf, Part)> {
        let mut found = vec![(root.to_path_buf(), Part::Main)];
        let beside: Vec<PathBuf> = root.parent().into_iter().flat_map(children).filter(|path| path != root && real_dir(path)).collect();
        found.extend(beside.iter().filter(|path| shadow::origin(path).is_some_and(|main| canonical(&main) == root)).map(|path| (path.clone(), Part::Shadow)));
        let homes: Vec<PathBuf> = found.iter().map(|(path, _)| path.clone()).collect();
        for path in beside {
            // 副本里没有分支的记号，所以同一个文件夹不会算两遍。
            if let Some(mark) = branches::mark(&path).filter(|mark| homes.contains(&canonical(Path::new(&mark.of)))) {
                if !homes.contains(&path) {
                    found.push((path, Part::Branch(mark.milestone)));
                }
            }
        }
        found
    }

    /// 谁正在用这个项目；空表示没有。
    fn busy(&self, root: &Path, folders: &[(PathBuf, Part)]) -> String {
        if let Some(reason) = owners::busy(self, &[root.to_path_buf()]) {
            return reason;
        }
        // 也可能是从项目文件夹里面启动的。
        let inside = folders.iter().filter(|(path, _)| *path != self.workdir).flat_map(|(path, _)| launch::list(path)).find(|run| run.state() == State::Running);
        inside.map(|run| tf!("a run is working on it ({}); stop it first", "有一次运行正在做它（{}），先停下", run.id)).unwrap_or_default()
    }

    /// 任务自己的记录文件和会话。
    fn records(&self, attempts: &[usize]) -> Vec<PathBuf> {
        let folder = self.workdir.join(RUNS_DIR);
        let mut found = Vec::new();
        for path in children(&folder) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if attempts.iter().any(|index| name.strip_prefix(&self.runs[*index].id).is_some_and(|rest| rest.starts_with('.'))) {
                found.push(path);
            }
        }
        for index in attempts {
            let plugin = attest::config_dir().join("plugins").join(&self.runs[*index].id);
            found.extend(real_dir(&plugin).then_some(plugin));
        }
        let Some(conversation) = attempts.first().and_then(|index| self.runs[*index].conversation()).filter(|id| plain(id)) else { return found };
        // Claude Code 的会话只删存在工作目录里的；用自己登录跑的在使用者自己的配置目录里，不碰。
        for project in children(&folder.join("claude-config")).flat_map(|home| children(&home.join("projects")).collect::<Vec<_>>()) {
            found.extend([project.join(format!("{conversation}.jsonl")), project.join(&conversation)].into_iter().filter(|path| path.exists()));
        }
        // pi 的每个角色各有一条会话，没有写是谁派的：开始时间只落在这个任务里的才算它的，分不清的留下。
        let windows: Vec<_> = self.runs.iter().map(|run| window(&folder, run)).collect();
        for path in children(&folder.join("pi-sessions")) {
            let Some((id, at)) = session_head(&path) else { continue };
            let mut during = (0..self.runs.len()).filter(|index| within(&at, &windows[*index])).peekable();
            if id == conversation || (during.peek().is_some() && during.all(|index| attempts.contains(&index))) {
                found.push(path);
            }
        }
        found
    }

    fn plan(&self, id: &str) -> Result<Plan> {
        let attempts = self.attempts(id)?;
        let conversation = |index: &usize| self.runs[*index].conversation();
        let mut ports = Vec::new();
        for owners::Port { root, users } in self.ports.iter().filter(|port| attempts.iter().any(|index| port.users.contains_key(index))) {
            let folders = Self::folders(root);
            // 一个任务的几次运行只提一次。
            let mut told = BTreeSet::new();
            let others = users
                .keys()
                .filter(|index| !attempts.contains(index))
                .filter(|index| conversation(index).is_none_or(|id| told.insert(id)))
                .map(|index| self.runs[*index].config.request.clone())
                .collect();
            ports.push(Port {
                root: root.clone(),
                others,
                busy: self.busy(root, &folders),
                fixed: root.parent() != Some(self.workdir.as_path()),
                folders: folders
                    .into_iter()
                    .map(|(path, part)| Folder { bytes: size(&path), cache: cache_dir(&path).map_or(0, |dir| size(&dir)), path, part })
                    .collect(),
            });
        }
        Ok(Plan {
            id: id.to_string(),
            request: self.runs[attempts[0]].config.request.clone(),
            attempts: attempts.len(),
            running: attempts.iter().any(|index| self.runs[*index].state() == State::Running),
            records: self.records(&attempts).iter().map(|path| size(path)).sum(),
            ports,
        })
    }
}

/// pi 会话文件的第一行：编号和开始时间。
fn session_head(path: &Path) -> Option<(String, String)> {
    use std::io::{BufRead, Read};
    let mut line = String::new();
    std::io::BufReader::new(fs::File::open(path).ok()?.take(4096)).read_line(&mut line).ok()?;
    let head: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let text = |name: &str| Some(head.get(name)?.as_str()?.to_string());
    (text("type")? == "session").then_some((text("id")?, text("timestamp")?))
}

/// 删掉这个任务会动什么。只看不动。
pub fn plan(workdir: &Path, id: &str) -> Result<Plan> {
    Survey::new(workdir)?.plan(id)
}

/// 刚停下的运行，进程可能还要一两秒才退干净，那时它还会往文件夹里写东西。
fn still_stopping(run: &Run) -> bool {
    #[cfg(unix)]
    {
        let recent = fs::metadata(&run.exit).and_then(|meta| meta.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|gone| gone.as_secs() < 60));
        // SAFETY: 信号 0 只检查进程组是否存在，不发送任何信号。
        recent && unsafe { libc::killpg(run.pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = run;
        false
    }
}

/// 把任务的记录移到废纸篓；`ports` 里点名的项目连同对照副本和分支一起移走。返回移走了多大。
///
/// 只收 [`plan`] 给出的项目。先移文件夹，最后才移记录：中途失败时任务还在，可以再来一次。
pub fn delete(workdir: &Path, id: &str, ports: &[PathBuf]) -> Result<u64> {
    let survey = Survey::new(workdir)?;
    let folder = survey.workdir.join(RUNS_DIR);
    // 和“继续”用同一把锁：不会一边恢复一边删。
    let lock = fs::File::options().create(true).truncate(false).read(true).write(true).open(folder.join("resume.lock"))?;
    lock.try_lock().context(t!("Another window is resuming or deleting a task. Try again shortly.", "其他窗口正在恢复或删除任务，请稍后重试。"))?;
    let plan = survey.plan(id)?;
    let attempts = survey.attempts(id)?;
    if plan.running {
        bail!("{}", t!("this task is still running; stop it first", "这个任务还在运行，先停下它"));
    }
    if attempts.iter().any(|index| still_stopping(&survey.runs[*index])) {
        bail!("{}", t!("this task is still shutting down; try again in a few seconds", "这个任务还在收尾，过几秒再试"));
    }
    let mut chosen: Vec<&Port> = Vec::new();
    for wanted in ports {
        let wanted = canonical(wanted);
        let Some(port) = plan.ports.iter().find(|port| port.root == wanted) else {
            bail!("{}", tf!("{} is not a project of this task", "{} 不是这个任务的项目", wanted.display()));
        };
        let problem = port.problem();
        if !problem.is_empty() {
            bail!("{}: {problem}", short_path(&port.root));
        }
        if !chosen.iter().any(|known| known.root == port.root) {
            chosen.push(port);
        }
    }

    let mut moved = 0;
    for port in chosen {
        // 项目本身最后移：中途失败时，剩下的还认得出是谁的。
        for part in port.folders.iter().rev() {
            trash::put(&part.path)?;
            moved += part.bytes;
        }
    }
    // 记录有好几个文件，收进一个文件夹再移走，在废纸篓里也是一件东西。
    let bundle = folder.join(format!("veriport-task-{}", plan.id));
    fs::create_dir_all(&bundle)?;
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    let gathered = survey
        .records(&attempts)
        .into_iter()
        .try_for_each(|from| {
            let to = bundle.join(from.file_name().unwrap_or_default());
            fs::rename(&from, &to).with_context(|| from.display().to_string())?;
            done.push((from, to));
            anyhow::Ok(())
        })
        .and_then(|()| trash::put(&bundle));
    if let Err(error) = gathered {
        for (from, to) in done.iter().rev() {
            let _ = fs::rename(to, from);
        }
        let _ = fs::remove_dir(&bundle);
        return Err(error);
    }
    Ok(moved + plan.records)
}

/// 删掉这个任务的项目里的构建缓存（各个 `target/`），返回腾出多大。编译出来的程序也在里面，要用时重新编译。
pub fn clean(workdir: &Path, id: &str) -> Result<u64> {
    let plan = plan(workdir, id)?;
    if let Some(port) = plan.ports.iter().find(|port| !port.busy.is_empty()) {
        bail!("{}: {}", short_path(&port.root), port.busy);
    }
    let mut freed = 0;
    for folder in plan.ports.iter().flat_map(|port| &port.folders) {
        if let Some(dir) = cache_dir(&folder.path) {
            fs::remove_dir_all(&dir).with_context(|| tf!("cannot delete {}", "无法删除 {}", dir.display()))?;
            freed += folder.cache;
        }
    }
    Ok(freed)
}
