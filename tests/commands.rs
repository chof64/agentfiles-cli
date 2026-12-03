use dotfiles_cli::commands::{self, Context, PullFlags, PushFlags};
use dotfiles_cli::config::{Conflict, ItemOptions, LocalConfig, RepoConfig};
use dotfiles_cli::repo::Repo;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Env {
    _tmp: tempfile::TempDir,
    ctx: Context,
    remote: PathBuf,
    remote_two: PathBuf,
}

fn init_bare(path: &Path) {
    let status = Command::new("git")
        .args(["init", "--bare"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
    let status = Command::new("git")
        .current_dir(path)
        .args(["symbolic-ref", "HEAD", "refs/heads/main"])
        .status()
        .unwrap();
    assert!(status.success());
}

fn seed_remote(remote: &Path, files: &[(&str, &str)], repo_config: &RepoConfig) {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("seed");
    let status = Command::new("git")
        .args(["clone", "--quiet"])
        .arg(remote)
        .arg(&work)
        .status()
        .unwrap();
    assert!(status.success());
    for (k, v) in [
        ("user.name", "seed"),
        ("user.email", "seed@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        let s = Command::new("git")
            .current_dir(&work)
            .args(["config", k, v])
            .status()
            .unwrap();
        assert!(s.success());
    }
    let s = Command::new("git")
        .current_dir(&work)
        .args(["checkout", "-B", "main"])
        .status()
        .unwrap();
    assert!(s.success());

    repo_config.save(&work.join(".dotfiles.toml")).unwrap();
    std::fs::write(work.join(".gitignore"), "*.pulled\n").unwrap();
    for (rel, content) in files {
        let dest = work.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(dest, content).unwrap();
    }

    for args in [
        &["add", "-A"][..],
        &["commit", "--quiet", "-m", "init"][..],
        &["push", "--quiet", "-u", "origin", "main"][..],
    ] {
        let s = Command::new("git")
            .current_dir(&work)
            .args(args)
            .status()
            .unwrap();
        assert!(s.success());
    }
}

fn setup_env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let remote = tmp.path().join("remote.git");
    let remote_two = tmp.path().join("remote_two.git");
    std::fs::create_dir_all(&home).unwrap();
    init_bare(&remote);
    init_bare(&remote_two);
    seed_remote(&remote, &[], &RepoConfig::default());
    seed_remote(&remote_two, &[], &RepoConfig::default());

    let ctx = Context {
        config_dir: home.join(".config/dotfiles"),
        cache: home.join(".local/share/dotfiles/repo"),
        home,
    };
    let config = LocalConfig {
        remote: remote.to_string_lossy().to_string(),
        branch: "main".to_string(),
        cache: ctx.cache.clone(),
        tracked: Vec::new(),
        items: BTreeMap::new(),
    };
    config.save(&ctx.config_path()).unwrap();
    Repo::ensure(&config.remote, &ctx.cache, &config.branch).unwrap();

    Env {
        _tmp: tmp,
        ctx,
        remote,
        remote_two,
    }
}

fn push_flags() -> PushFlags {
    PushFlags {
        dry_run: false,
        no_prune: false,
        force: false,
        allow_empty: false,
    }
}

fn commit_from_peer(remote: &Path, rel: &str, content: &str, message: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("peer");
    let s = Command::new("git")
        .args(["clone", "--quiet"])
        .arg(remote)
        .arg(&work)
        .status()
        .unwrap();
    assert!(s.success());
    for (k, v) in [
        ("user.name", "peer"),
        ("user.email", "peer@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        let s = Command::new("git")
            .current_dir(&work)
            .args(["config", k, v])
            .status()
            .unwrap();
        assert!(s.success());
    }
    let dest = work.join(rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(dest, content).unwrap();
    for args in [
        &["add", "-A"][..],
        &["commit", "--quiet", "-m", message][..],
        &["push", "--quiet", "origin", "main"][..],
    ] {
        let s = Command::new("git")
            .current_dir(&work)
            .args(args)
            .status()
            .unwrap();
        assert!(s.success());
    }
}

#[test]
fn roundtrip_second_push_with_home_placeholder_succeeds() {
    let env = setup_env();
    std::fs::create_dir_all(env.ctx.home.join(".agents")).unwrap();
    std::fs::write(
        env.ctx.home.join(".agents/AGENTS.md"),
        format!("dir={}\n", env.ctx.home.display()),
    )
    .unwrap();

    commands::add(&env.ctx, vec!["~/.agents".into()], Vec::new()).unwrap();
    commands::push(&env.ctx, Vec::new(), push_flags()).unwrap();

    std::fs::write(
        env.ctx.home.join(".agents/extra.md"),
        format!("dir2={}\n", env.ctx.home.display()),
    )
    .unwrap();
    commands::push(&env.ctx, Vec::new(), push_flags()).unwrap();

    assert!(!commands::fetch(&env.ctx, Vec::new(), false).unwrap());

    std::fs::remove_dir_all(env.ctx.home.join(".agents")).unwrap();
    commands::pull(
        &env.ctx,
        vec!["~/.agents".into()],
        PullFlags {
            dry_run: false,
            on_conflict: Some(Conflict::Suffix),
        },
    )
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(env.ctx.home.join(".agents/AGENTS.md")).unwrap(),
        format!("dir={}\n", env.ctx.home.display())
    );
    assert!(!commands::fetch(&env.ctx, Vec::new(), false).unwrap());
}

#[test]
fn repo_ensure_reclones_when_remote_changes() {
    let env = setup_env();
    let first_url = Repo::open(&env.ctx.cache, "main")
        .git(&["remote", "get-url", "origin"])
        .unwrap();
    assert_eq!(first_url.trim(), env.remote.to_string_lossy());

    let repo = Repo::ensure(&env.remote_two.to_string_lossy(), &env.ctx.cache, "main").unwrap();
    let second_url = repo.git(&["remote", "get-url", "origin"]).unwrap();
    assert_eq!(second_url.trim(), env.remote_two.to_string_lossy());
}

#[test]
fn stale_upstream_guard_persists_across_retries_and_scopes_to_pushed_items() {
    let env = setup_env();
    std::fs::create_dir_all(env.ctx.home.join(".agents")).unwrap();
    std::fs::write(env.ctx.home.join(".agents/a.txt"), "v1\n").unwrap();
    std::fs::create_dir_all(env.ctx.home.join(".other")).unwrap();
    std::fs::write(env.ctx.home.join(".other/b.txt"), "o1\n").unwrap();

    commands::add(
        &env.ctx,
        vec!["~/.agents".into(), "~/.other".into()],
        Vec::new(),
    )
    .unwrap();
    commands::push(&env.ctx, Vec::new(), push_flags()).unwrap();

    commit_from_peer(&env.remote, ".agents/a.txt", "peer\n", "peer edit");
    std::fs::write(env.ctx.home.join(".agents/a.txt"), "local\n").unwrap();
    std::fs::write(env.ctx.home.join(".other/b.txt"), "o2\n").unwrap();

    // First attempt on .agents fails.
    assert!(commands::push(&env.ctx, vec!["~/.agents".into()], push_flags()).is_err());
    // Retry without --force must STILL fail.
    assert!(commands::push(&env.ctx, vec!["~/.agents".into()], push_flags()).is_err());
    // Unrelated item .other succeeds without --force.
    commands::push(&env.ctx, vec!["~/.other".into()], push_flags()).unwrap();
    // Wait: after pushing .other, cache fast-forwarded to remote. Verify directly before .other:
    // Re-test --force when .agents moves again.
    commit_from_peer(&env.remote, ".agents/a.txt", "peer2\n", "peer edit 2");
    assert!(commands::push(&env.ctx, vec!["~/.agents".into()], push_flags()).is_err());
    commands::push(
        &env.ctx,
        vec!["~/.agents".into()],
        PushFlags {
            force: true,
            ..push_flags()
        },
    )
    .unwrap();
}

#[test]
fn partial_failure_resets_cache_for_push_and_remote_remove() {
    let env = setup_env();
    std::fs::create_dir_all(env.ctx.home.join(".a")).unwrap();
    std::fs::write(env.ctx.home.join(".a/f.txt"), "a\n").unwrap();
    std::fs::create_dir_all(env.ctx.home.join(".empty")).unwrap();

    commands::add(&env.ctx, vec!["~/.a".into()], Vec::new()).unwrap();
    commands::push(&env.ctx, Vec::new(), push_flags()).unwrap();

    std::fs::write(env.ctx.home.join(".a/f.txt"), "a2\n").unwrap();
    let repo = Repo::open(&env.ctx.cache, "main");
    let before_head = repo.head().unwrap();

    let err = commands::push(
        &env.ctx,
        vec!["~/.a".into(), "~/.empty".into()],
        push_flags(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("zero files"), "{err:#}");
    assert_eq!(repo.head().unwrap(), before_head);
    assert!(repo.git(&["status", "--porcelain"]).unwrap().is_empty());

    let err =
        commands::remote_remove(&env.ctx, vec!["~/.a".into(), "~/.missing".into()]).unwrap_err();
    assert!(err.to_string().contains("not present upstream"), "{err:#}");
    assert_eq!(repo.head().unwrap(), before_head);
    assert!(repo.git(&["status", "--porcelain"]).unwrap().is_empty());
}

#[test]
fn retracking_existing_upstream_item_succeeds_while_subpath_overlap_fails() {
    let env = setup_env();
    std::fs::create_dir_all(env.ctx.home.join(".agents/skills")).unwrap();
    std::fs::write(env.ctx.home.join(".agents/skills/s.md"), "s\n").unwrap();

    commands::add(&env.ctx, vec!["~/.agents".into()], Vec::new()).unwrap();
    commands::push(&env.ctx, Vec::new(), push_flags()).unwrap();
    commands::remove(&env.ctx, vec!["~/.agents".into()]).unwrap();

    // Child path still rejected due to upstream `.agents`.
    assert!(commands::add(&env.ctx, vec!["~/.agents/skills".into()], Vec::new()).is_err());

    // Exact match `.agents` can be re-added and pushed.
    commands::add(&env.ctx, vec!["~/.agents".into()], Vec::new()).unwrap();
    commands::push(&env.ctx, Vec::new(), push_flags()).unwrap();
}

#[test]
fn exclude_options_propagate_to_upstream_and_stay_overridable() {
    let env = setup_env();
    std::fs::create_dir_all(env.ctx.home.join(".agents/.build")).unwrap();
    std::fs::write(env.ctx.home.join(".agents/AGENTS.md"), "a\n").unwrap();
    std::fs::write(env.ctx.home.join(".agents/.build/out"), "b\n").unwrap();

    commands::add(&env.ctx, vec!["~/.agents".into()], vec![".build".into()]).unwrap();
    commands::push(&env.ctx, Vec::new(), push_flags()).unwrap();

    let local_cfg = env.ctx.load().unwrap();
    assert!(!local_cfg.items.contains_key(".agents"));

    let upstream_cfg = RepoConfig::load(&env.ctx.cache.join(".dotfiles.toml")).unwrap();
    assert_eq!(
        upstream_cfg.items.get(".agents").unwrap().exclude,
        vec![".build".to_string()]
    );

    // Later upstream `.dotfiles.toml` changes take effect because local override was cleared.
    let mut updated_cfg = upstream_cfg;
    updated_cfg
        .items
        .get_mut(".agents")
        .unwrap()
        .exclude
        .push("dist".into());
    seed_remote(&env.remote, &[], &updated_cfg);
    std::fs::create_dir_all(env.ctx.home.join(".agents/dist")).unwrap();
    std::fs::write(env.ctx.home.join(".agents/dist/ignored.txt"), "x\n").unwrap();
    assert!(!commands::fetch(&env.ctx, Vec::new(), false).unwrap());
}

#[test]
fn pull_rejects_undeclared_subpath_and_noop_push_makes_no_commit() {
    let env = setup_env();
    std::fs::create_dir_all(env.ctx.home.join(".agents/skills")).unwrap();
    std::fs::write(env.ctx.home.join(".agents/skills/s.md"), "s\n").unwrap();
    commands::push(&env.ctx, vec!["~/.agents".into()], push_flags()).unwrap();

    let head_before = Repo::open(&env.ctx.cache, "main").head().unwrap();
    commands::push(&env.ctx, Vec::new(), push_flags()).unwrap();
    let head_after = Repo::open(&env.ctx.cache, "main").head().unwrap();
    assert_eq!(head_before, head_after, "no-op push must not commit");

    let err = commands::pull(
        &env.ctx,
        vec!["~/.agents/skills".into()],
        PullFlags {
            dry_run: false,
            on_conflict: None,
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("not declared upstream"), "{err:#}");
}

#[test]
fn empty_selectors_are_rejected_and_fetch_checks_links_drift() {
    let env = setup_env();
    assert!(commands::add(&env.ctx, Vec::new(), Vec::new()).is_err());
    assert!(commands::remove(&env.ctx, Vec::new()).is_err());
    assert!(commands::remote_remove(&env.ctx, Vec::new()).is_err());
    assert!(
        commands::pull(
            &env.ctx,
            Vec::new(),
            PullFlags {
                dry_run: false,
                on_conflict: None,
            }
        )
        .is_err()
    );

    let mut cfg = RepoConfig::default();
    cfg.items.insert(".agents".into(), ItemOptions::default());
    cfg.links
        .insert(".codex/AGENTS.md".into(), ".agents/AGENTS.md".into());
    seed_remote(&env.remote, &[(".agents/AGENTS.md", "hello\n")], &cfg);

    commands::pull(
        &env.ctx,
        vec!["~/.agents".into()],
        PullFlags {
            dry_run: false,
            on_conflict: None,
        },
    )
    .unwrap();
    assert!(!commands::fetch(&env.ctx, Vec::new(), false).unwrap());

    std::fs::remove_file(env.ctx.home.join(".codex/AGENTS.md")).unwrap();
    assert!(commands::fetch(&env.ctx, Vec::new(), false).unwrap());

    commands::pull(
        &env.ctx,
        vec!["~/.agents".into()],
        PullFlags {
            dry_run: false,
            on_conflict: None,
        },
    )
    .unwrap();
    assert!(!commands::fetch(&env.ctx, Vec::new(), false).unwrap());
}

#[test]
fn absolute_paths_inside_home_work_across_commands_and_outside_fails() {
    let env = setup_env();
    std::fs::create_dir_all(env.ctx.home.join(".agents")).unwrap();
    std::fs::write(env.ctx.home.join(".agents/AGENTS.md"), "hello\n").unwrap();

    let outside = env._tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    assert!(commands::add(&env.ctx, vec![outside.to_string_lossy().into()], Vec::new()).is_err());

    let abs_agents = env.ctx.home.join(".agents").to_string_lossy().to_string();
    commands::add(&env.ctx, vec![abs_agents.clone()], Vec::new()).unwrap();
    assert!(env.ctx.load().unwrap().is_tracked(".agents"));

    commands::push(&env.ctx, vec![abs_agents.clone()], push_flags()).unwrap();
    assert!(!commands::fetch(&env.ctx, vec![abs_agents.clone()], false).unwrap());

    std::fs::remove_dir_all(env.ctx.home.join(".agents")).unwrap();
    commands::pull(
        &env.ctx,
        vec![abs_agents.clone()],
        PullFlags {
            dry_run: false,
            on_conflict: None,
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(env.ctx.home.join(".agents/AGENTS.md")).unwrap(),
        "hello\n"
    );

    commands::remove(&env.ctx, vec![abs_agents.clone()]).unwrap();
    assert!(!env.ctx.load().unwrap().is_tracked(".agents"));

    commands::remote_remove(&env.ctx, vec![abs_agents]).unwrap();
    let upstream = RepoConfig::load(&env.ctx.cache.join(".dotfiles.toml")).unwrap();
    assert!(!upstream.items.contains_key(".agents"));
}

#[cfg(unix)]
#[test]
fn shell_tilde_expansion_add_works_from_outside_home() {
    let env = setup_env();
    std::fs::create_dir_all(env.ctx.home.join(".agents")).unwrap();
    std::fs::write(env.ctx.home.join(".agents/AGENTS.md"), "hello\n").unwrap();

    let output = Command::new("sh")
        .args([
            "-c",
            r#""$1" add ~/.agents"#,
            "--",
            env!("CARGO_BIN_EXE_dotfiles"),
        ])
        .env("HOME", &env.ctx.home)
        .current_dir(env._tmp.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(env.ctx.load().unwrap().is_tracked(".agents"));
}
