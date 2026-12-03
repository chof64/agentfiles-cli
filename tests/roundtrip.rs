use dotfiles_cli::config::{Conflict, ItemOptions};
use dotfiles_cli::render::Renderer;
use dotfiles_cli::sync::{self, PullMode, PushMode};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    Fixture {
        _tmp: tmp,
        home,
        repo,
    }
}

fn renderer(home: &Path) -> Renderer {
    Renderer::new(home, BTreeMap::new())
}

fn push(fixture: &Fixture, prune: bool) -> sync::Stats {
    sync::push_files(
        &fixture.home,
        &fixture.repo,
        ".agents",
        &ItemOptions::default(),
        &renderer(&fixture.home),
        PushMode {
            prune,
            allow_empty: false,
            dry_run: false,
        },
    )
    .unwrap()
}

fn pull(fixture: &Fixture, conflict: Conflict) -> sync::Stats {
    sync::pull_files(
        &fixture.home,
        &fixture.repo,
        ".agents",
        &ItemOptions::default(),
        &renderer(&fixture.home),
        PullMode {
            conflict,
            dry_run: false,
        },
        None,
    )
    .unwrap()
}

#[test]
fn push_reverse_renders_and_skips_denied_files() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents/skills/foo")).unwrap();
    std::fs::write(
        fixture.home.join(".agents/AGENTS.md"),
        format!("home is {}\n", fixture.home.display()),
    )
    .unwrap();
    std::fs::write(fixture.home.join(".agents/skills/foo/SKILL.md"), "skill\n").unwrap();
    std::fs::write(fixture.home.join(".agents/auth.json"), "{}").unwrap();
    std::fs::write(fixture.home.join(".agents/logs_2.sqlite"), "x").unwrap();
    std::fs::write(fixture.home.join(".agents/.DS_Store"), "x").unwrap();

    let stats = push(&fixture, true);

    assert_eq!(stats.added, 2);
    assert_eq!(
        std::fs::read_to_string(fixture.repo.join(".agents/AGENTS.md")).unwrap(),
        "home is {{HOME}}\n"
    );
    assert!(!fixture.repo.join(".agents/auth.json").exists());
    assert!(!fixture.repo.join(".agents/logs_2.sqlite").exists());
    assert!(!fixture.repo.join(".agents/.DS_Store").exists());
}

#[test]
fn pull_restores_rendered_files() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents/skills/foo")).unwrap();
    std::fs::write(
        fixture.home.join(".agents/AGENTS.md"),
        format!("home is {}\n", fixture.home.display()),
    )
    .unwrap();
    std::fs::write(fixture.home.join(".agents/skills/foo/SKILL.md"), "skill\n").unwrap();
    push(&fixture, true);

    std::fs::remove_dir_all(fixture.home.join(".agents")).unwrap();

    let stats = pull(&fixture, Conflict::Suffix);

    assert_eq!(stats.added, 2);
    assert_eq!(
        std::fs::read_to_string(fixture.home.join(".agents/AGENTS.md")).unwrap(),
        format!("home is {}\n", fixture.home.display())
    );
    assert_eq!(
        std::fs::read_to_string(fixture.home.join(".agents/skills/foo/SKILL.md")).unwrap(),
        "skill\n"
    );
}

#[test]
fn pull_suffix_conflict_keeps_local_and_writes_pulled_copy() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.repo.join(".agents")).unwrap();
    std::fs::write(fixture.repo.join(".agents/AGENTS.md"), "remote\n").unwrap();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    std::fs::write(fixture.home.join(".agents/AGENTS.md"), "local\n").unwrap();

    let stats = pull(&fixture, Conflict::Suffix);

    assert_eq!(stats.conflicts, 1);
    assert_eq!(
        std::fs::read_to_string(fixture.home.join(".agents/AGENTS.md")).unwrap(),
        "local\n"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.home.join(".agents/AGENTS.md.pulled")).unwrap(),
        "remote\n"
    );
}

#[test]
fn pull_overwrite_replaces_local() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.repo.join(".agents")).unwrap();
    std::fs::write(fixture.repo.join(".agents/AGENTS.md"), "remote\n").unwrap();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    std::fs::write(fixture.home.join(".agents/AGENTS.md"), "local\n").unwrap();

    let stats = pull(&fixture, Conflict::Overwrite);

    assert_eq!(stats.updated, 1);
    assert_eq!(
        std::fs::read_to_string(fixture.home.join(".agents/AGENTS.md")).unwrap(),
        "remote\n"
    );
}

#[test]
fn empty_push_is_refused() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();

    let result = sync::push_files(
        &fixture.home,
        &fixture.repo,
        ".agents",
        &ItemOptions::default(),
        &renderer(&fixture.home),
        PushMode {
            prune: true,
            allow_empty: false,
            dry_run: false,
        },
    );

    assert!(result.is_err());
}

#[test]
fn prune_removes_upstream_files_missing_locally() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    std::fs::write(fixture.home.join(".agents/keep.md"), "keep\n").unwrap();
    std::fs::create_dir_all(fixture.repo.join(".agents")).unwrap();
    std::fs::write(fixture.repo.join(".agents/stale.md"), "stale\n").unwrap();

    let stats = push(&fixture, true);

    assert_eq!(stats.removed, 1);
    assert!(!fixture.repo.join(".agents/stale.md").exists());
    assert!(fixture.repo.join(".agents/keep.md").exists());
}

#[test]
fn no_prune_keeps_upstream_files_missing_locally() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    std::fs::write(fixture.home.join(".agents/keep.md"), "keep\n").unwrap();
    std::fs::create_dir_all(fixture.repo.join(".agents")).unwrap();
    std::fs::write(fixture.repo.join(".agents/stale.md"), "stale\n").unwrap();

    let stats = push(&fixture, false);

    assert_eq!(stats.removed, 0);
    assert!(fixture.repo.join(".agents/stale.md").exists());
}

#[test]
fn excluded_paths_are_not_pushed() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents/skills/local")).unwrap();
    std::fs::write(fixture.home.join(".agents/AGENTS.md"), "x\n").unwrap();
    std::fs::write(
        fixture.home.join(".agents/skills/local/SKILL.md"),
        "local\n",
    )
    .unwrap();

    let options = ItemOptions {
        exclude: vec!["skills/local".into()],
        on_conflict: None,
    };
    sync::push_files(
        &fixture.home,
        &fixture.repo,
        ".agents",
        &options,
        &renderer(&fixture.home),
        PushMode {
            prune: true,
            allow_empty: false,
            dry_run: false,
        },
    )
    .unwrap();

    assert!(fixture.repo.join(".agents/AGENTS.md").exists());
    assert!(!fixture.repo.join(".agents/skills/local/SKILL.md").exists());
}

#[test]
fn dry_run_writes_nothing() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    std::fs::write(fixture.home.join(".agents/AGENTS.md"), "x\n").unwrap();

    let stats = sync::push_files(
        &fixture.home,
        &fixture.repo,
        ".agents",
        &ItemOptions::default(),
        &renderer(&fixture.home),
        PushMode {
            prune: true,
            allow_empty: false,
            dry_run: true,
        },
    )
    .unwrap();

    assert_eq!(stats.added, 1);
    assert!(!fixture.repo.join(".agents/AGENTS.md").exists());
}

#[test]
fn denied_single_file_and_dir_are_refused() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".codex/sessions")).unwrap();
    std::fs::write(fixture.home.join(".codex/auth.json"), "{}").unwrap();
    std::fs::write(fixture.home.join(".codex/sessions/s1.jsonl"), "{}").unwrap();

    let push_file = sync::push_files(
        &fixture.home,
        &fixture.repo,
        ".codex/auth.json",
        &ItemOptions::default(),
        &renderer(&fixture.home),
        PushMode::default(),
    );
    assert!(push_file.is_err());

    let push_dir = sync::push_files(
        &fixture.home,
        &fixture.repo,
        ".codex/sessions",
        &ItemOptions::default(),
        &renderer(&fixture.home),
        PushMode::default(),
    );
    assert!(push_dir.is_err());

    std::fs::create_dir_all(fixture.repo.join(".codex")).unwrap();
    std::fs::write(fixture.repo.join(".codex/auth.json"), "{}").unwrap();
    let pull_file = sync::pull_files(
        &fixture.home,
        &fixture.repo,
        ".codex/auth.json",
        &ItemOptions::default(),
        &renderer(&fixture.home),
        PullMode {
            conflict: Conflict::Suffix,
            dry_run: false,
        },
        None,
    );
    assert!(pull_file.is_err());
}

#[cfg(unix)]
#[test]
fn unix_permissions_are_preserved_across_push_and_pull() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    let script = fixture.home.join(".agents/run.sh");
    let secret = fixture.home.join(".agents/private.conf");
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    std::fs::write(&secret, "old\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();

    push(&fixture, true);

    let repo_script_mode = std::fs::metadata(fixture.repo.join(".agents/run.sh"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(repo_script_mode, 0o755);

    std::fs::remove_file(&script).unwrap();
    std::fs::write(fixture.repo.join(".agents/private.conf"), "new\n").unwrap();

    pull(&fixture, Conflict::Overwrite);

    let restored_exec = std::fs::metadata(&script).unwrap().permissions().mode() & 0o111;
    assert_ne!(restored_exec, 0, "executable bit should be restored");

    let secret_mode = std::fs::metadata(&secret).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        secret_mode, 0o600,
        "overwrite must not widen restrictive permissions"
    );
}

#[cfg(unix)]
#[test]
fn prune_deletes_preexisting_denied_files_and_symlinks() {
    use std::os::unix::fs::symlink;

    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    std::fs::write(fixture.home.join(".agents/keep.md"), "keep\n").unwrap();

    std::fs::create_dir_all(fixture.repo.join(".agents")).unwrap();
    std::fs::write(fixture.repo.join(".agents/.DS_Store"), "junk").unwrap();
    std::fs::write(fixture.repo.join(".agents/auth.json"), "{}").unwrap();
    symlink("/etc/passwd", fixture.repo.join(".agents/link")).unwrap();

    let stats = push(&fixture, true);
    assert_eq!(stats.removed, 3);
    assert!(!fixture.repo.join(".agents/.DS_Store").exists());
    assert!(!fixture.repo.join(".agents/auth.json").exists());
    assert!(
        fixture
            .repo
            .join(".agents/link")
            .symlink_metadata()
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn unix_socket_is_skipped_by_walk_and_push() {
    use std::os::unix::net::UnixListener;

    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    std::fs::write(fixture.home.join(".agents/AGENTS.md"), "hi\n").unwrap();
    let _listener = UnixListener::bind(fixture.home.join(".agents/control.sock")).unwrap();

    let stats = push(&fixture, true);
    assert_eq!(stats.added, 1);
    assert!(!fixture.repo.join(".agents/control.sock").exists());
}

#[test]
fn excluded_supports_globs_and_dot_slash_prefix() {
    let options = ItemOptions {
        exclude: vec![
            "*.log".into(),
            "./cache".into(),
            ".build".into(),
            "skills/*/cache".into(),
        ],
        on_conflict: None,
    };
    assert!(sync::excluded("debug.log", &options));
    assert!(sync::excluded("nested/app.log", &options));
    assert!(sync::excluded("cache/data.bin", &options));
    assert!(sync::excluded(".build/out", &options));
    assert!(sync::excluded("skills/foo/cache/index", &options));
    assert!(!sync::excluded("skills/foo/SKILL.md", &options));
    assert!(!sync::excluded("", &options));
}

#[cfg(unix)]
#[test]
fn apply_links_creates_reports_blocked_and_rejects_escapes() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.home.join(".agents")).unwrap();
    std::fs::write(fixture.home.join(".agents/AGENTS.md"), "a").unwrap();
    std::fs::create_dir_all(fixture.home.join(".existing")).unwrap();
    std::fs::write(fixture.home.join(".existing/AGENTS.md"), "real").unwrap();

    let mut links = BTreeMap::new();
    links.insert(".codex/AGENTS.md".into(), ".agents/AGENTS.md".into());
    links.insert(".existing/AGENTS.md".into(), ".agents/AGENTS.md".into());

    let blocked = sync::apply_links(&fixture.home, &links).unwrap();
    assert_eq!(blocked, vec![".existing/AGENTS.md".to_string()]);
    assert_eq!(
        std::fs::read_link(fixture.home.join(".codex/AGENTS.md")).unwrap(),
        fixture.home.join(".agents/AGENTS.md")
    );

    let mut bad_abs = BTreeMap::new();
    bad_abs.insert("/tmp/evil".into(), ".agents/AGENTS.md".into());
    assert!(sync::apply_links(&fixture.home, &bad_abs).is_err());

    let mut bad_escape = BTreeMap::new();
    bad_escape.insert("../evil".into(), ".agents/AGENTS.md".into());
    assert!(sync::apply_links(&fixture.home, &bad_escape).is_err());
}

#[cfg(unix)]
#[test]
fn pull_does_not_write_through_dangling_symlink() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(home.join(".agents")).unwrap();
    std::fs::create_dir_all(repo.join(".agents")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    std::fs::write(repo.join(".agents/AGENTS.md"), "remote\n").unwrap();
    let victim = outside.join("should_not_exist");
    symlink(&victim, home.join(".agents/AGENTS.md")).unwrap();

    let stats_suffix = sync::pull_files(
        &home,
        &repo,
        ".agents",
        &ItemOptions::default(),
        &renderer(&home),
        PullMode {
            conflict: Conflict::Suffix,
            dry_run: false,
        },
        None,
    )
    .unwrap();
    assert_eq!(stats_suffix.conflicts, 1);
    assert!(!victim.exists());
    assert_eq!(
        std::fs::read_to_string(home.join(".agents/AGENTS.md.pulled")).unwrap(),
        "remote\n"
    );

    let stats_overwrite = sync::pull_files(
        &home,
        &repo,
        ".agents",
        &ItemOptions::default(),
        &renderer(&home),
        PullMode {
            conflict: Conflict::Overwrite,
            dry_run: false,
        },
        None,
    )
    .unwrap();
    assert_eq!(stats_overwrite.updated, 1);
    assert!(!victim.exists());
    assert!(
        !home
            .join(".agents/AGENTS.md")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(home.join(".agents/AGENTS.md")).unwrap(),
        "remote\n"
    );
}
