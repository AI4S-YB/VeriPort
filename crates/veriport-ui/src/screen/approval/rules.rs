//! 单次运行的同意策略。只接收已解析的请求，不读屏、不发送按键、不修改 Claude 的配置。

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Manual,
    Rules,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rule {
    Bash,
    Message,
    PowerShell,
    Named(String),
}

impl Rule {
    pub const OPTIONS: [Self; 3] = [Self::Bash, Self::Message, Self::PowerShell];

    pub fn name(&self) -> &str {
        match self {
            Self::Bash => "Bash",
            Self::Message => "SendMessage",
            Self::PowerShell => "PowerShell",
            Self::Named(name) => name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Workspace,
    Tool(Option<Rule>),
}

impl Request {
    pub fn rule(&self) -> Option<Rule> {
        match self {
            Self::Workspace => None,
            Self::Tool(rule) => rule.clone(),
        }
    }

    /// 规则模式只匹配已知标题、说明和菜单组合。其它工具仍可逐次确认或用全部同意处理。
    pub fn tool(header: &[&str], content: &[&str], notice: &str, numbered: bool, labels: &[&str]) -> Self {
        let fallback = notice == "Auto mode can't check actions in this session, so this one needs your approval"
            && !numbered && labels == ["No", "Yes"];
        let normal = numbered && labels.first() == Some(&"Yes");
        let rule = match header {
            ["Bash command", ..] if fallback || normal && notice == "This command requires approval" => Some(Rule::Bash),
            ["PowerShell command", ..] if fallback || normal && notice == "This command requires approval" => Some(Rule::PowerShell),
            ["Tool use", "│ Send a message to another agent"]
                if content == ["SendMessage"] && (fallback || normal && notice == "This tool requires approval") => Some(Rule::Message),
            // 只允许精确、单行的工具标识作为自定义规则，不能从说明文字推断工具名。
            ["Tool use", ..] if fallback || normal && notice == "This tool requires approval" => match content {
                [name] if !name.is_empty() && name.len() <= 96 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                    && !Rule::OPTIONS.iter().any(|r| r.name().eq_ignore_ascii_case(name)) => Some(Rule::Named(name.to_string())),
                _ => None,
            },
            _ => None,
        };
        Self::Tool(rule)
    }
}

pub struct Policy {
    pub mode: Mode,
    enabled: Vec<Rule>,
}

impl Default for Policy {
    fn default() -> Self {
        Self { mode: Mode::Manual, enabled: vec![Rule::Bash, Rule::Message] }
    }
}

impl Policy {
    pub fn options(&self) -> impl Iterator<Item = Rule> + '_ {
        Rule::OPTIONS.into_iter().chain(self.enabled.iter().filter(|r| matches!(r, Rule::Named(_))).cloned())
    }

    pub fn allows(&self, request: &Request) -> bool {
        match (self.mode, request) {
            (Mode::All, Request::Tool(_)) => true,
            (Mode::Rules, Request::Tool(Some(rule))) => self.enabled.contains(rule),
            _ => false,
        }
    }

    /// 从手动模式点击“后续同意”时，只授权刚才选中的类型。
    pub fn toggle_rule(&mut self, rule: Rule) {
        if self.mode != Mode::Rules {
            self.enabled.clear();
            self.mode = Mode::Rules;
        }
        if self.enabled.contains(&rule) {
            self.enabled.retain(|item| *item != rule);
        } else {
            self.enabled.push(rule);
        }
    }
}
