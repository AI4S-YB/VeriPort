//! 任务管理页里一轮的总结：怎么了、学到了什么、下一轮建议做什么，以及从这一轮接着启动下一轮。

use std::collections::{BTreeMap, HashSet};

use gpui::SharedString;
use veriport_core::retro::{self as core, Retro};

use crate::*;

#[derive(Default)]
pub struct Reviews {
    /// 已经结束的运行（按编号）的总结。
    written: BTreeMap<String, Retro>,
    /// 正在写总结的运行：自动写的和从这里点的都算。
    writing: HashSet<String>,
    /// 从这里点的、还没有回来的。
    asked: HashSet<String>,
    rounds: BTreeMap<String, usize>,
}

impl Reviews {
    pub fn round(&self, id: &str) -> usize {
        self.rounds.get(id).copied().unwrap_or(1)
    }

    pub fn ready(&self, id: &str) -> bool {
        self.written.get(id).is_some_and(Retro::ready)
    }
}

impl Dashboard {
    /// 和运行列表一起刷新，显示时不再读文件。
    pub fn read_reviews(&mut self) {
        let all = launch::list(&self.workdir);
        self.reviews.rounds = all.iter().map(|run| (run.id.clone(), core::round(&all, run))).collect();
        let ended = || self.runs.iter().filter(|(_, state, ..)| *state != State::Running).map(|(run, ..)| run);
        self.reviews.written = ended().filter_map(|run| Some((run.id.clone(), Retro::of(run)?))).collect();
        self.reviews.writing = ended().filter(|run| core::writing(run)).map(|run| run.id.clone()).collect();
    }

    fn write_review(&mut self, run: &Run, cx: &mut Context<Self>) {
        if !self.reviews.asked.insert(run.id.clone()) {
            return;
        }
        let run = run.clone();
        cx.spawn(async move |this, cx| {
            let id = run.id.clone();
            // 没写成的原因记在总结里，刷新后就看得到。
            let _ = cx.background_executor().spawn(async move { core::write(&run) }).await;
            let _ = this.update(cx, |this, cx| {
                this.reviews.asked.remove(&id);
                this.read_reviews();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 从这一轮接着做：把建议的任务填进启动页，研究者看过、改过再启动。
    fn next_round(&mut self, run: &Run, cx: &mut Context<Self>) {
        let request = self.reviews.written.get(&run.id).filter(|retro| retro.ready()).map_or(&run.config.request, |retro| &retro.prompt).clone();
        self.request_input.update(cx, |input, cx| input.set_text(&request, cx));
        self.config.request = request;
        self.config.after = run.id.clone();
        self.new_task = true;
        self.tab = Tab::Launch;
        self.notice.clear();
        cx.notify();
    }

    fn review_button(&self, id: String, label: &'static str, run: &Run, cx: &mut Context<Self>) -> Stateful<Div> {
        let run = run.clone();
        quiet(SharedString::from(id), label).on_click(cx.listener(move |this, _, _, cx| this.write_review(&run, cx)))
    }

    /// 任务行上的按钮；有了总结之后，按钮在总结下面。
    pub fn review_buttons(&self, run: &Run, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        if self.reviews.ready(&run.id) {
            return Vec::new();
        }
        let busy = self.reviews.writing.contains(&run.id) || self.reviews.asked.contains(&run.id);
        let mut buttons = Vec::new();
        if !busy && core::problem(run).is_empty() {
            buttons.push(self.review_button(format!("review-{}", run.id), t!("Review", "总结"), run, cx));
        }
        let next = run.clone();
        buttons.push(quiet(SharedString::from(format!("next-{}", run.id)), t!("Next round", "下一轮")).on_click(cx.listener(move |this, _, _, cx| this.next_round(&next, cx))));
        buttons
    }

    /// 展开在任务下面的总结。
    pub fn review_card(&self, run: &Run, cx: &mut Context<Self>) -> Option<Div> {
        if self.reviews.writing.contains(&run.id) || self.reviews.asked.contains(&run.id) {
            return Some(muted(t!("Writing the review of this round; this takes a few minutes…", "正在写这一轮的总结，要几分钟…")));
        }
        let retro = self.reviews.written.get(&run.id)?;
        let failed = (!retro.problem.is_empty()).then(|| note(tf!("The review could not be written: {}", "总结没有写成：{}", retro.problem), AMBER));
        if !retro.ready() {
            return failed;
        }
        let strong = |text: String| div().font_weight(FontWeight::SEMIBOLD).child(text);
        let list = |name: &'static str, items: &[String]| {
            (!items.is_empty()).then(|| div().flex().flex_col().gap(px(2.)).child(strong(name.to_string())).children(items.iter().map(|item| div().flex().gap_2().child(div().flex_none().child("·")).child(div().flex_1().min_w_0().child(item.clone())))))
        };
        let key = format!("review-{}", run.id);
        let open = self.opened.contains(&key);
        // 已经接着做了下一轮的，这份总结用过了，按钮不再抢眼。
        let followed = self.runs.iter().map(|(run, ..)| run).find(|later| later.config.after == run.id).map(|later| self.reviews.round(&later.id));
        let (next, prompt) = (run.clone(), retro.prompt.clone());
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .child(strong(t!("Review", "总结").to_string()))
            .child(badge(tf!("Next round: {}", "下一轮：{}", retro.direction.label()), GRAY))
            .children(followed.map(|round| badge(tf!("Continued in round {round}", "已接着做第 {round} 轮"), BLUE)))
            .child(div().flex_1())
            .child(quiet(SharedString::from(key.clone()), if open { t!("Show less", "收起") } else { t!("Read it all", "看全文") }).on_click(cx.listener(move |this, _, _, cx| {
                if !this.opened.remove(&key) {
                    this.opened.insert(key.clone());
                }
                cx.notify();
            })));
        let block = div().mt_1().px_3().py_2().flex().flex_col().gap_1().rounded(px(8.)).bg(rgb(BG)).child(head);
        let use_it = pill(SharedString::from(format!("use-{}", run.id)), t!("Use this request for the next round", "用这个任务做下一轮"), followed.is_none())
            .on_click(cx.listener(move |this, _, _, cx| this.next_round(&next, cx)));
        if !open {
            return Some(
                block
                    .child(clamped(div(), 2).mr_3().text_color(rgb(GRAY)).child(retro.summary.clone()))
                    .children(failed)
                    .children(followed.is_none().then(|| div().flex().pt_1().pb_1().child(use_it))),
            );
        }
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(use_it)
            .child(quiet(SharedString::from(format!("copy-{}", run.id)), t!("Copy the request", "复制任务")).on_click(cx.listener(move |_, _, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(prompt.clone())))))
            .children(core::problem(run).is_empty().then(|| self.review_button(format!("again-{}", run.id), t!("Write it again", "重新总结"), run, cx)));
        Some(
            block
                .gap_3()
                .pb_3()
                .child(div().child(retro.summary.clone()))
                .children(list(t!("Learned", "经验"), &retro.lessons))
                .child(div().flex().flex_col().gap(px(2.)).child(strong(t!("Why", "为什么这样建议").to_string())).child(div().child(retro.why.clone())))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(strong(t!("Suggested request", "建议的任务").to_string()))
                        .child(div().p_3().rounded(px(6.)).bg(rgb(CARD)).border_1().border_color(rgb(BORDER)).child(retro.prompt.clone())),
                )
                .children(list(t!("Left for later rounds", "留给后面几轮"), &retro.later))
                .children(failed)
                .child(buttons)
                .child(muted(tf!("Written by {} from the log, {}. It does not count toward the verdict.", "{} 根据记录写成，{}。不影响结论。", retro.model, retro.at))),
        )
    }

    /// 启动页顶上的说明：这一次是接着哪一轮做的。输入框只有一行，建议的任务在这里完整显示。
    pub fn round_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let previous = self.config.after.as_str();
        if previous.is_empty() {
            return None;
        }
        Some(
            div()
                .p_3()
                .flex()
                .items_start()
                .gap_3()
                .rounded(px(8.))
                .bg(rgb(BG))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(tf!("Round {}", "第 {} 轮", self.reviews.round(previous) + 1)))
                        .child(div().child(self.config.request.clone()))
                        .child(muted(t!(
                            "Continues the previous task. The new supervisor gets a handoff: how far it got, what was learned, what is still open. Change the request below as you like.",
                            "接着之前的任务做。新的监督者会收到一份交接：上一轮做到哪里、学到了什么、还有什么没解决。任务可以在下面随意改。"
                        ))),
                )
                .child(pill("round-cancel", t!("Start from scratch instead", "不接了，从头开始"), false).on_click(cx.listener(|this, _, _, cx| {
                    this.config.after.clear();
                    cx.notify();
                }))),
        )
    }
}
