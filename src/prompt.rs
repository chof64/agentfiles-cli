use anyhow::{Context, Result, bail};
use std::io::{BufRead, IsTerminal, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmPolicy {
    Interactive,
    AlwaysYes,
    AlwaysNo,
}

pub fn confirm(policy: ConfirmPolicy, message: &str) -> Result<bool> {
    match policy {
        ConfirmPolicy::AlwaysYes => Ok(true),
        ConfirmPolicy::AlwaysNo => Ok(false),
        ConfirmPolicy::Interactive => {
            if !std::io::stdin().is_terminal() {
                bail!("{message}\nnon-interactive stdin; re-run with --yes to confirm");
            }
            let stdin = std::io::stdin();
            let mut reader = stdin.lock();
            let mut stderr = std::io::stderr().lock();
            confirm_with_io(&mut reader, &mut stderr, message)
        }
    }
}

pub fn confirm_with_io<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    message: &str,
) -> Result<bool> {
    write!(writer, "{message} [y/N] ").context("writing confirmation prompt")?;
    writer.flush().context("flushing confirmation prompt")?;
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .context("reading confirmation response")?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(matches!(answer.as_str(), "y" | "yes"))
}

pub trait Selector {
    fn multi_select(&self, prompt: &str, items: &[String]) -> Result<Vec<usize>>;
    fn select(&self, prompt: &str, items: &[String]) -> Result<Option<usize>>;
}

pub struct DialoguerSelector;

impl Selector for DialoguerSelector {
    fn multi_select(&self, prompt: &str, items: &[String]) -> Result<Vec<usize>> {
        if !std::io::stdin().is_terminal() {
            bail!("{prompt}\nnon-interactive stdin; pass explicit arguments instead");
        }
        Ok(dialoguer::MultiSelect::new()
            .with_prompt(prompt)
            .items(items)
            .interact_opt()
            .with_context(|| format!("running multi-select prompt: {prompt}"))?
            .unwrap_or_default())
    }

    fn select(&self, prompt: &str, items: &[String]) -> Result<Option<usize>> {
        if !std::io::stdin().is_terminal() {
            bail!("{prompt}\nnon-interactive stdin; pass explicit arguments instead");
        }
        dialoguer::Select::new()
            .with_prompt(prompt)
            .items(items)
            .interact_opt()
            .with_context(|| format!("running selection prompt: {prompt}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn confirm_policies_without_io() {
        assert!(confirm(ConfirmPolicy::AlwaysYes, "proceed?").unwrap());
        assert!(!confirm(ConfirmPolicy::AlwaysNo, "proceed?").unwrap());
    }

    #[test]
    fn confirm_parses_yes_and_no() {
        for input in ["y\n", "Y\n", "yes\n", "YES\n"] {
            let mut r = Cursor::new(input);
            let mut w = Vec::new();
            assert!(confirm_with_io(&mut r, &mut w, "delete?").unwrap());
            assert!(String::from_utf8(w).unwrap().contains("[y/N]"));
        }
        for input in ["\n", "n\n", "no\n", "maybe\n"] {
            let mut r = Cursor::new(input);
            let mut w = Vec::new();
            assert!(!confirm_with_io(&mut r, &mut w, "delete?").unwrap());
        }
    }
}
