use crate::commands::Context;
use crate::config::SyncState;
use crate::fs_util;
use crate::harness::Harness;
use crate::prompt::{self, ConfirmPolicy, DialoguerSelector, Selector};
use crate::repo::{self, EphemeralRepo};
use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value};
use similar::TextDiff;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const SKILL_LOCK_FILE: &str = ".skill-lock.json";
const SKILL_LOCK_VERSION: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillStatus {
    Synced,
    LocalOnly,
    RemoteOnly,
    RemoteDeleted,
    LocalAhead,
    RemoteAhead,
    Diverged,
    Differs,
}

impl SkillStatus {
    pub fn label(self) -> &'static str {
        match self {
            SkillStatus::Synced => "synced",
            SkillStatus::LocalOnly => "local only",
            SkillStatus::RemoteOnly => "remote only",
            SkillStatus::RemoteDeleted => "deleted remotely",
            SkillStatus::LocalAhead => "local -> library",
            SkillStatus::RemoteAhead => "library -> local",
            SkillStatus::Diverged => "diverged",
            SkillStatus::Differs => "differs",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyncOptions {
    pub skill: Option<String>,
    pub all: bool,
    pub dry_run: bool,
    pub force: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncDirection {
    Push,
    Pull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveScope {
    Local,
    Remote,
    Both,
}

#[derive(Debug, Clone, Default)]
pub struct RemoveOptions {
    pub skill: Option<String>,
    pub scope: Option<RemoveScope>,
    pub dry_run: bool,
}

struct SkillEntry {
    name: String,
    local_dir: PathBuf,
    remote_dir: PathBuf,
    local_files: Option<BTreeMap<String, Vec<u8>>>,
    remote_files: Option<BTreeMap<String, Vec<u8>>>,
    local_hash: Option<String>,
    remote_hash: Option<String>,
    status: SkillStatus,
}

impl SkillEntry {
    fn location_label(&self) -> &'static str {
        match (self.local_files.is_some(), self.remote_files.is_some()) {
            (true, true) => "both",
            (true, false) => "local",
            (false, true) => "library",
            (false, false) => "missing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangeKind {
    Added,
    Removed,
    Modified,
}

struct FileChange {
    rel: String,
    kind: ChangeKind,
}

pub fn list(ctx: &Context) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let state = SyncState::load_or_default(&ctx.state_path())?;
    let local_root = Harness::standard_skills_dir(&ctx.home);
    let remote_root = repo.dir.join("skills");

    let entries = inspect_all_skills(&local_root, &remote_root, &state)?;
    if entries.is_empty() {
        println!("no skills found locally or in {}", local.remote);
        return Ok(());
    }

    print_skill_table(&entries);
    Ok(())
}

pub fn status(ctx: &Context) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let state = SyncState::load_or_default(&ctx.state_path())?;
    let local_root = Harness::standard_skills_dir(&ctx.home);
    let remote_root = repo.dir.join("skills");

    let entries = inspect_all_skills(&local_root, &remote_root, &state)?;
    if entries.is_empty() {
        println!("no skills found locally or in {}", local.remote);
        return Ok(());
    }

    let changed: Vec<_> = entries
        .into_iter()
        .filter(|e| e.status != SkillStatus::Synced)
        .collect();
    if changed.is_empty() {
        println!("all skills synced with {}", local.remote);
        return Ok(());
    }

    let mut to_push = 0usize;
    let mut to_pull = 0usize;
    let mut deleted_remotely = 0usize;
    let mut diverged = 0usize;
    let mut differs = 0usize;

    print_skill_table(&changed);
    for entry in &changed {
        match entry.status {
            SkillStatus::LocalOnly | SkillStatus::LocalAhead => to_push += 1,
            SkillStatus::RemoteOnly | SkillStatus::RemoteAhead => to_pull += 1,
            SkillStatus::RemoteDeleted => deleted_remotely += 1,
            SkillStatus::Diverged => diverged += 1,
            SkillStatus::Differs => differs += 1,
            SkillStatus::Synced => {}
        }
    }

    let mut summary = Vec::new();
    if to_push > 0 {
        summary.push(format!("{to_push} to push"));
    }
    if to_pull > 0 {
        summary.push(format!("{to_pull} to pull"));
    }
    if deleted_remotely > 0 {
        summary.push(format!("{deleted_remotely} deleted remotely"));
    }
    if diverged > 0 {
        summary.push(format!("{diverged} diverged"));
    }
    if differs > 0 {
        summary.push(format!("{differs} differs"));
    }
    println!("\nsummary: {}", summary.join(", "));
    Ok(())
}

pub fn diff(ctx: &Context, skill: Option<String>, stat_only: bool) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let state = SyncState::load_or_default(&ctx.state_path())?;
    let local_root = Harness::standard_skills_dir(&ctx.home);
    let remote_root = repo.dir.join("skills");

    if let Some(name) = skill {
        fs_util::validate_name(&name, "skill")?;
        let Some(entry) = inspect_skill(&name, &local_root, &remote_root, &state)? else {
            bail!("skill '{name}' not found locally or in {}", local.remote);
        };
        if entry.status == SkillStatus::Synced {
            println!("{name}: synced with {}", local.remote);
            return Ok(());
        }
        print_skill_diff(&entry, true, stat_only);
        return Ok(());
    }

    let entries: Vec<_> = inspect_all_skills(&local_root, &remote_root, &state)?
        .into_iter()
        .filter(|e| e.status != SkillStatus::Synced)
        .collect();
    if entries.is_empty() {
        println!("all skills synced with {}", local.remote);
        return Ok(());
    }

    for (idx, entry) in entries.iter().enumerate() {
        if idx > 0 {
            println!();
        }
        print_skill_diff(entry, false, stat_only);
    }
    Ok(())
}

pub fn push(ctx: &Context, opts: SyncOptions) -> Result<()> {
    push_with_selector(ctx, opts, &DialoguerSelector)
}

pub fn push_with_selector(ctx: &Context, opts: SyncOptions, selector: &dyn Selector) -> Result<()> {
    if opts.skill.is_some() && opts.all {
        bail!("cannot combine a skill name with --all");
    }

    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let mut state = SyncState::load_or_default(&ctx.state_path())?;
    let local_root = Harness::standard_skills_dir(&ctx.home);
    let remote_root = repo.dir.join("skills");

    let (selected, seeded) = select_sync_targets(
        SyncDirection::Push,
        &local.remote,
        &local_root,
        &remote_root,
        &mut state,
        &opts,
        selector,
    )?;
    if selected.is_empty() {
        if !opts.dry_run && seeded {
            state.save(&ctx.state_path())?;
        }
        return Ok(());
    }

    if opts.skill.is_none() {
        for entry in &selected {
            validate_skill_md(&entry.local_dir, &entry.name)?;
            if entry.local_files.as_ref().is_none_or(BTreeMap::is_empty) {
                bail!("skill '{}' contains no copyable files", entry.name);
            }
        }
    }

    guard_sync_conflicts(SyncDirection::Push, &selected, opts.force)?;

    let empty = BTreeMap::new();
    for entry in &selected {
        println!("=== {} [{}] ===", entry.name, entry.status.label());
        let old = entry.remote_files.as_ref().unwrap_or(&empty);
        let new = entry.local_files.as_ref().unwrap_or(&empty);
        print!("{}", format_stat_lines(&compute_file_changes(old, new)));
    }

    let names: Vec<String> = selected.iter().map(|e| e.name.clone()).collect();
    if opts.dry_run {
        println!(
            "dry-run: would push {} to {}",
            names.join(", "),
            local.remote
        );
        return Ok(());
    }

    let ok = prompt::confirm(
        ctx.confirm,
        &format!(
            "Push {} skill(s) ({}) to {}?",
            names.len(),
            names.join(", "),
            local.remote
        ),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    let local_lock_path = ctx.home.join(".agents").join(SKILL_LOCK_FILE);
    let remote_lock_path = repo.dir.join(SKILL_LOCK_FILE);
    sync_lock_entries_to_remote(&local_lock_path, &remote_lock_path, &names, &local.remote)?;

    for entry in &selected {
        fs_util::copy_dir_clean(&entry.local_dir, &entry.remote_dir)?;
        let hash = entry
            .local_hash
            .clone()
            .with_context(|| format!("missing local hash for '{}'", entry.name))?;
        state.skills.insert(entry.name.clone(), hash);
    }

    let stage_paths = collect_stage_paths(&repo);
    let msg = if names.len() == 1 {
        format!("push skill {}", names[0])
    } else {
        format!("push skills: {}", names.join(", "))
    };
    if !stage_paths.is_empty()
        && repo.commit_and_push(&stage_paths, &msg, repo::owner_from_slug(&local.remote))?
    {
        println!("pushed {} to {}", names.join(", "), local.remote);
    } else {
        println!("{} unchanged in {}", names.join(", "), local.remote);
    }
    state.save(&ctx.state_path())?;
    Ok(())
}

pub fn pull(ctx: &Context, opts: SyncOptions) -> Result<()> {
    pull_with_selector(ctx, opts, &DialoguerSelector)
}

pub fn pull_with_selector(ctx: &Context, opts: SyncOptions, selector: &dyn Selector) -> Result<()> {
    if opts.skill.is_some() && opts.all {
        bail!("cannot combine a skill name with --all");
    }

    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let mut state = SyncState::load_or_default(&ctx.state_path())?;
    let local_root = Harness::standard_skills_dir(&ctx.home);
    let remote_root = repo.dir.join("skills");

    let (selected, seeded) = select_sync_targets(
        SyncDirection::Pull,
        &local.remote,
        &local_root,
        &remote_root,
        &mut state,
        &opts,
        selector,
    )?;
    if selected.is_empty() {
        if !opts.dry_run && seeded {
            state.save(&ctx.state_path())?;
        }
        return Ok(());
    }

    guard_sync_conflicts(SyncDirection::Pull, &selected, opts.force)?;

    let empty = BTreeMap::new();
    for entry in &selected {
        println!("=== {} [{}] ===", entry.name, entry.status.label());
        let old = entry.local_files.as_ref().unwrap_or(&empty);
        let new = entry.remote_files.as_ref().unwrap_or(&empty);
        print!("{}", format_stat_lines(&compute_file_changes(old, new)));
    }

    let names: Vec<String> = selected.iter().map(|e| e.name.clone()).collect();
    if opts.dry_run {
        println!(
            "dry-run: would pull {} into {}",
            names.join(", "),
            local_root.display()
        );
        return Ok(());
    }

    let ok = prompt::confirm(
        ctx.confirm,
        &format!(
            "Pull {} skill(s) ({}) into {}?",
            names.len(),
            names.join(", "),
            local_root.display()
        ),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    let local_lock_path = ctx.home.join(".agents").join(SKILL_LOCK_FILE);
    let remote_lock_path = repo.dir.join(SKILL_LOCK_FILE);
    let updated_lock = prepare_local_lock_merge(&remote_lock_path, &local_lock_path, &names)?;

    for entry in &selected {
        fs_util::copy_dir_clean(&entry.remote_dir, &entry.local_dir)?;
        let hash = entry
            .remote_hash
            .clone()
            .with_context(|| format!("missing remote hash for '{}'", entry.name))?;
        state.skills.insert(entry.name.clone(), hash);
        println!("pulled {} -> {}", entry.name, entry.local_dir.display());
    }

    if let Some(lock) = updated_lock {
        save_lock_object(&local_lock_path, &lock)?;
    }
    state.save(&ctx.state_path())?;
    Ok(())
}

pub fn remove(ctx: &Context, opts: RemoveOptions) -> Result<()> {
    remove_with_selector(ctx, opts, &DialoguerSelector)
}

pub fn remove_with_selector(
    ctx: &Context,
    opts: RemoveOptions,
    selector: &dyn Selector,
) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let mut state = SyncState::load_or_default(&ctx.state_path())?;
    let local_root = Harness::standard_skills_dir(&ctx.home);
    let remote_root = repo.dir.join("skills");

    let name = match opts.skill {
        Some(raw) => {
            fs_util::validate_name(&raw, "skill")?;
            raw
        }
        None => {
            let local_dirs = scan_removable_dirs(&local_root)?;
            let remote_dirs = scan_removable_dirs(&remote_root)?;
            let all_names: BTreeSet<String> = local_dirs.union(&remote_dirs).cloned().collect();
            if all_names.is_empty() {
                println!("no skills found locally or in {}", local.remote);
                return Ok(());
            }
            let candidates: Vec<String> = all_names.into_iter().collect();
            let labels: Vec<String> = candidates
                .iter()
                .map(|n| {
                    let loc = match (local_dirs.contains(n), remote_dirs.contains(n)) {
                        (true, true) => "both",
                        (true, false) => "local",
                        (false, true) => "library",
                        (false, false) => "missing",
                    };
                    format!("{n}  [{loc}]")
                })
                .collect();
            let Some(idx) = selector.select("Select skill to remove", &labels)? else {
                println!("cancelled");
                return Ok(());
            };
            candidates[idx].clone()
        }
    };

    let local_dir = local_root.join(&name);
    let remote_dir = remote_root.join(&name);
    let exists_local = fs_util::path_exists_or_symlink(&local_dir);
    let exists_remote = fs_util::path_exists_or_symlink(&remote_dir);
    if !exists_local && !exists_remote {
        bail!("skill '{name}' not found locally or in {}", local.remote);
    }

    let scope = resolve_remove_scope(
        ctx.confirm,
        &local.remote,
        &name,
        exists_local,
        exists_remote,
        opts.scope,
        selector,
    )?;
    let Some(scope) = scope else {
        println!("cancelled");
        return Ok(());
    };

    let target_desc = match scope {
        RemoveScope::Local => format!("locally ({})", local_dir.display()),
        RemoveScope::Remote => format!("from remote library ({})", local.remote),
        RemoveScope::Both => format!(
            "locally ({}) AND from remote library ({})",
            local_dir.display(),
            local.remote
        ),
    };

    if opts.dry_run {
        println!("dry-run: would remove {name} {target_desc}");
        return Ok(());
    }

    let ok = prompt::confirm(
        ctx.confirm,
        &format!("Remove skill '{name}' {target_desc}?"),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    let local_lock_path = ctx.home.join(".agents").join(SKILL_LOCK_FILE);
    let remote_lock_path = repo.dir.join(SKILL_LOCK_FILE);

    if matches!(scope, RemoveScope::Remote | RemoveScope::Both) {
        fs_util::remove_path_if_exists(&remote_dir)?;
        remove_lock_entry(&remote_lock_path, &name, true)?;
        let stage_paths = collect_stage_paths(&repo);
        if !stage_paths.is_empty() {
            repo.commit_and_push(
                &stage_paths,
                &format!("remove skill {name}"),
                repo::owner_from_slug(&local.remote),
            )?;
        }
        println!("removed {name} from {}", local.remote);
    }

    if matches!(scope, RemoveScope::Local | RemoveScope::Both) {
        fs_util::remove_path_if_exists(&local_dir)?;
        remove_lock_entry(&local_lock_path, &name, false)?;
        println!("removed {name} from {}", local_dir.display());
    }

    if state.skills.remove(&name).is_some() {
        state.save(&ctx.state_path())?;
    }
    Ok(())
}

fn print_skill_table(entries: &[SkillEntry]) {
    println!("{:<28} {:<10} STATUS", "SKILL", "LOCATION");
    for entry in entries {
        println!(
            "{:<28} {:<10} {}",
            entry.name,
            entry.location_label(),
            entry.status.label()
        );
    }
}

fn conflict_reason(direction: SyncDirection, entry: &SkillEntry) -> Option<&'static str> {
    match direction {
        SyncDirection::Push => matches!(
            entry.status,
            SkillStatus::RemoteAhead
                | SkillStatus::Diverged
                | SkillStatus::Differs
                | SkillStatus::RemoteDeleted
        )
        .then(|| entry.status.label()),
        SyncDirection::Pull => {
            if entry.local_files.is_none() && fs_util::path_exists_or_symlink(&entry.local_dir) {
                Some("local path exists without SKILL.md")
            } else if matches!(
                entry.status,
                SkillStatus::LocalAhead | SkillStatus::Diverged | SkillStatus::Differs
            ) {
                Some(entry.status.label())
            } else {
                None
            }
        }
    }
}

fn seed_synced_baselines(state: &mut SyncState, entries: &[SkillEntry]) -> bool {
    let mut changed = false;
    for entry in entries {
        if entry.status == SkillStatus::Synced
            && let Some(hash) = &entry.local_hash
            && state.skills.get(&entry.name) != Some(hash)
        {
            state.skills.insert(entry.name.clone(), hash.clone());
            changed = true;
        }
    }
    changed
}

fn select_sync_targets(
    direction: SyncDirection,
    remote_slug: &str,
    local_root: &Path,
    remote_root: &Path,
    state: &mut SyncState,
    opts: &SyncOptions,
    selector: &dyn Selector,
) -> Result<(Vec<SkillEntry>, bool)> {
    if let Some(name) = &opts.skill {
        fs_util::validate_name(name, "skill")?;
        let entry = match direction {
            SyncDirection::Push => {
                let local_dir = local_root.join(name);
                if !fs_util::path_exists_or_symlink(&local_dir) {
                    bail!("skill '{name}' not found in {}", local_root.display());
                }
                validate_skill_md(&local_dir, name)?;
                let entry =
                    inspect_skill(name, local_root, remote_root, state)?.with_context(|| {
                        format!("skill '{name}' not found in {}", local_root.display())
                    })?;
                if entry.local_files.as_ref().is_none_or(BTreeMap::is_empty) {
                    bail!("skill '{name}' contains no copyable files");
                }
                entry
            }
            SyncDirection::Pull => {
                let remote_dir = remote_root.join(name);
                if !is_skill_dir(&remote_dir) {
                    bail!("skill '{name}' not found in {remote_slug}");
                }
                inspect_skill(name, local_root, remote_root, state)?
                    .with_context(|| format!("skill '{name}' not found in {remote_slug}"))?
            }
        };
        if entry.status == SkillStatus::Synced {
            let seeded = if !opts.dry_run {
                seed_synced_baselines(state, std::slice::from_ref(&entry))
            } else {
                false
            };
            println!("{name}: already synced with {remote_slug}");
            return Ok((Vec::new(), seeded));
        }
        return Ok((vec![entry], false));
    }

    let entries = inspect_all_skills(local_root, remote_root, state)?;
    let seeded = if !opts.dry_run {
        seed_synced_baselines(state, &entries)
    } else {
        false
    };
    let changed: Vec<SkillEntry> = entries
        .into_iter()
        .filter(|e| {
            let exists_on_source = match direction {
                SyncDirection::Push => e.local_files.is_some(),
                SyncDirection::Pull => e.remote_files.is_some(),
            };
            exists_on_source && e.status != SkillStatus::Synced
        })
        .collect();

    let (verb, scope_label, prompt_msg) = match direction {
        SyncDirection::Push => ("push", "local", "Select skills to push"),
        SyncDirection::Pull => ("pull", "library", "Select skills to pull"),
    };

    if opts.all {
        let mut selected = Vec::new();
        let mut skipped = Vec::new();
        for entry in changed {
            if let Some(reason) = conflict_reason(direction, &entry)
                && !opts.force
            {
                skipped.push(format!("{} ({reason})", entry.name));
            } else {
                selected.push(entry);
            }
        }
        if !skipped.is_empty() {
            eprintln!(
                "warning: skipped conflicted skill(s): {} (inspect with `agentfiles skills diff` or pass --force)",
                skipped.join(", ")
            );
        }
        if selected.is_empty() {
            if skipped.is_empty() {
                println!("nothing to {verb} (all {scope_label} skills synced with {remote_slug})");
            } else {
                println!("nothing to {verb} (all changed skills were skipped due to conflicts)");
            }
        }
        return Ok((selected, seeded));
    }

    if changed.is_empty() {
        println!("nothing to {verb} (all {scope_label} skills synced with {remote_slug})");
        return Ok((Vec::new(), seeded));
    }

    let labels: Vec<String> = changed
        .iter()
        .map(|e| format!("{}  [{}]", e.name, e.status.label()))
        .collect();
    let indices = selector.multi_select(prompt_msg, &labels)?;
    if indices.is_empty() {
        println!("cancelled");
        return Ok((Vec::new(), seeded));
    }

    let wanted: BTreeSet<usize> = indices.into_iter().collect();
    let selected = changed
        .into_iter()
        .enumerate()
        .filter(|(i, _)| wanted.contains(i))
        .map(|(_, e)| e)
        .collect();
    Ok((selected, seeded))
}

fn guard_sync_conflicts(
    direction: SyncDirection,
    selected: &[SkillEntry],
    force: bool,
) -> Result<()> {
    if force {
        return Ok(());
    }
    let blocked: Vec<String> = selected
        .iter()
        .filter_map(|entry| {
            conflict_reason(direction, entry).map(|reason| format!("{} ({reason})", entry.name))
        })
        .collect();
    if !blocked.is_empty() {
        let (verb, target) = match direction {
            SyncDirection::Push => ("push over remote changes", "remote"),
            SyncDirection::Pull => ("pull over local changes", "local"),
        };
        bail!(
            "refusing to {verb} for {}; inspect with `agentfiles skills diff <name>` or re-run with --force to overwrite {target}",
            blocked.join(", ")
        );
    }
    Ok(())
}

fn resolve_remove_scope(
    policy: ConfirmPolicy,
    remote_slug: &str,
    name: &str,
    exists_local: bool,
    exists_remote: bool,
    requested: Option<RemoveScope>,
    selector: &dyn Selector,
) -> Result<Option<RemoveScope>> {
    match requested {
        Some(RemoveScope::Local) => {
            if !exists_local {
                bail!("skill '{name}' is not installed locally");
            }
            Ok(Some(RemoveScope::Local))
        }
        Some(RemoveScope::Remote) => {
            if !exists_remote {
                bail!("skill '{name}' not found in {remote_slug}");
            }
            Ok(Some(RemoveScope::Remote))
        }
        Some(RemoveScope::Both) => {
            if !exists_local {
                bail!(
                    "skill '{name}' is missing locally (exists only in {remote_slug}); pass --remote instead"
                );
            }
            if !exists_remote {
                bail!(
                    "skill '{name}' is missing in {remote_slug} (exists only locally); pass --local instead"
                );
            }
            Ok(Some(RemoveScope::Both))
        }
        None => match (exists_local, exists_remote) {
            (true, false) => Ok(Some(RemoveScope::Local)),
            (false, true) => Ok(Some(RemoveScope::Remote)),
            (true, true) => {
                if policy != ConfirmPolicy::Interactive {
                    bail!(
                        "skill '{name}' exists both locally and in {remote_slug}; specify --local, --remote, or --both"
                    );
                }
                let choices = vec![
                    "Local only".to_string(),
                    "Remote only".to_string(),
                    "Both local and remote".to_string(),
                    "Cancel".to_string(),
                ];
                let pick = selector.select(
                    &format!("'{name}' exists locally and in {remote_slug}. Remove from"),
                    &choices,
                )?;
                Ok(match pick {
                    Some(0) => Some(RemoveScope::Local),
                    Some(1) => Some(RemoveScope::Remote),
                    Some(2) => Some(RemoveScope::Both),
                    _ => None,
                })
            }
            (false, false) => Ok(None),
        },
    }
}

fn inspect_all_skills(
    local_root: &Path,
    remote_root: &Path,
    state: &SyncState,
) -> Result<Vec<SkillEntry>> {
    let mut names = scan_skills_dir(local_root)?;
    names.extend(scan_skills_dir(remote_root)?);
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        if let Some(entry) = inspect_skill(&name, local_root, remote_root, state)? {
            entries.push(entry);
        }
    }
    Ok(entries)
}

fn inspect_skill(
    name: &str,
    local_root: &Path,
    remote_root: &Path,
    state: &SyncState,
) -> Result<Option<SkillEntry>> {
    let local_dir = local_root.join(name);
    let remote_dir = remote_root.join(name);

    let local_files = if is_skill_dir(&local_dir) {
        Some(fs_util::collect_clean_files(&local_dir)?)
    } else {
        None
    };
    let remote_files = if is_skill_dir(&remote_dir) {
        Some(fs_util::collect_clean_files(&remote_dir)?)
    } else {
        None
    };

    let local_hash = local_files.as_ref().map(fs_util::hash_clean_files);
    let remote_hash = remote_files.as_ref().map(fs_util::hash_clean_files);
    let baseline = state.skills.get(name).map(String::as_str);

    let Some(status) = classify_status(local_hash.as_deref(), remote_hash.as_deref(), baseline)
    else {
        return Ok(None);
    };

    Ok(Some(SkillEntry {
        name: name.to_string(),
        local_dir,
        remote_dir,
        local_files,
        remote_files,
        local_hash,
        remote_hash,
        status,
    }))
}

fn classify_status(
    local_hash: Option<&str>,
    remote_hash: Option<&str>,
    baseline_hash: Option<&str>,
) -> Option<SkillStatus> {
    match (local_hash, remote_hash) {
        (Some(l), Some(r)) if l == r => Some(SkillStatus::Synced),
        (Some(l), Some(r)) => match baseline_hash {
            Some(b) if r == b => Some(SkillStatus::LocalAhead),
            Some(b) if l == b => Some(SkillStatus::RemoteAhead),
            Some(_) => Some(SkillStatus::Diverged),
            None => Some(SkillStatus::Differs),
        },
        (Some(_), None) => match baseline_hash {
            Some(_) => Some(SkillStatus::RemoteDeleted),
            None => Some(SkillStatus::LocalOnly),
        },
        (None, Some(_)) => Some(SkillStatus::RemoteOnly),
        (None, None) => None,
    }
}

fn is_skill_dir(dir: &Path) -> bool {
    dir.is_dir() && dir.join("SKILL.md").is_file()
}

fn scan_skills_dir(root: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    if !root.is_dir() {
        return Ok(names);
    }
    for entry in std::fs::read_dir(root).with_context(|| format!("reading {}", root.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if is_skill_dir(&entry.path()) {
            names.insert(name);
        }
    }
    Ok(names)
}

fn scan_removable_dirs(root: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    if !root.is_dir() {
        return Ok(names);
    }
    for entry in std::fs::read_dir(root).with_context(|| format!("reading {}", root.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_dir() || ft.is_symlink() {
            names.insert(name);
        }
    }
    Ok(names)
}

fn validate_skill_md(local_dir: &Path, name: &str) -> Result<()> {
    fs_util::validate_name(name, "skill")?;
    if !local_dir.is_dir() {
        bail!("{} is not a directory", local_dir.display());
    }
    let skill_md = local_dir.join("SKILL.md");
    let meta = std::fs::symlink_metadata(&skill_md).with_context(|| {
        format!(
            "skill '{name}' is missing SKILL.md at {}",
            skill_md.display()
        )
    })?;
    if !meta.is_file() {
        bail!(
            "skill '{name}' SKILL.md at {} must be a regular file",
            skill_md.display()
        );
    }
    let content = std::fs::read_to_string(&skill_md)
        .with_context(|| format!("reading {}", skill_md.display()))?;
    if content.trim().is_empty() {
        bail!("skill '{name}' has an empty SKILL.md");
    }
    Ok(())
}

fn compute_file_changes(
    old: &BTreeMap<String, Vec<u8>>,
    new: &BTreeMap<String, Vec<u8>>,
) -> Vec<FileChange> {
    let mut all_paths = BTreeSet::new();
    all_paths.extend(old.keys().map(String::as_str));
    all_paths.extend(new.keys().map(String::as_str));

    let mut changes = Vec::new();
    for rel in all_paths {
        match (old.get(rel), new.get(rel)) {
            (None, Some(_)) => changes.push(FileChange {
                rel: rel.to_string(),
                kind: ChangeKind::Added,
            }),
            (Some(_), None) => changes.push(FileChange {
                rel: rel.to_string(),
                kind: ChangeKind::Removed,
            }),
            (Some(a), Some(b)) if a != b => changes.push(FileChange {
                rel: rel.to_string(),
                kind: ChangeKind::Modified,
            }),
            _ => {}
        }
    }
    changes
}

fn format_stat_lines(changes: &[FileChange]) -> String {
    let mut out = String::new();
    for change in changes {
        let sigil = match change.kind {
            ChangeKind::Added => '+',
            ChangeKind::Modified => '~',
            ChangeKind::Removed => '-',
        };
        out.push_str(&format!("  {sigil} {}\n", change.rel));
    }
    out
}

fn print_skill_diff(entry: &SkillEntry, single_skill: bool, stat_only: bool) {
    let empty = BTreeMap::new();
    let (old, new, old_prefix, new_prefix) = match entry.status {
        SkillStatus::RemoteAhead | SkillStatus::RemoteOnly => (
            entry.local_files.as_ref().unwrap_or(&empty),
            entry.remote_files.as_ref().unwrap_or(&empty),
            "local",
            "library",
        ),
        _ => (
            entry.remote_files.as_ref().unwrap_or(&empty),
            entry.local_files.as_ref().unwrap_or(&empty),
            "library",
            "local",
        ),
    };

    println!("=== {} [{}] ===", entry.name, entry.status.label());
    let changes = compute_file_changes(old, new);
    print!("{}", format_stat_lines(&changes));

    let show_patches = !stat_only
        && (single_skill
            || !matches!(
                entry.status,
                SkillStatus::LocalOnly | SkillStatus::RemoteOnly | SkillStatus::RemoteDeleted
            ));
    if !show_patches {
        return;
    }

    for change in &changes {
        if !single_skill && change.kind != ChangeKind::Modified {
            continue;
        }
        let patch = format_file_patch(
            change,
            old.get(&change.rel).map(Vec::as_slice),
            new.get(&change.rel).map(Vec::as_slice),
            old_prefix,
            new_prefix,
        );
        print!("{patch}");
    }
}

fn format_file_patch(
    change: &FileChange,
    old_bytes: Option<&[u8]>,
    new_bytes: Option<&[u8]>,
    old_prefix: &str,
    new_prefix: &str,
) -> String {
    let old_label = format!("{old_prefix}/{}", change.rel);
    let new_label = format!("{new_prefix}/{}", change.rel);

    let old_bytes = old_bytes.unwrap_or(&[]);
    let new_bytes = new_bytes.unwrap_or(&[]);
    let (Ok(old_str), Ok(new_str)) = (
        std::str::from_utf8(old_bytes),
        std::str::from_utf8(new_bytes),
    ) else {
        return match change.kind {
            ChangeKind::Added => format!("binary file added: {new_label}\n"),
            ChangeKind::Removed => format!("binary file removed: {old_label}\n"),
            ChangeKind::Modified => format!("binary file differs: {old_label} vs {new_label}\n"),
        };
    };

    TextDiff::from_lines(old_str, new_str)
        .unified_diff()
        .context_radius(3)
        .header(&old_label, &new_label)
        .to_string()
}

fn collect_stage_paths(repo: &EphemeralRepo) -> Vec<&'static str> {
    let mut paths = Vec::new();
    if repo.dir.join("skills").exists() || repo.try_git(&["ls-files", "--error-unmatch", "skills"])
    {
        paths.push("skills");
    }
    if repo.dir.join(SKILL_LOCK_FILE).exists()
        || repo.try_git(&["ls-files", "--error-unmatch", SKILL_LOCK_FILE])
    {
        paths.push(SKILL_LOCK_FILE);
    }
    paths
}

fn load_lock_object(path: &Path) -> Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    let val: Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    match val {
        Value::Object(map) => Ok(map),
        _ => bail!("expected JSON object in {}", path.display()),
    }
}

fn save_lock_object(path: &Path, root: &Map<String, Value>) -> Result<()> {
    let text = serde_json::to_string_pretty(&Value::Object(root.clone()))
        .with_context(|| format!("serializing {}", path.display()))?;
    fs_util::write_atomic(path, format!("{text}\n").as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

fn sanitize_lock_entry(entry: &Value, remote_slug: &str) -> Option<Value> {
    let obj = entry.as_object()?;
    if obj.get("sourceType").and_then(|v| v.as_str()) == Some("local") {
        return None;
    }
    if obj.get("source").and_then(|v| v.as_str()) == Some(remote_slug) {
        return None;
    }
    let mut cleaned = obj.clone();
    cleaned.remove("installedAt");
    cleaned.remove("updatedAt");
    Some(Value::Object(cleaned))
}

fn sync_lock_entries_to_remote(
    local_lock_path: &Path,
    remote_lock_path: &Path,
    names: &[String],
    remote_slug: &str,
) -> Result<()> {
    let local_root = load_lock_object(local_lock_path)?;
    let local_skills = local_root.get("skills").and_then(|v| v.as_object());

    let remote_root = load_lock_object(remote_lock_path)?;
    let mut remote_skills = remote_root
        .get("skills")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    for name in names {
        let local_entry = local_skills.and_then(|skills| skills.get(name));
        match local_entry.and_then(|entry| sanitize_lock_entry(entry, remote_slug)) {
            Some(cleaned) => {
                remote_skills.insert(name.clone(), cleaned);
            }
            None => {
                remote_skills.remove(name);
            }
        }
    }

    if remote_skills.is_empty() {
        fs_util::remove_path_if_exists(remote_lock_path)?;
        return Ok(());
    }

    let version = remote_root
        .get("version")
        .and_then(|v| v.as_u64())
        .filter(|&v| v >= SKILL_LOCK_VERSION)
        .unwrap_or(SKILL_LOCK_VERSION);

    let mut out = Map::new();
    out.insert("version".into(), Value::Number(version.into()));
    out.insert("skills".into(), Value::Object(remote_skills));
    save_lock_object(remote_lock_path, &out)
}

fn prepare_local_lock_merge(
    remote_lock_path: &Path,
    local_lock_path: &Path,
    names: &[String],
) -> Result<Option<Map<String, Value>>> {
    let remote_root = load_lock_object(remote_lock_path)?;
    let Some(remote_skills) = remote_root.get("skills").and_then(|v| v.as_object()) else {
        return Ok(None);
    };

    let matching: Vec<(&str, &Map<String, Value>)> = names
        .iter()
        .filter_map(|name| {
            remote_skills
                .get(name)
                .and_then(|v| v.as_object())
                .map(|obj| (name.as_str(), obj))
        })
        .collect();
    if matching.is_empty() {
        return Ok(None);
    }

    let mut local_root = load_lock_object(local_lock_path)?;
    let version = local_root
        .get("version")
        .and_then(|v| v.as_u64())
        .filter(|&v| v >= SKILL_LOCK_VERSION)
        .unwrap_or(SKILL_LOCK_VERSION);
    local_root.insert("version".into(), Value::Number(version.into()));

    let skills_val = local_root
        .entry("skills")
        .or_insert_with(|| Value::Object(Map::new()));
    let skills_map = skills_val.as_object_mut().with_context(|| {
        format!(
            "expected 'skills' to be an object in {}",
            local_lock_path.display()
        )
    })?;

    for (name, remote_entry) in matching {
        let mut merged = remote_entry.clone();
        if let Some(installed_at) = skills_map
            .get(name)
            .and_then(|v| v.as_object())
            .and_then(|existing| existing.get("installedAt"))
            && !merged.contains_key("installedAt")
        {
            merged.insert("installedAt".into(), installed_at.clone());
        }
        skills_map.insert(name.to_string(), Value::Object(merged));
    }

    Ok(Some(local_root))
}

fn remove_lock_entry(lock_path: &Path, name: &str, remove_file_if_empty: bool) -> Result<bool> {
    if !lock_path.exists() {
        return Ok(false);
    }
    let mut root = load_lock_object(lock_path)?;
    let Some(skills) = root.get_mut("skills").and_then(|v| v.as_object_mut()) else {
        return Ok(false);
    };
    if skills.remove(name).is_none() {
        return Ok(false);
    }
    if remove_file_if_empty && skills.is_empty() {
        fs_util::remove_path_if_exists(lock_path)?;
    } else {
        save_lock_object(lock_path, &root)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_status_covers_all_three_way_cases() {
        assert_eq!(classify_status(None, None, None), None);
        assert_eq!(
            classify_status(Some("a"), None, None),
            Some(SkillStatus::LocalOnly)
        );
        assert_eq!(
            classify_status(Some("a"), None, Some("base")),
            Some(SkillStatus::RemoteDeleted)
        );
        assert_eq!(
            classify_status(None, Some("a"), None),
            Some(SkillStatus::RemoteOnly)
        );
        assert_eq!(
            classify_status(Some("a"), Some("a"), Some("b")),
            Some(SkillStatus::Synced)
        );
        assert_eq!(
            classify_status(Some("a"), Some("b"), None),
            Some(SkillStatus::Differs)
        );
        assert_eq!(
            classify_status(Some("a"), Some("base"), Some("base")),
            Some(SkillStatus::LocalAhead)
        );
        assert_eq!(
            classify_status(Some("base"), Some("b"), Some("base")),
            Some(SkillStatus::RemoteAhead)
        );
        assert_eq!(
            classify_status(Some("a"), Some("b"), Some("base")),
            Some(SkillStatus::Diverged)
        );
    }

    #[test]
    fn sanitize_lock_entry_strips_timestamps_and_skips_local_and_self() {
        let external = serde_json::json!({
            "source": "vercel-labs/agent-desktop",
            "sourceType": "github",
            "skillFolderHash": "abc",
            "installedAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-02T00:00:00Z"
        });
        let cleaned = sanitize_lock_entry(&external, "alice/.agentfiles").unwrap();
        assert_eq!(cleaned["source"], "vercel-labs/agent-desktop");
        assert!(cleaned.get("installedAt").is_none());
        assert!(cleaned.get("updatedAt").is_none());

        let local = serde_json::json!({
            "source": "/tmp/foo",
            "sourceType": "local"
        });
        assert!(sanitize_lock_entry(&local, "alice/.agentfiles").is_none());

        let self_hosted = serde_json::json!({
            "source": "alice/.agentfiles",
            "sourceType": "github"
        });
        assert!(sanitize_lock_entry(&self_hosted, "alice/.agentfiles").is_none());
    }

    #[test]
    fn compute_changes_and_unified_diff_formats_text_and_binary() {
        let old = BTreeMap::from([
            ("SKILL.md".into(), b"line1\nline2\n".to_vec()),
            ("old.bin".into(), vec![0u8, 159, 146, 150]),
        ]);
        let new = BTreeMap::from([
            ("SKILL.md".into(), b"line1\nline2-edited\n".to_vec()),
            ("extra.txt".into(), b"added\n".to_vec()),
        ]);

        let changes = compute_file_changes(&old, &new);
        let stat = format_stat_lines(&changes);
        assert!(stat.contains("~ SKILL.md"));
        assert!(stat.contains("+ extra.txt"));
        assert!(stat.contains("- old.bin"));

        let text_patch = format_file_patch(
            &changes[0],
            old.get("SKILL.md").map(Vec::as_slice),
            new.get("SKILL.md").map(Vec::as_slice),
            "library",
            "local",
        );
        assert!(text_patch.contains("--- library/SKILL.md"));
        assert!(text_patch.contains("+++ local/SKILL.md"));
        assert!(text_patch.contains("-line2"));
        assert!(text_patch.contains("+line2-edited"));

        let bin_patch = format_file_patch(
            &changes[2],
            old.get("old.bin").map(Vec::as_slice),
            None,
            "library",
            "local",
        );
        assert!(bin_patch.contains("binary file removed: library/old.bin"));
    }

    struct StubSelector {
        pick: Option<usize>,
    }

    impl Selector for StubSelector {
        fn multi_select(&self, _prompt: &str, _items: &[String]) -> Result<Vec<usize>> {
            Ok(Vec::new())
        }

        fn select(&self, _prompt: &str, _items: &[String]) -> Result<Option<usize>> {
            Ok(self.pick)
        }
    }

    #[test]
    fn resolve_remove_scope_handles_interactive_picker_and_flags() {
        for (pick, expected) in [
            (Some(0), Some(RemoveScope::Local)),
            (Some(1), Some(RemoveScope::Remote)),
            (Some(2), Some(RemoveScope::Both)),
            (Some(3), None),
            (None, None),
        ] {
            let got = resolve_remove_scope(
                ConfirmPolicy::Interactive,
                "alice/.agentfiles",
                "demo",
                true,
                true,
                None,
                &StubSelector { pick },
            )
            .unwrap();
            assert_eq!(got, expected);
        }

        assert!(
            resolve_remove_scope(
                ConfirmPolicy::AlwaysYes,
                "alice/.agentfiles",
                "demo",
                true,
                true,
                None,
                &StubSelector { pick: Some(0) },
            )
            .is_err()
        );
    }
}
