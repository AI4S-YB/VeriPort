//! Output language. Everything veriport prints or writes is English by default and
//! Chinese on request. Text is chosen where it is produced, with the [`t!`](crate::t)
//! and [`tf!`](crate::tf) macros, so both languages sit next to each other in the source.
//!
//! There are two settings:
//! - the language of the command line, a process-wide default set once at startup
//!   (`--lang`, then `VERIPORT_LANG`, then English);
//! - the language of `validation/REPORT.md`, a per-project setting, applied with [`with`]
//!   around the code that renders the report.

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};

/// Environment variable that selects the language of the command line.
pub const ENV: &str = "VERIPORT_LANG";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

impl Lang {
    pub fn parse(text: &str) -> Option<Lang> {
        match text.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "en" | "en-us" | "en-gb" | "english" => Some(Lang::En),
            "zh" | "zh-cn" | "zh-hans" | "cn" | "chinese" | "中文" => Some(Lang::Zh),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Zh => "zh",
        }
    }

    /// The name of the language, in that language.
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Zh => "中文",
        }
    }

    /// The language a piece of text is written in: Chinese when it contains Han characters.
    pub fn of_text(text: &str) -> Lang {
        if text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3400}'..='\u{4dbf}').contains(&c)) {
            Lang::Zh
        } else {
            Lang::En
        }
    }
}

static DEFAULT: AtomicU8 = AtomicU8::new(0);

thread_local! {
    static OVERRIDE: Cell<Option<Lang>> = const { Cell::new(None) };
}

/// Set the process-wide language. Called once at startup by the command line and the desktop app.
pub fn set_default(lang: Lang) {
    DEFAULT.store(lang as u8, Ordering::Relaxed);
}

/// The language chosen in the environment, if any. An unknown value is an error for the caller to report.
pub fn from_env() -> Option<Result<Lang, String>> {
    let value = std::env::var(ENV).ok().filter(|value| !value.trim().is_empty())?;
    Some(Lang::parse(&value).ok_or(value))
}

/// The language in effect on this thread.
pub fn current() -> Lang {
    OVERRIDE.with(Cell::get).unwrap_or(if DEFAULT.load(Ordering::Relaxed) == Lang::Zh as u8 { Lang::Zh } else { Lang::En })
}

pub fn is_zh() -> bool {
    current() == Lang::Zh
}

/// Set the language for the rest of this thread. Meant for tests, which run in parallel threads.
pub fn set_for_thread(lang: Lang) {
    OVERRIDE.with(|cell| cell.set(Some(lang)));
}

/// Run `f` with `lang` in effect on this thread, then restore what was in effect before.
pub fn with<T>(lang: Lang, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Lang>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OVERRIDE.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(OVERRIDE.with(|cell| cell.replace(Some(lang))));
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_is_chosen_where_text_is_produced() {
        let (n, name) = (3, "x");
        assert_eq!(with(Lang::En, || crate::tf!("{n} files in {name}", "{name} 里有 {n} 个文件")), "3 files in x");
        assert_eq!(with(Lang::Zh, || crate::tf!("{n} files in {name}", "{name} 里有 {n} 个文件")), "x 里有 3 个文件");
        assert_eq!(with(Lang::Zh, || crate::tf!("{} of {}", "{1} 之 {0}", 1, 2)), "2 之 1");
        assert_eq!(with(Lang::En, || with(Lang::Zh, || crate::t!("yes", "是"))), "是");
        assert_eq!(with(Lang::En, || crate::t!("yes", "是")), "yes");
    }

    #[test]
    fn names_and_guesses() {
        assert_eq!(Lang::parse("ZH_cn"), Some(Lang::Zh));
        assert_eq!(Lang::parse("English"), Some(Lang::En));
        assert_eq!(Lang::parse("fr"), None);
        assert_eq!(Lang::of_text("用 Rust 重写 STAR"), Lang::Zh);
        assert_eq!(Lang::of_text("rewrite STAR in Rust"), Lang::En);
    }
}
