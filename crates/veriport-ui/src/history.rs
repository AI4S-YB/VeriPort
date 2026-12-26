//! “历史”页：工具存下的各个版本、每一版改了哪些文件，以及退回到其中一版。
//!
//! 读历史要运行 git，放在后台做；最新的快照没变就不重读。退回分两步：先列出会动什么，再确认。

use std::collections::HashSet;

use gpui::SharedString;
use veriport_core::history::{self as core, Change, Edit, Kind, Rollback, Snapshot};

use crate::*;

/// 最多列多少个版本、每版最多列多少个文件。
const SNAPSHOTS: usize = 200;
const FILES: usize = 200;

/// 要退回到哪一版。
struct Back {
    id: String,
    /// 会动什么；还在比较时为空。
    plan: Option<Rollback>,
    working: bool,
}

/// 从项目里读到的。
struct Read {
    dir: PathBuf,
    latest: Option<String>,
    snapshots: Vec<Snapshot>,
    /// 最新的版本之后改了什么；还没有版本时为空。
    unsaved: Option<Vec<Change>>,
    problem: String,
}

#[derive(Default)]
pub struct Past {
    read: Option<Read>,
    loading: bool,
    open: HashSet<String>,
    back: Option<Back>,
    /// 上一次退回的结果，和它说的是哪个项目。
    outcome: Option<(PathBuf, Result<String, String>)>,
}

fn read(dir: PathBuf) -> Read {
    let found = Project::discover(&dir).and_then(|project| {
        let latest = core::latest(&project);
        Ok((latest, core::list(&project, SNAPSHOTS)?, core::unsaved(&project)?))
    });
    match found {
        Ok((latest, snapshots, unsaved)) => Read { dir, latest, snapshots, unsaved, problem: String::new() },
        Err(error) => Read { dir, latest: None, snapshots: Vec::new(), unsaved: None, problem: format!("{error:#}") },
    }
}

fn color(snapshot: &Snapshot) -> u32 {
    match (&snapshot.result, snapshot.kind) {
        (Some(result), _) if result.ok() => GREEN,
        (Some(_), _) => RED,
        (None, Kind::Milestone) => GREEN,
        (None, Kind::Rollback | Kind::BeforeRollback) => AMBER,
        _ => GRAY,
    }
}

fn files(changes: &[Change]) -> Option<Div> {
    if changes.is_empty() {
        return None;
    }
    let row = |change: &Change| {
        let color = match change.edit {
            Edit::Added => GREEN,
            Edit::Modified => AMBER,
            Edit::Deleted => RED,
        };
        div()
            .flex()
            .gap_3()
            .child(div().flex_none().w(px(10.)).text_color(rgb(color)).child(change.mark()))
            .child(div().flex_1().min_w_0().when(!change.implementation, |this| this.text_color(rgb(MUTED))).child(change.path.clone()))
            .child(div().flex_none().text_color(rgb(MUTED)).child(change.lines_text()))
    };
    let more = changes.len().saturating_sub(FILES);
    Some(
        div()
            .w_full()
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .rounded(px(7.))
            .bg(rgb(BG))
            .text_xs()
            .font_family(MONO)
            .children(changes.iter().take(FILES).map(row))
            .children((more > 0).then(|| muted(tf!("and {more} more; veriport history <id> lists them all", "另有 {more} 个，用 veriport history <编号> 查看全部")))),
    )
}

impl Past {
    /// 换了语言：上一次的结果是按旧语言写的，没法重新生成。
    pub fn relabel(&mut self) {
        self.outcome = None;
    }
}

impl Dashboard {
    /// 重读历史。`force` 时即使没有新版本也读：没存下的改动要重新比较。
    pub fn read_history(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.tab != Tab::History || self.past.loading {
            return;
        }
        let latest = Project::discover(&self.dir).ok().and_then(|project| core::latest(&project));
        if !force && self.past.read.as_ref().is_some_and(|read| read.dir == self.dir && read.latest == latest) {
            return;
        }
        if self.past.read.as_ref().is_some_and(|read| read.dir != self.dir) {
            (self.past.read, self.past.back) = (None, None);
        }
        self.past.loading = true;
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { read(dir) }).await;
            let _ = this.update(cx, |this, cx| {
                this.past.loading = false;
                // 读的时候换了项目：下一次刷新会读新的那个。
                if found.dir == this.dir {
                    this.past.read = Some(found);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 先看退回会动什么。
    fn ask_back(&mut self, id: String, cx: &mut Context<Self>) {
        if self.past.back.as_ref().is_some_and(|back| back.working) {
            return;
        }
        if self.past.back.as_ref().is_some_and(|back| back.id == id) {
            self.past.back = None;
            return cx.notify();
        }
        self.past.back = Some(Back { id: id.clone(), plan: None, working: false });
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let (shown, wanted) = (dir.clone(), id.clone());
            let plan = cx.background_executor().spawn(async move { Project::discover(&dir).and_then(|project| core::preview(&project, &id)) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.dir != shown || this.past.back.as_ref().is_none_or(|back| back.id != wanted) {
                    return;
                }
                match plan {
                    Ok(plan) => this.past.back = Some(Back { id: wanted, plan: Some(plan), working: false }),
                    Err(error) => {
                        this.past.back = None;
                        this.past.outcome = Some((shown, Err(format!("{error:#}"))));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        let Some(back) = self.past.back.as_mut().filter(|back| !back.working && back.plan.is_some()) else { return };
        back.working = true;
        let (dir, id) = (self.dir.clone(), back.id.clone());
        cx.spawn(async move |this, cx| {
            let shown = dir.clone();
            let done = cx.background_executor().spawn(async move { Project::discover(&dir).and_then(|project| core::rollback(&project, "terminal", &id)) }).await;
            let _ = this.update(cx, |this, cx| {
                this.past.back = None;
                this.past.outcome = Some((shown, done.map(|done| tf!("Rolled back to: {}", "已退回到：{}", done.summary())).map_err(|error| tf!("Not rolled back: {error:#}", "没有退回：{error:#}"))));
                this.refresh(true);
                this.read_history(true, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn back_card(&self, back: &Back, cx: &mut Context<Self>) -> Div {
        let close = |label: &'static str, cx: &mut Context<Self>| {
            pill("back-cancel", label, false).on_click(cx.listener(|this, _, _, cx| {
                if this.past.back.as_ref().is_some_and(|back| !back.working) {
                    this.past.back = None;
                    cx.notify();
                }
            }))
        };
        let Some(plan) = &back.plan else {
            return muted(t!("Comparing with the files as they are now…", "正在和现在的文件比较…"));
        };
        if plan.changes.is_empty() {
            let same = muted(t!("The implementation is already the same as in this version.", "实现已经和这个版本一样。"));
            return div().flex().items_center().gap_3().child(same.flex_1()).child(close(t!("Close", "关闭"), cx));
        }
        let ready = !back.working;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(tf!("Going back would change these implementation files ({}):", "退回会改动 {} 个实现文件：", plan.changes.len())))
            .children(files(&plan.changes))
            .children((!plan.withdrawn.is_empty()).then(|| note(tf!("Milestones that would no longer count as passed: {}", "不再算通过的里程碑：{}", plan.withdrawn.join(t!(", ", "、"))), AMBER)))
            .child(muted(t!(
                "The acceptance criteria, your decisions, the findings and the event log stay as they are now. The code has to be evaluated again. The current state is saved first, so you can come back to it.",
                "验收标准、你的决定、发现记录和事件日志保持现在的样子。代码要重新评估。现在的样子会先存一份，之后可以再回来。"
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        primary("back-confirm", if ready { t!("Yes, go back to this version", "确定，退回到这一版") } else { t!("Rolling back…", "正在退回…") }, ready)
                            .when(ready, |this| this.on_click(cx.listener(|this, _, _, cx| this.go_back(cx)))),
                    )
                    .child(close(t!("Cancel", "取消"), cx)),
            )
    }

    fn version_row(&self, index: usize, snapshot: &Snapshot, offer: bool, cx: &mut Context<Self>) -> Div {
        let open = self.past.open.contains(&snapshot.id);
        let back = self.past.back.as_ref().filter(|back| back.id == snapshot.id);
        let mut about = snapshot.changes_text();
        if snapshot.skipped > 0 {
            about += &tf!("; large files not saved: {}", "；{} 个大文件没有存", snapshot.skipped);
        }
        let shown = snapshot.id.clone();
        let show = pill(SharedString::from(format!("files-{}", snapshot.id)), if open { t!("Hide files", "收起文件") } else { t!("Files", "看文件") }, false).on_click(cx.listener(move |this, _, _, cx| {
            if !this.past.open.remove(&shown) {
                this.past.open.insert(shown.clone());
            }
            cx.notify();
        }));
        let wanted = snapshot.id.clone();
        let roll = pill(SharedString::from(format!("back-{}", snapshot.id)), t!("Roll back to this version", "退回到这一版"), false).on_click(cx.listener(move |this, _, _, cx| this.ask_back(wanted.clone(), cx)));
        let top = div()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .child(mono(core::short(&snapshot.id).to_string()).flex_none().text_color(rgb(MUTED)))
            .child(muted(snapshot.when()).flex_none().w(px(76.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().flex().items_center().gap_2().child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(color(snapshot)))).child(div().min_w_0().font_weight(FontWeight::SEMIBOLD).child(snapshot.title())))
                    .child(muted(about)),
            )
            .children((!snapshot.changes.is_empty()).then_some(show))
            .children(offer.then_some(roll));
        line(index == 0).flex_col().items_start().child(top).children(open.then(|| files(&snapshot.changes)).flatten()).children(back.map(|back| self.back_card(back, cx).w_full()))
    }

    pub fn history_page(&self, cx: &mut Context<Self>) -> Div {
        let head = title(
            t!("History", "历史"),
            t!(
                "VeriPort saves the project at every evaluation, passed milestone and approval. You can go back to any of these versions; agents cannot.",
                "每次评估、里程碑通过和批准契约时，VeriPort 都会存一份项目。你可以退回到其中任何一版，Agent 不能。"
            ),
        );
        let refresh = pill("history-refresh", t!("Refresh", "刷新"), false).on_click(cx.listener(|this, _, _, cx| this.read_history(true, cx)));
        let page = div().flex().flex_col().gap_4().child(div().flex().items_start().gap_4().child(head.flex_1()).child(refresh));
        let page = page.children(self.past.outcome.as_ref().filter(|(dir, _)| *dir == self.dir).map(|(_, outcome)| {
            let (ok, text) = match outcome {
                Ok(text) => (true, text),
                Err(text) => (false, text),
            };
            card()
                .flex_row()
                .items_center()
                .gap_3()
                .child(mark(Some(ok)))
                .child(div().flex_1().min_w_0().child(text.clone()).children(ok.then(|| muted(t!("No evaluation covers this code yet.", "现在还没有针对这份代码的评估。")))))
                .child(pill("outcome-close", t!("Close", "关闭"), false).on_click(cx.listener(|this, _, _, cx| {
                    this.past.outcome = None;
                    cx.notify();
                })))
        }));
        let Some(read) = self.past.read.as_ref().filter(|read| read.dir == self.dir) else {
            return page.child(muted(t!("Reading…", "正在读取…")));
        };
        if !read.problem.is_empty() {
            return page.child(card().flex_row().items_center().gap_3().child(mark(Some(false))).child(div().flex_1().min_w_0().child(read.problem.clone())));
        }
        let Some(unsaved) = read.unsaved.as_ref().filter(|_| !read.snapshots.is_empty()) else {
            return page.child(
                card()
                    .items_center()
                    .gap_3()
                    .py(px(56.))
                    .child(heading(t!("No versions yet", "还没有版本")))
                    .child(muted(t!("The next evaluation saves the first one.", "下一次评估会存下第一份。"))),
            );
        };
        let busy = self.live_run().is_some();
        let edited = unsaved.iter().any(|change| change.implementation);
        let mut list = panel();
        for (index, snapshot) in read.snapshots.iter().enumerate() {
            list = list.child(self.version_row(index, snapshot, !busy && (index > 0 || edited), cx));
        }
        page.child(
            card()
                .child(div().flex().items_center().gap_2().child(heading(t!("Since the last version", "最新版本之后"))).child(muted(core::changes_text(unsaved))))
                .children(files(unsaved)),
        )
        .children(busy.then(|| note(t!("A run is working on this project. Stop it before going back to an earlier version.", "有一次运行正在做这个项目，先停下它，才能退回。"), AMBER)))
        .child(list)
    }
}
