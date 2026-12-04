use agentfiles_cli::commands::{Context, OnExisting, setup_bind};
use agentfiles_cli::config::SyncState;
use agentfiles_cli::harness::Harness;
use agentfiles_cli::prompt::{ConfirmPolicy, Selector};
use agentfiles_cli::repo::{self, EphemeralRepo};
use agentfiles_cli::skills::{self, PullOptions, PushOptions, RemoveOptions, RemoveScope};
use anyhow::Result;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TestEnv {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    home2: PathBuf,
    remote: String,
}

impl TestEnv {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home1");
        let home2 = tmp.path().join("home2");
        let bare = tmp.path().join("remote.git");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&home2).unwrap();
        repo::run("git", &["init", "--bare", bare.to_str().unwrap()], None).unwrap();
        let remote = bare.to_str().unwrap().to_string();
        let env = Self {
            _tmp: tmp,
            home,
            home2,
            remote,
        };
        setup_bind(
            &env.ctx1(ConfirmPolicy::AlwaysYes),
            &env.remote,
            "main",
            false,
            OnExisting::Cancel,
        )
        .unwrap();
        setup_bind(
            &env.ctx2(ConfirmPolicy::AlwaysYes),
            &env.remote,
            "main",
            true,
            OnExisting::Keep,
        )
        .unwrap();
        env
    }

    fn ctx1(&self, confirm: ConfirmPolicy) -> Context {
        Context {
            home: self.home.clone(),
            cwd: self.home.clone(),
            config_dir: self.home.join(".config/agentfiles"),
            confirm,
        }
    }

    fn ctx2(&self, confirm: ConfirmPolicy) -> Context {
        Context {
            home: self.home2.clone(),
            cwd: self.home2.clone(),
            config_dir: self.home2.join(".config/agentfiles"),
            confirm,
        }
    }

    fn run_bin(&self, home: &Path, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_agentfiles"))
            .args(args)
            .env("HOME", home)
            .current_dir(home)
            .output()
            .unwrap()
    }

    fn local_skill_dir(home: &Path, name: &str) -> PathBuf {
        Harness::standard_skills_dir(home).join(name)
    }

    fn write_skill(home: &Path, name: &str, body: &str) -> PathBuf {
        let dir = Self::local_skill_dir(home, name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), body).unwrap();
        dir
    }

    fn read_state(home: &Path) -> SyncState {
        SyncState::load_or_default(&home.join(".config/agentfiles/state.json")).unwrap()
    }

    fn remote_has_skill(&self, name: &str) -> bool {
        let repo = EphemeralRepo::clone_shallow(&self.remote, "main").unwrap();
        repo.dir.join("skills").join(name).is_dir()
    }

    fn read_remote_file(&self, rel: &str) -> Option<String> {
        let repo = EphemeralRepo::clone_shallow(&self.remote, "main").unwrap();
        let path = repo.dir.join(rel);
        std::fs::read_to_string(path).ok()
    }

    fn assert_no_persistent_local_cache(&self) {
        for home in [&self.home, &self.home2] {
            assert!(!home.join(".local/share/agentfiles").exists());
            assert!(!home.join(".local/state/agentfiles").exists());
        }
    }
}

struct MockSelector {
    multi: RefCell<VecDeque<Vec<usize>>>,
    single: RefCell<VecDeque<Option<usize>>>,
    seen_items: RefCell<Vec<Vec<String>>>,
}

impl MockSelector {
    fn new(multi: Vec<Vec<usize>>, single: Vec<Option<usize>>) -> Self {
        Self {
            multi: RefCell::new(multi.into()),
            single: RefCell::new(single.into()),
            seen_items: RefCell::new(Vec::new()),
        }
    }
}

impl Selector for MockSelector {
    fn multi_select(&self, _prompt: &str, items: &[String]) -> Result<Vec<usize>> {
        self.seen_items.borrow_mut().push(items.to_vec());
        Ok(self.multi.borrow_mut().pop_front().unwrap_or_default())
    }

    fn select(&self, _prompt: &str, items: &[String]) -> Result<Option<usize>> {
        self.seen_items.borrow_mut().push(items.to_vec());
        Ok(self.single.borrow_mut().pop_front().unwrap_or(None))
    }
}

#[test]
fn end_to_end_three_way_sync_validation_list_status_and_diff() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    // Invalid local skill (missing or empty SKILL.md) must be rejected by push.
    let broken = TestEnv::local_skill_dir(&env.home, "broken-skill");
    std::fs::create_dir_all(&broken).unwrap();
    assert!(
        skills::push(
            &ctx1,
            PushOptions {
                skill: Some("broken-skill".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    std::fs::write(broken.join("SKILL.md"), "   \n").unwrap();
    assert!(
        skills::push(
            &ctx1,
            PushOptions {
                skill: Some("broken-skill".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    std::fs::remove_dir_all(&broken).unwrap();

    // Valid local skill with denied files that must not be synced.
    let dir1 = TestEnv::write_skill(
        &env.home,
        "my-skill",
        "---\nname: my-skill\ndescription: v1\n---\nline1\nline2\n",
    );
    std::fs::create_dir_all(dir1.join(".git")).unwrap();
    std::fs::create_dir_all(dir1.join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(dir1.join("scripts")).unwrap();
    std::fs::write(dir1.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    std::fs::write(dir1.join(".DS_Store"), "junk").unwrap();
    std::fs::write(dir1.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(dir1.join("node_modules/pkg/index.js"), "ignored").unwrap();

    // `list` and `status` show local only.
    let list_before = env.run_bin(&env.home, &["skills", "list"]);
    assert!(list_before.status.success(), "{list_before:?}");
    let list_out = String::from_utf8_lossy(&list_before.stdout);
    assert!(list_out.contains("my-skill"), "{list_out}");
    assert!(list_out.contains("local only"), "{list_out}");

    let status_before = env.run_bin(&env.home, &["skills", "status"]);
    assert!(status_before.status.success());
    let status_out = String::from_utf8_lossy(&status_before.stdout);
    assert!(status_out.contains("1 to push"), "{status_out}");

    // Push from machine 1.
    skills::push(
        &ctx1,
        PushOptions {
            skill: Some("my-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(env.remote_has_skill("my-skill"));
    assert!(
        env.read_remote_file("skills/my-skill/scripts/run.sh")
            .is_some()
    );
    assert!(env.read_remote_file("skills/my-skill/.DS_Store").is_none());
    assert!(env.read_remote_file("skills/my-skill/.git/HEAD").is_none());
    assert!(
        env.read_remote_file("skills/my-skill/node_modules/pkg/index.js")
            .is_none()
    );
    assert!(
        TestEnv::read_state(&env.home)
            .skills
            .contains_key("my-skill")
    );

    // After push, status reports synced.
    let status_synced = env.run_bin(&env.home, &["skills", "status"]);
    assert!(
        String::from_utf8_lossy(&status_synced.stdout).contains("all skills synced"),
        "{:?}",
        String::from_utf8_lossy(&status_synced.stdout)
    );

    // Edit locally on machine 1 -> `local -> library` and diff shows library -> local.
    std::fs::write(
        dir1.join("SKILL.md"),
        "---\nname: my-skill\ndescription: v1\n---\nline1\nline2-edited\n",
    )
    .unwrap();
    let status_ahead = env.run_bin(&env.home, &["skills", "status"]);
    assert!(
        String::from_utf8_lossy(&status_ahead.stdout).contains("local -> library"),
        "{:?}",
        String::from_utf8_lossy(&status_ahead.stdout)
    );

    let diff_ahead = env.run_bin(&env.home, &["skills", "diff", "my-skill"]);
    assert!(diff_ahead.status.success());
    let diff_out = String::from_utf8_lossy(&diff_ahead.stdout);
    assert!(diff_out.contains("--- library/SKILL.md"), "{diff_out}");
    assert!(diff_out.contains("+++ local/SKILL.md"), "{diff_out}");
    assert!(diff_out.contains("+line2-edited"), "{diff_out}");

    // Push the local edit so remote has v1-edited.
    skills::push(
        &ctx1,
        PushOptions {
            skill: Some("my-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Machine 2 sees `remote only` and pulls.
    let list_m2 = env.run_bin(&env.home2, &["skills", "list"]);
    assert!(String::from_utf8_lossy(&list_m2.stdout).contains("remote only"));

    skills::pull(
        &ctx2,
        PullOptions {
            skill: Some("my-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let dir2 = TestEnv::local_skill_dir(&env.home2, "my-skill");
    assert!(
        std::fs::read_to_string(dir2.join("SKILL.md"))
            .unwrap()
            .contains("line2-edited")
    );
    assert_eq!(
        TestEnv::read_state(&env.home).skills.get("my-skill"),
        TestEnv::read_state(&env.home2).skills.get("my-skill")
    );

    // Machine 2 edits & pushes -> Machine 1 detects `library -> local` and diffs `local/` -> `library/`.
    std::fs::write(
        dir2.join("SKILL.md"),
        "---\nname: my-skill\ndescription: v2\n---\nline1\nline2-from-m2\n",
    )
    .unwrap();
    skills::push(
        &ctx2,
        PushOptions {
            skill: Some("my-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let status_m1_behind = env.run_bin(&env.home, &["skills", "status"]);
    let behind_out = String::from_utf8_lossy(&status_m1_behind.stdout);
    assert!(behind_out.contains("library -> local"), "{behind_out}");
    assert!(behind_out.contains("1 to pull"), "{behind_out}");

    let diff_m1_behind = env.run_bin(&env.home, &["skills", "diff", "my-skill"]);
    let diff_behind_out = String::from_utf8_lossy(&diff_m1_behind.stdout);
    assert!(
        diff_behind_out.contains("--- local/SKILL.md"),
        "{diff_behind_out}"
    );
    assert!(
        diff_behind_out.contains("+++ library/SKILL.md"),
        "{diff_behind_out}"
    );
    assert!(
        diff_behind_out.contains("+line2-from-m2"),
        "{diff_behind_out}"
    );

    let diff_stat = env.run_bin(&env.home, &["skills", "diff", "--stat"]);
    assert!(diff_stat.status.success());
    let stat_out = String::from_utf8_lossy(&diff_stat.stdout);
    assert!(stat_out.contains("~ SKILL.md"), "{stat_out}");
    assert!(!stat_out.contains("@@"), "{stat_out}");

    env.assert_no_persistent_local_cache();
}

#[test]
fn conflict_guards_force_and_dry_run_work() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    let dir1 = TestEnv::write_skill(&env.home, "guarded", "base\n");
    skills::push(
        &ctx1,
        PushOptions {
            skill: Some("guarded".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skills::pull(
        &ctx2,
        PullOptions {
            skill: Some("guarded".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Machine 2 pushes update -> Machine 1 is RemoteAhead.
    let dir2 = TestEnv::local_skill_dir(&env.home2, "guarded");
    std::fs::write(dir2.join("SKILL.md"), "remote-v2\n").unwrap();
    skills::push(
        &ctx2,
        PushOptions {
            skill: Some("guarded".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Dry-run pull leaves local untouched and keeps state.json unchanged.
    let base_hash = TestEnv::read_state(&env.home).skills["guarded"].clone();
    skills::pull(
        &ctx1,
        PullOptions {
            skill: Some("guarded".into()),
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir1.join("SKILL.md")).unwrap(),
        "base\n"
    );
    assert_eq!(TestEnv::read_state(&env.home).skills["guarded"], base_hash);

    // Pushing from machine 1 while RemoteAhead must fail without --force.
    let err = skills::push(
        &ctx1,
        PushOptions {
            skill: Some("guarded".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("--force"), "{err:#}");
    assert_eq!(
        env.read_remote_file("skills/guarded/SKILL.md").unwrap(),
        "remote-v2\n"
    );

    // Edit locally on machine 1 too -> now Diverged.
    std::fs::write(dir1.join("SKILL.md"), "local-div\n").unwrap();

    // Dry-run push on Diverged (with force) changes nothing remotely.
    skills::push(
        &ctx1,
        PushOptions {
            skill: Some("guarded".into()),
            dry_run: true,
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        env.read_remote_file("skills/guarded/SKILL.md").unwrap(),
        "remote-v2\n"
    );

    // Both push and pull without --force fail on Diverged.
    assert!(
        skills::push(
            &ctx1,
            PushOptions {
                skill: Some("guarded".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        skills::pull(
            &ctx1,
            PullOptions {
                skill: Some("guarded".into()),
                ..Default::default()
            },
        )
        .is_err()
    );

    // `push --force` succeeds and wins remote.
    skills::push(
        &ctx1,
        PushOptions {
            skill: Some("guarded".into()),
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        env.read_remote_file("skills/guarded/SKILL.md").unwrap(),
        "local-div\n"
    );

    // Now Machine 2 edits locally -> LocalAhead, so `pull` without --force fails, `pull --force` succeeds.
    std::fs::write(dir2.join("SKILL.md"), "m2-local-ahead\n").unwrap();
    let err_pull = skills::pull(
        &ctx2,
        PullOptions {
            skill: Some("guarded".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err_pull.to_string().contains("--force"), "{err_pull:#}");

    skills::pull(
        &ctx2,
        PullOptions {
            skill: Some("guarded".into()),
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir2.join("SKILL.md")).unwrap(),
        "local-div\n"
    );

    env.assert_no_persistent_local_cache();
}

#[test]
fn interactive_multiselect_all_flag_and_non_tty_errors() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    TestEnv::write_skill(&env.home, "alpha", "alpha\n");
    TestEnv::write_skill(&env.home, "beta", "beta\n");

    // Non-TTY binary call without skill name or --all must fail cleanly.
    let non_tty_push = env.run_bin(&env.home, &["skills", "push"]);
    assert!(!non_tty_push.status.success());

    // Interactive multi-select picking only index 0 ("alpha").
    let selector = MockSelector::new(vec![vec![0]], vec![]);
    skills::push_with_selector(&ctx1, PushOptions::default(), &selector).unwrap();
    assert_eq!(selector.seen_items.borrow()[0].len(), 2);
    assert!(env.remote_has_skill("alpha"));
    assert!(!env.remote_has_skill("beta"));

    // `--all` pushes remaining "beta".
    let push_all = env.run_bin(&env.home, &["skills", "push", "--all", "--yes"]);
    assert!(push_all.status.success(), "{push_all:?}");
    assert!(env.remote_has_skill("beta"));

    // Machine 2 uses interactive multi-select to pull only index 1 ("beta").
    let pull_sel = MockSelector::new(vec![vec![1]], vec![]);
    skills::pull_with_selector(&ctx2, PullOptions::default(), &pull_sel).unwrap();
    assert!(!TestEnv::local_skill_dir(&env.home2, "alpha").exists());
    assert!(TestEnv::local_skill_dir(&env.home2, "beta").exists());

    // Machine 2 runs `pull --all --yes` to get "alpha" too.
    let pull_all = env.run_bin(&env.home2, &["skills", "pull", "--all", "--yes"]);
    assert!(pull_all.status.success(), "{pull_all:?}");
    assert!(TestEnv::local_skill_dir(&env.home2, "alpha").exists());

    env.assert_no_persistent_local_cache();
}

#[test]
fn differs_without_baseline_and_all_skips_conflicts() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    // Pre-existing skill pushed from machine 1, pulled to machine 2.
    TestEnv::write_skill(&env.home, "shared", "v1\n");
    skills::push(
        &ctx1,
        PushOptions {
            skill: Some("shared".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skills::pull(
        &ctx2,
        PullOptions {
            skill: Some("shared".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Machine 2 pushes "shared" v2 -> Machine 1 becomes RemoteAhead.
    std::fs::write(
        TestEnv::local_skill_dir(&env.home2, "shared").join("SKILL.md"),
        "v2\n",
    )
    .unwrap();
    skills::push(
        &ctx2,
        PushOptions {
            skill: Some("shared".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Machine 1 also creates "unbaselined" locally and remotely independently (no state.json entry).
    TestEnv::write_skill(&env.home2, "unbaselined", "from-m2\n");
    skills::push(
        &ctx2,
        PushOptions {
            skill: Some("unbaselined".into()),
            ..Default::default()
        },
    )
    .unwrap();
    TestEnv::write_skill(&env.home, "unbaselined", "from-m1\n");

    let status_out = env.run_bin(&env.home, &["skills", "status"]);
    let stdout = String::from_utf8_lossy(&status_out.stdout);
    assert!(stdout.contains("differs"), "{stdout}");
    assert!(stdout.contains("library -> local"), "{stdout}");

    // `push --all` pushes "unbaselined" (Differs) while skipping "shared" (RemoteAhead).
    skills::push(
        &ctx1,
        PushOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        env.read_remote_file("skills/unbaselined/SKILL.md").unwrap(),
        "from-m1\n"
    );
    assert_eq!(
        env.read_remote_file("skills/shared/SKILL.md").unwrap(),
        "v2\n"
    );

    env.assert_no_persistent_local_cache();
}

#[test]
fn portable_skill_lock_syncs_and_strips_machine_fields() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    TestEnv::write_skill(&env.home, "ext-skill", "ext\n");
    TestEnv::write_skill(&env.home, "local-src-skill", "local-src\n");
    TestEnv::write_skill(&env.home, "custom-skill", "custom\n");

    let m1_agents = env.home.join(".agents");
    std::fs::write(
        m1_agents.join(".skill-lock.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 3,
            "dismissed": { "findSkillsPrompt": true },
            "lastSelectedAgents": ["opencode", "antigravity"],
            "skills": {
                "ext-skill": {
                    "source": "vercel-labs/agent-desktop",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/vercel-labs/agent-desktop.git",
                    "skillPath": "skills/ext-skill/SKILL.md",
                    "skillFolderHash": "hash123",
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-02T00:00:00Z"
                },
                "local-src-skill": {
                    "source": "/tmp/local/repo",
                    "sourceType": "local",
                    "installedAt": "2026-01-01T00:00:00Z"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    skills::push(
        &ctx1,
        PushOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();

    // Remote .skill-lock.json has ONLY version=3 and stripped ext-skill entry.
    let remote_lock: Value =
        serde_json::from_str(&env.read_remote_file(".skill-lock.json").unwrap()).unwrap();
    assert_eq!(remote_lock["version"], 3);
    assert!(remote_lock.get("dismissed").is_none());
    assert!(remote_lock.get("lastSelectedAgents").is_none());
    assert!(remote_lock["skills"].get("local-src-skill").is_none());
    assert!(remote_lock["skills"].get("custom-skill").is_none());
    let ext = &remote_lock["skills"]["ext-skill"];
    assert_eq!(ext["source"], "vercel-labs/agent-desktop");
    assert_eq!(ext["skillFolderHash"], "hash123");
    assert!(ext.get("installedAt").is_none());
    assert!(ext.get("updatedAt").is_none());

    // Machine 2 has pre-existing machine-specific lockfile keys that must be preserved.
    let m2_agents = env.home2.join(".agents");
    std::fs::create_dir_all(&m2_agents).unwrap();
    std::fs::write(
        m2_agents.join(".skill-lock.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 3,
            "dismissed": { "customFlag": true },
            "lastSelectedAgents": ["codex"],
            "skills": {
                "ext-skill": {
                    "source": "vercel-labs/agent-desktop",
                    "sourceType": "github",
                    "installedAt": "2025-12-01T00:00:00Z"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    skills::pull(
        &ctx2,
        PullOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();

    let m2_lock: Value =
        serde_json::from_str(&std::fs::read_to_string(m2_agents.join(".skill-lock.json")).unwrap())
            .unwrap();
    assert_eq!(m2_lock["version"], 3);
    assert_eq!(m2_lock["dismissed"]["customFlag"], true);
    assert_eq!(m2_lock["lastSelectedAgents"][0], "codex");
    assert_eq!(m2_lock["skills"]["ext-skill"]["skillFolderHash"], "hash123");
    assert_eq!(
        m2_lock["skills"]["ext-skill"]["installedAt"],
        "2025-12-01T00:00:00Z"
    );

    env.assert_no_persistent_local_cache();
}

#[test]
fn remove_supports_single_select_scope_picker_flags_and_last_skill_cleanup() {
    let env = TestEnv::new();
    let ctx_yes = env.ctx1(ConfirmPolicy::AlwaysYes);

    TestEnv::write_skill(&env.home, "one", "one\n");
    TestEnv::write_skill(&env.home, "two", "two\n");
    std::fs::write(
        env.home.join(".agents/.skill-lock.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 3,
            "dismissed": { "keep": true },
            "skills": {
                "one": { "source": "org/one", "sourceType": "github" },
                "two": { "source": "org/two", "sourceType": "github" }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    skills::push(
        &ctx_yes,
        PushOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();

    // Dry-run remove changes nothing.
    skills::remove(
        &ctx_yes,
        RemoveOptions {
            skill: Some("one".into()),
            scope: Some(RemoveScope::Both),
            dry_run: true,
        },
    )
    .unwrap();
    assert!(TestEnv::local_skill_dir(&env.home, "one").exists());
    assert!(env.remote_has_skill("one"));

    // Non-interactive remove without scope when skill exists on both must fail.
    let err_ambiguous = env.run_bin(&env.home, &["skills", "remove", "one", "--yes"]);
    assert!(!err_ambiguous.status.success());

    // Interactive remove: pick skill 0 ("one") and scope 3 ("Cancel") without reading test stdin.
    let sel_cancel = MockSelector::new(vec![], vec![Some(0), Some(3)]);
    skills::remove_with_selector(
        &env.ctx1(ConfirmPolicy::Interactive),
        RemoveOptions::default(),
        &sel_cancel,
    )
    .unwrap();
    let seen = sel_cancel.seen_items.borrow();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], vec!["one  [both]", "two  [both]"]);
    assert_eq!(
        seen[1],
        vec![
            "Local only",
            "Remote only",
            "Both local and remote",
            "Cancel"
        ]
    );
    assert!(TestEnv::local_skill_dir(&env.home, "one").exists());
    assert!(env.remote_has_skill("one"));

    // Non-TTY `remove` with explicit scope but without `--yes` must refuse confirmation.
    let no_yes = env.run_bin(&env.home, &["skills", "remove", "one", "--local"]);
    assert!(!no_yes.status.success());
    assert!(TestEnv::local_skill_dir(&env.home, "one").exists());

    // Explicit `--local` deletes local dir + local lock entry, keeps remote intact, clears state.json.
    let rm_local = env.run_bin(&env.home, &["skills", "remove", "one", "--local", "--yes"]);
    assert!(rm_local.status.success(), "{rm_local:?}");
    assert!(!TestEnv::local_skill_dir(&env.home, "one").exists());
    assert!(env.remote_has_skill("one"));
    assert!(!TestEnv::read_state(&env.home).skills.contains_key("one"));
    let local_lock_after_one: Value = serde_json::from_str(
        &std::fs::read_to_string(env.home.join(".agents/.skill-lock.json")).unwrap(),
    )
    .unwrap();
    assert!(local_lock_after_one["skills"].get("one").is_none());
    assert_eq!(local_lock_after_one["dismissed"]["keep"], true);

    // Explicit `--remote` deletes "one" remotely too.
    let rm_remote = env.run_bin(&env.home, &["skills", "remove", "one", "--remote", "--yes"]);
    assert!(rm_remote.status.success(), "{rm_remote:?}");
    assert!(!env.remote_has_skill("one"));
    let remote_lock_after_one: Value =
        serde_json::from_str(&env.read_remote_file(".skill-lock.json").unwrap()).unwrap();
    assert!(remote_lock_after_one["skills"].get("one").is_none());
    assert!(remote_lock_after_one["skills"].get("two").is_some());

    // Explicit `--both` on the last remaining skill ("two") removes both + cleans up remote `.skill-lock.json`.
    let rm_both = env.run_bin(&env.home, &["skills", "remove", "two", "--both", "--yes"]);
    assert!(rm_both.status.success(), "{rm_both:?}");
    assert!(!TestEnv::local_skill_dir(&env.home, "two").exists());
    assert!(!env.remote_has_skill("two"));
    assert!(env.read_remote_file(".skill-lock.json").is_none());
    assert!(TestEnv::read_state(&env.home).skills.is_empty());

    env.assert_no_persistent_local_cache();
}
