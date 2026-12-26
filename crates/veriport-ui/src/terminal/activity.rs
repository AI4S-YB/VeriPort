//! 按调用编号归并命令和结果，摘要供快速浏览，点击一项查看原文。
use super::*;

impl History {
    pub(super) fn copy_text(&self) -> String {
        self.visible.iter().map(|&i| {
            let line = &self.lines[i];
            let mut text = if line.who.is_empty() { line.text.clone() } else {
                format!("{}  {}  {}", line.at, cast::persona(&line.who).name(), line.text)
            };
            if let Some(result) = self.results.get(&i) {
                text.push('\n');
                text.push_str(&result.text);
            }
            text
        }).collect::<Vec<_>>().join("\n")
    }

    pub(super) fn row(&self, index: usize, running: bool, dashboard: gpui::WeakEntity<Dashboard>) -> AnyElement {
        let id = self.visible[index];
        let entry = &self.lines[id];
        let output = self.results.get(&id);
        let expanded = self.expanded.contains(&id);
        let failed = matches!(output.unwrap_or(entry).kind, Kind::Failure | Kind::Denied);
        let (action, color) = match entry.tool.as_str() {
            "Read" => (t!("Read", "读取"), BLUE),
            "Write" => (t!("Write", "写入"), GREEN),
            "Edit" | "MultiEdit" => (t!("Edit", "编辑"), GREEN),
            "Bash" | "PowerShell" => (t!("Command", "命令"), TEXT),
            "Agent" | "Task" => (t!("Delegate", "派工"), BLUE),
            "SendMessage" => (t!("Message", "消息"), BLUE),
            "SubagentHandback" => (t!("Report", "汇报"), GREEN),
            "Grep" | "Glob" => (t!("Search", "检索"), BLUE),
            "WebFetch" | "WebSearch" => (t!("Web", "联网"), BLUE),
            "ToolSearch" => (t!("Tools", "查找工具"), MUTED),
            "" => match entry.kind {
                Kind::Say => (t!("Message", "发言"), BLUE),
                Kind::Failure | Kind::Denied => (t!("Error", "异常"), RED),
                Kind::Output => (t!("Output", "输出"), MUTED),
                _ => (t!("Note", "记录"), MUTED),
            },
            name => (name, MUTED),
        };
        let summary = if entry.summary.is_empty() { &entry.text } else { &entry.summary };
        let title = summary.lines().next().unwrap_or_default();
        let short = if matches!(entry.tool.as_str(), "Read" | "Write" | "Edit" | "MultiEdit") {
            let mut parts = title.rsplit(['/', '\\']);
            let file = parts.next().unwrap_or_default();
            parts.next().map(|parent| format!("{parent}/{file}")).unwrap_or_else(|| file.to_string())
        } else {
            title.chars().take(220).collect()
        };
        let mut content = div().flex_1().min_w_0().flex().flex_col().gap_1();
        let mut head = div().flex().items_center().gap_2()
            .child(mono(entry.at.clone()).text_color(rgb(MUTED)).w(px(63.)).flex_none())
            .children((!entry.who.is_empty()).then(|| {
                let persona = cast::persona(&entry.who);
                div().w(px(98.)).truncate().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(rgb(persona.color)).child(persona.name())
            }))
            .child(badge(action.to_owned(), color))
            .child(div().flex_1().min_w_0().truncate().child(short));
        if failed {
            head = head.child(badge(t!("Failed", "失败"), RED));
        } else if let Some(result) = output {
            if !result.summary.is_empty() && matches!(entry.tool.as_str(), "Read" | "Glob" | "Grep") {
                head = head.child(muted(result.summary.clone()).max_w(px(100.)).truncate());
            }
            head = head.child(note(t!("✓ Done", "✓ 完成"), GREEN).flex_none());
        } else if entry.kind == Kind::Call {
            head = head.child(muted(if running { t!("Waiting", "待返回") } else { t!("No result", "无返回") }).flex_none());
        }
        content = content.child(head.child(muted(if expanded { "▾" } else { "▸" })));
        if expanded {
            let detail = |text: &str, color| {
                let mut value: String = text.chars().take(12000).collect();
                if value.len() < text.len() {
                    value.push_str(t!("\n… Copy the log for the remaining text.", "\n… 复制记录可查看剩余内容。"));
                }
                div().bg(rgb(BG)).rounded_md().px_3().py_2().child(mono(value).text_color(rgb(color)))
            };
            content = content.child(detail(&entry.text, TEXT));
            if let Some(result) = output.filter(|r| !r.text.is_empty()) {
                content = content.child(detail(&result.text, if failed { RED } else { MUTED }));
            }
        } else if let Some(result) = output.filter(|r| !r.text.is_empty() && (failed || matches!(entry.tool.as_str(), "Bash" | "PowerShell"))) {
            let preview = if failed { result.text.lines().next().unwrap_or_default() } else { &result.summary };
            content = content.child(note(preview.chars().take(200).collect::<String>(), if failed { RED } else { MUTED }).pl(px(80.)).truncate());
        }
        div().id(("activity-row", id)).w_full().flex().px_3().py_2().border_b_1().border_color(rgb(BORDER))
            .cursor_pointer().hover(|el| el.bg(rgb(BG))).child(content)
            .on_click(move |_, _, cx| {
                let _ = dashboard.update(cx, |this, cx| {
                    let terminal = &mut this.terminal;
                    let mut history = terminal.history.borrow_mut();
                    if !history.expanded.remove(&id) {
                        history.expanded.insert(id);
                    }
                    terminal.list.splice(index..index + 1, 1);
                    cx.notify();
                });
            }).into_any_element()
    }
}
