use crate::commands::Context;
use crate::config::SyncState;
use crate::fs_util;
use crate::harness::{ApplyHarness, Harness, resolve_apply_harnesses};
use crate::prompt::{self, DialoguerSelector, Selector};
use crate::render::Renderer;
use crate::repo::{self, EphemeralRepo};
use crate::sync::{self, ChangeKind, SelectLabels, SyncDirection};
use anyhow::{Context as _, Result, bail};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub use crate::sync::{RemoveScope, SyncStatus as InstructionStatus};

const BASE_INSTRUCTIONS_REL: &str = "AGENTS.md";
const LEGACY_REMOTE_INSTRUCTIONS_REL: &str = "instructions/AGENTS.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InstructionKey {
    Base,
    Override(ApplyHarness),
}

impl InstructionKey {
    pub const ALL: [InstructionKey; 3] = [
        InstructionKey::Base,
        InstructionKey::Override(ApplyHarness::Antigravity),
        InstructionKey::Override(ApplyHarness::Opencode),
    ];

    pub fn rel_path(self) -> &'static str {
        match self {
            InstructionKey::Base => BASE_INSTRUCTIONS_REL,
            InstructionKey::Override(h) => h.instructions_override_rel(),
        }
    }

    pub fn local_path(self, home: &Path) -> PathBuf {
        match self {
            InstructionKey::Base => Harness::standard_instructions_path(home),
            InstructionKey::Override(h) => h.instructions_override_path(home),
        }
    }

    pub fn remote_path(self, repo_dir: &Path) -> PathBuf {
        repo_dir.join(self.rel_path())
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let mut norm = raw.trim().replace('\\', "/");
        while let Some(rest) = norm.strip_prefix("./") {
            norm = rest.to_string();
        }
        let norm = norm.trim_end_matches('/');
        if norm.is_empty() {
            bail!(
                "instruction target cannot be empty (expected AGENTS.md, standard, antigravity, opencode, or overrides/<harness>/AGENTS.md)"
            );
        }

        let lower = norm.to_ascii_lowercase();
        match lower.as_str() {
            "agents.md" | "standard" | "default" | "base" => return Ok(InstructionKey::Base),
            _ => {}
        }

        if let Some(harness) = ApplyHarness::from_name(&lower) {
            return Ok(InstructionKey::Override(harness));
        }

        if let Some(rest) = lower.strip_prefix("overrides/") {
            if let Some(harness) = ApplyHarness::from_name(rest) {
                return Ok(InstructionKey::Override(harness));
            }
            if let Some(harness_str) = rest.strip_suffix("/agents.md")
                && let Some(harness) = ApplyHarness::from_name(harness_str)
            {
                return Ok(InstructionKey::Override(harness));
            }
        }

        bail!(
            "unknown instruction target '{raw}' (expected AGENTS.md, standard, antigravity, opencode, or overrides/<harness>/AGENTS.md)"
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyncOptions {
    pub target: Option<String>,
    pub all: bool,
    pub dry_run: bool,
    pub force: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PullOptions {
    pub target: Option<String>,
    pub all: bool,
    pub dry_run: bool,
    pub force: bool,
    pub apply: bool,
    pub to: Vec<ApplyHarness>,
}

#[derive(Debug, Clone, Default)]
pub struct RemoveOptions {
    pub target: Option<String>,
    pub scope: Option<RemoveScope>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ApplyOptions {
    pub to: Vec<ApplyHarness>,
    pub dry_run: bool,
}

struct InstructionEntry {
    key: InstructionKey,
    local_path: PathBuf,
    remote_path: PathBuf,
    local_canonical: Option<Vec<u8>>,
    remote_raw: Option<Vec<u8>>,
    local_hash: Option<String>,
    remote_hash: Option<String>,
    status: InstructionStatus,
}

impl InstructionEntry {
    fn location_label(&self) -> &'static str {
        sync::location_label(self.local_canonical.is_some(), self.remote_raw.is_some())
    }
}

struct SyncQuery<'a> {
    direction: SyncDirection,
    remote_slug: &'a str,
    target: Option<&'a str>,
    all: bool,
    dry_run: bool,
    force: bool,
}

struct SelectionOutcome {
    selected: Vec<InstructionEntry>,
    seeded: bool,
    cancelled: bool,
}

pub fn list(ctx: &Context) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    warn_if_legacy_remote(&repo.dir);

    let state = SyncState::load_or_default(&ctx.state_path())?;
    let renderer = ctx.renderer();
    let entries = inspect_all_entries(&ctx.home, &repo.dir, &renderer, &state)?;
    if entries.is_empty() {
        println!("no instructions found locally or in {}", local.remote);
        return Ok(());
    }

    print_instruction_table(&entries);
    println!();
    print_harness_table(&ctx.home, &renderer)?;
    Ok(())
}

pub fn status(ctx: &Context) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    warn_if_legacy_remote(&repo.dir);

    let state = SyncState::load_or_default(&ctx.state_path())?;
    let renderer = ctx.renderer();
    let entries = inspect_all_entries(&ctx.home, &repo.dir, &renderer, &state)?;
    if entries.is_empty() {
        println!("no instructions found locally or in {}", local.remote);
        return Ok(());
    }

    let changed: Vec<_> = entries
        .into_iter()
        .filter(|e| e.status != InstructionStatus::Synced)
        .collect();
    if changed.is_empty() {
        println!("all instructions synced with {}", local.remote);
    } else {
        print_instruction_table(&changed);
        println!(
            "\nsummary: {}",
            sync::format_status_summary(changed.iter().map(|e| e.status))
        );
    }

    let out_of_date = stale_harness_notes(&ctx.home, &renderer)?;
    if !out_of_date.is_empty() {
        println!(
            "note: harness targets out of date: {} — run `agentfiles instructions apply`",
            out_of_date.join(", ")
        );
    }
    Ok(())
}

pub fn diff(ctx: &Context, target: Option<String>, stat_only: bool) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    warn_if_legacy_remote(&repo.dir);

    let state = SyncState::load_or_default(&ctx.state_path())?;
    let renderer = ctx.renderer();

    if let Some(raw) = target {
        let key = InstructionKey::parse(&raw)?;
        let Some(entry) = inspect_entry(key, &ctx.home, &repo.dir, &renderer, &state)? else {
            bail!(
                "instruction '{}' not found locally or in {}",
                key.rel_path(),
                local.remote
            );
        };
        if entry.status == InstructionStatus::Synced {
            println!("{}: synced with {}", key.rel_path(), local.remote);
            return Ok(());
        }
        print_instruction_diff(&entry, true, stat_only);
        return Ok(());
    }

    let entries: Vec<_> = inspect_all_entries(&ctx.home, &repo.dir, &renderer, &state)?
        .into_iter()
        .filter(|e| e.status != InstructionStatus::Synced)
        .collect();
    if entries.is_empty() {
        println!("all instructions synced with {}", local.remote);
        return Ok(());
    }

    for (idx, entry) in entries.iter().enumerate() {
        if idx > 0 {
            println!();
        }
        print_instruction_diff(entry, false, stat_only);
    }
    Ok(())
}

pub fn push(ctx: &Context, opts: SyncOptions) -> Result<()> {
    push_with_selector(ctx, opts, &DialoguerSelector)
}

pub fn push_with_selector(ctx: &Context, opts: SyncOptions, selector: &dyn Selector) -> Result<()> {
    if opts.target.is_some() && opts.all {
        bail!("cannot combine an instruction target with --all");
    }

    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let mut state = SyncState::load_or_default(&ctx.state_path())?;
    let renderer = ctx.renderer();

    let outcome = select_sync_targets(
        &ctx.home,
        &repo.dir,
        &renderer,
        &mut state,
        SyncQuery {
            direction: SyncDirection::Push,
            remote_slug: &local.remote,
            target: opts.target.as_deref(),
            all: opts.all,
            dry_run: opts.dry_run,
            force: opts.force,
        },
        selector,
    )?;
    if outcome.selected.is_empty() {
        if !opts.dry_run && outcome.seeded {
            state.save(&ctx.state_path())?;
        }
        return Ok(());
    }

    if opts.target.is_none() {
        for entry in &outcome.selected {
            validate_local_instruction(&entry.local_path, entry.key)?;
        }
    }

    guard_sync_conflicts(SyncDirection::Push, &outcome.selected, opts.force)?;

    for entry in &outcome.selected {
        print_change_stat(entry, SyncDirection::Push);
    }

    let names: Vec<&str> = outcome.selected.iter().map(|e| e.key.rel_path()).collect();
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
            "Push {} instruction(s) ({}) to {}?",
            names.len(),
            names.join(", "),
            local.remote
        ),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    for entry in &outcome.selected {
        let canonical = entry
            .local_canonical
            .as_deref()
            .with_context(|| format!("missing local contents for '{}'", entry.key.rel_path()))?;
        fs_util::write_atomic(&entry.remote_path, canonical)?;
        let hash = entry
            .local_hash
            .clone()
            .with_context(|| format!("missing local hash for '{}'", entry.key.rel_path()))?;
        state
            .instructions
            .insert(entry.key.rel_path().to_string(), hash);
    }

    let msg = if names.len() == 1 {
        format!("push instruction {}", names[0])
    } else {
        format!("push instructions: {}", names.join(", "))
    };
    if repo.commit_and_push(&names, &msg, repo::owner_from_slug(&local.remote))? {
        println!("pushed {} to {}", names.join(", "), local.remote);
    } else {
        println!("{} unchanged in {}", names.join(", "), local.remote);
    }
    state.save(&ctx.state_path())?;
    Ok(())
}

pub fn pull(ctx: &Context, opts: PullOptions) -> Result<()> {
    pull_with_selector(ctx, opts, &DialoguerSelector)
}

pub fn pull_with_selector(ctx: &Context, opts: PullOptions, selector: &dyn Selector) -> Result<()> {
    if opts.target.is_some() && opts.all {
        bail!("cannot combine an instruction target with --all");
    }

    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    warn_if_legacy_remote(&repo.dir);

    let mut state = SyncState::load_or_default(&ctx.state_path())?;
    let renderer = ctx.renderer();

    let should_apply = opts.apply || !opts.to.is_empty();
    let direct_to_mode = opts.target.is_none() && !opts.all && !opts.to.is_empty();

    let outcome = if direct_to_mode {
        select_pull_targets_for_harnesses(
            &ctx.home,
            &repo.dir,
            &local.remote,
            &renderer,
            &mut state,
            &opts.to,
            opts.dry_run,
        )?
    } else {
        select_sync_targets(
            &ctx.home,
            &repo.dir,
            &renderer,
            &mut state,
            SyncQuery {
                direction: SyncDirection::Pull,
                remote_slug: &local.remote,
                target: opts.target.as_deref(),
                all: opts.all,
                dry_run: opts.dry_run,
                force: opts.force,
            },
            selector,
        )?
    };

    if outcome.cancelled {
        if !opts.dry_run && outcome.seeded {
            state.save(&ctx.state_path())?;
        }
        return Ok(());
    }

    let apply_opts = ApplyOptions {
        to: opts.to,
        dry_run: opts.dry_run,
    };

    if outcome.selected.is_empty() {
        if !opts.dry_run && outcome.seeded {
            state.save(&ctx.state_path())?;
        }
        if should_apply && any_local_canonical_exists(&ctx.home) {
            apply_with_overlay(ctx, &apply_opts, &BTreeMap::new())?;
        }
        return Ok(());
    }

    guard_sync_conflicts(SyncDirection::Pull, &outcome.selected, opts.force)?;

    for entry in &outcome.selected {
        print_change_stat(entry, SyncDirection::Pull);
    }

    let names: Vec<&str> = outcome.selected.iter().map(|e| e.key.rel_path()).collect();
    if opts.dry_run {
        println!(
            "dry-run: would pull {} into {}",
            names.join(", "),
            ctx.home.join(".agents").display()
        );
        if should_apply {
            let mut overlay = BTreeMap::new();
            for entry in &outcome.selected {
                let raw = entry.remote_raw.as_deref().with_context(|| {
                    format!("missing remote contents for '{}'", entry.key.rel_path())
                })?;
                overlay.insert(entry.key, renderer.render(raw));
            }
            apply_with_overlay(ctx, &apply_opts, &overlay)?;
        }
        return Ok(());
    }

    let ok = prompt::confirm(
        ctx.confirm,
        &format!(
            "Pull {} instruction(s) ({}) into {}?",
            names.len(),
            names.join(", "),
            ctx.home.join(".agents").display()
        ),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    for entry in &outcome.selected {
        if let Ok(meta) = std::fs::symlink_metadata(&entry.local_path)
            && meta.is_dir()
        {
            fs_util::remove_path_if_exists(&entry.local_path)?;
        }
        let remote_raw = entry
            .remote_raw
            .as_deref()
            .with_context(|| format!("missing remote contents for '{}'", entry.key.rel_path()))?;
        let rendered = renderer.render(remote_raw);
        fs_util::write_atomic(&entry.local_path, &rendered)?;

        let hash = entry
            .remote_hash
            .clone()
            .with_context(|| format!("missing remote hash for '{}'", entry.key.rel_path()))?;
        state
            .instructions
            .insert(entry.key.rel_path().to_string(), hash);
        println!(
            "pulled {} -> {}",
            entry.key.rel_path(),
            entry.local_path.display()
        );
    }

    state.save(&ctx.state_path())?;
    if should_apply {
        apply_with_overlay(ctx, &apply_opts, &BTreeMap::new())?;
    }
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

    let key = match opts.target {
        Some(raw) => InstructionKey::parse(&raw)?,
        None => {
            let candidates: Vec<(InstructionKey, bool, bool)> = InstructionKey::ALL
                .into_iter()
                .filter_map(|k| {
                    let has_local = fs_util::path_exists_or_symlink(&k.local_path(&ctx.home));
                    let has_remote = fs_util::path_exists_or_symlink(&k.remote_path(&repo.dir));
                    (has_local || has_remote).then_some((k, has_local, has_remote))
                })
                .collect();
            if candidates.is_empty() {
                println!("no instructions found locally or in {}", local.remote);
                return Ok(());
            }
            let labels: Vec<String> = candidates
                .iter()
                .map(|(k, has_local, has_remote)| {
                    format!(
                        "{}  [{}]",
                        k.rel_path(),
                        sync::location_label(*has_local, *has_remote)
                    )
                })
                .collect();
            let Some(idx) = selector.select("Select instruction to remove", &labels)? else {
                println!("cancelled");
                return Ok(());
            };
            candidates[idx].0
        }
    };

    let local_path = key.local_path(&ctx.home);
    let remote_path = key.remote_path(&repo.dir);
    let exists_local = fs_util::path_exists_or_symlink(&local_path);
    let exists_remote = fs_util::path_exists_or_symlink(&remote_path);
    if !exists_local && !exists_remote {
        bail!(
            "instruction '{}' not found locally or in {}",
            key.rel_path(),
            local.remote
        );
    }

    let Some(scope) = sync::resolve_remove_scope(
        "instruction",
        ctx.confirm,
        &local.remote,
        key.rel_path(),
        exists_local,
        exists_remote,
        opts.scope,
        selector,
    )?
    else {
        println!("cancelled");
        return Ok(());
    };

    let target_desc = match scope {
        RemoveScope::Local => format!("locally ({})", local_path.display()),
        RemoveScope::Remote => format!("from remote library ({})", local.remote),
        RemoveScope::Both => format!(
            "locally ({}) AND from remote library ({})",
            local_path.display(),
            local.remote
        ),
    };

    if opts.dry_run {
        println!("dry-run: would remove {} {target_desc}", key.rel_path());
        return Ok(());
    }

    let symlink_warning =
        if key == InstructionKey::Base && matches!(scope, RemoveScope::Local | RemoveScope::Both) {
            let symlinked_by = harnesses_symlinking_to(&ctx.home, &local_path);
            if symlinked_by.is_empty() {
                String::new()
            } else {
                let names: Vec<_> = symlinked_by.iter().map(|h| h.as_str()).collect();
                format!(" (warning: symlinked by: {})", names.join(", "))
            }
        } else {
            String::new()
        };

    let ok = prompt::confirm(
        ctx.confirm,
        &format!(
            "Remove instruction '{}' {target_desc}?{symlink_warning}",
            key.rel_path()
        ),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    if matches!(scope, RemoveScope::Remote | RemoveScope::Both) {
        fs_util::remove_path_if_exists(&remote_path)?;
        let rel = key.rel_path();
        if repo.try_git(&["ls-files", "--error-unmatch", rel]) {
            repo.commit_and_push(
                &[rel],
                &format!("remove instruction {rel}"),
                repo::owner_from_slug(&local.remote),
            )?;
        }
        println!("removed {rel} from {}", local.remote);
    }

    if matches!(scope, RemoveScope::Local | RemoveScope::Both) {
        fs_util::remove_path_if_exists(&local_path)?;
        if let InstructionKey::Override(harness) = key {
            cleanup_empty_override_dirs(&ctx.home, harness);
        }
        println!("removed {} from {}", key.rel_path(), local_path.display());
    }

    if state.instructions.remove(key.rel_path()).is_some() {
        state.save(&ctx.state_path())?;
    }
    Ok(())
}

enum ApplyPlan {
    SkipNoSource(ApplyHarness),
    UpToDate {
        harness: ApplyHarness,
        dst: PathBuf,
    },
    Write {
        harness: ApplyHarness,
        src_label: &'static str,
        dst: PathBuf,
        bytes: Vec<u8>,
    },
}

pub fn apply(ctx: &Context, opts: ApplyOptions) -> Result<()> {
    apply_with_overlay(ctx, &opts, &BTreeMap::new())
}

fn apply_with_overlay(
    ctx: &Context,
    opts: &ApplyOptions,
    overlay: &BTreeMap<InstructionKey, Vec<u8>>,
) -> Result<()> {
    let harnesses = resolve_apply_harnesses(&opts.to);
    let renderer = ctx.renderer();

    let mut resolved = Vec::with_capacity(harnesses.len());
    for harness in harnesses {
        let src = effective_local_source(&ctx.home, harness, &renderer, overlay)?;
        resolved.push((harness, src));
    }

    if resolved.iter().all(|(_, src)| src.is_none()) {
        bail!(
            "no canonical instructions found in {} — create AGENTS.md or run `agentfiles instructions pull` first",
            ctx.home.join(".agents").display()
        );
    }

    let mut plans = Vec::with_capacity(resolved.len());
    for (harness, src_opt) in resolved {
        let Some((src_label, expected)) = src_opt else {
            plans.push(ApplyPlan::SkipNoSource(harness));
            continue;
        };

        let dst = harness.instructions_path(&ctx.home);
        match std::fs::symlink_metadata(&dst) {
            Ok(meta) => {
                if meta.is_dir() {
                    bail!(
                        "refusing to overwrite directory at {} for {}",
                        dst.display(),
                        harness.as_str()
                    );
                }
                if !meta.file_type().is_symlink() && meta.is_file() {
                    let current = std::fs::read(&dst)
                        .with_context(|| format!("reading {}", dst.display()))?;
                    if current == expected {
                        plans.push(ApplyPlan::UpToDate { harness, dst });
                        continue;
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("inspecting {}", dst.display()));
            }
        }

        plans.push(ApplyPlan::Write {
            harness,
            src_label,
            dst,
            bytes: expected,
        });
    }

    for plan in plans {
        match plan {
            ApplyPlan::SkipNoSource(harness) => {
                println!(
                    "skipped {}: no AGENTS.md or override found",
                    harness.as_str()
                );
            }
            ApplyPlan::UpToDate { harness, dst } => {
                if opts.dry_run {
                    println!(
                        "dry-run: {} already up to date ({})",
                        harness.as_str(),
                        dst.display()
                    );
                } else {
                    println!(
                        "{} already up to date ({})",
                        harness.as_str(),
                        dst.display()
                    );
                }
            }
            ApplyPlan::Write {
                harness,
                src_label,
                dst,
                bytes,
            } => {
                if opts.dry_run {
                    println!(
                        "dry-run: would apply {src_label} -> {} ({})",
                        dst.display(),
                        harness.as_str()
                    );
                } else {
                    fs_util::write_atomic(&dst, &bytes)?;
                    println!(
                        "applied {src_label} -> {} ({})",
                        dst.display(),
                        harness.as_str()
                    );
                }
            }
        }
    }

    Ok(())
}

fn read_optional_canonical_file(path: &Path, renderer: &Renderer) -> Result<Option<Vec<u8>>> {
    let sym_meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("inspecting {}", path.display())),
    };
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(err) => {
            if sym_meta.file_type().is_symlink() {
                bail!(
                    "canonical instruction at {} is a broken symlink",
                    path.display()
                );
            }
            return Err(err).with_context(|| format!("inspecting {}", path.display()));
        }
    };
    if !meta.is_file() {
        bail!(
            "canonical instruction at {} must be a regular file",
            path.display()
        );
    }
    let raw = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(Some(renderer.render(&raw)))
}

fn effective_local_source(
    home: &Path,
    harness: ApplyHarness,
    renderer: &Renderer,
    overlay: &BTreeMap<InstructionKey, Vec<u8>>,
) -> Result<Option<(&'static str, Vec<u8>)>> {
    let override_key = InstructionKey::Override(harness);
    if let Some(bytes) = overlay.get(&override_key) {
        return Ok(Some((harness.instructions_override_rel(), bytes.clone())));
    }
    let override_path = harness.instructions_override_path(home);
    if let Some(bytes) = read_optional_canonical_file(&override_path, renderer)? {
        return Ok(Some((harness.instructions_override_rel(), bytes)));
    }

    if let Some(bytes) = overlay.get(&InstructionKey::Base) {
        return Ok(Some((BASE_INSTRUCTIONS_REL, bytes.clone())));
    }
    let base_path = Harness::standard_instructions_path(home);
    if let Some(bytes) = read_optional_canonical_file(&base_path, renderer)? {
        return Ok(Some((BASE_INSTRUCTIONS_REL, bytes)));
    }

    Ok(None)
}

fn any_local_canonical_exists(home: &Path) -> bool {
    InstructionKey::ALL
        .iter()
        .any(|k| k.local_path(home).is_file())
}

fn warn_if_legacy_remote(repo_dir: &Path) {
    if !repo_dir.join(BASE_INSTRUCTIONS_REL).is_file()
        && repo_dir.join(LEGACY_REMOTE_INSTRUCTIONS_REL).is_file()
    {
        eprintln!(
            "note: found legacy {LEGACY_REMOTE_INSTRUCTIONS_REL} in library; canonical path is now {BASE_INSTRUCTIONS_REL} — push ~/.agents/AGENTS.md to migrate"
        );
    }
}

fn inspect_all_entries(
    home: &Path,
    repo_dir: &Path,
    renderer: &Renderer,
    state: &SyncState,
) -> Result<Vec<InstructionEntry>> {
    let mut entries = Vec::with_capacity(InstructionKey::ALL.len());
    for key in InstructionKey::ALL {
        if let Some(entry) = inspect_entry(key, home, repo_dir, renderer, state)? {
            entries.push(entry);
        }
    }
    Ok(entries)
}

fn inspect_entry(
    key: InstructionKey,
    home: &Path,
    repo_dir: &Path,
    renderer: &Renderer,
    state: &SyncState,
) -> Result<Option<InstructionEntry>> {
    let local_path = key.local_path(home);
    let remote_path = key.remote_path(repo_dir);

    let local_canonical = if local_path.is_file() {
        let raw = std::fs::read(&local_path)
            .with_context(|| format!("reading {}", local_path.display()))?;
        Some(renderer.reverse(&raw))
    } else {
        None
    };

    let remote_raw = if remote_path.is_file() {
        Some(
            std::fs::read(&remote_path)
                .with_context(|| format!("reading {}", remote_path.display()))?,
        )
    } else {
        None
    };

    let local_hash = local_canonical.as_deref().map(fs_util::hash_bytes);
    let remote_hash = remote_raw.as_deref().map(fs_util::hash_bytes);
    let baseline = state.instructions.get(key.rel_path()).map(String::as_str);

    let Some(status) =
        sync::classify_status(local_hash.as_deref(), remote_hash.as_deref(), baseline)
    else {
        return Ok(None);
    };

    Ok(Some(InstructionEntry {
        key,
        local_path,
        remote_path,
        local_canonical,
        remote_raw,
        local_hash,
        remote_hash,
        status,
    }))
}

fn print_instruction_table(entries: &[InstructionEntry]) {
    println!("{:<32} {:<10} STATUS", "INSTRUCTION", "LOCATION");
    for entry in entries {
        println!(
            "{:<32} {:<10} {}",
            entry.key.rel_path(),
            entry.location_label(),
            entry.status.label()
        );
    }
}

fn print_harness_table(home: &Path, renderer: &Renderer) -> Result<()> {
    println!("{:<14} {:<32} {:<38} STATUS", "HARNESS", "SOURCE", "PATH");
    let empty_overlay = BTreeMap::new();
    for harness in ApplyHarness::ALL {
        let src = effective_local_source(home, harness, renderer, &empty_overlay)?;
        let src_label = src.as_ref().map(|(label, _)| *label).unwrap_or("-");
        let expected = src.as_ref().map(|(_, bytes)| bytes.as_slice());
        let dst = harness.instructions_path(home);
        let status = harness_instruction_status(&dst, expected)?;
        println!(
            "{:<14} {:<32} {:<38} {}",
            harness.as_str(),
            src_label,
            dst.display(),
            status
        );
    }
    Ok(())
}

fn stale_harness_notes(home: &Path, renderer: &Renderer) -> Result<Vec<String>> {
    let empty_overlay = BTreeMap::new();
    let mut notes = Vec::new();
    for harness in ApplyHarness::ALL {
        let Some((_, expected)) = effective_local_source(home, harness, renderer, &empty_overlay)?
        else {
            continue;
        };
        let dst = harness.instructions_path(home);
        let status = harness_instruction_status(&dst, Some(&expected))?;
        if status != "synced" {
            notes.push(format!("{} ({status})", harness.as_str()));
        }
    }
    Ok(notes)
}

fn harness_instruction_status(dst: &Path, expected: Option<&[u8]>) -> Result<&'static str> {
    let meta = match std::fs::symlink_metadata(dst) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(if expected.is_some() {
                "not applied"
            } else {
                "no source"
            });
        }
        Err(err) => return Err(err).with_context(|| format!("inspecting {}", dst.display())),
    };

    if meta.file_type().is_symlink() {
        return Ok(if std::fs::metadata(dst).is_err() {
            "broken symlink"
        } else {
            "symlink"
        });
    }
    if !meta.is_file() {
        return Ok("not a file");
    }

    let Some(expected) = expected else {
        return Ok("no source");
    };
    let current = std::fs::read(dst).with_context(|| format!("reading {}", dst.display()))?;
    Ok(if current == expected {
        "synced"
    } else {
        "drifted"
    })
}

fn validate_local_instruction(local_path: &Path, key: InstructionKey) -> Result<()> {
    let sym_meta = std::fs::symlink_metadata(local_path).with_context(|| {
        format!(
            "instruction '{}' not found at {}",
            key.rel_path(),
            local_path.display()
        )
    })?;
    let meta = match std::fs::metadata(local_path) {
        Ok(m) => m,
        Err(err) => {
            if sym_meta.file_type().is_symlink() {
                bail!(
                    "instruction '{}' at {} is a broken symlink",
                    key.rel_path(),
                    local_path.display()
                );
            }
            return Err(err).with_context(|| format!("inspecting {}", local_path.display()));
        }
    };
    if !meta.is_file() {
        bail!(
            "instruction '{}' at {} must be a regular file",
            key.rel_path(),
            local_path.display()
        );
    }
    let bytes =
        std::fs::read(local_path).with_context(|| format!("reading {}", local_path.display()))?;
    let is_blank = std::str::from_utf8(&bytes)
        .map(|s| s.trim().is_empty())
        .unwrap_or(bytes.is_empty());
    if is_blank {
        bail!(
            "instruction '{}' at {} is empty",
            key.rel_path(),
            local_path.display()
        );
    }
    Ok(())
}

fn instruction_conflict_reason(
    direction: SyncDirection,
    entry: &InstructionEntry,
) -> Option<&'static str> {
    sync::conflict_reason(
        direction,
        entry.status,
        entry.local_canonical.is_some(),
        fs_util::path_exists_or_symlink(&entry.local_path),
        "local path exists and is not a regular file",
    )
}

fn seed_synced_baselines(state: &mut SyncState, entries: &[InstructionEntry]) -> bool {
    sync::seed_baselines(
        &mut state.instructions,
        entries
            .iter()
            .map(|e| (e.key.rel_path(), e.status, e.local_hash.as_deref())),
    )
}

fn select_pull_targets_for_harnesses(
    home: &Path,
    repo_dir: &Path,
    remote_slug: &str,
    renderer: &Renderer,
    state: &mut SyncState,
    to: &[ApplyHarness],
    dry_run: bool,
) -> Result<SelectionOutcome> {
    let harnesses = resolve_apply_harnesses(to);
    let harness_names: Vec<&str> = harnesses.iter().map(|h| h.as_str()).collect();

    let mut candidate_keys = vec![InstructionKey::Base];
    for harness in harnesses {
        candidate_keys.push(InstructionKey::Override(harness));
    }

    let remote_keys: Vec<InstructionKey> = candidate_keys
        .into_iter()
        .filter(|key| key.remote_path(repo_dir).is_file())
        .collect();
    if remote_keys.is_empty() {
        bail!(
            "no instructions found in {remote_slug} for {}",
            harness_names.join(", ")
        );
    }

    let mut entries = Vec::with_capacity(remote_keys.len());
    for key in remote_keys {
        if let Some(entry) = inspect_entry(key, home, repo_dir, renderer, state)? {
            entries.push(entry);
        }
    }

    let seeded = if !dry_run {
        seed_synced_baselines(state, &entries)
    } else {
        false
    };
    let selected: Vec<InstructionEntry> = entries
        .into_iter()
        .filter(|e| e.status != InstructionStatus::Synced)
        .collect();
    if selected.is_empty() {
        println!(
            "nothing to pull (instructions for {} already synced with {remote_slug})",
            harness_names.join(", ")
        );
    }

    Ok(SelectionOutcome {
        selected,
        seeded,
        cancelled: false,
    })
}

fn select_sync_targets(
    home: &Path,
    repo_dir: &Path,
    renderer: &Renderer,
    state: &mut SyncState,
    query: SyncQuery<'_>,
    selector: &dyn Selector,
) -> Result<SelectionOutcome> {
    if let Some(raw) = query.target {
        let key = InstructionKey::parse(raw)?;
        let entry = match query.direction {
            SyncDirection::Push => {
                let local_path = key.local_path(home);
                validate_local_instruction(&local_path, key)?;
                inspect_entry(key, home, repo_dir, renderer, state)?.with_context(|| {
                    format!(
                        "instruction '{}' not found at {}",
                        key.rel_path(),
                        local_path.display()
                    )
                })?
            }
            SyncDirection::Pull => {
                let remote_path = key.remote_path(repo_dir);
                if !remote_path.is_file() {
                    bail!(
                        "instruction '{}' not found in {}",
                        key.rel_path(),
                        query.remote_slug
                    );
                }
                inspect_entry(key, home, repo_dir, renderer, state)?.with_context(|| {
                    format!(
                        "instruction '{}' not found in {}",
                        key.rel_path(),
                        query.remote_slug
                    )
                })?
            }
        };
        if entry.status == InstructionStatus::Synced {
            let seeded = if !query.dry_run {
                seed_synced_baselines(state, std::slice::from_ref(&entry))
            } else {
                false
            };
            println!(
                "{}: already synced with {}",
                key.rel_path(),
                query.remote_slug
            );
            return Ok(SelectionOutcome {
                selected: Vec::new(),
                seeded,
                cancelled: false,
            });
        }
        return Ok(SelectionOutcome {
            selected: vec![entry],
            seeded: false,
            cancelled: false,
        });
    }

    let entries = inspect_all_entries(home, repo_dir, renderer, state)?;
    let seeded = if !query.dry_run {
        seed_synced_baselines(state, &entries)
    } else {
        false
    };
    let changed: Vec<InstructionEntry> = entries
        .into_iter()
        .filter(|e| {
            let exists_on_source = match query.direction {
                SyncDirection::Push => e.local_canonical.is_some(),
                SyncDirection::Pull => e.remote_raw.is_some(),
            };
            exists_on_source && e.status != InstructionStatus::Synced
        })
        .collect();

    let labels = SelectLabels {
        singular: "instruction",
        plural: "instructions",
        diff_cmd: "agentfiles instructions diff",
        remote_slug: query.remote_slug,
    };
    let outcome = sync::select_many(
        query.direction,
        &labels,
        changed,
        query.all,
        query.force,
        selector,
        |entry| {
            (
                entry.key.rel_path().to_string(),
                entry.status,
                instruction_conflict_reason(query.direction, entry),
            )
        },
    )?;

    Ok(SelectionOutcome {
        selected: outcome.selected,
        seeded,
        cancelled: outcome.cancelled,
    })
}

fn guard_sync_conflicts(
    direction: SyncDirection,
    selected: &[InstructionEntry],
    force: bool,
) -> Result<()> {
    let blocked: Vec<String> = selected
        .iter()
        .filter_map(|entry| {
            instruction_conflict_reason(direction, entry)
                .map(|reason| format!("{} ({reason})", entry.key.rel_path()))
        })
        .collect();
    sync::guard_conflicts(
        direction,
        "agentfiles instructions diff <target>",
        &blocked,
        force,
    )
}

fn entry_change_kind(old: Option<&[u8]>, new: Option<&[u8]>) -> Option<ChangeKind> {
    match (old, new) {
        (None, Some(_)) => Some(ChangeKind::Added),
        (Some(_), None) => Some(ChangeKind::Removed),
        (Some(a), Some(b)) if a != b => Some(ChangeKind::Modified),
        _ => None,
    }
}

fn print_change_stat(entry: &InstructionEntry, direction: SyncDirection) {
    let (old, new) = match direction {
        SyncDirection::Push => (
            entry.remote_raw.as_deref(),
            entry.local_canonical.as_deref(),
        ),
        SyncDirection::Pull => (
            entry.local_canonical.as_deref(),
            entry.remote_raw.as_deref(),
        ),
    };
    println!(
        "=== {} [{}] ===",
        entry.key.rel_path(),
        entry.status.label()
    );
    if let Some(kind) = entry_change_kind(old, new) {
        println!("  {} {}", kind.sigil(), entry.key.rel_path());
    }
}

fn print_instruction_diff(entry: &InstructionEntry, single_target: bool, stat_only: bool) {
    let (old, new, old_prefix, new_prefix) = match entry.status {
        InstructionStatus::RemoteAhead | InstructionStatus::RemoteOnly => (
            entry.local_canonical.as_deref(),
            entry.remote_raw.as_deref(),
            "local",
            "library",
        ),
        _ => (
            entry.remote_raw.as_deref(),
            entry.local_canonical.as_deref(),
            "library",
            "local",
        ),
    };

    println!(
        "=== {} [{}] ===",
        entry.key.rel_path(),
        entry.status.label()
    );
    let Some(kind) = entry_change_kind(old, new) else {
        return;
    };
    println!("  {} {}", kind.sigil(), entry.key.rel_path());

    let show_patches = !stat_only
        && (single_target
            || !matches!(
                entry.status,
                InstructionStatus::LocalOnly
                    | InstructionStatus::RemoteOnly
                    | InstructionStatus::RemoteDeleted
            ));
    if !show_patches {
        return;
    }

    let patch =
        sync::format_unified_patch(entry.key.rel_path(), kind, old, new, old_prefix, new_prefix);
    print!("{patch}");
}

fn harnesses_symlinking_to(home: &Path, target: &Path) -> Vec<ApplyHarness> {
    let real_target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let mut out = Vec::new();
    for harness in ApplyHarness::ALL {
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

fn cleanup_empty_override_dirs(home: &Path, harness: ApplyHarness) {
    let overrides_dir = home.join(".agents/overrides");
    let harness_dir = overrides_dir.join(harness.as_str());
    let _ = std::fs::remove_dir(&harness_dir);
    let _ = std::fs::remove_dir(&overrides_dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instruction_key_parse_handles_aliases_and_rejects_invalid() {
        for raw in [
            "AGENTS.md",
            "agents.md",
            "./AGENTS.md",
            "standard",
            "default",
            "base",
            " BASE ",
        ] {
            assert_eq!(
                InstructionKey::parse(raw).unwrap(),
                InstructionKey::Base,
                "{raw}"
            );
        }

        for raw in [
            "antigravity",
            "AntiGravity",
            "overrides/antigravity",
            "overrides/antigravity/",
            "./overrides/antigravity/AGENTS.md",
            "overrides/antigravity/agents.md",
        ] {
            assert_eq!(
                InstructionKey::parse(raw).unwrap(),
                InstructionKey::Override(ApplyHarness::Antigravity),
                "{raw}"
            );
        }

        for raw in [
            "opencode",
            "overrides/opencode",
            "overrides/opencode/AGENTS.md",
        ] {
            assert_eq!(
                InstructionKey::parse(raw).unwrap(),
                InstructionKey::Override(ApplyHarness::Opencode),
                "{raw}"
            );
        }

        for invalid in [
            "",
            "   ",
            "codex",
            "claude",
            "gemini",
            "overrides/codex",
            "overrides/opencode/mcp.json",
            "../AGENTS.md",
            "instructions/AGENTS.md",
        ] {
            assert!(InstructionKey::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn harnesses_symlinking_to_detects_absolute_and_relative_symlinks() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let target = Harness::standard_instructions_path(home);
        let unrelated = home.join("other.md");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "canonical\n").unwrap();
        std::fs::write(&unrelated, "other\n").unwrap();

        let ag_path = ApplyHarness::Antigravity.instructions_path(home);
        let oc_path = ApplyHarness::Opencode.instructions_path(home);
        std::fs::create_dir_all(ag_path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(oc_path.parent().unwrap()).unwrap();

        // Absolute symlink for antigravity and relative symlink for opencode -> both detected.
        symlink(&target, &ag_path).unwrap();
        symlink("../../.agents/AGENTS.md", &oc_path).unwrap();
        assert_eq!(
            harnesses_symlinking_to(home, &target),
            vec![ApplyHarness::Antigravity, ApplyHarness::Opencode]
        );

        // Regular file and symlink pointing elsewhere -> neither detected.
        std::fs::remove_file(&ag_path).unwrap();
        std::fs::write(&ag_path, "regular\n").unwrap();
        std::fs::remove_file(&oc_path).unwrap();
        symlink(&unrelated, &oc_path).unwrap();
        assert!(harnesses_symlinking_to(home, &target).is_empty());
    }
}
