//! Thin facade around user-facing output and prompts.
//!
//! Two backends are available:
//! - `ui_classic` (default): dialoguer + plain println/eprintln with `console` styling.
//! - `ui_next` (opt-in via `--try-new-ui`, needs the `new-ui` feature):
//!   [`cliclack`] structured output.
//!
//! The backend is picked at runtime through a process-wide switch rather than
//! threaded through every call-site, so shared code stays backend-agnostic.

use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};

static NEXT: AtomicBool = AtomicBool::new(false);

/// Select the cliclack backend for all subsequent output and prompts.
///
/// Builds without the `new-ui` feature still accept the request, so scripts
/// passing `--try-new-ui` keep working; they warn and stay classic.
pub fn use_next(enabled: bool) {
    #[cfg(not(feature = "new-ui"))]
    if enabled {
        let _ = ui_classic::warning(
            "--try-new-ui has no effect: this build has no `new-ui` feature, using the classic UI",
        );
        return;
    }
    NEXT.store(enabled, Ordering::Relaxed);
}

#[cfg(feature = "new-ui")]
pub fn is_next() -> bool {
    NEXT.load(Ordering::Relaxed)
}

/// Optional inline validator for text input widgets.
///
/// Returns `Ok(())` to accept the value, `Err(msg)` to reject and re-prompt
/// with `msg` shown to the user.
pub type Validator = Box<dyn Fn(&str) -> std::result::Result<(), String> + 'static>;

mod ui_classic {
    use super::{Result, Validator};
    use crate::emoji;
    use console::style;
    use dialoguer::{theme::ColorfulTheme, Confirm, Editor, Input, MultiSelect, Select};

    // -- status output --

    pub fn intro(_msg: impl AsRef<str>) -> Result<()> {
        // classic UI historically has no banner at startup
        Ok(())
    }

    pub fn outro(msg: impl AsRef<str>) -> Result<()> {
        eprintln!("{} {}", emoji::SPARKLE, style(msg.as_ref()).bold().green());
        Ok(())
    }

    pub fn outro_cancel(msg: impl AsRef<str>) -> Result<()> {
        eprintln!("{} {}", emoji::ERROR, style(msg.as_ref()).bold().red());
        Ok(())
    }

    pub fn info(msg: impl AsRef<str>) -> Result<()> {
        eprintln!("{} {}", emoji::DIAMOND, msg.as_ref());
        Ok(())
    }

    pub fn warning(msg: impl AsRef<str>) -> Result<()> {
        eprintln!("{} {}", emoji::WARN, style(msg.as_ref()).yellow());
        Ok(())
    }

    pub fn note(title: impl AsRef<str>, content: impl AsRef<str>) -> Result<()> {
        eprintln!(
            "\n{} {}\n{}\n",
            emoji::DIAMOND,
            style(title.as_ref()).bold().cyan(),
            content.as_ref()
        );
        Ok(())
    }

    // -- prompt widgets --

    fn styled_prompt(prompt: &str, default: Option<&str>) -> String {
        let base = format!("{} {}", emoji::SHRUG, style(prompt).bold());
        match default {
            Some(d) => format!("{base} [default: {}]", style(d).bold()),
            None => base,
        }
    }

    pub fn input(
        prompt: &str,
        default: Option<&str>,
        validate: Option<Validator>,
    ) -> Result<String> {
        let mut input = Input::<String>::new().with_prompt(styled_prompt(prompt, default));
        if let Some(s) = default {
            input = input.default(s.to_owned());
        }
        if let Some(v) = validate {
            input = input.validate_with(move |s: &String| -> std::result::Result<(), String> {
                v(s.as_str())
            });
        }
        Ok(input.interact()?)
    }

    pub fn select(prompt: &str, choices: &[String], initial: usize) -> Result<usize> {
        Ok(Select::with_theme(&ColorfulTheme::default())
            .with_prompt(styled_prompt(prompt, None))
            .items(choices)
            .default(initial.min(choices.len().saturating_sub(1)))
            .interact()?)
    }

    pub fn multiselect(
        prompt: &str,
        choices: &[String],
        initial_flags: &[bool],
    ) -> Result<Vec<usize>> {
        let flags: Vec<bool> = if initial_flags.len() == choices.len() {
            initial_flags.to_vec()
        } else {
            vec![false; choices.len()]
        };
        Ok(MultiSelect::with_theme(&ColorfulTheme::default())
            .with_prompt(styled_prompt(prompt, None))
            .items(choices)
            .defaults(&flags)
            .interact()?)
    }

    pub fn confirm(prompt: &str, default: bool) -> Result<bool> {
        Ok(Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt(styled_prompt(prompt, None))
            .default(default)
            .interact()?)
    }

    pub fn editor(initial: &str) -> Result<Option<String>> {
        Ok(Editor::default().edit(initial)?)
    }
}

#[cfg(feature = "new-ui")]
mod ui_next {
    use super::{Result, Validator};

    // -- status output --

    pub fn intro(msg: impl AsRef<str>) -> Result<()> {
        cliclack::intro(msg.as_ref())?;
        Ok(())
    }

    pub fn outro(msg: impl AsRef<str>) -> Result<()> {
        cliclack::outro(msg.as_ref())?;
        Ok(())
    }

    pub fn outro_cancel(msg: impl AsRef<str>) -> Result<()> {
        cliclack::outro_cancel(msg.as_ref())?;
        Ok(())
    }

    pub fn info(msg: impl AsRef<str>) -> Result<()> {
        cliclack::log::info(msg.as_ref())?;
        Ok(())
    }

    pub fn warning(msg: impl AsRef<str>) -> Result<()> {
        cliclack::log::warning(msg.as_ref())?;
        Ok(())
    }

    pub fn note(title: impl AsRef<str>, content: impl AsRef<str>) -> Result<()> {
        cliclack::note(title.as_ref(), content.as_ref())?;
        Ok(())
    }

    // -- prompt widgets --

    pub fn input(
        prompt: &str,
        default: Option<&str>,
        validate: Option<Validator>,
    ) -> Result<String> {
        let mut input = cliclack::input(prompt);
        if let Some(s) = default {
            input = input.default_input(s).placeholder(s);
        }
        if let Some(v) = validate {
            input = input.validate(move |s: &String| v(s.as_str()));
        }
        let result: String = input.interact()?;
        Ok(result)
    }

    pub fn select(prompt: &str, choices: &[String], initial: usize) -> Result<usize> {
        let initial = initial.min(choices.len().saturating_sub(1));
        let mut select = cliclack::select(prompt);
        for (i, choice) in choices.iter().enumerate() {
            let hint = if i == initial { "default" } else { "" };
            select = select.item(i, choice, hint);
        }
        Ok(select.initial_value(initial).interact()?)
    }

    pub fn multiselect(
        prompt: &str,
        choices: &[String],
        initial_flags: &[bool],
    ) -> Result<Vec<usize>> {
        let mut ms = cliclack::multiselect(prompt).required(false);
        let initial: Vec<usize> = (0..choices.len())
            .filter(|i| initial_flags.get(*i).copied().unwrap_or(false))
            .collect();
        for (i, choice) in choices.iter().enumerate() {
            let hint = if initial.contains(&i) { "default" } else { "" };
            ms = ms.item(i, choice, hint);
        }
        if !initial.is_empty() {
            ms = ms.initial_values(initial);
        }
        Ok(ms.interact()?)
    }

    pub fn confirm(prompt: &str, default: bool) -> Result<bool> {
        let chosen: bool = cliclack::confirm(prompt)
            .initial_value(default)
            .interact()?;
        Ok(chosen)
    }

    pub fn editor(initial: &str) -> Result<Option<String>> {
        use std::io::Write;
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_else(|_| {
                if cfg!(windows) {
                    "notepad".to_string()
                } else {
                    "vi".to_string()
                }
            });

        let mut tmp = tempfile::Builder::new().suffix(".txt").tempfile()?;
        write!(tmp, "{}", initial)?;
        tmp.flush()?;

        let path = tmp.path().to_owned();
        let status = std::process::Command::new(&editor).arg(&path).status()?;

        if !status.success() {
            return Ok(None);
        }

        let content = fs_err::read_to_string(&path)?;
        if content == initial {
            Ok(None)
        } else {
            Ok(Some(content))
        }
    }
}

macro_rules! dispatch {
    ($f:ident($($arg:expr),*)) => {{
        #[cfg(feature = "new-ui")]
        if is_next() {
            return ui_next::$f($($arg),*);
        }
        ui_classic::$f($($arg),*)
    }};
}

pub fn intro(msg: impl AsRef<str>) -> Result<()> {
    dispatch!(intro(msg))
}

pub fn outro(msg: impl AsRef<str>) -> Result<()> {
    dispatch!(outro(msg))
}

pub fn outro_cancel(msg: impl AsRef<str>) -> Result<()> {
    dispatch!(outro_cancel(msg))
}

pub fn info(msg: impl AsRef<str>) -> Result<()> {
    dispatch!(info(msg))
}

pub fn warning(msg: impl AsRef<str>) -> Result<()> {
    dispatch!(warning(msg))
}

pub fn note(title: impl AsRef<str>, content: impl AsRef<str>) -> Result<()> {
    dispatch!(note(title, content))
}

pub fn input(prompt: &str, default: Option<&str>, validate: Option<Validator>) -> Result<String> {
    dispatch!(input(prompt, default, validate))
}

/// Returns the index of the chosen item.
pub fn select(prompt: &str, choices: &[String], initial: usize) -> Result<usize> {
    dispatch!(select(prompt, choices, initial))
}

/// Returns the indices of the chosen items.
pub fn multiselect(prompt: &str, choices: &[String], initial_flags: &[bool]) -> Result<Vec<usize>> {
    dispatch!(multiselect(prompt, choices, initial_flags))
}

pub fn confirm(prompt: &str, default: bool) -> Result<bool> {
    dispatch!(confirm(prompt, default))
}

pub fn editor(initial: &str) -> Result<Option<String>> {
    dispatch!(editor(initial))
}
