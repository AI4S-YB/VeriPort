//! 当前任务的确认策略和待处理请求，在两种视图中共用。
use super::*;
use crate::screen::{Mode, Request};

impl Dashboard {
    pub(super) fn approval_bar(&self, screen: &Entity<Screen>, cx: &mut Context<Self>) -> Div {
        let policy = &screen.read(cx).approval.policy;
        let mode = policy.mode;
        let modes = [
            ("manual", Mode::Manual, t!("Manual", "手动确认")),
            ("rules", Mode::Rules, t!("By rule", "按规则")),
            ("all-tools", Mode::All, t!("Allow all", "全部同意")),
        ];
        let mut bar = div().flex_none().flex().flex_wrap().items_center().gap_2().text_xs()
            .child(segmented(modes.map(|(id, choice, name)| {
                let screen = screen.clone();
                segment(id, name, choice == mode).on_click(cx.listener(move |_, _, _, cx| {
                    screen.update(cx, |s, _| s.approval.set_mode(choice));
                    cx.notify();
                }))
            })));
        match mode {
            Mode::Manual => bar.child(muted(t!("Rules start with Bash and SendMessage. Allow all runs tools unchecked.", "按规则初始选中 Bash 和 SendMessage。全部同意会直接执行工具。"))),
            Mode::All => bar.child(note(t!("All recognized tools can run unchecked in this run.", "本次运行自动同意所有识别到的工具请求，包括写文件和执行命令。"), RED)),
            Mode::Rules => {
                bar = bar.child(muted(t!("Auto-allow", "自动同意")));
                for (index, rule) in policy.options().enumerate() {
                    let active = policy.allows(&Request::Tool(Some(rule.clone())));
                    let screen = screen.clone();
                    bar = bar.child(pill(("approval-rule", index), rule.name().to_owned(), active).max_w(px(210.)).truncate().on_click(cx.listener(move |_, _, _, cx| {
                        screen.update(cx, |s, _| s.approval.toggle_rule(rule.clone()));
                        cx.notify();
                    })));
                }
                bar
            }
        }
    }

    pub(super) fn request_card(&self, screen: &Entity<Screen>, cx: &mut Context<Self>) -> Option<Div> {
        let live = screen.read(cx);
        let Some(prompt) = live.approval.prompt.clone() else {
            return live.question().map(|text| note(text, AMBER).flex_none());
        };
        let button = |yes: bool, label: &'static str, cx: &mut Context<Self>| {
            let screen = screen.clone();
            let expected = prompt.clone();
            pill(if yes { "approve" } else { "reject" }, label, yes).on_click(cx.listener(move |_, _, _, cx| {
                screen.update(cx, |screen, _| screen.answer(&expected, yes));
                cx.notify();
            }))
        };
        let trust = prompt.request == Request::Workspace;
        let stalled = live.approval.stalled;
        let automatic = live.approval.policy.allows(&prompt.request);
        let mut actions = div().flex().items_center().gap_2().child(
            div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).text_color(rgb(AMBER)).child(if stalled {
                t!("No response. Review in Live terminal or retry manually.", "画面未更新，请查看实时终端或手动重试。")
            } else if trust {
                t!("Trust this workspace? Claude Code can read, edit and run files.", "是否信任此目录？Claude Code 将能读写和执行其中的文件。")
            } else if automatic {
                t!("Auto-approving this request", "正在自动同意本次操作")
            } else {
                t!("Allow this action?", "是否允许本次操作？")
            })
        );
        if live.approval.submitted {
            actions = actions.child(muted(t!("Sent", "已发送")));
        } else {
            actions = actions.child(button(false, if trust { t!("Exit", "退出") } else { t!("Deny", "拒绝") }, cx));
            if let Some(rule) = prompt.request.rule().filter(|_| !automatic && !stalled) {
                let screen = screen.clone();
                let expected = prompt.clone();
                let name = rule.name();
                actions = actions.child(pill("allow-future", tf!("Always allow {name} this run", "本次及后续同意 {name}"), false).max_w(px(280.)).truncate()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        screen.update(cx, |s, _| s.allow_future(&expected));
                        cx.notify();
                    })));
            }
            actions = actions.child(button(true, if trust { t!("Trust folder", "信任目录") } else { t!("Allow once", "仅同意本次") }, cx));
        }
        Some(panel().flex_none().border_color(rgb(0xe6c78d)).px_3().py_2().gap_1().child(actions)
            .children((!self.terminal.raw).then(|| div().id("prompt-body").max_h(px(94.)).overflow_y_scroll().text_xs().font_family(MONO).child(prompt.body))))
    }
}
