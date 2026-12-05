use agentfiles_cli::commands::{Context, OnExisting, setup_bind};
use agentfiles_cli::config::SyncState;
use agentfiles_cli::harness::{ApplyHarness, Harness};
use agentfiles_cli::instructions::{
    self, ApplyOptions, PullOptions, RemoveOptions, RemoveScope, SyncOptions,
};
use agentfiles_cli::prompt::{ConfirmPolicy, Selector};
use agentfiles_cli::repo::{self, EphemeralRepo};
use anyhow::Result;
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

    fn ctx_for(home: &Path, confirm: ConfirmPolicy) -> Context {
        Context {
            home: home.to_path_buf(),
            cwd: home.to_path_buf(),
            config_dir: home.join(".config/agentfiles"),
            confirm,
        }
    }

    fn ctx1(&self, confirm: ConfirmPolicy) -> Context {
        Self::ctx_for(&self.home, confirm)
    }

    fn ctx2(&self, confirm: ConfirmPolicy) -> Context {
        Self::ctx_for(&self.home2, confirm)
    }

    fn run_bin(&self, home: &Path, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_agentfiles"))
            .args(args)
            .env("HOME", home)
            .current_dir(home)
            .output()
            .unwrap()
    }

    fn write_base(home: &Path, body: &str) -> PathBuf {
        let path = Harness::standard_instructions_path(home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn write_override(home: &Path, harness: ApplyHarness, body: &str) -> PathBuf {
        let path = harness.instructions_override_path(home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn read_state(home: &Path) -> SyncState {
        SyncState::load_or_default(&home.join(".config/agentfiles/state.json")).unwrap()
    }

    fn read_remote_file(&self, rel: &str) -> Option<String> {
        let repo = EphemeralRepo::clone_shallow(&self.remote, "main").unwrap();
        std::fs::read_to_string(repo.dir.join(rel)).ok()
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
fn setup_rejects_unmanaged_repo_unless_keep() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let bare = tmp.path().join("unmanaged.git");
    let seed = tmp.path().join("seed");
    std::fs::create_dir_all(&home).unwrap();
    repo::run("git", &["init", "--bare", bare.to_str().unwrap()], None).unwrap();
    repo::run(
        "git",
        &["clone", bare.to_str().unwrap(), seed.to_str().unwrap()],
        None,
    )
    .unwrap();
    repo::run("git", &["config", "user.name", "tester"], Some(&seed)).unwrap();
    repo::run(
        "git",
        &["config", "user.email", "tester@example.com"],
        Some(&seed),
    )
    .unwrap();
    repo::run("git", &["checkout", "-b", "main"], Some(&seed)).unwrap();
    std::fs::write(seed.join("README.md"), "# foreign repo\n").unwrap();
    repo::run("git", &["add", "."], Some(&seed)).unwrap();
    repo::run("git", &["commit", "-m", "foreign"], Some(&seed)).unwrap();
    repo::run("git", &["push", "-u", "origin", "main"], Some(&seed)).unwrap();

    let ctx = Context {
        home: home.clone(),
        cwd: home.clone(),
        config_dir: home.join(".config/agentfiles"),
        confirm: ConfirmPolicy::AlwaysYes,
    };
    let remote = bare.to_str().unwrap();

    assert!(setup_bind(&ctx, remote, "main", true, OnExisting::Cancel).is_err());
    setup_bind(&ctx, remote, "main", true, OnExisting::Keep).unwrap();
    assert!(home.join(".config/agentfiles/config.json").is_file());
}

#[test]
fn end_to_end_three_way_sync_home_rendering_list_status_and_diff() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    // Validation rejects missing, empty, whitespace-only, directory, and broken symlink.
    let base_path = Harness::standard_instructions_path(&env.home);
    assert!(
        instructions::push(
            &ctx1,
            SyncOptions {
                target: Some("AGENTS.md".into()),
                ..Default::default()
            },
        )
        .is_err()
    );

    TestEnv::write_base(&env.home, "   \n\t\n");
    assert!(
        instructions::push(
            &ctx1,
            SyncOptions {
                target: Some("AGENTS.md".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    std::fs::remove_file(&base_path).unwrap();

    std::fs::create_dir_all(&base_path).unwrap();
    assert!(
        instructions::push(
            &ctx1,
            SyncOptions {
                target: Some("AGENTS.md".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    std::fs::remove_dir_all(&base_path).unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(env.home.join("does-not-exist.md"), &base_path).unwrap();
        assert!(
            instructions::push(
                &ctx1,
                SyncOptions {
                    target: Some("AGENTS.md".into()),
                    ..Default::default()
                },
            )
            .is_err()
        );
        std::fs::remove_file(&base_path).unwrap();
    }

    // Machine 1 writes local AGENTS.md referencing its own $HOME.
    TestEnv::write_base(
        &env.home,
        &format!(
            "line1\nSkills root: {}/.agents/skills\n",
            env.home.display()
        ),
    );

    let list_before = env.run_bin(&env.home, &["instructions", "list"]);
    assert!(list_before.status.success(), "{list_before:?}");
    let list_before_out = String::from_utf8_lossy(&list_before.stdout);
    assert!(list_before_out.contains("AGENTS.md"), "{list_before_out}");
    assert!(list_before_out.contains("local only"), "{list_before_out}");
    assert!(list_before_out.contains("not applied"), "{list_before_out}");

    let status_before = env.run_bin(&env.home, &["instructions", "status"]);
    assert!(status_before.status.success());
    let status_before_out = String::from_utf8_lossy(&status_before.stdout);
    assert!(
        status_before_out.contains("1 to push"),
        "{status_before_out}"
    );
    assert!(
        status_before_out.contains("harness targets out of date"),
        "{status_before_out}"
    );

    let diff_local_only = env.run_bin(&env.home, &["instructions", "diff", "AGENTS.md"]);
    assert!(diff_local_only.status.success());
    let diff_local_out = String::from_utf8_lossy(&diff_local_only.stdout);
    assert!(
        diff_local_out.contains("--- library/AGENTS.md"),
        "{diff_local_out}"
    );
    assert!(
        diff_local_out.contains("+++ local/AGENTS.md"),
        "{diff_local_out}"
    );
    assert!(
        diff_local_out.contains("+Skills root: {{HOME}}/.agents/skills"),
        "{diff_local_out}"
    );

    // Push from machine 1 -> remote stores canonical {{HOME}}.
    instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("standard".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        env.read_remote_file("AGENTS.md").unwrap(),
        "line1\nSkills root: {{HOME}}/.agents/skills\n"
    );
    assert!(
        TestEnv::read_state(&env.home)
            .instructions
            .contains_key("AGENTS.md")
    );

    // Machine 2 sees `remote only` and pulls; $HOME expands to home2 without false drift.
    let list_m2_before = env.run_bin(&env.home2, &["instructions", "list"]);
    assert!(
        String::from_utf8_lossy(&list_m2_before.stdout).contains("remote only"),
        "{:?}",
        String::from_utf8_lossy(&list_m2_before.stdout)
    );

    instructions::pull(
        &ctx2,
        PullOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(Harness::standard_instructions_path(&env.home2)).unwrap(),
        format!(
            "line1\nSkills root: {}/.agents/skills\n",
            env.home2.display()
        )
    );
    assert_eq!(
        TestEnv::read_state(&env.home).instructions.get("AGENTS.md"),
        TestEnv::read_state(&env.home2)
            .instructions
            .get("AGENTS.md")
    );

    let status_m2_synced = env.run_bin(&env.home2, &["instructions", "status"]);
    let status_m2_out = String::from_utf8_lossy(&status_m2_synced.stdout);
    assert!(
        status_m2_out.contains("all instructions synced"),
        "{status_m2_out}"
    );

    let diff_m2_synced = env.run_bin(&env.home2, &["instructions", "diff", "AGENTS.md"]);
    assert!(
        String::from_utf8_lossy(&diff_m2_synced.stdout).contains("synced with"),
        "{:?}",
        String::from_utf8_lossy(&diff_m2_synced.stdout)
    );

    // Edit locally on machine 1 -> `local -> library` and diff library -> local.
    TestEnv::write_base(
        &env.home,
        &format!(
            "line1\nSkills root: {}/.agents/skills\nfrom-m1\n",
            env.home.display()
        ),
    );
    let status_ahead = env.run_bin(&env.home, &["instructions", "status"]);
    assert!(
        String::from_utf8_lossy(&status_ahead.stdout).contains("local -> library"),
        "{:?}",
        String::from_utf8_lossy(&status_ahead.stdout)
    );

    let diff_ahead = env.run_bin(&env.home, &["instructions", "diff", "AGENTS.md"]);
    let diff_ahead_out = String::from_utf8_lossy(&diff_ahead.stdout);
    assert!(
        diff_ahead_out.contains("--- library/AGENTS.md"),
        "{diff_ahead_out}"
    );
    assert!(
        diff_ahead_out.contains("+++ local/AGENTS.md"),
        "{diff_ahead_out}"
    );
    assert!(diff_ahead_out.contains("+from-m1"), "{diff_ahead_out}");
    assert!(
        !diff_ahead_out.contains(&env.home.display().to_string()),
        "diff must normalize $HOME to {{{{HOME}}}}: {diff_ahead_out}"
    );

    instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Machine 2 sees `library -> local` and diffs local -> library.
    let status_behind = env.run_bin(&env.home2, &["instructions", "status"]);
    let status_behind_out = String::from_utf8_lossy(&status_behind.stdout);
    assert!(
        status_behind_out.contains("library -> local"),
        "{status_behind_out}"
    );
    assert!(
        status_behind_out.contains("1 to pull"),
        "{status_behind_out}"
    );

    let diff_behind = env.run_bin(&env.home2, &["instructions", "diff", "AGENTS.md"]);
    let diff_behind_out = String::from_utf8_lossy(&diff_behind.stdout);
    assert!(
        diff_behind_out.contains("--- local/AGENTS.md"),
        "{diff_behind_out}"
    );
    assert!(
        diff_behind_out.contains("+++ library/AGENTS.md"),
        "{diff_behind_out}"
    );
    assert!(diff_behind_out.contains("+from-m1"), "{diff_behind_out}");

    let diff_stat = env.run_bin(&env.home2, &["instructions", "diff", "--stat"]);
    let diff_stat_out = String::from_utf8_lossy(&diff_stat.stdout);
    assert!(diff_stat_out.contains("~ AGENTS.md"), "{diff_stat_out}");
    assert!(!diff_stat_out.contains("@@"), "{diff_stat_out}");

    env.assert_no_persistent_local_cache();
}

#[test]
fn overrides_sync_and_offline_apply_with_symlink_replacement() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);

    // Offline apply without any config.json works completely offline.
    let offline_tmp = tempfile::tempdir().unwrap();
    let offline_home = offline_tmp.path().join("offline");
    std::fs::create_dir_all(&offline_home).unwrap();
    assert!(!offline_home.join(".config/agentfiles/config.json").exists());

    // Without any canonical instructions, `agentfiles apply` fails cleanly.
    let empty_apply = env.run_bin(&offline_home, &["apply"]);
    assert!(!empty_apply.status.success());

    // Only an override exists -> applies that harness and skips the other.
    TestEnv::write_override(&offline_home, ApplyHarness::Opencode, "opencode-only\n");
    let partial_apply = env.run_bin(&offline_home, &["apply"]);
    assert!(partial_apply.status.success(), "{partial_apply:?}");
    let partial_stdout = String::from_utf8_lossy(&partial_apply.stdout);
    assert!(partial_stdout.contains("applied"), "{partial_stdout}");
    assert!(
        partial_stdout.contains("skipped antigravity"),
        "{partial_stdout}"
    );
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Opencode.instructions_path(&offline_home)).unwrap(),
        "opencode-only\n"
    );
    assert!(
        !ApplyHarness::Antigravity
            .instructions_path(&offline_home)
            .exists()
    );

    // Add base AGENTS.md with {{HOME}} and check symlink replacement & dry-run.
    let offline_base = TestEnv::write_base(&offline_home, "Global rules for {{HOME}}/workspace\n");
    let ag_dst = ApplyHarness::Antigravity.instructions_path(&offline_home);
    let oc_dst = ApplyHarness::Opencode.instructions_path(&offline_home);

    #[cfg(unix)]
    {
        // Symlink pointing to identical content must still be replaced with an atomic file copy.
        std::fs::create_dir_all(ag_dst.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&offline_base, &ag_dst).unwrap();

        // Broken symlink at opencode destination must be replaced without error.
        std::fs::remove_file(&oc_dst).unwrap();
        std::os::unix::fs::symlink(offline_home.join("dangling.md"), &oc_dst).unwrap();
    }

    // Dry-run does not modify symlinks or files.
    let dry_apply = env.run_bin(&offline_home, &["instructions", "apply", "--dry-run"]);
    assert!(dry_apply.status.success(), "{dry_apply:?}");
    let dry_out = String::from_utf8_lossy(&dry_apply.stdout);
    assert!(dry_out.contains("dry-run: would apply"), "{dry_out}");
    #[cfg(unix)]
    assert!(
        std::fs::symlink_metadata(&ag_dst)
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Run `agentfiles apply --to opencode` first -> only opencode updated.
    let oc_only_apply = env.run_bin(&offline_home, &["apply", "--to", "opencode"]);
    assert!(oc_only_apply.status.success(), "{oc_only_apply:?}");
    assert_eq!(std::fs::read_to_string(&oc_dst).unwrap(), "opencode-only\n");
    #[cfg(unix)]
    {
        assert!(
            !std::fs::symlink_metadata(&oc_dst)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            std::fs::symlink_metadata(&ag_dst)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    // Run `agentfiles apply` -> antigravity symlink replaced atomically, base untouched.
    let full_apply = env.run_bin(&offline_home, &["apply"]);
    assert!(full_apply.status.success(), "{full_apply:?}");
    #[cfg(unix)]
    assert!(
        !std::fs::symlink_metadata(&ag_dst)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(&ag_dst).unwrap(),
        format!("Global rules for {}/workspace\n", offline_home.display())
    );
    assert_eq!(
        std::fs::read_to_string(&offline_base).unwrap(),
        "Global rules for {{HOME}}/workspace\n"
    );

    // Re-running apply is idempotent.
    let rerun_apply = env.run_bin(&offline_home, &["apply"]);
    assert!(rerun_apply.status.success(), "{rerun_apply:?}");
    let rerun_out = String::from_utf8_lossy(&rerun_apply.stdout);
    assert!(rerun_out.contains("already up to date"), "{rerun_out}");

    // Refuses to overwrite a real directory at harness destination.
    let dir_home = offline_tmp.path().join("dir_home");
    TestEnv::write_base(&dir_home, "hello\n");
    std::fs::create_dir_all(ApplyHarness::Antigravity.instructions_path(&dir_home)).unwrap();
    let dir_apply = env.run_bin(&dir_home, &["apply"]);
    assert!(!dir_apply.status.success());

    // Push base + overrides from machine 1 using aliases & relpaths, then test `pull --apply` on machine 2.
    TestEnv::write_base(&env.home, &format!("base@{}\n", env.home.display()));
    TestEnv::write_override(
        &env.home,
        ApplyHarness::Opencode,
        &format!("opencode-override@{}\n", env.home.display()),
    );
    instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();
    instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("overrides/opencode/AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Invalid targets must fail cleanly.
    assert!(
        instructions::push(
            &ctx1,
            SyncOptions {
                target: Some("codex".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        !env.run_bin(&env.home, &["instructions", "pull", "claude"])
            .status
            .success()
    );

    // Machine 2 runs `pull --all --apply --dry-run` -> previews both pull and apply without writing.
    let dry_pull_apply = env.run_bin(
        &env.home2,
        &["instructions", "pull", "--all", "--apply", "--dry-run"],
    );
    assert!(dry_pull_apply.status.success(), "{dry_pull_apply:?}");
    let dry_pa_out = String::from_utf8_lossy(&dry_pull_apply.stdout);
    assert!(dry_pa_out.contains("dry-run: would pull"), "{dry_pa_out}");
    assert!(
        dry_pa_out.contains("dry-run: would apply AGENTS.md"),
        "{dry_pa_out}"
    );
    assert!(
        dry_pa_out.contains("dry-run: would apply overrides/opencode/AGENTS.md"),
        "{dry_pa_out}"
    );
    assert!(!Harness::standard_instructions_path(&env.home2).exists());
    assert!(
        !ApplyHarness::Antigravity
            .instructions_path(&env.home2)
            .exists()
    );
    assert!(
        !ApplyHarness::Opencode
            .instructions_path(&env.home2)
            .exists()
    );

    // Machine 2 runs `pull --all --apply --to antigravity --yes` -> pulls both canonical files, applies only antigravity.
    let pull_apply_ag = env.run_bin(
        &env.home2,
        &[
            "instructions",
            "pull",
            "--all",
            "--apply",
            "--to",
            "antigravity",
            "--yes",
        ],
    );
    assert!(pull_apply_ag.status.success(), "{pull_apply_ag:?}");
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Antigravity.instructions_path(&env.home2)).unwrap(),
        format!("base@{}\n", env.home2.display())
    );
    assert!(
        !ApplyHarness::Opencode
            .instructions_path(&env.home2)
            .exists()
    );

    // `instructions list` on machine 2 shows synced for antigravity and not applied for opencode.
    let list_m2 = env.run_bin(&env.home2, &["instructions", "list"]);
    let list_m2_out = String::from_utf8_lossy(&list_m2.stdout);
    assert!(list_m2_out.contains("antigravity"), "{list_m2_out}");
    assert!(list_m2_out.contains("synced"), "{list_m2_out}");
    assert!(list_m2_out.contains("not applied"), "{list_m2_out}");

    // Now `pull --all --apply --yes` when canonical files are already synced still runs apply for opencode.
    let pull_apply_all = env.run_bin(
        &env.home2,
        &["instructions", "pull", "--all", "--apply", "--yes"],
    );
    assert!(pull_apply_all.status.success(), "{pull_apply_all:?}");
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Opencode.instructions_path(&env.home2)).unwrap(),
        format!("opencode-override@{}\n", env.home2.display())
    );

    // Drift detection & symlink status in `instructions list`.
    std::fs::write(
        ApplyHarness::Opencode.instructions_path(&env.home2),
        "drifted\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let ag_m2 = ApplyHarness::Antigravity.instructions_path(&env.home2);
        std::fs::remove_file(&ag_m2).unwrap();
        std::os::unix::fs::symlink(Harness::standard_instructions_path(&env.home2), &ag_m2)
            .unwrap();
    }
    let list_drift = env.run_bin(&env.home2, &["instructions", "list"]);
    let list_drift_out = String::from_utf8_lossy(&list_drift.stdout);
    assert!(list_drift_out.contains("drifted"), "{list_drift_out}");
    #[cfg(unix)]
    assert!(list_drift_out.contains("symlink"), "{list_drift_out}");

    // `apply` restores both to synced regular files.
    instructions::apply(&env.ctx2(ConfirmPolicy::AlwaysYes), ApplyOptions::default()).unwrap();
    let list_clean = env.run_bin(&env.home2, &["instructions", "list"]);
    let list_clean_out = String::from_utf8_lossy(&list_clean.stdout);
    assert!(!list_clean_out.contains("drifted"), "{list_clean_out}");
    assert!(!list_clean_out.contains("not applied"), "{list_clean_out}");
}

#[test]
fn conflict_guards_force_dry_run_differs_and_baseline_seeding() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    TestEnv::write_base(&env.home, "base\n");
    instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();
    instructions::pull(
        &ctx2,
        PullOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Machine 2 pushes update -> Machine 1 is RemoteAhead.
    TestEnv::write_base(&env.home2, "remote-v2\n");
    instructions::push(
        &ctx2,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Dry-run pull leaves local file and state.json unchanged.
    let base_hash = TestEnv::read_state(&env.home).instructions["AGENTS.md"].clone();
    instructions::pull(
        &ctx1,
        PullOptions {
            target: Some("AGENTS.md".into()),
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(Harness::standard_instructions_path(&env.home)).unwrap(),
        "base\n"
    );
    assert_eq!(
        TestEnv::read_state(&env.home).instructions["AGENTS.md"],
        base_hash
    );

    // Pushing from machine 1 while RemoteAhead fails without --force.
    let push_err = instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(push_err.to_string().contains("--force"), "{push_err:#}");

    // Edit locally on machine 1 too -> Diverged.
    TestEnv::write_base(&env.home, "local-div\n");
    instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            dry_run: true,
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(env.read_remote_file("AGENTS.md").unwrap(), "remote-v2\n");

    assert!(
        instructions::push(
            &ctx1,
            SyncOptions {
                target: Some("AGENTS.md".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        instructions::pull(
            &ctx1,
            PullOptions {
                target: Some("AGENTS.md".into()),
                ..Default::default()
            },
        )
        .is_err()
    );

    // `push --force` succeeds.
    instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(env.read_remote_file("AGENTS.md").unwrap(), "local-div\n");

    // Machine 2 edits locally -> LocalAhead, so `pull` without --force fails, `pull --force` succeeds.
    TestEnv::write_base(&env.home2, "m2-ahead\n");
    let pull_err = instructions::pull(
        &ctx2,
        PullOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(pull_err.to_string().contains("--force"), "{pull_err:#}");
    instructions::pull(
        &ctx2,
        PullOptions {
            target: Some("AGENTS.md".into()),
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(Harness::standard_instructions_path(&env.home2)).unwrap(),
        "local-div\n"
    );

    // `Differs` (no baseline) + `--all` skipping conflicted entries + non-file local path on pull.
    TestEnv::write_override(&env.home2, ApplyHarness::Antigravity, "ag-from-m2\n");
    instructions::push(
        &ctx2,
        SyncOptions {
            target: Some("antigravity".into()),
            ..Default::default()
        },
    )
    .unwrap();
    TestEnv::write_override(&env.home, ApplyHarness::Antigravity, "ag-from-m1\n");
    TestEnv::write_override(&env.home, ApplyHarness::Opencode, "oc-local-only\n");

    let status_out = env.run_bin(&env.home, &["instructions", "status"]);
    let status_str = String::from_utf8_lossy(&status_out.stdout);
    assert!(status_str.contains("differs"), "{status_str}");

    // `push --all` pushes opencode override and skips conflicted antigravity override.
    instructions::push(
        &ctx1,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        env.read_remote_file("overrides/opencode/AGENTS.md")
            .unwrap(),
        "oc-local-only\n"
    );
    assert_eq!(
        env.read_remote_file("overrides/antigravity/AGENTS.md")
            .unwrap(),
        "ag-from-m2\n"
    );

    // Running `push --all` when all changed local entries are conflicted does NOT claim all synced.
    let push_all_skipped = env.run_bin(&env.home, &["instructions", "push", "--all", "--yes"]);
    assert!(push_all_skipped.status.success(), "{push_all_skipped:?}");
    let push_all_out = String::from_utf8_lossy(&push_all_skipped.stdout);
    assert!(
        !push_all_out.contains("all local instructions synced"),
        "{push_all_out}"
    );
    assert!(
        push_all_out.contains("all changed instructions were skipped due to conflicts"),
        "{push_all_out}"
    );

    // Non-file local path (directory) blocks `pull` and `pull --all`, overwritten on `pull --force`.
    let oc_m2_path = ApplyHarness::Opencode.instructions_override_path(&env.home2);
    std::fs::create_dir_all(&oc_m2_path).unwrap();
    std::fs::write(oc_m2_path.join("notes.txt"), "keep\n").unwrap();

    instructions::pull(
        &ctx2,
        PullOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(oc_m2_path.is_dir());
    assert!(
        instructions::pull(
            &ctx2,
            PullOptions {
                target: Some("opencode".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    instructions::pull(
        &ctx2,
        PullOptions {
            target: Some("opencode".into()),
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(oc_m2_path.is_file());
    assert_eq!(
        std::fs::read_to_string(&oc_m2_path).unwrap(),
        "oc-local-only\n"
    );

    // Baseline seeding: identical file on both sides without state entry is NOT seeded on dry-run,
    // IS seeded on non-dry-run push/pull, turning subsequent remote edit into `library -> local`.
    let mut state1 = TestEnv::read_state(&env.home);
    state1.instructions.remove("overrides/opencode/AGENTS.md");
    state1.save(&ctx1.state_path()).unwrap();

    instructions::pull(
        &ctx1,
        PullOptions {
            target: Some("opencode".into()),
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !TestEnv::read_state(&env.home)
            .instructions
            .contains_key("overrides/opencode/AGENTS.md")
    );

    instructions::pull(
        &ctx1,
        PullOptions {
            target: Some("opencode".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        TestEnv::read_state(&env.home)
            .instructions
            .contains_key("overrides/opencode/AGENTS.md")
    );

    TestEnv::write_override(&env.home2, ApplyHarness::Opencode, "oc-v2\n");
    instructions::push(
        &ctx2,
        SyncOptions {
            target: Some("opencode".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let status_seeded = env.run_bin(&env.home, &["instructions", "status"]);
    let status_seeded_out = String::from_utf8_lossy(&status_seeded.stdout);
    assert!(
        status_seeded_out.contains("overrides/opencode/AGENTS.md")
            && status_seeded_out.contains("library -> local"),
        "{status_seeded_out}"
    );
}

#[test]
fn interactive_multiselect_all_flag_and_non_tty_errors() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    TestEnv::write_base(&env.home, "base\n");
    TestEnv::write_override(&env.home, ApplyHarness::Antigravity, "ag\n");

    // Non-TTY push without target or --all fails cleanly.
    let non_tty = env.run_bin(&env.home, &["instructions", "push"]);
    assert!(!non_tty.status.success());

    // Multi-select picks only index 0 (AGENTS.md).
    let sel_push = MockSelector::new(vec![vec![0]], vec![]);
    instructions::push_with_selector(&ctx1, SyncOptions::default(), &sel_push).unwrap();
    assert_eq!(sel_push.seen_items.borrow()[0].len(), 2);
    assert!(env.read_remote_file("AGENTS.md").is_some());
    assert!(
        env.read_remote_file("overrides/antigravity/AGENTS.md")
            .is_none()
    );

    // `--all --yes` pushes remaining override.
    let push_all = env.run_bin(&env.home, &["instructions", "push", "--all", "--yes"]);
    assert!(push_all.status.success(), "{push_all:?}");
    assert!(
        env.read_remote_file("overrides/antigravity/AGENTS.md")
            .is_some()
    );

    // Cancelled multi-select during `pull --apply` must NOT run `apply`.
    let sel_cancel = MockSelector::new(vec![vec![]], vec![]);
    instructions::pull_with_selector(
        &ctx2,
        PullOptions {
            apply: true,
            ..Default::default()
        },
        &sel_cancel,
    )
    .unwrap();
    assert!(!Harness::standard_instructions_path(&env.home2).exists());
    assert!(
        !ApplyHarness::Antigravity
            .instructions_path(&env.home2)
            .exists()
    );

    // Cancelled confirmation during `pull --all --apply` must NOT run `apply`.
    instructions::pull_with_selector(
        &env.ctx2(ConfirmPolicy::AlwaysNo),
        PullOptions {
            all: true,
            apply: true,
            ..Default::default()
        },
        &MockSelector::new(vec![], vec![]),
    )
    .unwrap();
    assert!(!Harness::standard_instructions_path(&env.home2).exists());
    assert!(
        !ApplyHarness::Antigravity
            .instructions_path(&env.home2)
            .exists()
    );

    // Multi-select pulls only index 1 (`overrides/antigravity/AGENTS.md`).
    let sel_pull = MockSelector::new(vec![vec![1]], vec![]);
    instructions::pull_with_selector(&ctx2, PullOptions::default(), &sel_pull).unwrap();
    assert!(!Harness::standard_instructions_path(&env.home2).exists());
    assert!(
        ApplyHarness::Antigravity
            .instructions_override_path(&env.home2)
            .exists()
    );
}

#[test]
fn remove_supports_single_select_scope_picker_flags_and_failure_atomicity() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);
    let ctx2 = env.ctx2(ConfirmPolicy::AlwaysYes);

    let base_path = TestEnv::write_base(&env.home, "base\n");
    let oc_override = TestEnv::write_override(&env.home, ApplyHarness::Opencode, "oc\n");
    let ag_override = TestEnv::write_override(&env.home, ApplyHarness::Antigravity, "ag\n");
    // Sibling file in overrides/opencode/ must remain untouched when removing opencode AGENTS.md.
    let oc_mcp = env.home.join(".agents/overrides/opencode/mcp.json");
    std::fs::write(&oc_mcp, "{}\n").unwrap();

    instructions::push(
        &ctx1,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();

    // Dry-run remove changes nothing.
    instructions::remove(
        &ctx1,
        RemoveOptions {
            target: Some("AGENTS.md".into()),
            scope: Some(RemoveScope::Both),
            dry_run: true,
        },
    )
    .unwrap();
    assert!(base_path.exists());
    assert!(env.read_remote_file("AGENTS.md").is_some());

    // Ambiguous non-TTY remove without scope fails.
    assert!(
        !env.run_bin(&env.home, &["instructions", "remove", "AGENTS.md", "--yes"])
            .status
            .success()
    );

    // Interactive single-select + 4-option scope picker -> Cancel.
    let sel_cancel = MockSelector::new(vec![], vec![Some(0), Some(3)]);
    instructions::remove_with_selector(
        &env.ctx1(ConfirmPolicy::Interactive),
        RemoveOptions::default(),
        &sel_cancel,
    )
    .unwrap();
    let seen = sel_cancel.seen_items.borrow();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0],
        vec![
            "AGENTS.md  [both]",
            "overrides/antigravity/AGENTS.md  [both]",
            "overrides/opencode/AGENTS.md  [both]",
        ]
    );
    assert_eq!(
        seen[1],
        vec![
            "Local only",
            "Remote only",
            "Both local and remote",
            "Cancel",
        ]
    );
    assert!(base_path.exists());

    // Non-TTY remove without `--yes` fails confirmation.
    assert!(
        !env.run_bin(
            &env.home,
            &["instructions", "remove", "AGENTS.md", "--local"]
        )
        .status
        .success()
    );

    // Removing opencode override locally preserves sibling mcp.json, while removing antigravity override cleans empty dirs.
    instructions::remove(
        &ctx1,
        RemoveOptions {
            target: Some("opencode".into()),
            scope: Some(RemoveScope::Local),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!oc_override.exists());
    assert!(oc_mcp.is_file());

    instructions::remove(
        &ctx1,
        RemoveOptions {
            target: Some("antigravity".into()),
            scope: Some(RemoveScope::Local),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!ag_override.exists());
    assert!(!env.home.join(".agents/overrides/antigravity").exists());
    assert!(env.home.join(".agents/overrides/opencode").exists());

    // Remove mcp.json then remove a pulled override to verify full empty `overrides/` cleanup.
    std::fs::remove_file(&oc_mcp).unwrap();
    instructions::pull(
        &ctx2,
        PullOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    instructions::remove(
        &ctx2,
        RemoveOptions {
            target: Some("opencode".into()),
            scope: Some(RemoveScope::Local),
            dry_run: false,
        },
    )
    .unwrap();
    instructions::remove(
        &ctx2,
        RemoveOptions {
            target: Some("antigravity".into()),
            scope: Some(RemoveScope::Local),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!env.home2.join(".agents/overrides").exists());

    // ConfirmPolicy::AlwaysNo cancels local removal of base AGENTS.md even when symlinked
    // (harnesses_symlinking_to detection itself is covered by unit tests in src/instructions.rs).
    #[cfg(unix)]
    {
        let ag_dst = ApplyHarness::Antigravity.instructions_path(&env.home2);
        std::fs::create_dir_all(ag_dst.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(Harness::standard_instructions_path(&env.home2), &ag_dst)
            .unwrap();
        instructions::remove(
            &env.ctx2(ConfirmPolicy::AlwaysNo),
            RemoveOptions {
                target: Some("AGENTS.md".into()),
                scope: Some(RemoveScope::Local),
                dry_run: false,
            },
        )
        .unwrap();
        assert!(Harness::standard_instructions_path(&env.home2).exists());
    }

    // Remote-only remove of AGENTS.md keeps remote overrides intact, and machine 2 sees `deleted remotely`.
    instructions::remove(
        &ctx1,
        RemoveOptions {
            target: Some("AGENTS.md".into()),
            scope: Some(RemoveScope::Remote),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(env.read_remote_file("AGENTS.md").is_none());
    assert!(
        env.read_remote_file("overrides/opencode/AGENTS.md")
            .is_some()
    );

    let status_m2 = env.run_bin(&env.home2, &["instructions", "status"]);
    assert!(
        String::from_utf8_lossy(&status_m2.stdout).contains("deleted remotely"),
        "{:?}",
        String::from_utf8_lossy(&status_m2.stdout)
    );

    // `push --all` on machine 2 must NOT resurrect deleted AGENTS.md remotely.
    instructions::push(
        &ctx2,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(env.read_remote_file("AGENTS.md").is_none());

    // Single-target push of `deleted remotely` fails without `--force`.
    assert!(
        instructions::push(
            &ctx2,
            SyncOptions {
                target: Some("AGENTS.md".into()),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(env.read_remote_file("AGENTS.md").is_none());

    // Local cleanup removes state baseline.
    instructions::remove(
        &ctx2,
        RemoveOptions {
            target: Some("AGENTS.md".into()),
            scope: Some(RemoveScope::Local),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(
        !TestEnv::read_state(&env.home2)
            .instructions
            .contains_key("AGENTS.md")
    );

    // Unix pre-receive hook failure on `remove --both` preserves local file, remote file, and state.json.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let local_ag = TestEnv::write_override(&env.home2, ApplyHarness::Antigravity, "keep-me\n");
        instructions::push(
            &ctx2,
            SyncOptions {
                target: Some("antigravity".into()),
                force: true,
                ..Default::default()
            },
        )
        .unwrap();

        let hook = Path::new(&env.remote).join("hooks/pre-receive");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        let mut perms = std::fs::metadata(&hook).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hook, perms).unwrap();

        assert!(
            instructions::remove(
                &ctx2,
                RemoveOptions {
                    target: Some("antigravity".into()),
                    scope: Some(RemoveScope::Both),
                    dry_run: false,
                },
            )
            .is_err()
        );
        assert!(local_ag.is_file());
        assert!(
            env.read_remote_file("overrides/antigravity/AGENTS.md")
                .is_some()
        );
        assert!(
            TestEnv::read_state(&env.home2)
                .instructions
                .contains_key("overrides/antigravity/AGENTS.md")
        );
    }
}

#[test]
fn setup_bind_clears_instructions_state_when_switching_remote() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);

    TestEnv::write_base(&env.home, "from-repo1\n");
    instructions::push(
        &ctx1,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        TestEnv::read_state(&env.home)
            .instructions
            .contains_key("AGENTS.md")
    );

    let tmp2 = tempfile::tempdir().unwrap();
    let bare2 = tmp2.path().join("remote2.git");
    repo::run("git", &["init", "--bare", bare2.to_str().unwrap()], None).unwrap();
    let remote2 = bare2.to_str().unwrap().to_string();

    let ctx_tmp = TestEnv::ctx_for(&tmp2.path().join("home"), ConfirmPolicy::AlwaysYes);
    std::fs::create_dir_all(&ctx_tmp.home).unwrap();
    setup_bind(&ctx_tmp, &remote2, "main", false, OnExisting::Cancel).unwrap();
    TestEnv::write_base(&ctx_tmp.home, "from-repo2\n");
    instructions::push(
        &ctx_tmp,
        SyncOptions {
            target: Some("AGENTS.md".into()),
            ..Default::default()
        },
    )
    .unwrap();

    setup_bind(&ctx1, &remote2, "main", true, OnExisting::Keep).unwrap();
    assert!(TestEnv::read_state(&env.home).instructions.is_empty());

    let status_out = env.run_bin(&env.home, &["instructions", "status"]);
    assert!(
        String::from_utf8_lossy(&status_out.stdout).contains("differs"),
        "{:?}",
        String::from_utf8_lossy(&status_out.stdout)
    );

    instructions::pull(
        &ctx1,
        PullOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(Harness::standard_instructions_path(&env.home)).unwrap(),
        "from-repo1\n"
    );
}

#[test]
fn legacy_remote_instructions_path_emits_migration_note() {
    let env = TestEnv::new();
    let repo = EphemeralRepo::clone_shallow(&env.remote, "main").unwrap();
    let legacy_path = repo.dir.join("instructions/AGENTS.md");
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    std::fs::write(&legacy_path, "legacy rules\n").unwrap();
    repo.commit_and_push(&["instructions/AGENTS.md"], "seed legacy", "tester")
        .unwrap();

    for subcmd in ["list", "status", "diff", "pull"] {
        let mut args = vec!["instructions", subcmd];
        if subcmd == "pull" {
            args.push("--all");
            args.push("--yes");
        }
        let out = env.run_bin(&env.home, &args);
        assert!(out.status.success(), "{subcmd}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("instructions/AGENTS.md"),
            "{subcmd} stderr: {stderr}"
        );
    }
}

#[test]
fn pull_to_harnesses_syncs_canonical_dir_applies_and_supports_repull() {
    let env = TestEnv::new();
    let ctx1 = env.ctx1(ConfirmPolicy::AlwaysYes);

    // On an empty remote (no AGENTS.md or overrides/opencode/AGENTS.md), `pull --to opencode` fails cleanly.
    let empty_pull = env.run_bin(
        &env.home2,
        &["instructions", "pull", "--to", "opencode", "--yes"],
    );
    assert!(!empty_pull.status.success());

    // Machine 1 pushes base + both overrides.
    TestEnv::write_base(&env.home, &format!("base-v1@{}\n", env.home.display()));
    TestEnv::write_override(
        &env.home,
        ApplyHarness::Opencode,
        &format!("oc-v1@{}\n", env.home.display()),
    );
    TestEnv::write_override(
        &env.home,
        ApplyHarness::Antigravity,
        &format!("ag-v1@{}\n", env.home.display()),
    );
    instructions::push(
        &ctx1,
        SyncOptions {
            all: true,
            ..Default::default()
        },
    )
    .unwrap();

    // Dry-run `pull --to opencode` previews both pull and apply without writing files.
    let dry_to = env.run_bin(
        &env.home2,
        &["instructions", "pull", "--to", "opencode", "--dry-run"],
    );
    assert!(dry_to.status.success(), "{dry_to:?}");
    let dry_to_out = String::from_utf8_lossy(&dry_to.stdout);
    assert!(dry_to_out.contains("dry-run: would pull"), "{dry_to_out}");
    assert!(dry_to_out.contains("AGENTS.md"), "{dry_to_out}");
    assert!(
        dry_to_out.contains("overrides/opencode/AGENTS.md"),
        "{dry_to_out}"
    );
    assert!(
        dry_to_out.contains("dry-run: would apply overrides/opencode/AGENTS.md"),
        "{dry_to_out}"
    );
    assert!(!Harness::standard_instructions_path(&env.home2).exists());
    assert!(
        !ApplyHarness::Opencode
            .instructions_path(&env.home2)
            .exists()
    );

    // `pull --to opencode --yes` pulls base + opencode override into ~/.agents/, skips antigravity override,
    // updates state.json, and applies to ~/.config/opencode/AGENTS.md only.
    let pull_oc = env.run_bin(
        &env.home2,
        &["instructions", "pull", "--to", "opencode", "--yes"],
    );
    assert!(pull_oc.status.success(), "{pull_oc:?}");
    assert_eq!(
        std::fs::read_to_string(Harness::standard_instructions_path(&env.home2)).unwrap(),
        format!("base-v1@{}\n", env.home2.display())
    );
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Opencode.instructions_override_path(&env.home2))
            .unwrap(),
        format!("oc-v1@{}\n", env.home2.display())
    );
    assert!(
        !ApplyHarness::Antigravity
            .instructions_override_path(&env.home2)
            .exists()
    );
    let state2 = TestEnv::read_state(&env.home2);
    assert!(state2.instructions.contains_key("AGENTS.md"));
    assert!(
        state2
            .instructions
            .contains_key("overrides/opencode/AGENTS.md")
    );
    assert!(
        !state2
            .instructions
            .contains_key("overrides/antigravity/AGENTS.md")
    );
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Opencode.instructions_path(&env.home2)).unwrap(),
        format!("oc-v1@{}\n", env.home2.display())
    );
    assert!(
        !ApplyHarness::Antigravity
            .instructions_path(&env.home2)
            .exists()
    );

    // When ~/.agents/ is already synced but ~/.config/opencode/AGENTS.md drifted, `pull --to opencode` still re-applies.
    std::fs::write(
        ApplyHarness::Opencode.instructions_path(&env.home2),
        "drifted\n",
    )
    .unwrap();
    let repull_synced = env.run_bin(
        &env.home2,
        &["instructions", "pull", "--to", "opencode", "--yes"],
    );
    assert!(repull_synced.status.success(), "{repull_synced:?}");
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Opencode.instructions_path(&env.home2)).unwrap(),
        format!("oc-v1@{}\n", env.home2.display())
    );

    // Local unpushed edit on machine 2 blocks `pull --to opencode` without `--force`, and succeeds with `--force`.
    TestEnv::write_base(&env.home2, "local-unpushed\n");
    let conflict_pull = env.run_bin(
        &env.home2,
        &["instructions", "pull", "--to", "opencode", "--yes"],
    );
    assert!(!conflict_pull.status.success());
    assert_eq!(
        std::fs::read_to_string(Harness::standard_instructions_path(&env.home2)).unwrap(),
        "local-unpushed\n"
    );
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Opencode.instructions_path(&env.home2)).unwrap(),
        format!("oc-v1@{}\n", env.home2.display())
    );

    let force_pull = env.run_bin(
        &env.home2,
        &[
            "instructions",
            "pull",
            "--to",
            "opencode",
            "--force",
            "--yes",
        ],
    );
    assert!(force_pull.status.success(), "{force_pull:?}");
    assert_eq!(
        std::fs::read_to_string(Harness::standard_instructions_path(&env.home2)).unwrap(),
        format!("base-v1@{}\n", env.home2.display())
    );

    // Machine 2 edits local opencode override, pushes, then machine 1 updates and pushes;
    // machine 2 re-pulls with comma-separated `--to opencode,antigravity --yes`.
    TestEnv::write_override(&env.home2, ApplyHarness::Opencode, "oc-from-m2\n");
    let push_m2 = env.run_bin(&env.home2, &["instructions", "push", "opencode", "--yes"]);
    assert!(push_m2.status.success(), "{push_m2:?}");

    TestEnv::write_override(&env.home, ApplyHarness::Antigravity, "ag-v2\n");
    TestEnv::write_override(&env.home, ApplyHarness::Opencode, "oc-v2\n");
    instructions::push(
        &ctx1,
        SyncOptions {
            all: true,
            force: true,
            ..Default::default()
        },
    )
    .unwrap();

    let repull_both = env.run_bin(
        &env.home2,
        &[
            "instructions",
            "pull",
            "--to",
            "opencode,antigravity",
            "--yes",
        ],
    );
    assert!(repull_both.status.success(), "{repull_both:?}");
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Opencode.instructions_override_path(&env.home2))
            .unwrap(),
        "oc-v2\n"
    );
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Antigravity.instructions_override_path(&env.home2))
            .unwrap(),
        "ag-v2\n"
    );
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Opencode.instructions_path(&env.home2)).unwrap(),
        "oc-v2\n"
    );
    assert_eq!(
        std::fs::read_to_string(ApplyHarness::Antigravity.instructions_path(&env.home2)).unwrap(),
        "ag-v2\n"
    );
}

#[test]
fn apply_rejects_broken_override_and_validates_all_destinations_before_writing() {
    let tmp = tempfile::tempdir().unwrap();

    // 1a. Broken override symlink must fail instead of falling back to base AGENTS.md.
    #[cfg(unix)]
    {
        let home = tmp.path().join("broken_symlink_home");
        TestEnv::write_base(&home, "generic base\n");
        let oc_override = ApplyHarness::Opencode.instructions_override_path(&home);
        std::fs::create_dir_all(oc_override.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(home.join("missing-target.md"), &oc_override).unwrap();

        let oc_dst = ApplyHarness::Opencode.instructions_path(&home);
        std::fs::create_dir_all(oc_dst.parent().unwrap()).unwrap();
        std::fs::write(&oc_dst, "keep existing opencode\n").unwrap();

        let err = instructions::apply(
            &TestEnv::ctx_for(&home, ConfirmPolicy::AlwaysYes),
            ApplyOptions::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("broken symlink"), "{err:#}");
        assert_eq!(
            std::fs::read_to_string(&oc_dst).unwrap(),
            "keep existing opencode\n"
        );
        assert!(
            !ApplyHarness::Antigravity.instructions_path(&home).exists(),
            "validation failure must prevent partial writes to other harnesses"
        );
    }

    // 1b. Directory at override path must also fail instead of falling back to base AGENTS.md.
    {
        let home = tmp.path().join("dir_override_home");
        TestEnv::write_base(&home, "generic base\n");
        let oc_override = ApplyHarness::Opencode.instructions_override_path(&home);
        std::fs::create_dir_all(&oc_override).unwrap();

        let err = instructions::apply(
            &TestEnv::ctx_for(&home, ConfirmPolicy::AlwaysYes),
            ApplyOptions::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("regular file"), "{err:#}");
        assert!(
            !ApplyHarness::Antigravity.instructions_path(&home).exists(),
            "validation failure must prevent partial writes to other harnesses"
        );
    }

    // 2. Two-pass apply: writable antigravity dst must NOT be written when opencode dst is a directory.
    {
        let home = tmp.path().join("two_pass_home");
        TestEnv::write_base(&home, "base rules\n");
        let ag_dst = ApplyHarness::Antigravity.instructions_path(&home);
        let oc_dst = ApplyHarness::Opencode.instructions_path(&home);
        std::fs::create_dir_all(&oc_dst).unwrap();

        let err = instructions::apply(
            &TestEnv::ctx_for(&home, ConfirmPolicy::AlwaysYes),
            ApplyOptions::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("directory"), "{err:#}");
        assert!(
            !ag_dst.exists(),
            "antigravity must not be written when opencode destination validation fails"
        );
    }
}
