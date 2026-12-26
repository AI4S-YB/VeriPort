//! 任务管理页里的删除面板：先列出任务留下了什么、各占多大，选好再移到废纸篓。

use std::collections::HashSet;

use gpui::SharedString;
use veriport_core::tidy::{self as core, Plan, Port};

use crate::*;

/// 正在问要不要删的那个任务。
struct Asking {
    id: String,
    /// 留下了什么；还在统计时为空。
    plan: Option<Plan>,
    /// 选中要一起删的项目。默认一个都不选。
    chosen: HashSet<PathBuf>,
    working: bool,
}

#[derive(Default)]
pub struct Removal {
    asking: Option<Asking>,
    /// 上一次删除或清理的结果。
    outcome: Option<Result<String, String>>,
}

impl Dashboard {
    fn removing(&self) -> bool {
        self.removal.asking.as_ref().is_some_and(|asking| asking.working)
    }

    /// 任务行上的“删除…”：展开或收起面板。
    pub fn remove_button(&self, run: &Run, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = run.id.clone();
        pill(SharedString::from(format!("remove-{id}")), t!("Delete…", "删除…"), false).on_click(cx.listener(move |this, _, _, cx| {
            if this.removing() {
                return;
            }
            this.removal.outcome = None;
            if this.removal.asking.as_ref().is_some_and(|asking| asking.id == id) {
                this.removal.asking = None;
                return cx.notify();
            }
            this.ask_removal(id.clone(), cx);
        }))
    }

    /// 统计大小要走遍文件夹，放在后台。
    fn ask_removal(&mut self, id: String, cx: &mut Context<Self>) {
        self.removal.asking = Some(Asking { id: id.clone(), plan: None, chosen: HashSet::new(), working: false });
        let workdir = self.workdir.clone();
        cx.spawn(async move |this, cx| {
            let wanted = id.clone();
            let plan = cx.background_executor().spawn(async move { core::plan(&workdir, &id) }).await;
            let _ = this.update(cx, |this, cx| {
                let Some(asking) = this.removal.asking.as_mut().filter(|asking| asking.id == wanted) else { return };
                match plan {
                    Ok(plan) => asking.plan = Some(plan),
                    Err(error) => {
                        this.removal.asking = None;
                        this.removal.outcome = Some(Err(format!("{error:#}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 真的动手。`clean` 只清构建缓存，否则删任务和选中的项目。
    fn remove(&mut self, clean: bool, cx: &mut Context<Self>) {
        let Some(asking) = self.removal.asking.as_mut().filter(|asking| !asking.working && asking.plan.is_some()) else { return };
        asking.working = true;
        let (id, workdir) = (asking.id.clone(), self.workdir.clone());
        let chosen: Vec<PathBuf> = asking.chosen.iter().cloned().collect();
        cx.spawn(async move |this, cx| {
            let (target, from) = (id.clone(), workdir.clone());
            let done = cx.background_executor().spawn(async move { if clean { core::clean(&workdir, &id) } else { core::delete(&workdir, &id, &chosen) } }).await;
            let _ = this.update(cx, |this, cx| {
                this.removal.asking = None;
                this.removal.outcome = Some(match done {
                    Ok(bytes) if clean => Ok(tf!("Build cache deleted, {} freed", "已清掉构建缓存，腾出 {}", core::size_text(bytes))),
                    Ok(bytes) => Ok(tf!("Moved to the trash ({})", "已移到废纸篓（{}）", core::size_text(bytes))),
                    Err(error) => Err(format!("{error:#}")),
                });
                // 删的时候换了工作目录：现在显示的已经是别处的东西。
                if this.workdir == from {
                    if this.terminal.target == Some(terminal::Target::Run(target)) {
                        this.terminal = terminal::Terminal::new();
                    }
                    if !this.dir.is_dir() {
                        this.dir = launch::projects(&this.workdir).into_iter().next().unwrap_or_else(|| this.workdir.clone());
                        this.desk.clear();
                        this.check = None;
                    }
                    this.refresh(false);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn removal_outcome(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (ok, text) = match self.removal.outcome.as_ref()? {
            Ok(text) => (true, text),
            Err(text) => (false, text),
        };
        Some(card().flex_row().items_center().gap_3().child(mark(Some(ok))).child(div().flex_1().min_w_0().child(text.clone())).child(
            pill("removal-close", t!("Close", "关闭"), false).on_click(cx.listener(|this, _, _, cx| {
                this.removal.outcome = None;
                cx.notify();
            })),
        ))
    }

    fn port_choice(&self, index: usize, port: &Port, chosen: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let problem = port.problem();
        let free = problem.is_empty();
        let root = port.root.clone();
        let name = |path: &std::path::Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let parts = port.folders.iter().skip(1).map(|folder| tf!("{} ({}, {})", "{}（{}，{}）", name(&folder.path), folder.part.label(), core::size_text(folder.bytes))).collect::<Vec<_>>();
        div()
            .id(("remove-port", index))
            .flex()
            .items_start()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .mt(px(2.))
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if chosen { TEXT } else { FAINT }))
                    .bg(rgb(if chosen { TEXT } else if free { CARD } else { FIELD }))
                    .text_xs()
                    .text_color(rgb(CARD))
                    .children(chosen.then_some("✓")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().flex().items_center().gap_2().child(tf!("Project folder {}", "项目文件夹 {}", name(&port.root))).child(muted(core::size_text(port.bytes()))))
                    .child(mono(short_path(&port.root)).text_color(rgb(MUTED)))
                    .children((!parts.is_empty()).then(|| muted(tf!("together with {}", "连同 {}", parts.join(t!(", ", "、"))))))
                    .children((!port.others.is_empty()).then(|| note(tf!("Another task also worked on it: {}", "另有任务也做过它：{}", port.others.join(t!("; ", "；"))), AMBER)))
                    .children((!free).then(|| note(tf!("Cannot be deleted: {problem}", "不能删：{problem}"), AMBER))),
            )
            .when(free, |this| {
                this.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(asking) = this.removal.asking.as_mut().filter(|asking| !asking.working) {
                        if !asking.chosen.remove(&root) {
                            asking.chosen.insert(root.clone());
                        }
                        cx.notify();
                    }
                }))
            })
    }

    /// 展开在任务下面的面板。
    pub fn removal_card(&self, run: &Run, cx: &mut Context<Self>) -> Option<Div> {
        let asking = self.removal.asking.as_ref().filter(|asking| asking.id == run.id)?;
        let panel = div().mt_1().p_3().flex().flex_col().gap_3().rounded(px(8.)).bg(rgb(BG)).border_1().border_color(rgb(BORDER));
        let Some(plan) = &asking.plan else {
            return Some(panel.child(muted(t!("Adding up what this task left behind…", "正在统计这个任务留下的文件…"))));
        };
        let ready = !asking.working;
        let cache = plan.cache();
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(
                primary("remove-confirm", if asking.working { t!("Working…", "正在处理…") } else if asking.chosen.is_empty() { t!("Move the record to the trash", "把记录移到废纸篓") } else { t!("Move the record and folders to the trash", "把记录和文件夹移到废纸篓") }, ready)
                    .when(ready, |this| this.on_click(cx.listener(|this, _, _, cx| this.remove(false, cx)))),
            )
            .children((ready && cache > 0).then(|| {
                pill("remove-cache", tf!("Only delete the build cache ({})", "只清构建缓存（{}）", core::size_text(cache)), false).on_click(cx.listener(|this, _, _, cx| this.remove(true, cx)))
            }))
            .children(ready.then(|| {
                pill("remove-cancel", t!("Cancel", "取消"), false).on_click(cx.listener(|this, _, _, cx| {
                    this.removal.asking = None;
                    cx.notify();
                }))
            }));
        Some(
            panel
                .child(tf!("The task's record and conversations ({}, runs: {}) are deleted. Choose what else goes:", "会删掉这个任务的记录和会话（{}，共运行 {} 次）。要一起删的文件夹，请自己勾选：", core::size_text(plan.records), plan.attempts))
                .children(plan.ports.iter().enumerate().map(|(index, port)| self.port_choice(index, port, asking.chosen.contains(&port.root), cx)))
                .children(plan.ports.is_empty().then(|| muted(t!("No project folder of this task was found.", "没有找到这个任务的项目文件夹。"))))
                .child(muted(t!(
                    "Everything goes to the trash and can be put back. Hold-out data on the evaluator's side is not touched. The build cache is deleted for good, compiled programs included; compiling again brings it back.",
                    "都移到废纸篓，可以找回。评估方那边的留出数据不动。构建缓存是直接删除的，编译好的程序也在里面，重新编译就有。"
                )))
                .children(plan.ports.iter().any(|port| !asking.chosen.contains(&port.root)).then(|| note(t!("Folders left unticked stay on disk. Once the record is gone they can no longer be deleted from here.", "没有勾选的文件夹会留在磁盘上。记录删掉以后，就不能再从这里删它们了。"), AMBER)))
                .child(buttons),
        )
    }
}
