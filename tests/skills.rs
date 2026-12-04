use agentfiles_cli::commands::{Context, OnExisting, setup_bind};
use agentfiles_cli::config::SyncState;
use agentfiles_cli::harness::Harness;
use agentfiles_cli::prompt::{ConfirmPolicy, Selector};
use agentfiles_cli::repo::{self, EphemeralRepo};
use agentfiles_cli::skills::{self, RemoveOptions, RemoveScope, SyncOptions};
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

    // Invalid local skill (missing, empty, or symlink SKILL.md) must be rejected by push.
    let broken = TestEnv::local_skill_dir(&env.home, "broken-skill");
    std::fs::create_dir_all(&broken).unwrap();
    assert!(
        skills::push(
            &ctx1,
            SyncOptions {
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
            SyncOptions {
                skill: Some("broken-skill".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    #[cfg(unix)]
    {
        let target = env.home.join("real-skill.md");
        std::fs::write(&target, "---\nname: broken-skill\n---\nbody\n").unwrap();
        std::fs::remove_file(broken.join("SKILL.md")).unwrap();
        std::os::unix::fs::symlink(&target, broken.join("SKILL.md")).unwrap();
        assert!(
            skills::push(
                &ctx1,
                SyncOptions {
                    skill: Some("broken-skill".into()),
                    ..Default::default()
                },
            )
            .is_err()
        );
        std::fs::remove_file(&target).unwrap();
    }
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
        SyncOptions {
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
        SyncOptions {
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
        SyncOptions {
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
        SyncOptions {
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
        SyncOptions {
            skill: Some("guarded".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skills::pull(
        &ctx2,
        SyncOptions {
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
        SyncOptions {
            skill: Some("guarded".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Dry-run pull leaves local untouched and keeps state.json unchanged.
    let base_hash = TestEnv::read_state(&env.home).skills["guarded"].clone();
    skills::pull(
        &ctx1,
        SyncOptions {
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
        SyncOptions {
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
        SyncOptions {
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
            SyncOptions {
                skill: Some("guarded".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        skills::pull(
            &ctx1,
            SyncOptions {
                skill: Some("guarded".into()),
                ..Default::default()
            },
        )
        .is_err()
    );

    // `push --force` succeeds and wins remote.
    skills::push(
        &ctx1,
        SyncOptions {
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
        SyncOptions {
            skill: Some("guarded".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err_pull.to_string().contains("--force"), "{err_pull:#}");

    skills::pull(
        &ctx2,
        SyncOptions {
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
    skills::push_with_selector(&ctx1, SyncOptions::default(), &selector).unwrap();
    assert_eq!(selector.seen_items.borrow()[0].len(), 2);
    assert!(env.remote_has_skill("alpha"));
    assert!(!env.remote_has_skill("beta"));

    // `--all` pushes remaining "beta".
    let push_all = env.run_bin(&env.home, &["skills", "push", "--all", "--yes"]);
    assert!(push_all.status.success(), "{push_all:?}");
    assert!(env.remote_has_skill("beta"));

    // Machine 2 uses interactive multi-select to pull only index 1 ("beta").
    let pull_sel = MockSelector::new(vec![vec![1]], vec![]);
    skills::pull_with_selector(&ctx2, SyncOptions::default(), &pull_sel).unwrap();
    assert!(!TestEnv::local_skill_dir(&env.home2, "alpha").exists());
    assert!(TestEnv::local_skill_dir(&env.home2, "beta").exists());

    // Machine 2 runs `pull --all --yes` to get "alpha" too.
    let pull_all = env.run_bin(&env.home2, &["skills", "pull", "--all", "--yes"]);
    assert!(pull_all.status.success(), "{pull_all:?}");
    assert!(TestEnv::local_skill_dir(&env.home2, "alpha").exists());

    env.assert_no_persistent_local_cache();
}

#[test]
fn differs_without_baseline_all_skips_conflicts_and_seeds_synced_baselines() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    // Pre-existing skill pushed from machine 1, pulled to machine 2.
    TestEnv::write_skill(&env.home, "shared", "v1\n");
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("shared".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skills::pull(
        &ctx2,
        SyncOptions {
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
        SyncOptions {
            skill: Some("shared".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // "unbaselined" exists on both with different content and no state.json entry -> Differs.
    TestEnv::write_skill(&env.home2, "unbaselined", "from-m2\n");
    skills::push(
        &ctx2,
        SyncOptions {
            skill: Some("unbaselined".into()),
            ..Default::default()
        },
    )
    .unwrap();
    TestEnv::write_skill(&env.home, "unbaselined", "from-m1\n");
    TestEnv::write_skill(&env.home, "local-only-skill", "local-only\n");

    let status_out = env.run_bin(&env.home, &["skills", "status"]);
    let stdout = String::from_utf8_lossy(&status_out.stdout);
    assert!(stdout.contains("differs"), "{stdout}");
    assert!(stdout.contains("library -> local"), "{stdout}");

    // `push --all` pushes "local-only-skill" while skipping BOTH "unbaselined" (Differs) and "shared" (RemoteAhead).
    skills::push(
        &ctx1,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        env.read_remote_file("skills/local-only-skill/SKILL.md")
            .unwrap(),
        "local-only\n"
    );
    assert_eq!(
        env.read_remote_file("skills/unbaselined/SKILL.md").unwrap(),
        "from-m2\n"
    );
    assert_eq!(
        env.read_remote_file("skills/shared/SKILL.md").unwrap(),
        "v2\n"
    );

    // Running `push --all` when every changed skill is conflicted must not print "all local skills synced".
    let push_all_skipped = env.run_bin(&env.home, &["skills", "push", "--all", "--yes"]);
    assert!(push_all_skipped.status.success(), "{push_all_skipped:?}");
    let push_stdout = String::from_utf8_lossy(&push_all_skipped.stdout);
    assert!(
        !push_stdout.contains("all local skills synced"),
        "{push_stdout}"
    );
    assert!(
        push_stdout.contains("all changed skills were skipped due to conflicts"),
        "{push_stdout}"
    );

    // Single-skill `push unbaselined` fails without `--force`, and succeeds with `--force`.
    assert!(
        skills::push(
            &ctx1,
            SyncOptions {
                skill: Some("unbaselined".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert_eq!(
        env.read_remote_file("skills/unbaselined/SKILL.md").unwrap(),
        "from-m2\n"
    );
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("unbaselined".into()),
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        env.read_remote_file("skills/unbaselined/SKILL.md").unwrap(),
        "from-m1\n"
    );

    // Verify `pull --all` skips LocalAhead, Diverged, and Differs while pulling RemoteOnly.
    TestEnv::write_skill(&env.home, "la-skill", "base\n");
    TestEnv::write_skill(&env.home, "div-skill", "base\n");
    TestEnv::write_skill(&env.home, "remote-only-skill", "ro\n");
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("la-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("div-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("remote-only-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();

    skills::pull(
        &ctx2,
        SyncOptions {
            skill: Some("la-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skills::pull(
        &ctx2,
        SyncOptions {
            skill: Some("div-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Update div-skill remotely from m1, and edit both la-skill & div-skill locally on m2.
    std::fs::write(
        TestEnv::local_skill_dir(&env.home, "div-skill").join("SKILL.md"),
        "div-remote\n",
    )
    .unwrap();
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("div-skill".into()),
            ..Default::default()
        },
    )
    .unwrap();
    std::fs::write(
        TestEnv::local_skill_dir(&env.home2, "la-skill").join("SKILL.md"),
        "la-local\n",
    )
    .unwrap();
    std::fs::write(
        TestEnv::local_skill_dir(&env.home2, "div-skill").join("SKILL.md"),
        "div-local\n",
    )
    .unwrap();
    // On machine 2, `unbaselined` now differs with remote ("from-m1\n" vs "from-m2\n"); clear its baseline too.
    let mut state2 = TestEnv::read_state(&env.home2);
    state2.skills.remove("unbaselined");
    state2.save(&ctx2.state_path()).unwrap();

    skills::pull(
        &ctx2,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(
            TestEnv::local_skill_dir(&env.home2, "remote-only-skill").join("SKILL.md")
        )
        .unwrap(),
        "ro\n"
    );
    assert_eq!(
        std::fs::read_to_string(TestEnv::local_skill_dir(&env.home2, "la-skill").join("SKILL.md"))
            .unwrap(),
        "la-local\n"
    );
    assert_eq!(
        std::fs::read_to_string(TestEnv::local_skill_dir(&env.home2, "div-skill").join("SKILL.md"))
            .unwrap(),
        "div-local\n"
    );
    assert_eq!(
        std::fs::read_to_string(
            TestEnv::local_skill_dir(&env.home2, "unbaselined").join("SKILL.md")
        )
        .unwrap(),
        "from-m2\n"
    );

    // Running `pull --all` when all changed remote skills are conflicted must not print "all library skills synced".
    let pull_all_skipped = env.run_bin(&env.home2, &["skills", "pull", "--all", "--yes"]);
    assert!(pull_all_skipped.status.success(), "{pull_all_skipped:?}");
    let pull_stdout = String::from_utf8_lossy(&pull_all_skipped.stdout);
    assert!(
        !pull_stdout.contains("all library skills synced"),
        "{pull_stdout}"
    );
    assert!(
        pull_stdout.contains("all changed skills were skipped due to conflicts"),
        "{pull_stdout}"
    );

    // Baseline seeding: an identical skill on both sides without state.json is not seeded on dry-run,
    // is seeded on non-dry-run push/pull, and turns subsequent remote edits into `library -> local`.
    TestEnv::write_skill(&env.home, "identical", "same\n");
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("identical".into()),
            ..Default::default()
        },
    )
    .unwrap();
    TestEnv::write_skill(&env.home2, "identical", "same\n");
    assert!(
        !TestEnv::read_state(&env.home2)
            .skills
            .contains_key("identical")
    );

    skills::pull(
        &ctx2,
        SyncOptions {
            skill: Some("identical".into()),
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !TestEnv::read_state(&env.home2)
            .skills
            .contains_key("identical")
    );

    skills::push(
        &ctx2,
        SyncOptions {
            skill: Some("identical".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        TestEnv::read_state(&env.home2)
            .skills
            .contains_key("identical")
    );

    std::fs::write(
        TestEnv::local_skill_dir(&env.home, "identical").join("SKILL.md"),
        "updated-from-m1\n",
    )
    .unwrap();
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("identical".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let status_m2 = env.run_bin(&env.home2, &["skills", "status"]);
    let status_m2_out = String::from_utf8_lossy(&status_m2.stdout);
    assert!(
        status_m2_out.contains("identical") && status_m2_out.contains("library -> local"),
        "{status_m2_out}"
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
        SyncOptions {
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
        SyncOptions {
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
        SyncOptions {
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

#[test]
fn remote_deletion_not_resurrected_by_push_all() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    TestEnv::write_skill(&env.home, "doomed", "doomed\n");
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("doomed".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skills::pull(
        &ctx2,
        SyncOptions {
            skill: Some("doomed".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Machine 1 removes "doomed" from both local and remote.
    skills::remove(
        &ctx1,
        RemoveOptions {
            skill: Some("doomed".into()),
            scope: Some(RemoveScope::Both),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!env.remote_has_skill("doomed"));

    // Machine 2 sees `deleted remotely`.
    let status_out = env.run_bin(&env.home2, &["skills", "status"]);
    assert!(status_out.status.success(), "{status_out:?}");
    let stdout = String::from_utf8_lossy(&status_out.stdout);
    assert!(stdout.contains("deleted remotely"), "{stdout}");

    // `push --all` on Machine 2 must NOT resurrect "doomed" remotely.
    skills::push(
        &ctx2,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!env.remote_has_skill("doomed"));

    // Single-skill `push doomed` fails without `--force`.
    assert!(
        skills::push(
            &ctx2,
            SyncOptions {
                skill: Some("doomed".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(!env.remote_has_skill("doomed"));

    // `remove --local` finishes cleaning up Machine 2 and its state baseline.
    skills::remove(
        &ctx2,
        RemoveOptions {
            skill: Some("doomed".into()),
            scope: Some(RemoveScope::Local),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!TestEnv::local_skill_dir(&env.home2, "doomed").exists());
    assert!(
        !TestEnv::read_state(&env.home2)
            .skills
            .contains_key("doomed")
    );

    env.assert_no_persistent_local_cache();
}

#[test]
fn pull_refuses_to_wipe_local_dir_without_skill_md_unless_forced() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    TestEnv::write_skill(&env.home, "partial", "remote-skill\n");
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("partial".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Machine 2 has ~/.agents/skills/partial/notes.md without SKILL.md.
    let partial_local = TestEnv::local_skill_dir(&env.home2, "partial");
    std::fs::create_dir_all(&partial_local).unwrap();
    std::fs::write(partial_local.join("notes.md"), "keep my notes\n").unwrap();

    // `pull --all` skips "partial" and preserves notes.md.
    skills::pull(
        &ctx2,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(partial_local.join("notes.md")).unwrap(),
        "keep my notes\n"
    );
    assert!(!partial_local.join("SKILL.md").exists());

    // `pull partial` without `--force` fails and preserves notes.md.
    assert!(
        skills::pull(
            &ctx2,
            SyncOptions {
                skill: Some("partial".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(partial_local.join("notes.md")).unwrap(),
        "keep my notes\n"
    );

    // `pull partial --force` overwrites with remote copy.
    skills::pull(
        &ctx2,
        SyncOptions {
            skill: Some("partial".into()),
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(partial_local.join("SKILL.md")).unwrap(),
        "remote-skill\n"
    );
    assert!(!partial_local.join("notes.md").exists());

    env.assert_no_persistent_local_cache();
}

#[cfg(unix)]
#[test]
fn remove_both_preserves_local_if_remote_push_fails() {
    use std::os::unix::fs::PermissionsExt;

    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);

    TestEnv::write_skill(&env.home, "protected", "body\n");
    std::fs::write(
        env.home.join(".agents/.skill-lock.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 3,
            "skills": {
                "protected": { "source": "org/protected", "sourceType": "github" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("protected".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Reject pushes in the bare remote repo via pre-receive hook.
    let hook = Path::new(&env.remote).join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    let mut perms = std::fs::metadata(&hook).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&hook, perms).unwrap();

    let err = skills::remove(
        &ctx1,
        RemoveOptions {
            skill: Some("protected".into()),
            scope: Some(RemoveScope::Both),
            dry_run: false,
        },
    )
    .unwrap_err();
    assert!(!err.to_string().is_empty());

    // Local skill, local lockfile entry, remote skill, and state.json baseline must all survive.
    assert!(TestEnv::local_skill_dir(&env.home, "protected").exists());
    assert!(env.remote_has_skill("protected"));
    assert!(
        TestEnv::read_state(&env.home)
            .skills
            .contains_key("protected")
    );
    let local_lock: Value = serde_json::from_str(
        &std::fs::read_to_string(env.home.join(".agents/.skill-lock.json")).unwrap(),
    )
    .unwrap();
    assert!(local_lock["skills"].get("protected").is_some());
}

#[test]
fn pull_validates_local_lockfile_before_overwriting_local_skills() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    TestEnv::write_skill(&env.home, "ext-a", "v1\n");
    TestEnv::write_skill(&env.home, "ext-b", "b-v1\n");
    std::fs::write(
        env.home.join(".agents/.skill-lock.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 3,
            "skills": {
                "ext-a": { "source": "org/a", "sourceType": "github" },
                "ext-b": { "source": "org/b", "sourceType": "github" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    skills::push(
        &ctx1,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();

    // Pull ext-a to machine 2, then push v2 from machine 1 so ext-a is RemoteAhead and ext-b is RemoteOnly.
    skills::pull(
        &ctx2,
        SyncOptions {
            skill: Some("ext-a".into()),
            ..Default::default()
        },
    )
    .unwrap();
    std::fs::write(
        TestEnv::local_skill_dir(&env.home, "ext-a").join("SKILL.md"),
        "v2\n",
    )
    .unwrap();
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("ext-a".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Corrupt local .skill-lock.json on machine 2.
    std::fs::write(
        env.home2.join(".agents/.skill-lock.json"),
        "{ not valid json",
    )
    .unwrap();

    let err = skills::pull(
        &ctx2,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("parsing"), "{err:#}");

    // Neither ext-a nor ext-b on disk was modified before lock validation failed.
    assert_eq!(
        std::fs::read_to_string(TestEnv::local_skill_dir(&env.home2, "ext-a").join("SKILL.md"))
            .unwrap(),
        "v1\n"
    );
    assert!(!TestEnv::local_skill_dir(&env.home2, "ext-b").exists());
}

#[test]
fn setup_bind_clears_state_when_switching_remote() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);

    TestEnv::write_skill(&env.home, "switched", "from-repo1\n");
    skills::push(
        &ctx1,
        SyncOptions {
            skill: Some("switched".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        TestEnv::read_state(&env.home)
            .skills
            .contains_key("switched")
    );

    // Prepare a second remote repo containing a different version of "switched".
    let tmp2 = tempfile::tempdir().unwrap();
    let bare2 = tmp2.path().join("remote2.git");
    repo::run("git", &["init", "--bare", bare2.to_str().unwrap()], None).unwrap();
    let remote2 = bare2.to_str().unwrap().to_string();

    let ctx_tmp = Context {
        home: tmp2.path().join("home"),
        cwd: tmp2.path().join("home"),
        config_dir: tmp2.path().join("home/.config/agentfiles"),
        confirm: ConfirmPolicy::AlwaysYes,
    };
    std::fs::create_dir_all(&ctx_tmp.home).unwrap();
    setup_bind(&ctx_tmp, &remote2, "main", false, OnExisting::Cancel).unwrap();
    TestEnv::write_skill(&ctx_tmp.home, "switched", "from-repo2\n");
    skills::push(
        &ctx_tmp,
        SyncOptions {
            skill: Some("switched".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Switch machine 1 to remote2; state.json must be cleared.
    setup_bind(&ctx1, &remote2, "main", true, OnExisting::Keep).unwrap();
    assert!(TestEnv::read_state(&env.home).skills.is_empty());

    let status_out = env.run_bin(&env.home, &["skills", "status"]);
    let stdout = String::from_utf8_lossy(&status_out.stdout);
    assert!(stdout.contains("differs"), "{stdout}");

    // `pull --all` must not overwrite local copy when state was cleared.
    skills::pull(
        &ctx1,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(TestEnv::local_skill_dir(&env.home, "switched").join("SKILL.md"))
            .unwrap(),
        "from-repo1\n"
    );
}
