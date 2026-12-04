use agentfiles_cli::commands::{Context, OnExisting, setup_bind};
use agentfiles_cli::harness::{Harness, Target};
use agentfiles_cli::instructions;
use agentfiles_cli::prompt::ConfirmPolicy;
use agentfiles_cli::repo::{self, EphemeralRepo};
use std::path::PathBuf;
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

    fn has_remote_instructions(&self) -> bool {
        let repo = EphemeralRepo::clone_shallow(&self.remote, "main").unwrap();
        repo.dir.join("instructions/AGENTS.md").is_file()
    }

    fn remote_instructions_raw(&self) -> String {
        let repo = EphemeralRepo::clone_shallow(&self.remote, "main").unwrap();
        std::fs::read_to_string(repo.dir.join("instructions/AGENTS.md")).unwrap()
    }

    fn assert_no_persistent_local_cache(&self) {
        assert!(!self.home.join(".local/share/agentfiles").exists());
        assert!(!self.home.join(".local/state/agentfiles").exists());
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
fn instructions_upload_add_symlink_safety_list_and_remove() {
    let env = TestEnv::new();
    let ctx_yes = env.ctx(ConfirmPolicy::AlwaysYes);

    let std_agents = Harness::standard_instructions_path(&env.home);
    std::fs::create_dir_all(std_agents.parent().unwrap()).unwrap();
    std::fs::write(
        &std_agents,
        format!("Rules root: {}/.agents\n", env.home.display()),
    )
    .unwrap();

    // Upload default ~/.agents/AGENTS.md -> reverse-rendered with {{HOME}}.
    instructions::upload(&ctx_yes, None).unwrap();
    assert_eq!(
        env.remote_instructions_raw(),
        "Rules root: {{HOME}}/.agents\n"
    );

    // Pre-existing symlink at ~/.codex/AGENTS.md must be replaced atomically without mutating target.
    #[cfg(unix)]
    {
        let codex_agents = Harness::Codex.instructions_path(&env.home);
        std::fs::create_dir_all(codex_agents.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&std_agents, &codex_agents).unwrap();

        instructions::add(&ctx_yes, vec![Target::Codex]).unwrap();
        assert!(
            !std::fs::symlink_metadata(&codex_agents)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(&codex_agents).unwrap(),
            format!("Rules root: {}/.agents\n", env.home.display())
        );

        // Now install to all harnesses.
        instructions::add(&ctx_yes, vec![Target::All]).unwrap();
        for h in Harness::ALL {
            let p = h.instructions_path(&env.home);
            assert_eq!(
                std::fs::read_to_string(&p).unwrap(),
                format!("Rules root: {}/.agents\n", env.home.display())
            );
        }
    }

    // Check `agentfiles instructions list` shows synced, and detects drift.
    let list_out = env.run_bin(&["instructions", "list"]);
    assert!(list_out.status.success(), "{list_out:?}");
    let stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(stdout.contains("[synced]"), "{stdout}");
    assert!(!stdout.contains("[drifted]"), "{stdout}");

    std::fs::write(Harness::Claude.instructions_path(&env.home), "changed\n").unwrap();
    let list_drift = env.run_bin(&["instructions", "list"]);
    assert!(String::from_utf8_lossy(&list_drift.stdout).contains("[drifted]"));

    // Symlink warning when removing standard while a harness symlinks to it.
    #[cfg(unix)]
    {
        let gemini_md = Harness::Gemini.instructions_path(&env.home);
        std::fs::remove_file(&gemini_md).unwrap();
        std::os::unix::fs::symlink(&std_agents, &gemini_md).unwrap();

        instructions::remove(&env.ctx(ConfirmPolicy::AlwaysNo), vec![Target::Standard]).unwrap();
        assert!(std_agents.exists());

        instructions::remove(&ctx_yes, vec![Target::Standard]).unwrap();
        assert!(!std_agents.exists());
    }

    // Removing from remote library requires confirmation.
    instructions::remove(&env.ctx(ConfirmPolicy::AlwaysNo), vec![]).unwrap();
    assert!(env.has_remote_instructions());

    instructions::remove(&ctx_yes, vec![]).unwrap();
    assert!(!env.has_remote_instructions());
    assert!(Harness::Codex.instructions_path(&env.home).exists());

    env.assert_no_persistent_local_cache();
}
