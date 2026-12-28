//! 总览：结论和原因在最上面，然后是数字、里程碑、发现记录和其他证据。
//!
//! 发现记录常有上百条，其中多数是同一项检查在不同用例上没有通过。所以先归在一起，一组一行，点开才逐条列出。

use std::collections::BTreeMap;

use gpui::SharedString;
use veriport_core::eval::CheckResult;
use veriport_core::findings::{self as core, Cluster, Section};

use crate::*;

/// 五层验证下面最多列几类未通过的检查。
const FAILED_KINDS: usize = 6;
/// 点开一类检查，最多逐条列多少项。
const FAILED_LISTED: usize = 40;

fn verdict_color(verdict: Verdict) -> u32 {
    match verdict {
        Verdict::MeetsContract => GREEN,
        Verdict::NotMet => AMBER,
        Verdict::Tampered => RED,
        Verdict::NotApproved => GRAY,
        Verdict::NotRecommended => AMBER,
        Verdict::Declined => GRAY,
    }
}

fn status_color(status: &str) -> u32 {
    match status {
        "passed" => GREEN,
        "in_progress" => AMBER,
        "merged" => BLUE,
        "blocked" => RED,
        _ => GRAY,
    }
}

fn section_color(section: &Section) -> u32 {
    match section.class {
        _ if section.waiting => AMBER,
        Class::Bug | Class::Untriaged => RED,
        Class::Optimization | Class::Uncovered => AMBER,
        _ => GRAY,
    }
}

/// 结论是这一页最重要的一句话；没有达标时，原因紧跟在下面。短的原因排两列，长的各占一行。
fn verdict(s: &Summary) -> Div {
    const SHORT: usize = 68;
    // 一个汉字和两个字母差不多宽。
    let width = |text: &str| text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<usize>();
    let color = verdict_color(s.verdict);
    let (short, long): (Vec<&String>, Vec<&String>) = s.blockers.iter().partition(|text| width(text) <= SHORT);
    let reason = |text: &String| {
        div().flex().items_start().gap_2().min_w_0().child(div().flex_none().mt(px(7.)).size(px(5.)).rounded_full().bg(rgb(color))).child(div().flex_1().min_w_0().child(text.clone()))
    };
    panel()
        .overflow_hidden()
        .child(
            div()
                .px_4()
                .py_3()
                .bg(rgb(cast::tint(color, 0.12)))
                .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).text_color(rgb(color)).child(s.verdict.label()))
                .child(muted(s.science_text()))
                .children(s.worth.as_ref().map(|worth| muted(tf!("Value of rewriting: {} ({}); {}", "值不值得重写：{}。{}；{}", worth.value().label(), worth.because(), s.gate.label())))),
        )
        .children((!s.blockers.is_empty()).then(|| {
            div()
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(muted(t!("Reasons the contract is not met", "未达标的原因")))
                .children((!short.is_empty()).then(|| div().grid().grid_cols(2).gap_x_4().gap_y(px(6.)).children(short.into_iter().map(reason))))
                .children(long.into_iter().map(reason))
        }))
}

/// 五个关键数字，并排放在一块里；颜色说明有没有达到契约的要求。
fn tiles(s: &Summary) -> Div {
    let a = &s.acceptance;
    let m = &s.metrics;
    let speed = match (m.time_ratio, m.memory_ratio) {
        (Some(time), Some(memory)) => Some(time <= a.time_ratio && memory <= a.memory_ratio),
        _ => None,
    };
    let untriaged = match s.awaiting_ruling().len() {
        0 => tf!("limit {}", "上限 {}", a.max_untriaged),
        waiting => tf!("limit {}, {waiting} wait for you", "上限 {}，{waiting} 条等你裁决", a.max_untriaged),
    };
    let numbers = [
        (t!("Holdout concordance", "留出数据一致率"), s.concordance_text(), tf!("required ≥ {}", "要求 ≥ {}", percent(a.holdout_concordance)), m.holdout_concordance.map(|v| v >= a.holdout_concordance)),
        (t!("Open bugs", "未解决的 bug"), s.open_bugs.to_string(), tf!("limit {}, fixed {}", "上限 {}，已修复 {}", a.max_open_bugs, s.fixed_bugs), Some(s.open_bugs <= a.max_open_bugs)),
        (t!("Untriaged differences", "未分类的差异"), s.untriaged.to_string(), untriaged, Some(s.untriaged <= a.max_untriaged)),
        (t!("Option coverage", "参数覆盖"), s.coverage_text(), t!("of all reference options", "占参考软件全部参数").to_string(), None),
        (t!("Time / memory", "用时 / 内存"), format!("{} / {}", s.time_text(), s.memory_text()), tf!("limit {} / {}", "上限 {} / {}", ratio(a.time_ratio), ratio(a.memory_ratio)), speed),
    ];
    panel().flex_row().children(numbers.into_iter().enumerate().map(|(index, (name, value, requirement, ok))| {
        let color = match ok {
            Some(true) => GREEN,
            Some(false) => RED,
            // 没有量过的不是结果，不该和数字一样醒目。
            None => MUTED,
        };
        div()
            .flex_1()
            .min_w_0()
            .p_4()
            .when(index > 0, |this| this.border_l_1().border_color(rgb(BORDER)))
            .child(muted(name))
            .child(div().text_size(px(20.)).font_weight(FontWeight::BOLD).text_color(rgb(color)).child(value))
            .child(muted(requirement))
    }))
}

fn failed_line(result: &CheckResult) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().flex_1().min_w_0().truncate().child(if result.case.is_empty() { result.name.clone() } else { result.case.clone() }))
        .children((!result.stage.is_empty()).then(|| badge(tf!("first diverging stage: {}", "首个分歧阶段：{}", result.stage), AMBER)))
        .children((result.total > 0).then(|| muted(tf!("matched {} / {}", "一致 {} / {}", result.matched, result.total)).flex_none()))
}

fn finding_line(finding: &Finding, waiting: bool) -> Div {
    let (_, place) = finding.about();
    let total = if finding.total > 0 { format!("{} / {}", finding.affected, finding.total) } else { String::new() };
    div()
        .flex()
        .items_start()
        .gap_3()
        .child(mono(finding.id.clone()).flex_none().pt(px(2.)).text_color(rgb(MUTED)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(if place.is_empty() { finding.title.clone() } else { place })
                // 只差研究者裁决的，这一类的说明里已经讲过，不逐条重复。
                .children(finding.problems.iter().filter(|_| !waiting).map(|problem| note(problem.clone(), AMBER))),
        )
        .children((finding.severity != "unknown").then(|| badge(finding.severity.clone(), if finding.severity_rank() < 2 { AMBER } else { GRAY })))
        .children((!total.is_empty()).then(|| muted(tf!("affects {total}", "涉及 {total}")).flex_none().pt(px(1.))))
}

impl Dashboard {
    /// 可以点开的一组：名字、预览、说明和条数各在自己的位置，点开后内容列在下面。
    #[allow(clippy::too_many_arguments)]
    fn group(&self, key: String, what: String, preview: String, side: String, count: usize, lines: impl FnOnce() -> Vec<Div>, cx: &mut Context<Self>) -> Div {
        let open = self.opened.contains(&key);
        let row = div()
            .id(SharedString::from(key.clone()))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py(px(5.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|this| this.bg(rgb(BG)))
            .child(chevron(open))
            .child(div().flex_none().w(px(230.)).truncate().font_weight(FontWeight::MEDIUM).child(what))
            .child(one_line(muted(preview).flex_1()).mr_3())
            .children((!side.is_empty()).then(|| muted(side).flex_none().max_w(px(150.)).truncate()))
            .child(div().flex_none().w(px(44.)).flex().justify_end().font_weight(FontWeight::SEMIBOLD).child(count.to_string()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.opened.remove(&key) {
                    this.opened.insert(key.clone());
                }
                cx.notify();
            }));
        div().child(row).children(open.then(|| div().ml(px(28.)).mr_2().mt_1().mb_2().pl_3().border_l_2().border_color(rgb(BORDER)).flex().flex_col().gap(px(6.)).children(lines())))
    }

    /// 五层验证：每层通过的检查数，以及没有通过的是哪几类。
    fn layers(&self, s: &Summary, cx: &mut Context<Self>) -> Div {
        let Some(evaluation) = &s.evaluation else {
            return card()
                .child(heading(t!("Five-layer validation", "五层验证")))
                .child(muted(t!(
                    "No evaluation results yet. Run veriport eval during development, veriport submit for an independent evaluation.",
                    "还没有评估结果。开发中运行 veriport eval，独立评估运行 veriport submit。"
                )));
        };
        let outcome = &evaluation.outcome;
        let (kind_color, kind_label) = match (evaluation.stale, evaluation.trust) {
            (true, _) => (AMBER, t!("Stale: the code changed after the evaluation", "已过期：代码在评估之后有改动")),
            (false, Trust::Independent) => (GREEN, t!("Independent evaluation, signature valid", "独立评估，签名有效")),
            (false, Trust::Local) => (GRAY, t!("Local evaluation, not independent", "本地评估，不算独立")),
        };
        let row = div().flex().gap_4().children(Layer::REQUIRED.map(|layer| {
            let (passed, total) = outcome.tally(layer);
            let color = match (evaluation.stale, total) {
                (true, _) | (_, 0) => GRAY,
                _ if passed == total => GREEN,
                _ => RED,
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(div().font_weight(FontWeight::MEDIUM).child(layer.label()))
                .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(if total == 0 { MUTED } else { color })).child(if total == 0 {
                    t!("no checks", "无检查").to_string()
                } else {
                    format!("{passed} / {total}")
                }))
                .child(bar(passed, total, color))
                .child(muted(layer_note(layer)))
        }));
        let at = evaluation.evaluated_at.get(..16).unwrap_or(&evaluation.evaluated_at).replace('T', " ");
        let accepted = evaluation.judged.accepted.len();
        let mut kinds: BTreeMap<(Layer, &str), Vec<&CheckResult>> = BTreeMap::new();
        for result in &evaluation.judged.failed {
            kinds.entry((result.layer, result.name.as_str())).or_default().push(result);
        }
        let mut kinds: Vec<_> = kinds.into_iter().collect();
        kinds.sort_by_key(|(_, results)| std::cmp::Reverse(results.len()));
        let hidden = kinds.len().saturating_sub(FAILED_KINDS);
        let groups: Vec<Div> = kinds
            .into_iter()
            .take(FAILED_KINDS)
            .map(|((layer, name), results)| {
                let preview: Vec<&str> = results.iter().take(6).map(|result| result.case.as_str()).filter(|case| !case.is_empty()).collect();
                let lines = || {
                    let more = results.len().saturating_sub(FAILED_LISTED);
                    let mut lines: Vec<Div> = results.iter().take(FAILED_LISTED).map(|result| failed_line(result)).collect();
                    lines.extend((more > 0).then(|| muted(tf!("{more} more; see the report", "还有 {more} 项，见报告"))));
                    lines
                };
                let what = format!("{} · {}", layer.label(), veriport_core::eval::localized_name(layer, name));
                self.group(format!("failed-{}-{name}", layer.key()), what, preview.join(t!(", ", "、")), String::new(), results.len(), lines, cx)
            })
            .collect();
        card()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(heading(t!("Five-layer validation", "五层验证")))
                    .child(badge(kind_label, kind_color))
                    .child(div().flex_1())
                    .child(muted(at)),
            )
            .child(row)
            .children((accepted > 0).then(|| muted(tf!("{accepted} checks did not pass but were accepted by the researcher; see the report", "{accepted} 项检查没有通过，但研究者已接受，见报告"))))
            .children((!groups.is_empty()).then(|| {
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(muted(t!("Checks that did not pass, by kind", "没有通过的检查，按种类")).px_2().py_1())
                    .children(groups)
                    .children((hidden > 0).then(|| muted(tf!("{hidden} more kinds; see the report", "还有 {hidden} 类，见报告")).px_2().py_1()))
            }))
    }

    /// 发现记录：没有解决的按类别分开，每一类里同一件事一行。
    fn findings(&self, s: &Summary, cx: &mut Context<Self>) -> Div {
        let sections = core::sections(&s.findings);
        let solved = s.findings.iter().filter(|finding| !finding.is_open()).count();
        let mut list = card().gap_3().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(heading(t!("Findings", "发现记录")))
                .child(div().flex_1())
                .child(muted(tf!("{} open, {solved} settled", "未解决 {}，已了结 {solved}", s.findings.len() - solved))),
        );
        if sections.is_empty() {
            return list.child(muted(t!("No open findings.", "没有未解决的发现。")));
        }
        for section in &sections {
            let mut head = div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .child(badge(section.count.to_string(), section_color(section)))
                .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(section.label()))
                .child(muted(section.note()).flex_1().min_w_0().truncate());
            if section.waiting {
                head = head.child(pill("findings-decide", t!("Decide", "去决定"), false).on_click(cx.listener(|this, _, _, cx| this.go(Tab::Decide, cx))));
            }
            let groups: Vec<Div> = section.clusters.iter().map(|cluster| self.cluster(section, cluster, cx)).collect();
            list = list.child(div().pt_2().border_t_1().border_color(rgb(BORDER)).flex().flex_col().gap(px(2.)).child(head.pb_1()).children(groups));
        }
        list
    }

    fn cluster(&self, section: &Section, cluster: &Cluster, cx: &mut Context<Self>) -> Div {
        let key = format!("found-{}-{}-{}", section.class.key(), section.waiting, cluster.what);
        let lines = || cluster.items.iter().map(|finding| finding_line(finding, section.waiting)).collect();
        self.group(key, cluster.what.clone(), cluster.preview(), cluster.milestones().join(" "), cluster.items.len(), lines, cx)
    }

    /// 其他证据：每行一件事，名字在左，内容在右。
    fn evidence(&self, s: &Summary, cx: &mut Context<Self>) -> Div {
        let short = match s.thickness.shortfalls(&s.acceptance.thickness).len() {
            0 => String::new(),
            short => tf!("; {short} below the contract floor", "；低于契约下限 {short} 项"),
        };
        let open: Vec<_> = s.advice.iter().filter(|advice| advice.open()).collect();
        let changing = open.iter().filter(|advice| advice.effect != veriport_core::advice::Effect::Preserves).count();
        let checks = [
            (t!("Cross-check", "交叉检验"), tf!("Inputs outside the acceptance list: {}", "清单之外的输入：{}", s.crosscheck_text())),
            (
                t!("Acceptance list", "验收清单"),
                tf!("{}{short}; {} of the probes come from the probe library", "{}{short}；其中 {} 个探测来自探测库", s.thickness.brief(), s.thickness.shared_probes),
            ),
            (t!("Missed by the list", "清单漏掉的"), tf!("Differences found only outside the five-layer validation: {}", "五层验证之外才发现的差异：{}", s.thickness.escaped_text())),
            (
                t!("Performance", "性能证据"),
                match &s.bench {
                    Some(evidence) => tf!("{} benchmarks{}", "{} 条基准{}", evidence.benches.len(), if evidence.stale() { t!(", some from older code", "，部分是旧代码的结果") } else { "" }),
                    None => t!("No benchmark records yet", "还没有基准记录").to_string(),
                },
            ),
        ];
        let decisions = [
            (t!("Pending", "待裁决"), tf!("{} findings, {} questions", "发现 {} 条，事项 {} 条", s.awaiting_ruling().len(), s.pending_decisions)),
            (t!("Reference software", "参考软件的问题"), tf!("Suspected bugs and assumptions reproduced as they are: {}", "照原样复现的疑似 bug 和假设：{}", s.reference_issues_text())),
            (t!("Advice", "复现后的建议"), tf!("{} to decide, {changing} of them would change results", "{} 条待决定，其中 {changing} 条会改变结果", open.len())),
        ];
        let rows = |rows: Vec<(&'static str, String)>| {
            rows.into_iter().map(|(name, text)| div().flex().items_start().gap_3().child(div().flex_none().w(px(104.)).text_color(rgb(MUTED)).child(name)).child(div().flex_1().min_w_0().child(text))).collect::<Vec<_>>()
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                card()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(heading(t!("Yours to decide", "由你决定")).flex_1())
                            .child(pill("to-decide", t!("Decide", "去决定"), false).on_click(cx.listener(|this, _, _, cx| this.go(Tab::Decide, cx)))),
                    )
                    .children(rows(decisions.into())),
            )
            .child(card().child(heading(t!("Other evidence", "其他证据"))).children(rows(checks.into())))
    }

    pub fn overview(&self, s: &Summary, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(verdict(s))
            .child(tiles(s))
            .child(milestones(s))
            .child(self.findings(s, cx))
            .child(self.layers(s, cx))
            .child(self.evidence(s, cx))
            .child(integrity(s))
    }
}

/// 里程碑：上面一条是整体进度，下面排两列。
fn milestones(s: &Summary) -> Div {
    let list = card().gap_3().child(heading(tf!("Milestones {} / {}", "里程碑 {} / {}", s.milestones_passed, s.milestones.len())));
    if s.milestones.is_empty() {
        return list.child(muted(t!("None defined yet. They appear here once the contract is drafted.", "尚未定义。契约起草完成后会出现在这里。")));
    }
    let strip = div().flex().gap(px(3.)).children(s.milestones.iter().map(|row| {
        let status = row.shown();
        div().flex_1().h(px(8.)).rounded(px(2.)).bg(rgb(if status_color(status) == GRAY { BORDER } else { status_color(status) }))
    }));
    list.child(strip).child(div().grid().grid_cols(2).gap_x(px(28.)).gap_y(px(8.)).children(s.milestones.iter().map(|row| {
        let color = status_color(row.shown());
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_none().w(px(30.)).text_color(rgb(MUTED)).child(row.milestone.id.clone()))
            .child(one_line(div().flex_1()).mr_3().when(color == GRAY, |this| this.text_color(rgb(MUTED))).child(row.milestone.title.clone()))
            // 还没开始的里程碑没有代码，检查当然过不了，列出来只会误导。
            .children(s.checks_of(&row.milestone.id).filter(|_| color != GRAY).map(|(passed, total)| muted(format!("{passed} / {total}")).flex_none()))
            .child(badge(row.label(), color))
    })))
}

fn integrity(s: &Summary) -> Div {
    let approval = match &s.check.approved {
        Some((by, at)) => tf!("Contract approved by {by} at {at}", "契约由 {by} 于 {at} 批准"),
        None => t!("Contract not approved yet", "契约尚未批准").to_string(),
    };
    muted(tf!(
        "{approval} · {} acceptance files sealed · {} modified · {} deleted · {} not sealed · iteration {}",
        "{approval} · 已封存 {} 个验收文件 · 被修改 {} · 被删除 {} · 未封存 {} · 第 {} 轮迭代",
        s.check.sealed,
        s.check.modified.len(),
        s.check.missing.len(),
        s.check.unsealed.len(),
        s.iteration
    ))
}
