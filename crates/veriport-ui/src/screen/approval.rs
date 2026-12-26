//! 识别实时终端底部的完整确认框，等待重绘后只提交本次选择。
mod rules;
pub use rules::{Mode, Policy, Request, Rule};
use super::{Flags, Outbox, Term};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub body: String,
    pub request: Request,
    selected: usize,
    yes: usize,
    no: usize,
}

impl Prompt {
    pub(super) fn read(term: &Term<Outbox>) -> Option<Self> {
        let mut shown = String::new();
        for cell in term.grid().display_iter() {
            if cell.point.column.0 == 0 {
                shown.push('\n');
            }
            if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                shown.push(cell.c);
            }
        }
        Self::parse(&shown)
    }

    fn parse(shown: &str) -> Option<Self> {
        let rows: Vec<_> = shown.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
        let (&footer, rows) = rows.split_last()?;
        let trust = footer == "Enter to confirm · Esc to cancel";
        let (body, choices, tool) = if trust {
            let start = rows.iter().rposition(|s| *s == "Accessing workspace:")?;
            let [body @ .., _, _] = &rows[start..] else { return None };
            let choices = &rows[rows.len() - 2..];
            (body.join("\n"), choices, None)
        } else {
            if footer != "Esc to cancel · Tab to amend" {
                return None;
            }
            let at = rows.iter().rposition(|s| *s == "Do you want to proceed?")?;
            let start = rows[..at].iter().rposition(|s| matches!(*s, "Bash command" | "PowerShell command" | "Tool use" | "Edit file" | "Create file" | "Read file" | "Web Fetch" | "Web Search"))?;
            let body = &rows[start..at];
            // 不从旧输出里借用标题。命令必须完整地夹在这次对话框的两条分隔线之间。
            let dividers: Vec<_> = body.iter().enumerate().filter(|(_, s)| s.starts_with("╌╌╌")).map(|(i, _)| i).collect();
            let [top, bottom] = dividers.as_slice() else { return None };
            if *bottom <= top + 1 || body.iter().any(|s| s.starts_with("───") || *s == "Do you want to proceed?") {
                return None;
            }
            let notice = body[bottom + 1..].join(" ");
            let text = body
                .iter()
                .enumerate()
                .filter(|(index, line)| index != top && index != bottom
                    && !(*index < *top && line.starts_with("Tip: auto mode ")))
                .map(|(_, line)| *line)
                .collect::<Vec<_>>()
                .join("\n");
            (text, &rows[at + 1..], Some((&body[..*top], &body[top + 1..*bottom], notice)))
        };
        let mut selected = None;
        let mut labels = Vec::new();
        let numbered = choices.first()?.trim_start_matches('❯').trim().starts_with("1. ");
        for row in choices {
            let index = labels.len();
            let mut label = *row;
            if let Some(rest) = row.strip_prefix('❯') {
                if selected.replace(index).is_some() {
                    return None;
                }
                label = rest.trim();
            }
            if numbered {
                let number = format!("{}. ", index + 1);
                if let Some(rest) = label.strip_prefix(&number) {
                    label = rest;
                } else if !row.starts_with('❯') && labels.last().is_some_and(|s: &&str| s.starts_with("Yes, "))
                    && !label.starts_with(|c: char| c.is_ascii_digit()) {
                    // “不再询问”一项包含工作目录和命令，窄窗口下可能折行。
                    continue;
                } else {
                    return None;
                }
            }
            labels.push(label);
        }
        let (yes, no) = match labels.as_slice() {
            ["No, exit", "Yes, I trust this folder"] if trust => (1, 0),
            ["No", "Yes"] if !trust => (1, 0),
            ["Yes", extra @ .., "No"] if !trust && extra.len() <= 2 && extra.iter().all(|s| s.starts_with("Yes, ")) => (0, labels.len() - 1),
            _ => return None,
        };
        let request = match tool {
            Some((header, content, notice)) => Request::tool(header, content, &notice, numbered, &labels),
            None => Request::Workspace,
        };
        Some(Self { body, request, selected: selected?, yes, no })
    }

    fn same_request(&self, other: &Self) -> bool {
        self.body == other.body
            && self.request == other.request
            && self.yes == other.yes
            && self.no == other.no
    }
}

#[derive(Default)]
pub struct Approval {
    pub policy: Policy,
    pub prompt: Option<Prompt>,
    goal: Option<bool>,
    sent_at: Option<std::time::Instant>,
    pub submitted: bool,
    pub stalled: bool,
}

impl Approval {
    pub fn set_mode(&mut self, mode: Mode) {
        if mode != Mode::Manual && self.stalled {
            self.stalled = false;
            self.sent_at = None;
        }
        self.policy.mode = mode;
        self.goal = None;
    }

    pub fn toggle_rule(&mut self, rule: Rule) {
        self.policy.toggle_rule(rule);
        self.goal = None;
    }

    pub fn choose(&mut self, yes: bool) {
        if self.stalled {
            self.stalled = false;
            self.sent_at = None;
        }
        self.goal = Some(yes);
    }

    /// 两次轮询看到同一画面才操作。每次只走一个选项，等重画验证后再发送回车。
    pub(super) fn step(&mut self, prompt: Option<Prompt>, app_cursor: bool) -> Option<&'static str> {
        if self.prompt != prompt {
            if !self.prompt.as_ref().zip(prompt.as_ref()).is_some_and(|(a, b)| a.same_request(b)) {
                self.goal = None;
                self.submitted = false;
            }
            self.prompt = prompt;
            self.sent_at = None;
            self.stalled = false;
            return None;
        }
        let prompt = self.prompt.as_ref()?;
        // 相同画面迟迟不变，可能是管道断开或连续两次请求内容相同。提示用户，不能盲目重发。
        if let Some(sent) = self.sent_at {
            if !self.stalled && sent.elapsed() >= std::time::Duration::from_secs(4) {
                self.set_mode(Mode::Manual);
                self.submitted = false;
                self.stalled = true;
            }
            return None;
        }
        if self.submitted {
            return None;
        }
        let yes = self.goal.or_else(|| self.policy.allows(&prompt.request).then_some(true))?;
        let goal = if yes { prompt.yes } else { prompt.no };
        self.sent_at = Some(std::time::Instant::now());
        Some(match goal.cmp(&prompt.selected) {
            std::cmp::Ordering::Less => {
                if app_cursor {
                    "\x1bOA"
                } else {
                    "\x1b[A"
                }
            }
            std::cmp::Ordering::Greater => {
                if app_cursor {
                    "\x1bOB"
                } else {
                    "\x1b[B"
                }
            }
            std::cmp::Ordering::Equal => {
                self.submitted = true;
                "\r"
            }
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const BASH: &str = "Bash command\n  检查文件\n╌╌╌╌\n  veriport check\n╌╌╌╌\n Auto mode can't check actions in this session, so this one needs your approval\n\nDo you want to proceed?\n ❯ No\n   Yes\n\n Esc to cancel · Tab to amend\n";
    const TRUST: &str = "Accessing workspace:\n /tmp/project\n ❯ No, exit\n   Yes, I trust this folder\n Enter to confirm · Esc to cancel";

    fn message() -> String {
        BASH.replace("Bash command\n  检查文件", "Tool use\n │ Send a message to another agent").replace("veriport check", "SendMessage")
    }

    #[test]
    fn allow_this_and_future_messages_is_scoped_to_the_detected_tool() {
        let mut approval = Approval::default();
        let prompt = Prompt::parse(&message()).unwrap();
        assert_eq!(prompt.request.rule(), Some(Rule::Message));
        assert_eq!(approval.step(Some(prompt.clone()), false), None);
        assert_eq!(approval.step(Some(prompt.clone()), false), None);
        approval.toggle_rule(prompt.request.rule().unwrap());
        assert_eq!(approval.step(Some(prompt), false), Some("\x1b[B"));
        let yes = Prompt::parse(&message().replace("❯ No\n   Yes", "No\n ❯ Yes"));
        assert_eq!(approval.step(yes.clone(), false), None);
        assert_eq!(approval.step(yes.clone(), false), Some("\r"));
        assert_eq!(approval.step(yes, false), None);
        approval.step(None, false);
        for other in [BASH.to_string(), message().replace("another agent", "a channel"), message().replace("SendMessage", "SendMessageExtra")] {
            for _ in 0..3 {
                assert_eq!(approval.step(Prompt::parse(&other), false), None);
            }
        }
        approval.step(Prompt::parse(&message()), false);
        assert_eq!(approval.step(Prompt::parse(&message()), false), Some("\x1b[B"));
        approval.set_mode(Mode::Manual);
        assert_eq!(approval.step(Prompt::parse(&message()), false), None);
    }

    #[test]
    fn new_tool_rule_matches_one_exact_name_and_can_be_removed() {
        let request = |name: &str| Prompt::parse(&message().replace("SendMessage", name)).unwrap().request;
        let mut approval = Approval::default();
        let named = request("Lookup");
        let rule = named.rule().unwrap();
        assert_eq!(rule.name(), "Lookup");
        approval.toggle_rule(rule.clone());
        assert!(approval.policy.allows(&named));
        assert!(!approval.policy.allows(&request("LookupAll")));
        approval.toggle_rule(rule);
        assert!(!approval.policy.allows(&named));
        assert!(request("Bash").rule().is_none());
    }

    #[test]
    fn all_tools_can_be_enabled_on_a_pending_prompt_but_never_trust_or_ambiguous_menus() {
        let mut approval = Approval::default();
        let tool = message().replace("SendMessage", "A different tool with arguments");
        let prompt = Prompt::parse(&tool).unwrap();
        assert_eq!(prompt.request, Request::Tool(None));
        approval.set_mode(Mode::Rules);
        for _ in 0..3 {
            assert_eq!(approval.step(Some(prompt.clone()), true), None);
        }
        approval.set_mode(Mode::All);
        assert_eq!(approval.step(Some(prompt), true), Some("\x1bOB"));
        for other in [TRUST.to_string(), tool.replace("Yes", "Yes, always"), tool.replace("❯", ""), format!("{tool}\n❯ type here")] {
            for _ in 0..3 {
                assert_eq!(approval.step(Prompt::parse(&other), true), None);
            }
        }
    }

    #[test]
    fn unchanged_screen_after_submit_prompts_for_review_instead_of_sending_again() {
        let mut approval = Approval::default();
        approval.set_mode(Mode::All);
        let yes = Prompt::parse(&BASH.replace("❯ No\n   Yes", "No\n ❯ Yes"));
        assert_eq!(approval.step(yes.clone(), false), None);
        assert_eq!(approval.step(yes.clone(), false), Some("\r"));
        approval.sent_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
        assert_eq!(approval.step(yes.clone(), false), None);
        assert_eq!(approval.policy.mode, Mode::Manual);
        assert!(approval.stalled);
        assert_eq!(approval.step(yes.clone(), false), None);
        approval.choose(false);
        assert_eq!(approval.step(yes, false), Some("\x1b[A"));
    }

    #[test]
    fn screen_redraw_must_confirm_selection_before_enter() {
        use crate::screen::{Config, Processor, Size};
        let mut term = Term::new(Config::default(), &Size { cols: 120, rows: 36 }, Outbox::default());
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, BASH.replace('\n', "\r\n").as_bytes());
        let no = Prompt::read(&term).unwrap();
        assert!(no.request.rule() == Some(Rule::Bash) && no.body.contains("veriport check"));
        let mut approval = Approval::default();
        for _ in 0..3 {
            assert_eq!(approval.step(Some(no.clone()), false), None);
        }
        approval.set_mode(Mode::Rules);
        assert_eq!(approval.step(Some(no.clone()), false), Some("\x1b[B"));
        assert_eq!(approval.step(Some(no), false), None);
        parser.advance(&mut term, "\x1b[9;2H \x1b[10;2H❯".as_bytes());
        let yes = Prompt::read(&term).unwrap();
        assert_eq!(approval.step(Some(yes.clone()), false), None);
        assert_eq!(approval.step(Some(yes.clone()), false), Some("\r"));
        assert_eq!(approval.step(Some(yes), false), None);
        assert_eq!(approval.step(None, false), None);
    }

    #[test]
    fn only_the_complete_fallback_prompt_is_automatic() {
        let mut approval = Approval::default();
        approval.set_mode(Mode::Rules);
        for text in [
            TRUST.to_string(),
            BASH.replace("Bash command", "PowerShell command"),
            BASH.replace("can't check", "can check"),
            BASH.replace("Yes", "Yes, always"),
            BASH.replace("❯", ""),
            BASH.replace("Yes", "❯ Yes"),
            BASH.replace("╌", " "),
            BASH.replace("❯ No\n   Yes", "❯ 1. Yes\n  2. Yes, and switch modes\n  3. No"),
            format!("{BASH}\n❯ type a message"),
        ] {
            for _ in 0..3 {
                assert_eq!(approval.step(Prompt::parse(&text), true), None, "{text}");
            }
        }
    }

    #[test]
    fn four_options_allow_once_without_changing_permissions() {
        let menu = BASH
            .replace("Auto mode can't check actions in this session, so this one needs your approval", "This command requires approval")
            .replace("❯ No\n   Yes", "❯ 1. Yes\n   2. Yes, and don't ask again for veriport check in\n      C:\\long path\n   3. Yes, and switch to auto mode\n   4. No");
        let prompt = Prompt::parse(&menu).unwrap();
        assert_eq!(prompt.request.rule(), Some(Rule::Bash));
        assert_eq!((prompt.yes, prompt.no), (0, 3));
        let mut answer = Approval::default();
        answer.step(Some(prompt.clone()), false);
        assert_eq!(answer.step(Some(prompt.clone()), false), None);
        answer.set_mode(Mode::Rules);
        assert_eq!(answer.step(Some(prompt.clone()), false), Some("\r"));
        assert_eq!(answer.step(Some(prompt), false), None);
        assert!(Prompt::parse(&menu.replace("3. Yes", "5. Yes")).is_none());
    }

    #[test]
    fn numbered_menu_only_chooses_the_one_time_option() {
        let start = BASH.replace("❯ No\n   Yes", "1. Yes\n  ❯ 2. Yes, and switch to auto mode\n  3. No");
        let prompt = Prompt::parse(&start).unwrap();
        assert_eq!(prompt.request.rule(), None);
        let mut answer = Approval::default();
        answer.step(Some(prompt.clone()), false);
        answer.choose(true);
        assert_eq!(answer.step(Some(prompt), false), Some("\x1b[A"));
        let yes = Prompt::parse(&start.replace("❯ 2.", "2.").replace("1. Yes", "❯ 1. Yes"));
        assert_eq!(answer.step(yes.clone(), false), None);
        assert_eq!(answer.step(yes, false), Some("\r"));
    }

    #[test]
    fn manual_answer_is_bound_to_one_request() {
        let mut answer = Approval::default();
        let trust = Prompt::parse(TRUST).unwrap();
        assert_eq!(trust.request, Request::Workspace);
        answer.step(Some(trust.clone()), true);
        answer.choose(true);
        assert_eq!(answer.step(Some(trust), true), Some("\x1bOB"));
        let other = Prompt::parse(&TRUST.replace("project", "different").replace("❯ No", "No").replace("Yes,", "❯ Yes,"));
        assert!(other.is_some());
        for _ in 0..3 {
            assert_eq!(answer.step(other.clone(), false), None);
        }
        answer.choose(false);
        assert_eq!(answer.step(other, false), Some("\x1b[A"));
        let no = Prompt::parse(&TRUST.replace("project", "different"));
        assert_eq!(answer.step(no.clone(), false), None);
        assert_eq!(answer.step(no, false), Some("\r"));
    }
}
