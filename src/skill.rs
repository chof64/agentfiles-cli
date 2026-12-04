use crate::commands::Context;
use crate::config::{LibraryManifest, SkillRecord};
use crate::fs_util;
use crate::harness::{Harness, Target};
use crate::prompt;
use crate::repo::{self, EphemeralRepo};
use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct FetchedSkill {
    pub name: String,
    pub dir: PathBuf,
    pub record: SkillRecord,
}

pub struct FetchedSkills {
    pub _staging: Option<tempfile::TempDir>,
    pub skills: Vec<FetchedSkill>,
}

pub trait SkillFetcher {
    fn fetch(&self, source: &str, skills: &[String]) -> Result<FetchedSkills>;
}

pub trait UpstreamChecker {
    fn latest_commit(
        &self,
        source: &str,
        skill_path: Option<&str>,
        r#ref: Option<&str>,
    ) -> Result<Option<String>>;
}

pub struct NpxSkillFetcher;

pub struct GhUpstreamChecker;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkillsLockFile {
    #[serde(default)]
    skills: BTreeMap<String, SkillsLockEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkillsLockEntry {
    source: String,
    source_type: String,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    skill_path: Option<String>,
    #[serde(default)]
    skill_name: Option<String>,
    #[serde(default)]
    computed_hash: Option<String>,
}

impl SkillFetcher for NpxSkillFetcher {
    fn fetch(&self, source: &str, skills: &[String]) -> Result<FetchedSkills> {
        let staging = tempfile::Builder::new()
            .prefix("agentfiles-skills-")
            .tempdir()
            .context("creating staging directory for `npx skills`")?;

        let mut args: Vec<&str> = vec![
            "-y", "skills", "add", source, "--agent", "codex", "--copy", "--yes",
        ];
        if skills.is_empty() {
            args.push("--skill");
            args.push("*");
        } else {
            for s in skills {
                args.push("--skill");
                args.push(s.as_str());
            }
        }

        repo::run("npx", &args, Some(staging.path()))
            .with_context(|| format!("fetching skills from '{source}' via `npx skills add`"))?;

        let lock_path = staging.path().join("skills-lock.json");
        let lock = if lock_path.exists() {
            let text = std::fs::read_to_string(&lock_path)
                .with_context(|| format!("reading {}", lock_path.display()))?;
            serde_json::from_str::<SkillsLockFile>(&text).ok()
        } else {
            None
        };

        let skills_root = staging.path().join(".agents/skills");
        if !skills_root.is_dir() {
            bail!("`npx skills add {source}` produced no skills under .agents/skills");
        }

        let checker = GhUpstreamChecker;
        let mut entries = std::fs::read_dir(&skills_root)
            .with_context(|| format!("reading {}", skills_root.display()))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        entries.sort_by_key(|e| e.file_name());

        let mut out = Vec::new();
        for entry in entries {
            let path = entry.path();
            if !path.is_dir() || !path.join("SKILL.md").is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let lock_entry = lock.as_ref().and_then(|l| l.skills.get(&name));

            let mut record = match lock_entry {
                Some(e) => SkillRecord::External {
                    source: e.source.clone(),
                    source_type: e.source_type.clone(),
                    source_url: e.source_url.clone(),
                    r#ref: e.r#ref.clone(),
                    skill_path: e.skill_path.clone(),
                    skill_name: e.skill_name.clone(),
                    commit: e.commit.clone(),
                    computed_hash: e.computed_hash.clone(),
                },
                None => SkillRecord::External {
                    source: source.to_string(),
                    source_type: infer_source_type(source),
                    source_url: None,
                    r#ref: None,
                    skill_path: None,
                    skill_name: None,
                    commit: None,
                    computed_hash: None,
                },
            };

            if let SkillRecord::External {
                source,
                source_type,
                r#ref,
                skill_path,
                commit,
                ..
            } = &mut record
                && source_type == "github"
                && commit.is_none()
            {
                *commit = checker
                    .latest_commit(source, skill_path.as_deref(), r#ref.as_deref())
                    .ok()
                    .flatten();
            }

            out.push(FetchedSkill {
                name,
                dir: path,
                record,
            });
        }

        if out.is_empty() {
            bail!("no valid skills (with SKILL.md) found for '{source}'");
        }

        Ok(FetchedSkills {
            _staging: Some(staging),
            skills: out,
        })
    }
}

impl UpstreamChecker for GhUpstreamChecker {
    fn latest_commit(
        &self,
        source: &str,
        skill_path: Option<&str>,
        r#ref: Option<&str>,
    ) -> Result<Option<String>> {
        if !is_github_slug(source) {
            return Ok(None);
        }
        let mut endpoint = format!("repos/{source}/commits?per_page=1");
        if let Some(dir) = skill_dir_from_skill_path(skill_path) {
            endpoint.push_str("&path=");
            endpoint.push_str(&percent_encode(&dir));
        }
        if let Some(branch_or_ref) = r#ref
            && !branch_or_ref.is_empty()
        {
            endpoint.push_str("&sha=");
            endpoint.push_str(&percent_encode(branch_or_ref));
        }
        let out = repo::gh(&["api", &endpoint, "--jq", ".[0].sha"])?;
        let sha = out.trim().to_string();
        if sha.is_empty() || sha == "null" {
            Ok(None)
        } else {
            Ok(Some(sha))
        }
    }
}

pub fn upload(
    ctx: &Context,
    paths: Vec<String>,
    name_override: Option<String>,
    force: bool,
) -> Result<()> {
    if name_override.is_some() && paths.len() > 1 {
        bail!("--name can only be used when uploading a single skill directory");
    }

    let mut resolved = Vec::with_capacity(paths.len());
    let mut seen_names = BTreeSet::new();
    for raw in &paths {
        let src = fs_util::expand_user_path(raw, &ctx.cwd, &ctx.home);
        if !src.is_dir() {
            bail!("{} is not a directory", src.display());
        }
        if !src.join("SKILL.md").is_file() {
            bail!("{} does not contain a SKILL.md file", src.display());
        }
        let name = match &name_override {
            Some(n) => n.clone(),
            None => src
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_string)
                .with_context(|| {
                    format!("could not determine skill name from {}", src.display())
                })?,
        };
        fs_util::validate_name(&name, "skill")?;
        if !seen_names.insert(name.clone()) {
            bail!("duplicate skill name '{name}' in upload");
        }
        resolved.push((name, src));
    }

    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let manifest_path = repo.dir.join("agentfiles.toml");
    let mut manifest = LibraryManifest::load_or_default(&manifest_path)?;

    for (name, _) in &resolved {
        if let Some(SkillRecord::External { .. }) = manifest.skills.get(name)
            && !force
        {
            bail!(
                "skill '{name}' is tracked as an external skill in {}; pass --force to replace it as a custom skill",
                local.remote
            );
        }
    }

    let mut names = Vec::with_capacity(resolved.len());
    for (name, src) in &resolved {
        let dst = repo.dir.join("skills").join(name);
        let files = fs_util::copy_dir_clean(src, &dst)?;
        manifest.skills.insert(name.clone(), SkillRecord::Custom);
        println!("staged custom skill {name} ({files} files)");
        names.push(name.clone());
    }

    manifest.save(&manifest_path)?;
    let msg = format!("upload skill {}", names.join(", "));
    if repo.commit_and_push(
        &["skills", "agentfiles.toml"],
        &msg,
        repo::owner_from_slug(&local.remote),
    )? {
        println!("uploaded {} to {}", names.join(", "), local.remote);
    } else {
        println!("{} unchanged in {}", names.join(", "), local.remote);
    }
    Ok(())
}

pub fn add(
    ctx: &Context,
    target: &str,
    skills: Vec<String>,
    to: Vec<Target>,
    force: bool,
) -> Result<()> {
    add_with_fetcher(ctx, target, skills, to, force, &NpxSkillFetcher)
}

pub fn add_with_fetcher(
    ctx: &Context,
    target: &str,
    skills: Vec<String>,
    to: Vec<Target>,
    force: bool,
    fetcher: &dyn SkillFetcher,
) -> Result<()> {
    let local_candidate = fs_util::expand_user_path(target, &ctx.cwd, &ctx.home);
    if looks_like_local_path(target) || local_candidate.join("SKILL.md").is_file() {
        bail!(
            "'{target}' looks like a local skill path — use `agentfiles skill upload {target}` for custom local skills"
        );
    }

    let local = ctx.load()?;

    if is_external_source(target) {
        let fetched = fetcher.fetch(target, &skills)?;
        let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
        let manifest_path = repo.dir.join("agentfiles.toml");
        let mut manifest = LibraryManifest::load_or_default(&manifest_path)?;

        for item in &fetched.skills {
            fs_util::validate_name(&item.name, "skill")?;
            let exists_in_repo = manifest.skills.contains_key(&item.name)
                || repo.dir.join("skills").join(&item.name).exists();
            if exists_in_repo && !force {
                bail!(
                    "skill '{}' already exists in {}; pass --force to overwrite",
                    item.name,
                    local.remote
                );
            }
        }

        let mut added_names = Vec::with_capacity(fetched.skills.len());
        for item in &fetched.skills {
            let dst = repo.dir.join("skills").join(&item.name);
            fs_util::copy_dir_clean(&item.dir, &dst)?;
            manifest
                .skills
                .insert(item.name.clone(), item.record.clone());
            added_names.push(item.name.clone());
        }

        manifest.save(&manifest_path)?;
        let msg = format!("add skill {}", added_names.join(", "));
        if repo.commit_and_push(
            &["skills", "agentfiles.toml"],
            &msg,
            repo::owner_from_slug(&local.remote),
        )? {
            println!("added {} to {}", added_names.join(", "), local.remote);
        } else {
            println!("{} unchanged in {}", added_names.join(", "), local.remote);
        }

        if !to.is_empty() {
            for name in &added_names {
                let lib_dir = repo.dir.join("skills").join(name);
                install_skill_to_targets(&ctx.home, name, &lib_dir, &to)?;
            }
        }
        return Ok(());
    }

    if !skills.is_empty() {
        bail!("--skill is only used when adding from an external source");
    }
    fs_util::validate_name(target, "skill")?;
    if to.is_empty() {
        bail!(
            "specify --to <target,...> to install '{target}' from {}, or pass an external source (owner/repo) to add one",
            local.remote
        );
    }

    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let lib_dir = repo.dir.join("skills").join(target);
    if !lib_dir.join("SKILL.md").is_file() {
        bail!(
            "skill '{target}' not found in {} — add it from an external source or `agentfiles skill upload` first",
            local.remote
        );
    }
    install_skill_to_targets(&ctx.home, target, &lib_dir, &to)
}

pub fn list(ctx: &Context) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let manifest = LibraryManifest::load_or_default(&repo.dir.join("agentfiles.toml"))?;

    let mut names: BTreeSet<String> = manifest.skills.keys().cloned().collect();
    let skills_root = repo.dir.join("skills");
    if skills_root.is_dir() {
        for entry in std::fs::read_dir(&skills_root)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() && path.join("SKILL.md").is_file() {
                names.insert(entry.file_name().to_string_lossy().to_string());
            }
        }
    }

    if names.is_empty() {
        println!("no skills in {}", local.remote);
        return Ok(());
    }

    let std_root = Harness::standard_skills_dir(&ctx.home);
    let claude_root = Harness::Claude.custom_skills_dir(&ctx.home);

    for name in names {
        let origin = match manifest.skills.get(&name) {
            Some(SkillRecord::External {
                source,
                source_type,
                ..
            }) => format!("{source_type}:{source}"),
            Some(SkillRecord::Custom) | None => "custom".to_string(),
        };

        let lib_dir = skills_root.join(&name);
        let mut installed = Vec::new();

        let std_dir = std_root.join(&name);
        if std_dir.is_dir() {
            let drifted = !fs_util::dirs_equal_clean(&lib_dir, &std_dir)?;
            let std_names: Vec<_> = Harness::STANDARD_SKILLS
                .iter()
                .map(|h| h.as_str())
                .collect();
            let suffix = if drifted { ", drifted" } else { "" };
            installed.push(format!("standard ({}{})", std_names.join(", "), suffix));
        }

        let claude_dir = claude_root.join(&name);
        if claude_dir.is_dir() {
            let drifted = !fs_util::dirs_equal_clean(&lib_dir, &claude_dir)?;
            if drifted {
                installed.push("claude (drifted)".to_string());
            } else {
                installed.push("claude".to_string());
            }
        }

        for harness in Harness::STANDARD_SKILLS {
            let custom_dir = harness.custom_skills_dir(&ctx.home).join(&name);
            if custom_dir.is_dir() {
                let drifted = !fs_util::dirs_equal_clean(&lib_dir, &custom_dir)?;
                if drifted {
                    installed.push(format!("{harness} (custom dir, drifted)"));
                } else {
                    installed.push(format!("{harness} (custom dir)"));
                }
            }
        }

        let status = if installed.is_empty() {
            "not installed".to_string()
        } else {
            installed.join(", ")
        };
        println!("{name:<24} {origin:<32} [{status}]");
    }
    Ok(())
}

pub fn update(ctx: &Context, name: Option<String>, apply: bool) -> Result<()> {
    update_with(ctx, name, apply, &NpxSkillFetcher, &GhUpstreamChecker)
}

pub fn update_with(
    ctx: &Context,
    name: Option<String>,
    apply: bool,
    fetcher: &dyn SkillFetcher,
    checker: &dyn UpstreamChecker,
) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let manifest_path = repo.dir.join("agentfiles.toml");
    let mut manifest = LibraryManifest::load_or_default(&manifest_path)?;

    let selected: Vec<(String, SkillRecord)> = match &name {
        Some(target) => {
            fs_util::validate_name(target, "skill")?;
            match manifest.skills.get(target) {
                Some(rec @ SkillRecord::External { .. }) => vec![(target.clone(), rec.clone())],
                Some(SkillRecord::Custom) => {
                    bail!(
                        "skill '{target}' is a custom skill; `update` only checks external skills"
                    )
                }
                None => bail!("skill '{target}' not found in {}", local.remote),
            }
        }
        None => manifest
            .skills
            .iter()
            .filter(|(_, rec)| matches!(rec, SkillRecord::External { .. }))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    };

    if selected.is_empty() {
        println!("no external skills in {}", local.remote);
        return Ok(());
    }

    enum CheckState {
        UpToDate,
        Outdated(Option<String>),
        Unknown(String),
    }

    struct Checked {
        name: String,
        source: String,
        selector: String,
        state: CheckState,
    }

    let mut results = Vec::with_capacity(selected.len());
    for (skill_key, rec) in selected {
        let SkillRecord::External {
            source,
            source_type,
            r#ref,
            skill_path,
            skill_name,
            commit,
            ..
        } = rec
        else {
            continue;
        };

        let selector = skill_name.clone().unwrap_or_else(|| skill_key.clone());
        let state = if source_type != "github" {
            CheckState::Unknown(format!("unsupported source type '{source_type}'"))
        } else {
            match checker.latest_commit(&source, skill_path.as_deref(), r#ref.as_deref()) {
                Ok(Some(latest)) => match commit.as_deref() {
                    Some(cur) if cur == latest => CheckState::UpToDate,
                    _ => CheckState::Outdated(Some(latest)),
                },
                Ok(None) => CheckState::Unknown("no upstream commit returned".into()),
                Err(err) => CheckState::Unknown(format!("{err:#}")),
            }
        };

        let label = match &state {
            CheckState::UpToDate => "up-to-date".to_string(),
            CheckState::Outdated(Some(sha)) => {
                let short = &sha[..sha.len().min(7)];
                format!("outdated (-> {short})")
            }
            CheckState::Outdated(None) => "outdated".to_string(),
            CheckState::Unknown(reason) => format!("unknown ({reason})"),
        };
        println!("{skill_key:<24} {source:<32} {label}");

        results.push(Checked {
            name: skill_key,
            source,
            selector,
            state,
        });
    }

    if !apply {
        return Ok(());
    }

    let explicit = name.is_some();
    let to_refresh: Vec<&Checked> = results
        .iter()
        .filter(|item| match &item.state {
            CheckState::Outdated(_) => true,
            CheckState::Unknown(_) => explicit,
            CheckState::UpToDate => false,
        })
        .collect();

    if to_refresh.is_empty() {
        return Ok(());
    }

    let mut updated_names = Vec::new();
    for item in to_refresh {
        let fetched = fetcher.fetch(&item.source, std::slice::from_ref(&item.selector))?;
        let picked = fetched
            .skills
            .iter()
            .find(|s| s.name == item.name || s.name == item.selector)
            .or_else(|| (fetched.skills.len() == 1).then(|| &fetched.skills[0]))
            .with_context(|| {
                format!(
                    "fetched skills from '{}' did not contain '{}'",
                    item.source, item.name
                )
            })?;

        let lib_dir = repo.dir.join("skills").join(&item.name);
        fs_util::copy_dir_clean(&picked.dir, &lib_dir)?;

        let mut next_record = picked.record.clone();
        if let CheckState::Outdated(Some(latest_sha)) = &item.state
            && let SkillRecord::External { commit, .. } = &mut next_record
            && commit.is_none()
        {
            *commit = Some(latest_sha.clone());
        }
        manifest.skills.insert(item.name.clone(), next_record);
        updated_names.push(item.name.clone());
    }

    manifest.save(&manifest_path)?;
    let msg = format!("update skill {}", updated_names.join(", "));
    repo.commit_and_push(
        &["skills", "agentfiles.toml"],
        &msg,
        repo::owner_from_slug(&local.remote),
    )?;
    println!("updated {} in {}", updated_names.join(", "), local.remote);

    for skill_name in &updated_names {
        let lib_dir = repo.dir.join("skills").join(skill_name);
        refresh_existing_local_copies(&ctx.home, skill_name, &lib_dir)?;
    }
    Ok(())
}

pub fn remove(ctx: &Context, name: &str, from: Vec<Target>) -> Result<()> {
    fs_util::validate_name(name, "skill")?;

    if !from.is_empty() {
        return remove_local(ctx, name, &from);
    }

    let local = ctx.load()?;
    let ok = prompt::confirm(
        ctx.confirm,
        &format!(
            "Remove skill '{name}' from the remote library ({})? Local copies will not be removed.",
            local.remote
        ),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let manifest_path = repo.dir.join("agentfiles.toml");
    let mut manifest = LibraryManifest::load_or_default(&manifest_path)?;

    let removed_entry = manifest.skills.remove(name).is_some();
    let removed_dir = fs_util::remove_path_if_exists(&repo.dir.join("skills").join(name))?;
    if !removed_entry && !removed_dir {
        bail!("skill '{name}' not found in {}", local.remote);
    }

    manifest.save(&manifest_path)?;
    repo.commit_and_push(
        &["skills", "agentfiles.toml"],
        &format!("remove skill {name}"),
        repo::owner_from_slug(&local.remote),
    )?;
    println!("removed {name} from {}", local.remote);

    let local_paths = existing_local_skill_paths(&ctx.home, name);
    if !local_paths.is_empty() {
        let rendered: Vec<_> = local_paths
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        println!(
            "note: {name} is still installed locally at: {}",
            rendered.join(", ")
        );
    }
    Ok(())
}

fn remove_local(ctx: &Context, name: &str, from: &[Target]) -> Result<()> {
    let mut touches_standard = false;
    let mut touches_claude = false;
    let mut named_standard_harnesses = BTreeSet::new();

    for t in from {
        match t {
            Target::Standard => touches_standard = true,
            Target::Claude => touches_claude = true,
            Target::All => {
                touches_standard = true;
                touches_claude = true;
            }
            Target::Antigravity => {
                touches_standard = true;
                named_standard_harnesses.insert(Harness::Antigravity);
            }
            Target::Codex => {
                touches_standard = true;
                named_standard_harnesses.insert(Harness::Codex);
            }
            Target::Gemini => {
                touches_standard = true;
                named_standard_harnesses.insert(Harness::Gemini);
            }
            Target::Opencode => {
                touches_standard = true;
                named_standard_harnesses.insert(Harness::Opencode);
            }
        }
    }

    let std_path = Harness::standard_skills_dir(&ctx.home).join(name);
    let claude_path = Harness::Claude.custom_skills_dir(&ctx.home).join(name);
    let std_exists = touches_standard && fs_util::path_exists_or_symlink(&std_path);
    let claude_exists = touches_claude && fs_util::path_exists_or_symlink(&claude_path);
    let mut custom_paths = Vec::new();
    for harness in named_standard_harnesses {
        let p = harness.custom_skills_dir(&ctx.home).join(name);
        if fs_util::path_exists_or_symlink(&p) {
            custom_paths.push((harness, p));
        }
    }

    if !std_exists && !claude_exists && custom_paths.is_empty() {
        bail!("skill '{name}' is not installed in any requested target");
    }

    if std_exists {
        let shared_list: Vec<_> = Harness::STANDARD_SKILLS
            .iter()
            .map(|h| h.as_str())
            .collect();
        let ok = prompt::confirm(
            ctx.confirm,
            &format!(
                "'{name}' is installed in {}, shared by: {}. Remove it for all of these harnesses?",
                std_path.display(),
                shared_list.join(", ")
            ),
        )?;
        if !ok {
            println!("cancelled");
            return Ok(());
        }
        fs_util::remove_path_if_exists(&std_path)?;
        println!(
            "removed {name} from {} (standard: {})",
            std_path.display(),
            shared_list.join(", ")
        );
    }

    if claude_exists {
        fs_util::remove_path_if_exists(&claude_path)?;
        println!("removed {name} from {} (claude)", claude_path.display());
    }

    for (harness, p) in custom_paths {
        fs_util::remove_path_if_exists(&p)?;
        println!("removed {name} from {} ({harness})", p.display());
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SkillDest {
    Standard,
    Claude,
}

fn resolve_skill_dests(targets: &[Target]) -> Vec<SkillDest> {
    let mut dests = BTreeSet::new();
    for target in targets {
        match target {
            Target::Standard
            | Target::Antigravity
            | Target::Codex
            | Target::Gemini
            | Target::Opencode => {
                dests.insert(SkillDest::Standard);
            }
            Target::Claude => {
                dests.insert(SkillDest::Claude);
            }
            Target::All => {
                dests.insert(SkillDest::Standard);
                dests.insert(SkillDest::Claude);
            }
        }
    }
    dests.into_iter().collect()
}

fn install_skill_to_targets(
    home: &Path,
    name: &str,
    lib_dir: &Path,
    targets: &[Target],
) -> Result<()> {
    let std_list: Vec<_> = Harness::STANDARD_SKILLS
        .iter()
        .map(|h| h.as_str())
        .collect();
    for dest in resolve_skill_dests(targets) {
        match dest {
            SkillDest::Standard => {
                let dst = Harness::standard_skills_dir(home).join(name);
                fs_util::copy_dir_clean(lib_dir, &dst)?;
                println!(
                    "installed {name} -> {} (standard: {})",
                    dst.display(),
                    std_list.join(", ")
                );
            }
            SkillDest::Claude => {
                let dst = Harness::Claude.custom_skills_dir(home).join(name);
                fs_util::copy_dir_clean(lib_dir, &dst)?;
                println!("installed {name} -> {} (claude)", dst.display());
            }
        }
    }
    Ok(())
}

fn refresh_existing_local_copies(home: &Path, name: &str, lib_dir: &Path) -> Result<()> {
    let candidates = [
        (Harness::standard_skills_dir(home).join(name), "standard"),
        (Harness::Claude.custom_skills_dir(home).join(name), "claude"),
        (
            Harness::Antigravity.custom_skills_dir(home).join(name),
            "antigravity",
        ),
        (Harness::Codex.custom_skills_dir(home).join(name), "codex"),
        (Harness::Gemini.custom_skills_dir(home).join(name), "gemini"),
        (
            Harness::Opencode.custom_skills_dir(home).join(name),
            "opencode",
        ),
    ];
    for (dst, label) in candidates {
        if dst.is_dir() {
            fs_util::copy_dir_clean(lib_dir, &dst)?;
            println!("refreshed {name} -> {} ({label})", dst.display());
        }
    }
    Ok(())
}

fn existing_local_skill_paths(home: &Path, name: &str) -> Vec<PathBuf> {
    let mut paths = vec![Harness::standard_skills_dir(home).join(name)];
    for harness in Harness::ALL {
        paths.push(harness.custom_skills_dir(home).join(name));
    }
    paths
        .into_iter()
        .filter(|p| fs_util::path_exists_or_symlink(p))
        .collect()
}

fn looks_like_local_path(raw: &str) -> bool {
    raw.starts_with("./")
        || raw.starts_with("../")
        || raw.starts_with("~/")
        || raw.starts_with('/')
        || raw == "."
        || raw == ".."
        || raw == "~"
}

fn is_external_source(raw: &str) -> bool {
    raw.contains('/')
        || raw.starts_with("http://")
        || raw.starts_with("https://")
        || raw.starts_with("git@")
}

fn infer_source_type(source: &str) -> String {
    if is_github_slug(source) || source.contains("github.com") {
        "github".to_string()
    } else {
        "external".to_string()
    }
}

fn is_github_slug(source: &str) -> bool {
    let mut parts = source.split('/');
    let Some(owner) = parts.next() else {
        return false;
    };
    let Some(repo) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && !owner.is_empty()
        && !repo.is_empty()
        && !owner.contains(':')
        && !source.chars().any(char::is_whitespace)
}

fn skill_dir_from_skill_path(skill_path: Option<&str>) -> Option<String> {
    let raw = skill_path?;
    let norm = raw.replace('\\', "/");
    let dir = norm
        .strip_suffix("/SKILL.md")
        .or_else(|| norm.strip_suffix("SKILL.md"))
        .unwrap_or(&norm)
        .trim_matches('/');
    if dir.is_empty() || dir == "." {
        None
    } else {
        Some(dir.to_string())
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_dir_extraction_handles_nested_and_root() {
        assert_eq!(
            skill_dir_from_skill_path(Some("skills/agent-desktop/SKILL.md")),
            Some("skills/agent-desktop".into())
        );
        assert_eq!(skill_dir_from_skill_path(Some("SKILL.md")), None);
        assert_eq!(skill_dir_from_skill_path(None), None);
    }

    #[test]
    fn source_classification_handles_external_vs_library() {
        assert!(is_external_source("vercel-labs/agent-desktop"));
        assert!(is_external_source("https://github.com/org/repo"));
        assert!(!is_external_source("animate"));
        assert!(is_github_slug("vercel-labs/agent-desktop"));
        assert!(!is_github_slug(
            "https://github.com/vercel-labs/agent-desktop"
        ));
        assert!(looks_like_local_path("./my-skill"));
        assert!(looks_like_local_path("~/skills/foo"));
        assert!(!looks_like_local_path("vercel-labs/agent-desktop"));
    }
}
