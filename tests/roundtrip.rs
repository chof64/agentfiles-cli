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
