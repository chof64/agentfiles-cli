use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn script() -> &'static str {
    concat!(env!("CARGO_MANIFEST_DIR"), "/install.sh")
}

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new("sh")
        .arg(script())
        .args(args)
        .env("HOME", home)
        .output()
        .unwrap()
}

#[test]
fn uninstall_removes_cli_state_and_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();

    for dir in [
        ".local/bin",
        ".config/dotfiles",
        ".local/share/dotfiles/repo",
        ".local/state/dotfiles/backups",
    ] {
        fs::create_dir_all(home.join(dir)).unwrap();
    }
    for file in [
        ".local/bin/dotfiles",
        ".config/dotfiles/config.json",
        ".local/share/dotfiles/repo/.keep",
        ".local/state/dotfiles/backups/.keep",
        ".local/share/keep",
        ".config/keep",
    ] {
        fs::write(home.join(file), "keep").unwrap();
    }

    let out = run(home, &["--uninstall"]);
    assert!(out.status.success(), "{out:?}");

    for gone in [
        ".local/bin/dotfiles",
        ".config/dotfiles",
        ".local/share/dotfiles",
        ".local/state/dotfiles",
    ] {
        assert!(!home.join(gone).exists(), "{gone} still exists");
    }
    for kept in [".local/share/keep", ".config/keep"] {
        assert!(home.join(kept).exists(), "{kept} was removed");
    }
}

#[test]
fn uninstall_refuses_empty_home() {
    let tmp = tempfile::tempdir().unwrap();

    let out = Command::new("sh")
        .arg(script())
        .arg("--uninstall")
        .env("HOME", "")
        .current_dir(tmp.path())
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("HOME"));
}
