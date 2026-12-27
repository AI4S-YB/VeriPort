//! 项目里写给人看的文档：列出来、读、由研究者修改。给界面的“文档”页用。
//!
//! 能改的只有“移植什么、怎么算对”：契约和里程碑在批准之前能改，规格随时能改。
//! 契约批准之后，重新锁定仍要研究者在终端运行 `veriport relock`：评估方也有一份契约，两边要一起换。
//! 画像、设计记录和报告是各个角色和工具的记录，只能看。
//!
//! 命令行没有对应的子命令：改文档是研究者在界面里做的事，Agent 不能借工具之手去改。

use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::history::{self, Kind};
use crate::markdown::{self, Block};
use crate::project::{self, Project};
use crate::{events, lock, template};

const PROFILE: &str = "veriport/profile.md";
const QUEUE: &str = "decisions/queue.md";
const LEDGER: &str = "veriport/ledger.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// 移植什么，怎么算对。
    Definition,
    /// 背景和理由。
    Notes,
    /// 做的过程和结果。
    Results,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Definition, Group::Notes, Group::Results];

    pub fn label(self) -> &'static str {
        match self {
            Group::Definition => t!("Contract and specs", "契约和规格"),
            Group::Notes => t!("Background and reasons", "背景和理由"),
            Group::Results => t!("Progress and results", "过程和结果"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    Edit,
    /// 随契约锁定了：谁、什么时候批准的。
    Locked { by: String, at: String },
    /// 各个角色和工具的记录。
    Read,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doc {
    /// 相对项目根目录的路径，也是它的编号。
    pub rel: String,
    pub title: String,
    pub group: Group,
    pub access: Access,
    /// 最后一次改动的时间，毫秒。变了就要重读。
    pub modified: u64,
}

impl Doc {
    /// `MM-DD HH:MM`。
    pub fn when(&self) -> String {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(self.modified);
        chrono::DateTime::<chrono::Local>::from(at).format("%m-%d %H:%M").to_string()
    }

    /// 能不能改，为什么。
    pub fn note(&self) -> String {
        match &self.access {
            Access::Edit if self.rel.starts_with("specs/") => t!(
                "You can change this at any time. The acceptance checks still follow the contract.",
                "随时可以改。验收仍以契约为准。"
            )
            .to_string(),
            Access::Edit => t!("You can change this until the contract is approved.", "契约批准之前可以改。").to_string(),
            Access::Locked { by, at } => {
                let at = at.get(..16).unwrap_or(at).replace('T', " ");
                let who = if by == "auto" { tf!("Approved automatically at {at} and locked.", "已于 {at} 自动批准并锁定。") } else { tf!("Approved by {by} at {at} and locked.", "已由 {by} 于 {at} 批准并锁定。") };
                tf!(
                    "{who} To change it, edit the file, run veriport relock --by <name> in a terminal yourself, and update the evaluator's copy. To read the contract before it is locked next time, set \"Contract\" to \"Wait for me\" when starting the task.",
                    "{who}要改的话，由你自己改文件、在终端运行 veriport relock --by <姓名>，并更新评估方的那一份。想在锁定之前先看，下次启动任务时把契约选成“等我批准”。"
                )
            }
            Access::Read => t!("A record kept by the agents and the tool: read only.", "这是各个角色和工具的记录，只能看。").to_string(),
        }
    }
}

/// 打开的一份文档。
#[derive(Debug, Clone)]
pub struct Page {
    pub doc: Doc,
    pub text: String,
    /// 读到的是哪一版，保存时用来发现有没有别人改过。
    pub version: String,
}

impl Page {
    /// 排好版的内容；为空时只能看原文。
    pub fn blocks(&self) -> Option<Vec<Block>> {
        if self.doc.rel.ends_with(".yaml") { markdown::yaml(&self.text) } else { Some(markdown::blocks(&self.text)) }
    }
}

/// 第一个标题；没有就用文件名。
fn heading(rel: &str, text: &str) -> String {
    let title = text.lines().find_map(|line| line.strip_prefix("# ")).map(|line| line.replace(['`', '*'], "").trim().to_string());
    // “Spec: ”这样的前缀在规格这一组里是多余的。
    let title = title.map(|title| title.strip_prefix("Spec: ").map(str::to_string).unwrap_or(title));
    title.filter(|title| !title.is_empty()).unwrap_or_else(|| rel.rsplit('/').next().unwrap_or(rel).trim_end_matches(".md").to_string())
}

/// 一个目录（含子目录）里的 Markdown 文件，不跟着符号链接走。
fn collect(root: &Path, rel: &str, deep: bool, out: &mut Vec<String>) {
    let dir = root.join(rel);
    if !fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = format!("{rel}/{}", entry.file_name().to_string_lossy());
        if kind.is_dir() && deep {
            collect(root, &path, deep, out);
        } else if kind.is_file() && path.ends_with(".md") {
            out.push(path);
        }
    }
}

/// 契约或里程碑还是模板里的空壳。读不懂的不算空：要给人看，才知道哪里写错了。
fn blank(rel: &str, text: &str) -> bool {
    match rel {
        project::CONTRACT => project::parse_contract(text).is_ok_and(|contract| contract.reference.name.is_empty()),
        project::MILESTONES => project::parse_milestones(text).is_ok_and(|milestones| milestones.is_empty()),
        _ => template::file_text(rel).is_some_and(|original| original == text) || text.trim().is_empty(),
    }
}

/// 已经写出来的全部文档，按该读的先后。
pub fn list(project: &Project) -> Vec<Doc> {
    let access = match lock::load(project).map(|lock| lock.contract) {
        Ok(Some(contract)) => Access::Locked { by: contract.approved_by, at: contract.approved_at },
        Ok(None) => Access::Edit,
        // 锁文件损坏时按已锁定处理，同 `lock::is_locked`。
        Err(_) => Access::Locked { by: "?".into(), at: "?".into() },
    };
    let (mut specs, mut decisions) = (Vec::new(), Vec::new());
    collect(&project.root, "specs", true, &mut specs);
    collect(&project.root, "decisions", false, &mut decisions);
    specs.sort();
    decisions.retain(|rel| rel != QUEUE && !rel.ends_with("/README.md"));
    decisions.sort();

    let mut wanted: Vec<(String, Group, Access)> = [project::CONTRACT, project::MILESTONES].map(|rel| (rel.to_string(), Group::Definition, access.clone())).into();
    wanted.extend(specs.into_iter().map(|rel| (rel, Group::Definition, Access::Edit)));
    wanted.extend([PROFILE, QUEUE].map(str::to_string).into_iter().chain(decisions).map(|rel| (rel, Group::Notes, Access::Read)));
    wanted.extend([project::REPORT, LEDGER, "validation/holdout-request.md", "benchmarks/DIAGNOSIS.md"].map(|rel| (rel.to_string(), Group::Results, Access::Read)));

    let mut docs = Vec::new();
    for (rel, group, access) in wanted {
        let Some(meta) = fs::symlink_metadata(project.path(&rel)).ok().filter(|meta| meta.is_file()) else { continue };
        let text = fs::read(project.path(&rel)).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default();
        if blank(&rel, &text) {
            continue;
        }
        let title = match rel.as_str() {
            project::CONTRACT => t!("Contract", "契约").to_string(),
            project::MILESTONES => t!("Milestones", "里程碑").to_string(),
            PROFILE => t!("Profile of the reference software", "参考软件的画像").to_string(),
            QUEUE => t!("Questions for you", "待裁决事项").to_string(),
            LEDGER => t!("Ledger", "工作记录").to_string(),
            project::REPORT => t!("Report", "报告").to_string(),
            "validation/holdout-request.md" => t!("Holdout data needed", "需要的留出数据").to_string(),
            "benchmarks/DIAGNOSIS.md" => t!("Performance diagnosis", "性能诊断").to_string(),
            "specs/README.md" => t!("Index of the specs", "规格目录").to_string(),
            _ => heading(&rel, &text),
        };
        let modified = meta.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |since| since.as_millis() as u64);
        docs.push(Doc { rel, title, group, access, modified });
    }
    docs
}

/// 只能打开列表里有的，所以路径指不到项目外面去。
pub fn read(project: &Project, rel: &str) -> Result<Page> {
    let Some(doc) = list(project).into_iter().find(|doc| doc.rel == rel) else {
        bail!("{}", tf!("there is no document {rel} in this project", "这个项目里没有文档 {rel}"));
    };
    let path = project.path(rel);
    let bytes = fs::read(&path).with_context(|| tf!("cannot read {rel}", "无法读取 {rel}"))?;
    let version = lock::hash_bytes(&bytes);
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        // 有认不出的字节时存回去会弄坏它，所以只能看。
        Err(error) => return Ok(Page { doc: Doc { access: Access::Read, ..doc }, text: String::from_utf8_lossy(error.as_bytes()).into_owned(), version }),
    };
    Ok(Page { doc, text, version })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    Done,
    /// 和原来一样，什么也没做。
    Same,
    /// 打开之后文件又变了，没有保存。
    Conflict,
}

/// 契约和里程碑要读得懂才能存：写坏了，正在进行的流程会停下。
fn validate(rel: &str, text: &str) -> Result<()> {
    match rel {
        project::CONTRACT => project::parse_contract(text).map(drop),
        project::MILESTONES => project::parse_milestones(text).and_then(project::order).map(drop),
        _ => Ok(()),
    }
}

/// 保存研究者的修改。`version` 是打开时读到的那一版。改之前和改之后的内容都留在历史里。
/// 只由界面调用，见模块说明。
pub fn save(project: &Project, rel: &str, version: &str, text: &str) -> Result<Saved> {
    let _alone = project.exclusive("documents")?;
    let page = read(project, rel)?;
    if page.doc.access != Access::Edit {
        bail!("{}", tf!("{rel} cannot be changed here. {}", "{rel} 不能在这里改。{}", page.doc.note()));
    }
    // 输入框只用 \n 换行；原来的换行方式和结尾的空行照旧。
    let mut text = text.replace("\r\n", "\n");
    if page.text.ends_with('\n') && !text.ends_with('\n') {
        text.push('\n');
    }
    if page.text.contains("\r\n") {
        text = text.replace('\n', "\r\n");
    }
    if text == page.text {
        return Ok(Saved::Same);
    }
    if page.version != version {
        return Ok(Saved::Conflict);
    }
    if text.trim().is_empty() {
        bail!("{}", t!("the document would be empty", "文档不能是空的"));
    }
    validate(rel, &text)?;
    // 现在的内容还没有快照时先存一份，改坏了找得回来。
    if history::unsaved(project).ok().flatten().is_none_or(|changes| changes.iter().any(|change| change.path == rel)) {
        history::record(project, Kind::BeforeEdit, rel, None);
    }
    let path = project.path(rel);
    let draft = path.with_file_name(format!(".veriport-{}", project::unique()));
    let written = fs::write(&draft, &text).and_then(|_| fs::rename(&draft, &path));
    if written.is_err() {
        let _ = fs::remove_file(&draft);
    }
    written.with_context(|| tf!("cannot write {rel}", "无法写入 {rel}"))?;
    events::record_as(project, "terminal", "edit", tf!("Researcher changed {rel}", "研究者修改了 {rel}"), page.doc.title, None);
    history::record(project, Kind::Edit, rel, None);
    Ok(Saved::Done)
}

/// 改完之后对监督者说的话：运行不会自己发现文档变了。
pub fn tell(changed: &[String]) -> String {
    let files = changed.join(t!(", ", "、"));
    tf!(
        "I changed {files}. Read it again and go on from the new content: bring it into the open branches (veriport branch update) and the shadow copy if there is one, and have the roles concerned revise work that no longer matches.",
        "我改了 {files}。请重新读一遍，按新的内容接着做：已经开着的分支用 veriport branch update 带进去，有对照副本的话也同步过去；已经做好的部分和它不一致的，交给相应的角色修改。"
    )
}

/// 请 Agent 来改时，话的开头。
pub fn ask(rel: &str) -> String {
    tf!("About {rel}: ", "关于 {rel}：")
}
