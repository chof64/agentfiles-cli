use crate::commands::Context;
use crate::fs_util;
use crate::harness::{Harness, Target};
use crate::prompt;
use crate::repo::{self, EphemeralRepo};
use anyhow::{Context as _, Result, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const REPO_INSTRUCTIONS_PATH: &str = "instructions/AGENTS.md";

pub fn upload(ctx: &Context, path: Option<String>) -> Result<()> {
    let src = match path {
        Some(raw) => fs_util::expand_user_path(&raw, &ctx.cwd, &ctx.home),
        None => Harness::standard_instructions_path(&ctx.home),
    };
    if !src.is_file() {
        bail!("instructions file not found at {}", src.display());
    }

    let raw_bytes = std::fs::read(&src).with_context(|| format!("reading {}", src.display()))?;
    let reversed = ctx.renderer().reverse(&raw_bytes);

    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let dst = repo.dir.join(REPO_INSTRUCTIONS_PATH);
    fs_util::write_atomic(&dst, &reversed)?;

    if repo.commit_and_push(
        &[REPO_INSTRUCTIONS_PATH],
        "upload instructions",
        repo::owner_from_slug(&local.remote),
    )? {
        println!(
            "uploaded {} -> {} ({REPO_INSTRUCTIONS_PATH})",
            src.display(),
            local.remote
        );
    } else {
        println!("{REPO_INSTRUCTIONS_PATH} unchanged in {}", local.remote);
    }
    Ok(())
}

pub fn add(ctx: &Context, to: Vec<Target>) -> Result<()> {
    if to.is_empty() {
        bail!("specify --to <target,...> to install instructions");
    }

    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let src = repo.dir.join(REPO_INSTRUCTIONS_PATH);
    if !src.is_file() {
        bail!(
            "no {REPO_INSTRUCTIONS_PATH} found in {} — run `agentfiles instructions upload` first",
            local.remote
        );
    }

    let raw = std::fs::read(&src).with_context(|| format!("reading {}", src.display()))?;
    let rendered = ctx.renderer().render(&raw);

    let targets = resolve_instruction_targets(&ctx.home, &to);
    for (path, labels) in targets {
        fs_util::write_atomic(&path, &rendered)?;
        println!(
            "installed instructions -> {} ({})",
            path.display(),
            labels.join(", ")
        );
    }
    Ok(())
}

pub fn list(ctx: &Context) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let src = repo.dir.join(REPO_INSTRUCTIONS_PATH);

    let rendered = if src.is_file() {
        let raw = std::fs::read(&src).with_context(|| format!("reading {}", src.display()))?;
        let text = String::from_utf8_lossy(&raw);
        let lines = text.lines().count();
        println!(
            "library: {REPO_INSTRUCTIONS_PATH} ({lines} lines, {} bytes)",
            raw.len()
        );
        Some(ctx.renderer().render(&raw))
    } else {
        println!("library: {REPO_INSTRUCTIONS_PATH} (not uploaded yet)");
        None
    };

    for (label, path) in all_instruction_locations(&ctx.home) {
        let status = if !fs_util::path_exists_or_symlink(&path) {
            "not installed"
        } else {
            match std::fs::read(&path) {
                Ok(local_bytes) => match &rendered {
                    Some(expected) if &local_bytes == expected => "synced",
                    Some(_) => "drifted",
                    None => "installed locally",
                },
                Err(_) => "broken symlink",
            }
        };
        println!("{label:<14} {:<42} [{status}]", path.display());
    }
    Ok(())
}

pub fn remove(ctx: &Context, from: Vec<Target>) -> Result<()> {
    if !from.is_empty() {
        return remove_local(ctx, &from);
    }

    let local = ctx.load()?;
    let ok = prompt::confirm(
        ctx.confirm,
        &format!(
            "Remove {REPO_INSTRUCTIONS_PATH} from the remote library ({})? Local copies will not be removed.",
            local.remote
        ),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let src = repo.dir.join(REPO_INSTRUCTIONS_PATH);
    if !fs_util::remove_path_if_exists(&src)? {
        bail!("{REPO_INSTRUCTIONS_PATH} not found in {}", local.remote);
    }

    repo.commit_and_push(
        &[REPO_INSTRUCTIONS_PATH],
        "remove instructions",
        repo::owner_from_slug(&local.remote),
    )?;
    println!("removed {REPO_INSTRUCTIONS_PATH} from {}", local.remote);

    let remaining: Vec<String> = all_instruction_locations(&ctx.home)
        .into_iter()
        .filter(|(_, p)| fs_util::path_exists_or_symlink(p))
        .map(|(label, p)| format!("{label} ({})", p.display()))
        .collect();
    if !remaining.is_empty() {
        println!(
            "note: instructions still exist locally in: {}",
            remaining.join(", ")
        );
    }
    Ok(())
}

fn remove_local(ctx: &Context, from: &[Target]) -> Result<()> {
    let targets = resolve_instruction_targets(&ctx.home, from);
    let existing: Vec<(PathBuf, Vec<&'static str>)> = targets
        .into_iter()
        .filter(|(path, _)| fs_util::path_exists_or_symlink(path))
        .collect();

    if existing.is_empty() {
        bail!("instructions are not installed in any requested target");
    }

    let std_path = Harness::standard_instructions_path(&ctx.home);
    if existing.iter().any(|(p, _)| p == &std_path) {
        let symlinked_by = harnesses_symlinking_to(&ctx.home, &std_path);
        if !symlinked_by.is_empty() {
            let names: Vec<_> = symlinked_by.iter().map(|h| h.as_str()).collect();
            let ok = prompt::confirm(
                ctx.confirm,
                &format!(
                    "{} is symlinked by: {}. Remove it anyway?",
                    std_path.display(),
                    names.join(", ")
                ),
            )?;
            if !ok {
                println!("cancelled");
                return Ok(());
            }
        }
    }

    for (path, labels) in existing {
        fs_util::remove_path_if_exists(&path)?;
        println!("removed {} ({})", path.display(), labels.join(", "));
    }
    Ok(())
}

fn resolve_instruction_targets(
    home: &Path,
    targets: &[Target],
) -> Vec<(PathBuf, Vec<&'static str>)> {
    let mut grouped: BTreeMap<PathBuf, Vec<&'static str>> = BTreeMap::new();
    for target in targets {
        match target {
            Target::Standard => {
                push_label(
                    &mut grouped,
                    Harness::standard_instructions_path(home),
                    "standard",
                );
            }
            Target::Antigravity => {
                push_label(
                    &mut grouped,
                    Harness::Antigravity.instructions_path(home),
                    "antigravity",
                );
            }
            Target::Claude => {
                push_label(
                    &mut grouped,
                    Harness::Claude.instructions_path(home),
                    "claude",
                );
            }
            Target::Codex => {
                push_label(
                    &mut grouped,
                    Harness::Codex.instructions_path(home),
                    "codex",
                );
            }
            Target::Gemini => {
                push_label(
                    &mut grouped,
                    Harness::Gemini.instructions_path(home),
                    "gemini",
                );
            }
            Target::Opencode => {
                push_label(
                    &mut grouped,
                    Harness::Opencode.instructions_path(home),
                    "opencode",
                );
            }
            Target::All => {
                push_label(
                    &mut grouped,
                    Harness::standard_instructions_path(home),
                    "standard",
                );
                for harness in Harness::ALL {
                    push_label(
                        &mut grouped,
                        harness.instructions_path(home),
                        harness.as_str(),
                    );
                }
            }
        }
    }
    grouped.into_iter().collect()
}

fn push_label(
    grouped: &mut BTreeMap<PathBuf, Vec<&'static str>>,
    path: PathBuf,
    label: &'static str,
) {
    let entry = grouped.entry(path).or_default();
    if !entry.contains(&label) {
        entry.push(label);
    }
}

fn all_instruction_locations(home: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut out = vec![("standard", Harness::standard_instructions_path(home))];
    for harness in Harness::ALL {
        out.push((harness.as_str(), harness.instructions_path(home)));
    }
    out
}

fn harnesses_symlinking_to(home: &Path, target: &Path) -> Vec<Harness> {
    let real_target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let mut out = Vec::new();
    for harness in Harness::ALL {
        let p = harness.instructions_path(home);
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if !meta.file_type().is_symlink() {
            continue;
        }
        let Ok(raw_link) = std::fs::read_link(&p) else {
            continue;
        };
        let resolved = if raw_link.is_absolute() {
            raw_link
        } else {
            p.parent().unwrap_or(home).join(raw_link)
        };
        let canonical = std::fs::canonicalize(&resolved).unwrap_or(resolved);
        if canonical == real_target || canonical == target {
            out.push(harness);
        }
    }
    out
}
