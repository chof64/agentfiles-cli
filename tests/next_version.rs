use std::path::Path;
use std::process::Command;

fn script() -> &'static str {
    concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/next-version.sh")
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-b", "main"]);
}

fn commit(dir: &Path, subject: &str, body: Option<&str>) {
    match body {
        Some(body) => git(dir, &["commit", "--allow-empty", "-m", subject, "-m", body]),
        None => git(dir, &["commit", "--allow-empty", "-m", subject]),
    }
}

fn merge_pr(dir: &Path, branch: &str, branch_msg: &str, merge_subject: &str, pr_title: &str) {
    git(dir, &["checkout", "-b", branch]);
    commit(dir, branch_msg, None);
    git(dir, &["checkout", "main"]);
    git(
        dir,
        &[
            "merge",
            "--no-ff",
            branch,
            "-m",
            merge_subject,
            "-m",
            pr_title,
        ],
    );
}

fn next_version(dir: &Path) -> String {
    let out = Command::new("bash")
        .arg(script())
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "next-version.sh failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn initial_releases_without_tags() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    init_repo(dir);

    commit(dir, "chore: init", None);
    assert_eq!(next_version(dir), "");

    commit(dir, "fix: first", None);
    assert_eq!(next_version(dir), "0.1.0");

    commit(dir, "feat!: break", None);
    assert_eq!(next_version(dir), "1.0.0");
}

#[test]
fn picks_highest_bump_and_sorts_semver_tags() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    init_repo(dir);

    commit(dir, "chore: init", None);
    git(dir, &["tag", "v0.9.0"]);
    commit(dir, "feat: ten", None);
    git(dir, &["tag", "v0.10.0"]);

    commit(dir, "Update files", None);
    commit(dir, "fix: a", None);
    assert_eq!(next_version(dir), "0.10.1");

    commit(dir, "feat: b", None);
    assert_eq!(next_version(dir), "0.11.0");

    commit(dir, "chore: cleanup", Some("BREAKING CHANGE: drop flag"));
    assert_eq!(next_version(dir), "1.0.0");
}

#[test]
fn reads_conventional_pr_titles_from_github_merge_commits() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    init_repo(dir);

    commit(dir, "chore: base", None);
    git(dir, &["tag", "v0.1.2"]);

    merge_pr(
        dir,
        "pr-12",
        "Update files",
        "Merge pull request #12 from chof64/branch",
        "fix(cli): handle empty input",
    );
    assert_eq!(next_version(dir), "0.1.3");

    git(dir, &["tag", "v0.1.3"]);
    merge_pr(
        dir,
        "pr-13",
        "Update files",
        "Merge pull request #13 from chof64/other",
        "Update changes",
    );
    assert_eq!(next_version(dir), "");

    merge_pr(
        dir,
        "pr-14",
        "Update files",
        "Merge pull request #14 from chof64/breaking",
        "feat!: new format",
    );
    assert_eq!(next_version(dir), "1.0.0");
}
