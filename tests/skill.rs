use agentfiles_cli::commands::{Context, OnExisting, setup_bind};
use agentfiles_cli::config::{LibraryManifest, SkillRecord};
use agentfiles_cli::harness::{Harness, Target};
use agentfiles_cli::prompt::ConfirmPolicy;
use agentfiles_cli::repo::{self, EphemeralRepo};
use agentfiles_cli::skill::{self, FetchedSkill, FetchedSkills, SkillFetcher, UpstreamChecker};
use anyhow::Result;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TestEnv {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    remote: String,
}

impl TestEnv {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bare = tmp.path().join("remote.git");
        std::fs::create_dir_all(&home).unwrap();
        repo::run("git", &["init", "--bare", bare.to_str().unwrap()], None).unwrap();
        let remote = bare.to_str().unwrap().to_string();
        let env = Self {
            _tmp: tmp,
            home,
            remote,
        };
        setup_bind(
            &env.ctx(ConfirmPolicy::AlwaysYes),
            &env.remote,
            "main",
            false,
            OnExisting::Cancel,
        )
        .unwrap();
        env
    }

    fn ctx(&self, confirm: ConfirmPolicy) -> Context {
        Context {
            home: self.home.clone(),
            cwd: self.home.clone(),
            config_dir: self.home.join(".config/agentfiles"),
            confirm,
        }
    }

    fn run_bin(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_agentfiles"))
            .args(args)
            .env("HOME", &self.home)
            .current_dir(&self.home)
            .output()
            .unwrap()
    }

    fn remote_manifest(&self) -> LibraryManifest {
        let repo = EphemeralRepo::clone_shallow(&self.remote, "main").unwrap();
        LibraryManifest::load_or_default(&repo.dir.join("agentfiles.toml")).unwrap()
    }

    fn assert_no_persistent_local_cache(&self) {
        assert!(!self.home.join(".local/share/agentfiles").exists());
        assert!(!self.home.join(".local/state/agentfiles").exists());
    }
}

struct MockFetcher {
    version: RefCell<String>,
    commit: RefCell<String>,
}

impl MockFetcher {
    fn new(version: &str, commit: &str) -> Self {
        Self {
            version: RefCell::new(version.to_string()),
            commit: RefCell::new(commit.to_string()),
        }
    }
}

impl SkillFetcher for MockFetcher {
    fn fetch(&self, source: &str, _skills: &[String]) -> Result<FetchedSkills> {
        let staging = tempfile::tempdir()?;
        let dir = staging.path().join("agent-desktop");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: agent-desktop\ndescription: mock {}\n---\n",
                self.version.borrow()
            ),
        )?;
        Ok(FetchedSkills {
            _staging: Some(staging),
            skills: vec![FetchedSkill {
                name: "agent-desktop".into(),
                dir,
                record: SkillRecord::External {
                    source: source.to_string(),
                    source_type: "github".into(),
                    source_url: Some(format!("https://github.com/{source}.git")),
                    r#ref: None,
                    skill_path: Some("skills/agent-desktop/SKILL.md".into()),
                    skill_name: None,
                    commit: Some(self.commit.borrow().clone()),
                    computed_hash: None,
                },
            }],
        })
    }
}

struct MockChecker {
    commits: BTreeMap<String, String>,
}

impl UpstreamChecker for MockChecker {
    fn latest_commit(
        &self,
        source: &str,
        _skill_path: Option<&str>,
        _git_ref: Option<&str>,
    ) -> Result<Option<String>> {
        Ok(self.commits.get(source).cloned())
    }
}

#[test]
fn upload_custom_skill_filters_denied_and_installs_standard_first() {
    let env = TestEnv::new();
    let ctx = env.ctx(ConfirmPolicy::AlwaysYes);

    let local_skill = env.home.join("custom/my-tool");
    std::fs::create_dir_all(local_skill.join(".git")).unwrap();
    std::fs::create_dir_all(local_skill.join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(local_skill.join("scripts")).unwrap();
    std::fs::write(local_skill.join("SKILL.md"), "---\nname: my-tool\n---\n").unwrap();
    std::fs::write(local_skill.join("scripts/run.sh"), "#!/bin/sh\necho ok\n").unwrap();
    std::fs::write(local_skill.join(".DS_Store"), "junk").unwrap();
    std::fs::write(local_skill.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(local_skill.join("node_modules/pkg/index.js"), "ignored").unwrap();

    // `skill add ./custom/my-tool` must fail with hint to use `upload`.
    let err = skill::add_with_fetcher(
        &ctx,
        "./custom/my-tool",
        vec![],
        vec![],
        false,
        &MockFetcher::new("v1", "111"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("upload"), "{err:#}");

    skill::upload(&ctx, vec!["~/custom/my-tool".into()], None, false).unwrap();

    let manifest = env.remote_manifest();
    assert_eq!(manifest.skills.get("my-tool"), Some(&SkillRecord::Custom));

    // Installing to codex + opencode + claude writes standard (~/.agents/skills) + ~/.claude/skills.
    skill::add(
        &ctx,
        "my-tool",
        vec![],
        vec![Target::Codex, Target::Opencode, Target::Claude],
        false,
    )
    .unwrap();

    let std_skill = Harness::standard_skills_dir(&env.home).join("my-tool");
    let claude_skill = Harness::Claude.custom_skills_dir(&env.home).join("my-tool");
    assert!(std_skill.join("SKILL.md").is_file());
    assert!(std_skill.join("scripts/run.sh").is_file());
    assert!(!std_skill.join(".DS_Store").exists());
    assert!(!std_skill.join(".git").exists());
    assert!(!std_skill.join("node_modules").exists());
    assert!(claude_skill.join("SKILL.md").is_file());
    assert!(
        !Harness::Codex
            .custom_skills_dir(&env.home)
            .join("my-tool")
            .exists()
    );

    // `agentfiles skill list` shows custom, standard harnesses, and claude.
    let list_out = env.run_bin(&["skill", "list"]);
    assert!(list_out.status.success(), "{list_out:?}");
    let stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(stdout.contains("custom"), "{stdout}");
    assert!(
        stdout.contains("standard (antigravity, codex, gemini, opencode)"),
        "{stdout}"
    );
    assert!(stdout.contains("claude"), "{stdout}");

    // Modify standard copy -> `list` reports drift.
    std::fs::write(
        std_skill.join("SKILL.md"),
        "---\nname: my-tool\n---\nedited\n",
    )
    .unwrap();
    let drift_out = env.run_bin(&["skill", "list"]);
    let drift_stdout = String::from_utf8_lossy(&drift_out.stdout);
    assert!(drift_stdout.contains("drifted"), "{drift_stdout}");

    env.assert_no_persistent_local_cache();
}

#[test]
fn external_skill_add_update_and_remove_confirmations() {
    let env = TestEnv::new();
    let ctx_yes = env.ctx(ConfirmPolicy::AlwaysYes);
    let fetcher = MockFetcher::new("v1", "aaa1111");

    skill::add_with_fetcher(
        &ctx_yes,
        "vercel-labs/agent-desktop",
        vec!["agent-desktop".into()],
        vec![Target::Codex, Target::Claude],
        false,
        &fetcher,
    )
    .unwrap();

    let std_md = Harness::standard_skills_dir(&env.home).join("agent-desktop/SKILL.md");
    let claude_md = Harness::Claude
        .custom_skills_dir(&env.home)
        .join("agent-desktop/SKILL.md");
    assert!(
        std::fs::read_to_string(&std_md)
            .unwrap()
            .contains("mock v1")
    );
    assert!(
        std::fs::read_to_string(&claude_md)
            .unwrap()
            .contains("mock v1")
    );

    // Check update (dry check, no --apply).
    *fetcher.version.borrow_mut() = "v2".into();
    *fetcher.commit.borrow_mut() = "bbb2222".into();
    let checker = MockChecker {
        commits: BTreeMap::from([("vercel-labs/agent-desktop".into(), "bbb2222".into())]),
    };

    skill::update_with(&ctx_yes, None, false, &fetcher, &checker).unwrap();
    // Still v1 before --apply.
    assert!(
        std::fs::read_to_string(&std_md)
            .unwrap()
            .contains("mock v1")
    );

    // Apply update -> updates remote library + refreshes both standard and claude local copies.
    skill::update_with(&ctx_yes, None, true, &fetcher, &checker).unwrap();
    assert!(
        std::fs::read_to_string(&std_md)
            .unwrap()
            .contains("mock v2")
    );
    assert!(
        std::fs::read_to_string(&claude_md)
            .unwrap()
            .contains("mock v2")
    );

    let manifest = env.remote_manifest();
    match manifest.skills.get("agent-desktop") {
        Some(SkillRecord::External { commit, .. }) => {
            assert_eq!(commit.as_deref(), Some("bbb2222"));
        }
        other => panic!("unexpected record: {other:?}"),
    }

    // Claude-only remove succeeds even under AlwaysNo because it's not shared.
    skill::remove(
        &env.ctx(ConfirmPolicy::AlwaysNo),
        "agent-desktop",
        vec![Target::Claude],
    )
    .unwrap();
    assert!(!claude_md.exists());
    assert!(std_md.exists());

    // Removing shared standard skill via `--from codex`: AlwaysNo cancels, non-TTY binary fails, --yes removes.
    skill::remove(
        &env.ctx(ConfirmPolicy::AlwaysNo),
        "agent-desktop",
        vec![Target::Codex],
    )
    .unwrap();
    assert!(std_md.exists());

    let non_tty = env.run_bin(&["skill", "remove", "agent-desktop", "--from", "codex"]);
    assert!(!non_tty.status.success());
    assert!(std_md.exists());

    let rm_local = env.run_bin(&[
        "skill",
        "remove",
        "agent-desktop",
        "--from",
        "codex",
        "--yes",
    ]);
    assert!(rm_local.status.success(), "{rm_local:?}");
    assert!(!Path::new(&std_md).exists());

    // Reinstall to standard, then confirm removing from remote library keeps local copy intact.
    skill::add(
        &ctx_yes,
        "agent-desktop",
        vec![],
        vec![Target::Standard],
        false,
    )
    .unwrap();
    skill::remove(&env.ctx(ConfirmPolicy::AlwaysNo), "agent-desktop", vec![]).unwrap();
    assert!(env.remote_manifest().skills.contains_key("agent-desktop"));

    skill::remove(&ctx_yes, "agent-desktop", vec![]).unwrap();
    assert!(!env.remote_manifest().skills.contains_key("agent-desktop"));
    assert!(std_md.exists());

    env.assert_no_persistent_local_cache();
}
