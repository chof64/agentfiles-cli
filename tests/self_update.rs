use agentfiles_cli::fs_util;
use agentfiles_cli::self_update::{
    SelfUpdateOptions, SemVer, UpdateConfig, UpdateOutcome, update_with_config,
};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const TEST_TARGET: &str = "test-target";

struct MockReleaseSpec {
    latest_redirect_path: String,
    asset_tag: String,
    tarball: Vec<u8>,
    sha256_body: Option<Vec<u8>>,
}

struct MockReleaseServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<(String, String)>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockReleaseServer {
    fn start(spec: MockReleaseSpec) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let spec = Arc::new(spec);

        let req_log = Arc::clone(&requests);
        let stop_flag = Arc::clone(&stop);
        let base_url = format!("http://{addr}");

        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = stream else {
                    break;
                };
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Some((method, path)) = read_request_line(&mut stream) else {
                    continue;
                };
                req_log.lock().unwrap().push((method.clone(), path.clone()));
                write_response(&mut stream, &base_url, &spec, &method, &path);
            }
        });

        Self {
            addr,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for MockReleaseServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request_line(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    while buf.len() < 16 * 1024 {
        let n = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let line = text.lines().next()?.trim();
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    Some((method, path))
}

fn write_response(
    stream: &mut TcpStream,
    base_url: &str,
    spec: &MockReleaseSpec,
    method: &str,
    path: &str,
) {
    let tarball_path = format!(
        "/releases/download/{}/agentfiles-{TEST_TARGET}.tar.gz",
        spec.asset_tag
    );
    let sha_path = format!("{tarball_path}.sha256");

    if path == "/releases/latest" {
        let location = format!("{base_url}{}", spec.latest_redirect_path);
        let header = format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(header.as_bytes());
    } else if path == spec.latest_redirect_path || path == "/releases" {
        let header = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(header.as_bytes());
    } else if path == tarball_path {
        send_bytes(stream, "200 OK", "application/gzip", method, &spec.tarball);
    } else if path == sha_path {
        if let Some(sha_body) = &spec.sha256_body {
            send_bytes(
                stream,
                "200 OK",
                "text/plain; charset=utf-8",
                method,
                sha_body,
            );
        } else {
            send_bytes(
                stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                method,
                b"not found",
            );
        }
    } else {
        send_bytes(
            stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            method,
            b"not found",
        );
    }
    let _ = stream.flush();
}

fn send_bytes(stream: &mut TcpStream, status: &str, content_type: &str, method: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    if method != "HEAD" {
        let _ = stream.write_all(body);
    }
}

fn write_stub_binary(path: &Path, version_output: Option<&str>) {
    let script = match version_output {
        Some(output) => format!(
            "#!/bin/sh\nif [ \"${{1:-}}\" = \"--version\" ]; then\n  printf '%s\\n' '{output}'\n  exit 0\nfi\nexit 1\n"
        ),
        None => "#!/bin/sh\necho 'broken binary' >&2\nexit 2\n".to_string(),
    };
    fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn build_release_tarball(version_output: Option<&str>) -> (Vec<u8>, String) {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    fs::create_dir_all(&stage).unwrap();
    let bin_path = stage.join("agentfiles");
    write_stub_binary(&bin_path, version_output);

    let archive_path = tmp.path().join("agentfiles.tar.gz");
    let out = Command::new("tar")
        .args([
            "-czf",
            archive_path.to_str().unwrap(),
            "-C",
            stage.to_str().unwrap(),
            "agentfiles",
        ])
        .env("COPYFILE_DISABLE", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "tar failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let bytes = fs::read(&archive_path).unwrap();
    let digest = fs_util::hash_bytes(&bytes);
    (bytes, digest)
}

fn default_spec(tag: &str, reported_version: Option<&str>) -> MockReleaseSpec {
    let (tarball, digest) = build_release_tarball(reported_version);
    let sha_text = format!("{digest}  agentfiles-{TEST_TARGET}.tar.gz\n").into_bytes();
    MockReleaseSpec {
        latest_redirect_path: format!("/releases/tag/{tag}"),
        asset_tag: tag.to_string(),
        tarball,
        sha256_body: Some(sha_text),
    }
}

fn make_config(
    server: &MockReleaseServer,
    current_version: &str,
    target_exe: PathBuf,
) -> UpdateConfig {
    UpdateConfig {
        release_base_url: server.base_url(),
        current_version: current_version.to_string(),
        target: Some(TEST_TARGET.to_string()),
        target_exe,
    }
}

fn run_stub_version(bin: &Path) -> String {
    // On Linux, parallel test threads spawning subprocesses can momentarily
    // inherit an `O_CLOEXEC` writable fd from `write_stub_binary` until their
    // child reaches `execve`, causing transient `ETXTBSY` (`ExecutableFileBusy`).
    let mut attempts = 0;
    let out = loop {
        match Command::new(bin).arg("--version").output() {
            Ok(out) => break out,
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("failed to run stub binary {}: {err}", bin.display()),
        }
    };
    assert!(
        out.status.success(),
        "stub --version failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn check_reports_available_update_without_downloading_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 1.0.0"));

    let server = MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 1.2.0")));
    let cfg = make_config(&server, "1.0.0", exe.clone());

    let outcome = update_with_config(
        &cfg,
        SelfUpdateOptions {
            check: true,
            force: false,
        },
    )
    .unwrap();

    assert_eq!(
        outcome,
        UpdateOutcome::UpdateAvailable {
            current: SemVer::parse("1.0.0").unwrap(),
            latest: SemVer::parse("1.2.0").unwrap(),
        }
    );
    assert_eq!(run_stub_version(&exe), "agentfiles 1.0.0");
    let reqs = server.requests();
    assert!(
        reqs.iter().all(|(_, p)| !p.contains("/releases/download/")),
        "unexpected download during --check: {reqs:?}"
    );
}

#[test]
fn check_reports_already_up_to_date_without_downloading() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 1.2.0"));

    let server = MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 1.2.0")));
    let cfg = make_config(&server, "1.2.0", exe.clone());

    let outcome = update_with_config(
        &cfg,
        SelfUpdateOptions {
            check: true,
            force: false,
        },
    )
    .unwrap();

    assert_eq!(
        outcome,
        UpdateOutcome::AlreadyUpToDate {
            current: SemVer::parse("1.2.0").unwrap(),
            latest: SemVer::parse("1.2.0").unwrap(),
        }
    );
    let forced_check = update_with_config(
        &cfg,
        SelfUpdateOptions {
            check: true,
            force: true,
        },
    )
    .unwrap();
    assert_eq!(
        forced_check,
        UpdateOutcome::AlreadyUpToDate {
            current: SemVer::parse("1.2.0").unwrap(),
            latest: SemVer::parse("1.2.0").unwrap(),
        }
    );
    let reqs = server.requests();
    assert!(reqs.iter().all(|(_, p)| !p.contains("/releases/download/")));
}

#[test]
fn updates_outdated_binary_atomically_and_cleans_staging_files() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 1.0.0"));

    let server = MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 1.2.0")));
    let cfg = make_config(&server, "1.0.0", exe.clone());

    let outcome = update_with_config(&cfg, SelfUpdateOptions::default()).unwrap();
    let expected_path = fs::canonicalize(&exe).unwrap();
    assert_eq!(
        outcome,
        UpdateOutcome::Updated {
            from: SemVer::parse("1.0.0").unwrap(),
            to: SemVer::parse("1.2.0").unwrap(),
            path: expected_path,
            reinstalled: false,
        }
    );

    assert_eq!(run_stub_version(&exe), "agentfiles 1.2.0");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&exe).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".agentfiles-update-")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "staging files left behind: {leftovers:?}"
    );
}

#[test]
fn dev_build_updates_to_latest_release() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 0.0.0-dev"));

    let server = MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 1.2.0")));
    let cfg = make_config(&server, "0.0.0-dev", exe.clone());

    let outcome = update_with_config(&cfg, SelfUpdateOptions::default()).unwrap();
    assert!(matches!(
        outcome,
        UpdateOutcome::Updated {
            reinstalled: false,
            ..
        }
    ));
    assert_eq!(run_stub_version(&exe), "agentfiles 1.2.0");
}

#[test]
fn up_to_date_and_local_newer_skip_download_unless_forced() {
    let tmp = tempfile::tempdir().unwrap();
    let exe_same = tmp.path().join("agentfiles-same");
    let exe_newer = tmp.path().join("agentfiles-newer");
    write_stub_binary(&exe_same, Some("agentfiles 1.2.0"));
    write_stub_binary(&exe_newer, Some("agentfiles 2.0.0"));

    let server = MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 1.2.0")));

    let same_outcome = update_with_config(
        &make_config(&server, "1.2.0", exe_same.clone()),
        SelfUpdateOptions::default(),
    )
    .unwrap();
    assert_eq!(
        same_outcome,
        UpdateOutcome::AlreadyUpToDate {
            current: SemVer::parse("1.2.0").unwrap(),
            latest: SemVer::parse("1.2.0").unwrap(),
        }
    );

    let newer_outcome = update_with_config(
        &make_config(&server, "2.0.0", exe_newer.clone()),
        SelfUpdateOptions::default(),
    )
    .unwrap();
    assert_eq!(
        newer_outcome,
        UpdateOutcome::LocalNewer {
            current: SemVer::parse("2.0.0").unwrap(),
            latest: SemVer::parse("1.2.0").unwrap(),
        }
    );

    assert_eq!(run_stub_version(&exe_same), "agentfiles 1.2.0");
    assert_eq!(run_stub_version(&exe_newer), "agentfiles 2.0.0");
    assert!(
        server
            .requests()
            .iter()
            .all(|(_, p)| !p.contains("/releases/download/"))
    );
}

#[test]
fn force_reinstalls_same_and_older_release() {
    let tmp = tempfile::tempdir().unwrap();
    let exe_same = tmp.path().join("agentfiles-same");
    let exe_newer = tmp.path().join("agentfiles-newer");
    write_stub_binary(&exe_same, Some("agentfiles 1.2.0-custom"));
    write_stub_binary(&exe_newer, Some("agentfiles 2.0.0"));

    let server = MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 1.2.0")));

    let res_same = update_with_config(
        &make_config(&server, "1.2.0", exe_same.clone()),
        SelfUpdateOptions {
            check: false,
            force: true,
        },
    )
    .unwrap();
    assert!(matches!(
        res_same,
        UpdateOutcome::Updated {
            reinstalled: true,
            ..
        }
    ));
    assert_eq!(run_stub_version(&exe_same), "agentfiles 1.2.0");

    let res_newer = update_with_config(
        &make_config(&server, "2.0.0", exe_newer.clone()),
        SelfUpdateOptions {
            check: false,
            force: true,
        },
    )
    .unwrap();
    assert!(matches!(
        res_newer,
        UpdateOutcome::Updated {
            reinstalled: true,
            ..
        }
    ));
    assert_eq!(run_stub_version(&exe_newer), "agentfiles 1.2.0");
}

#[cfg(unix)]
#[test]
fn symlink_target_updates_underlying_binary_and_preserves_symlink() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let real_bin = tmp.path().join("agentfiles-real");
    let link = tmp.path().join("agentfiles");
    write_stub_binary(&real_bin, Some("agentfiles 1.0.0"));
    symlink(&real_bin, &link).unwrap();

    let server = MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 1.2.0")));
    let cfg = make_config(&server, "1.0.0", link.clone());

    let outcome = update_with_config(&cfg, SelfUpdateOptions::default()).unwrap();
    assert_eq!(
        outcome,
        UpdateOutcome::Updated {
            from: SemVer::parse("1.0.0").unwrap(),
            to: SemVer::parse("1.2.0").unwrap(),
            path: fs::canonicalize(&real_bin).unwrap(),
            reinstalled: false,
        }
    );

    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "symlink was overwritten instead of updated through target"
    );
    assert_eq!(fs::read_link(&link).unwrap(), real_bin);
    assert_eq!(run_stub_version(&real_bin), "agentfiles 1.2.0");
    assert_eq!(run_stub_version(&link), "agentfiles 1.2.0");
}

#[test]
fn checksum_mismatch_aborts_without_modifying_target() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 1.0.0"));

    let (tarball, _) = build_release_tarball(Some("agentfiles 1.2.0"));
    let bad_sha = format!("{}  agentfiles-{TEST_TARGET}.tar.gz\n", "0".repeat(64)).into_bytes();
    let server = MockReleaseServer::start(MockReleaseSpec {
        latest_redirect_path: "/releases/tag/v1.2.0".to_string(),
        asset_tag: "v1.2.0".to_string(),
        tarball,
        sha256_body: Some(bad_sha),
    });

    let err = update_with_config(
        &make_config(&server, "1.0.0", exe.clone()),
        SelfUpdateOptions::default(),
    )
    .unwrap_err();

    assert!(
        err.to_string().contains("checksum mismatch"),
        "unexpected error: {err:#}"
    );
    assert_eq!(run_stub_version(&exe), "agentfiles 1.0.0");
}

#[test]
fn missing_checksum_file_refuses_to_install() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 1.0.0"));

    let (tarball, _) = build_release_tarball(Some("agentfiles 1.2.0"));
    let server = MockReleaseServer::start(MockReleaseSpec {
        latest_redirect_path: "/releases/tag/v1.2.0".to_string(),
        asset_tag: "v1.2.0".to_string(),
        tarball,
        sha256_body: None,
    });

    let err = update_with_config(
        &make_config(&server, "1.0.0", exe.clone()),
        SelfUpdateOptions::default(),
    )
    .unwrap_err();

    assert!(
        err.to_string().contains("checksum file missing"),
        "unexpected error: {err:#}"
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|(_, p)| !p.ends_with(".tar.gz")),
        "tarball should not be downloaded when .sha256 is missing: {:?}",
        server.requests()
    );
    assert_eq!(run_stub_version(&exe), "agentfiles 1.0.0");
}

#[test]
fn wrong_or_broken_extracted_binary_aborts_before_replace() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 1.0.0"));

    let wrong_ver_server =
        MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 9.9.9")));
    let err_wrong = update_with_config(
        &make_config(&wrong_ver_server, "1.0.0", exe.clone()),
        SelfUpdateOptions::default(),
    )
    .unwrap_err();
    assert!(
        err_wrong.to_string().contains("reported version 9.9.9"),
        "unexpected error: {err_wrong:#}"
    );
    assert_eq!(run_stub_version(&exe), "agentfiles 1.0.0");

    let broken_server = MockReleaseServer::start(default_spec("v1.2.0", None));
    let err_broken = update_with_config(
        &make_config(&broken_server, "1.0.0", exe.clone()),
        SelfUpdateOptions::default(),
    )
    .unwrap_err();
    assert!(
        err_broken.to_string().contains("`--version` failed"),
        "unexpected error: {err_broken:#}"
    );
    assert_eq!(run_stub_version(&exe), "agentfiles 1.0.0");
}

#[test]
fn no_published_release_fails_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 1.0.0"));

    let server = MockReleaseServer::start(MockReleaseSpec {
        latest_redirect_path: "/releases".to_string(),
        asset_tag: "v1.2.0".to_string(),
        tarball: Vec::new(),
        sha256_body: None,
    });

    let err = update_with_config(
        &make_config(&server, "1.0.0", exe.clone()),
        SelfUpdateOptions::default(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("no published release found"),
        "unexpected error: {err:#}"
    );
    assert_eq!(run_stub_version(&exe), "agentfiles 1.0.0");
}

#[cfg(unix)]
#[test]
fn read_only_install_dir_fails_before_downloading() {
    use std::os::unix::fs::PermissionsExt;

    struct RestoreWritable<'a>(&'a Path);
    impl Drop for RestoreWritable<'_> {
        fn drop(&mut self) {
            let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let ro_dir = tmp.path().join("ro-bin");
    fs::create_dir_all(&ro_dir).unwrap();
    let exe = ro_dir.join("agentfiles");
    write_stub_binary(&exe, Some("agentfiles 1.0.0"));

    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
    let _restore = RestoreWritable(&ro_dir);
    if tempfile::NamedTempFile::new_in(&ro_dir).is_ok() {
        // Running as a user (e.g. root) that bypasses 0555 directory permissions.
        return;
    }

    let server = MockReleaseServer::start(default_spec("v1.2.0", Some("agentfiles 1.2.0")));
    let err = update_with_config(
        &make_config(&server, "1.0.0", exe.clone()),
        SelfUpdateOptions::default(),
    )
    .unwrap_err();

    assert!(
        err.to_string()
            .to_ascii_lowercase()
            .contains("permission denied"),
        "unexpected error: {err:#}"
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|(_, p)| !p.contains("/releases/download/")),
        "unexpected download when install dir is read-only: {:?}",
        server.requests()
    );
    assert_eq!(run_stub_version(&exe), "agentfiles 1.0.0");
}

#[test]
fn cli_exposes_self_update_subcommand_and_flags() {
    let bin = env!("CARGO_BIN_EXE_agentfiles");
    let out = Command::new(bin)
        .args(["self", "update", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("--check"), "missing --check in: {stdout}");
    assert!(stdout.contains("--force"), "missing --force in: {stdout}");

    let conflict = Command::new(bin)
        .args(["self", "update", "--check", "--force"])
        .output()
        .unwrap();
    assert!(
        !conflict.status.success(),
        "--check --force should be rejected by CLI"
    );
}
