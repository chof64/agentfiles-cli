use crate::fs_util;
use anyhow::{Context, Result, bail};
use std::cmp::Ordering;
use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_RELEASE_BASE_URL: &str = "https://github.com/chof64/agentfiles-cli";

pub const CURRENT_VERSION: &str = match option_env!("AGENTFILES_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

const BIN_NAME: &str = "agentfiles";

#[derive(Debug, Clone, Default)]
pub struct SelfUpdateOptions {
    pub check: bool,
    pub force: bool,
}

#[derive(Debug, Clone)]
pub struct UpdateConfig {
    pub release_base_url: String,
    pub current_version: String,
    pub target: Option<String>,
    pub target_exe: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreIdent {
    Numeric(u64),
    AlphaNumeric(String),
}

impl PreIdent {
    fn parse(raw: &str) -> Result<Self> {
        if raw.is_empty() {
            bail!("prerelease identifier cannot be empty");
        }
        if !raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            bail!("invalid prerelease identifier '{raw}'");
        }
        if raw.bytes().all(|b| b.is_ascii_digit()) {
            let n = raw
                .parse::<u64>()
                .with_context(|| format!("invalid numeric prerelease identifier '{raw}'"))?;
            Ok(Self::Numeric(n))
        } else {
            Ok(Self::AlphaNumeric(raw.to_string()))
        }
    }
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PreIdent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Numeric(n) => write!(f, "{n}"),
            Self::AlphaNumeric(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreIdent>,
}

impl SemVer {
    /// Parse a SemVer 2.0.0 version string with an optional single leading `v`.
    /// Build metadata (`+...`) is validated and ignored for equality/ordering.
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("version string cannot be empty");
        }
        let without_v = trimmed.strip_prefix('v').unwrap_or(trimmed);

        let without_build = match without_v.split_once('+') {
            Some((rest, build)) => {
                if build.is_empty()
                    || build.split('.').any(|seg| {
                        seg.is_empty()
                            || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                {
                    bail!("invalid build metadata in version '{raw}'");
                }
                rest
            }
            None => without_v,
        };

        let (core, pre_raw) = match without_build.split_once('-') {
            Some((core, pre)) => {
                if pre.is_empty() {
                    bail!("empty prerelease suffix in version '{raw}'");
                }
                (core, Some(pre))
            }
            None => (without_build, None),
        };

        let mut parts = core.split('.');
        let major = parse_u64_component(parts.next(), raw)?;
        let minor = parse_u64_component(parts.next(), raw)?;
        let patch = parse_u64_component(parts.next(), raw)?;
        if parts.next().is_some() {
            bail!("invalid version '{raw}': expected major.minor.patch");
        }

        let pre = match pre_raw {
            Some(pre_str) => pre_str
                .split('.')
                .map(PreIdent::parse)
                .collect::<Result<Vec<_>>>()
                .with_context(|| format!("invalid prerelease in version '{raw}'"))?,
            None => Vec::new(),
        };

        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

fn parse_u64_component(part: Option<&str>, full: &str) -> Result<u64> {
    let part =
        part.with_context(|| format!("invalid version '{full}': expected major.minor.patch"))?;
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        bail!("invalid numeric version component '{part}' in '{full}'");
    }
    part.parse::<u64>()
        .with_context(|| format!("invalid numeric version component '{part}' in '{full}'"))
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => {}
            non_eq => return non_eq,
        }

        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            // Release version has higher precedence than a pre-release version.
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(other.pre.iter()) {
                    match a.cmp(b) {
                        Ordering::Equal => {}
                        non_eq => return non_eq,
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            f.write_str("-")?;
            for (i, ident) in self.pre.iter().enumerate() {
                if i > 0 {
                    f.write_str(".")?;
                }
                write!(f, "{ident}")?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    AlreadyUpToDate {
        current: SemVer,
        latest: SemVer,
    },
    LocalNewer {
        current: SemVer,
        latest: SemVer,
    },
    UpdateAvailable {
        current: SemVer,
        latest: SemVer,
    },
    Updated {
        from: SemVer,
        to: SemVer,
        path: PathBuf,
        reinstalled: bool,
    },
}

/// Resolve the GitHub release target triple for a given OS and architecture.
pub fn release_target_for(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        _ => bail!(
            "no prebuilt binary for {os}/{arch}\n\
             supported: macOS (aarch64, x86_64) and Linux (x86_64)\n\
             build from source: cargo install --git {DEFAULT_RELEASE_BASE_URL}"
        ),
    }
}

/// Resolve the GitHub release target triple for the host running this binary.
pub fn current_release_target() -> Result<&'static str> {
    release_target_for(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn extract_tag_from_release_url(effective_url: &str) -> Result<String> {
    let trimmed = effective_url.trim();
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let clean = without_query.trim_end_matches('/');

    let Some((_, tag)) = clean.rsplit_once("/releases/tag/") else {
        bail!("no published release found (resolved to {effective_url})");
    };
    if tag.is_empty() {
        bail!("no published release found (resolved to {effective_url})");
    }
    if tag.contains('/')
        || tag.contains("..")
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
    {
        bail!("invalid release tag '{tag}' in URL '{effective_url}'");
    }
    Ok(tag.to_string())
}

pub fn parse_sha256_file(contents: &str) -> Result<String> {
    let line = contents
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .context("invalid checksum file: empty")?;
    let hex = line
        .split_whitespace()
        .next()
        .context("invalid checksum file: missing digest")?
        .to_ascii_lowercase();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid checksum file: expected 64 hex characters, got '{hex}'");
    }
    Ok(hex)
}

pub fn parse_binary_version_output(stdout: &str) -> Result<SemVer> {
    let trimmed = stdout.trim();
    let version_str = trimmed
        .strip_prefix("agentfiles ")
        .with_context(|| format!("unexpected `--version` output '{trimmed}'"))?;
    SemVer::parse(version_str)
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

fn run_curl(args: &[&str], context_msg: &str) -> Result<String> {
    let output = Command::new("curl")
        .args(args)
        .output()
        .with_context(|| format!("running `curl` while {context_msg} — is `curl` installed?"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        if detail.is_empty() {
            bail!("{context_msg}: `curl` exited with status {}", output.status);
        }
        bail!("{context_msg}: {detail}");
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn resolve_latest_tag(release_base_url: &str) -> Result<String> {
    let base = release_base_url.trim_end_matches('/');
    let latest_url = format!("{base}/releases/latest");
    let mut args = vec!["-fsSLI", "--connect-timeout", "15", "--max-time", "30"];
    if base.starts_with("https://") {
        args.extend(["--proto", "=https", "--proto-redir", "=https"]);
    }
    let null = null_device();
    args.extend(["-o", null, "-w", "%{url_effective}", &latest_url]);

    let effective_url = run_curl(&args, &format!("checking latest release at {latest_url}"))?;
    extract_tag_from_release_url(&effective_url)
}

fn download_file(url: &str, dest: &Path, context_msg: &str) -> Result<()> {
    let dest_str = dest
        .to_str()
        .with_context(|| format!("non-UTF-8 temp path: {}", dest.display()))?;
    let mut args = vec!["-fsSL", "--connect-timeout", "15", "--max-time", "300"];
    if url.starts_with("https://") {
        args.extend(["--proto", "=https", "--proto-redir", "=https"]);
    }
    args.extend(["-o", dest_str, url]);
    run_curl(&args, context_msg).map(|_| ())
}

fn extract_tar_gz(archive: &Path, extract_dir: &Path) -> Result<()> {
    fs::create_dir_all(extract_dir)
        .with_context(|| format!("creating extraction directory {}", extract_dir.display()))?;
    let archive_str = archive
        .to_str()
        .with_context(|| format!("non-UTF-8 archive path: {}", archive.display()))?;
    let extract_str = extract_dir
        .to_str()
        .with_context(|| format!("non-UTF-8 extraction path: {}", extract_dir.display()))?;
    let output = Command::new("tar")
        .args(["-xzf", archive_str, "-C", extract_str])
        .output()
        .context("running `tar` — is it installed?")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            bail!("extracting archive failed with status {}", output.status);
        }
        bail!("extracting archive failed: {detail}");
    }
    Ok(())
}

fn verify_extracted_binary(bin: &Path, expected: &SemVer) -> Result<()> {
    let meta = fs::symlink_metadata(bin).with_context(|| {
        format!(
            "release archive did not contain `{BIN_NAME}` at {}",
            bin.display()
        )
    })?;
    if !meta.is_file() {
        bail!(
            "extracted `{BIN_NAME}` at {} is not a regular file",
            bin.display()
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(bin, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("setting executable permissions on {}", bin.display()))?;
    }

    let output = Command::new(bin)
        .arg("--version")
        .output()
        .with_context(|| format!("verifying downloaded binary {}", bin.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "downloaded binary `--version` failed ({}): {}",
            output.status,
            stderr.trim()
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let reported = parse_binary_version_output(&stdout)?;
    if reported != *expected {
        bail!("downloaded binary reported version {reported}, expected {expected}");
    }
    Ok(())
}

/// Atomically replace `target_exe` with `extracted_bin` via a sibling temp file
/// and `rename(2)`, keeping a fresh inode and avoiding `ETXTBSY` / macOS code-signing issues.
fn replace_executable_atomic(extracted_bin: &Path, target_exe: &Path) -> Result<()> {
    let parent = target_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .with_context(|| {
            format!(
                "cannot determine parent directory for {}",
                target_exe.display()
            )
        })?;

    let mut tmp = tempfile::Builder::new()
        .prefix(".agentfiles-update-")
        .tempfile_in(parent)
        .map_err(|err| {
            if err.kind() == ErrorKind::PermissionDenied {
                anyhow::anyhow!(
                    "permission denied writing to {}: {err}\n\
                     re-run with appropriate permissions or reinstall via install.sh",
                    parent.display()
                )
            } else {
                anyhow::Error::new(err)
                    .context(format!("creating staging file in {}", parent.display()))
            }
        })?;

    let mut src = File::open(extracted_bin)
        .with_context(|| format!("opening extracted binary {}", extracted_bin.display()))?;
    std::io::copy(&mut src, tmp.as_file_mut())
        .with_context(|| format!("copying binary into staging file in {}", parent.display()))?;
    tmp.as_file_mut()
        .flush()
        .context("flushing staged binary")?;
    tmp.as_file_mut()
        .sync_all()
        .context("syncing staged binary")?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))
            .context("setting executable permissions on staged binary")?;
    }

    tmp.persist(target_exe).map_err(|err| {
        let io_err = err.error;
        if io_err.kind() == ErrorKind::PermissionDenied {
            anyhow::anyhow!(
                "permission denied replacing {}: {io_err}\n\
                 re-run with appropriate permissions or reinstall via install.sh",
                target_exe.display()
            )
        } else {
            anyhow::Error::new(io_err)
                .context(format!("replacing executable {}", target_exe.display()))
        }
    })?;
    Ok(())
}

/// Check GitHub Releases for a newer version of `agentfiles` and update the running executable.
pub fn update(options: SelfUpdateOptions) -> Result<UpdateOutcome> {
    let target_exe = std::env::current_exe().context("determining current executable path")?;
    let config = UpdateConfig {
        release_base_url: DEFAULT_RELEASE_BASE_URL.to_string(),
        current_version: CURRENT_VERSION.to_string(),
        target: None,
        target_exe,
    };
    update_with_config(&config, options)
}

/// Check and perform a self-update using an explicit [`UpdateConfig`].
pub fn update_with_config(
    config: &UpdateConfig,
    options: SelfUpdateOptions,
) -> Result<UpdateOutcome> {
    let current = SemVer::parse(&config.current_version)?;
    let tag = resolve_latest_tag(&config.release_base_url)?;
    let latest = SemVer::parse(&tag)?;

    match current.cmp(&latest) {
        Ordering::Equal if !options.force => {
            println!("agentfiles {current} is already up to date");
            return Ok(UpdateOutcome::AlreadyUpToDate { current, latest });
        }
        Ordering::Greater if !options.force => {
            println!(
                "agentfiles {current} is newer than latest release {latest} (re-run with --force to reinstall)"
            );
            return Ok(UpdateOutcome::LocalNewer { current, latest });
        }
        _ => {}
    }

    if options.check {
        if current < latest {
            println!("update available: {current} -> {latest}");
        } else {
            println!("reinstall available with --force: {current} -> {latest}");
        }
        return Ok(UpdateOutcome::UpdateAvailable { current, latest });
    }

    let target = match config.target.as_deref() {
        Some(t) => t,
        None => current_release_target()?,
    };
    let dest = fs::canonicalize(&config.target_exe).with_context(|| {
        format!(
            "resolving target executable {}",
            config.target_exe.display()
        )
    })?;

    let tmp_dir = tempfile::Builder::new()
        .prefix("agentfiles-self-update-")
        .tempdir()
        .context("creating temporary update directory")?;

    let base = config.release_base_url.trim_end_matches('/');
    let asset_name = format!("{BIN_NAME}-{target}.tar.gz");
    let archive_url = format!("{base}/releases/download/{tag}/{asset_name}");
    let checksum_url = format!("{archive_url}.sha256");

    let archive_path = tmp_dir.path().join(&asset_name);
    let checksum_path = tmp_dir.path().join(format!("{asset_name}.sha256"));
    let extract_dir = tmp_dir.path().join("extract");

    println!("downloading agentfiles {latest} ({target})...");
    download_file(
        &archive_url,
        &archive_path,
        &format!("downloading {archive_url}"),
    )?;
    download_file(
        &checksum_url,
        &checksum_path,
        &format!(
            "checksum file missing; refusing to install an unverified binary ({checksum_url})"
        ),
    )?;

    let checksum_raw = fs::read_to_string(&checksum_path).context("reading downloaded checksum")?;
    let expected = parse_sha256_file(&checksum_raw)?;
    let archive_bytes = fs::read(&archive_path).context("reading downloaded archive")?;
    let actual = fs_util::hash_bytes(&archive_bytes);
    if actual != expected {
        bail!("checksum mismatch for {asset_name}: expected {expected}, got {actual}");
    }

    extract_tar_gz(&archive_path, &extract_dir)?;
    let extracted_bin = extract_dir.join(BIN_NAME);
    verify_extracted_binary(&extracted_bin, &latest)?;
    replace_executable_atomic(&extracted_bin, &dest)?;

    let reinstalled = current >= latest;
    if reinstalled && current == latest {
        println!("reinstalled agentfiles {latest} ({})", dest.display());
    } else {
        println!(
            "updated agentfiles: {current} -> {latest} ({})",
            dest.display()
        );
    }

    Ok(UpdateOutcome::Updated {
        from: current,
        to: latest,
        path: dest,
        reinstalled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parse_and_ordering_follow_semver_spec() {
        let cases = [
            ("0.0.0-dev", "0.0.0"),
            ("0.0.0-dev", "0.1.0"),
            ("v0.9.0", "0.10.0"),
            ("1.0.0-1", "1.0.0-alpha"),
            ("1.0.0-alpha", "1.0.0-alpha.1"),
            ("1.0.0-alpha.1", "1.0.0-alpha.beta"),
            ("1.0.0-alpha.beta", "1.0.0-beta"),
            ("1.0.0-beta", "1.0.0-beta.2"),
            ("1.0.0-beta.2", "1.0.0-beta.11"),
            ("1.0.0-beta.11", "1.0.0-rc.1"),
            ("1.1.0-rc.2", "1.1.0-rc.10"),
            ("1.1.0-rc.10", "v1.1.0"),
            ("1.1.0", "1.2.0"),
        ];
        for (smaller, larger) in cases {
            let a = SemVer::parse(smaller).unwrap();
            let b = SemVer::parse(larger).unwrap();
            assert!(a < b, "expected {a} < {b}");
            assert!(b > a, "expected {b} > {a}");
        }

        let with_build = SemVer::parse("v1.2.3+build.42").unwrap();
        let without_build = SemVer::parse("1.2.3").unwrap();
        assert_eq!(with_build, without_build);
        assert_eq!(with_build.cmp(&without_build), Ordering::Equal);
        assert_eq!(
            SemVer::parse("  v1.2.3-rc.1 ").unwrap().to_string(),
            "1.2.3-rc.1"
        );

        for bad in [
            "",
            "1.2",
            "1.2.3.4",
            "vv1.0.0",
            "1.2.x",
            "1.2.3-",
            "1.2.3+",
            "1.2.3-alpha..1",
            "+1.2.3",
        ] {
            assert!(SemVer::parse(bad).is_err(), "expected '{bad}' to fail");
        }
    }

    #[test]
    fn extract_tag_from_release_url_validates_and_parses() {
        assert_eq!(
            extract_tag_from_release_url(
                "https://github.com/chof64/agentfiles-cli/releases/tag/v1.1.0"
            )
            .unwrap(),
            "v1.1.0"
        );
        assert_eq!(
            extract_tag_from_release_url(
                "https://github.com/chof64/agentfiles-cli/releases/tag/v1.2.0-rc.1/?utm=1#top"
            )
            .unwrap(),
            "v1.2.0-rc.1"
        );

        for bad in [
            "https://github.com/chof64/agentfiles-cli/releases",
            "https://github.com/chof64/agentfiles-cli/releases/tag/",
            "https://github.com/chof64/agentfiles-cli/releases/tag/..%2F",
            "https://github.com/chof64/agentfiles-cli/releases/tag/a/b",
            "https://github.com/chof64/agentfiles-cli/releases/tag/v1..0",
        ] {
            assert!(
                extract_tag_from_release_url(bad).is_err(),
                "expected '{bad}' to fail"
            );
        }
    }

    #[test]
    fn parse_sha256_file_accepts_valid_and_rejects_malformed() {
        let digest = "6A9001CF580BF5C838902F8FBA857C241D1920BB82D56F9C35D2C8DE54F84803";
        let parsed = parse_sha256_file(&format!(
            "\n{digest}  agentfiles-aarch64-apple-darwin.tar.gz\n"
        ))
        .unwrap();
        assert_eq!(parsed, digest.to_ascii_lowercase());

        for bad in [
            "",
            "   \n  ",
            "abc123  agentfiles.tar.gz",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        ] {
            assert!(parse_sha256_file(bad).is_err(), "expected '{bad}' to fail");
        }
    }

    #[test]
    fn release_target_for_maps_supported_and_rejects_unsupported() {
        assert_eq!(
            release_target_for("macos", "aarch64").unwrap(),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            release_target_for("macos", "x86_64").unwrap(),
            "x86_64-apple-darwin"
        );
        assert_eq!(
            release_target_for("linux", "x86_64").unwrap(),
            "x86_64-unknown-linux-gnu"
        );

        let err = release_target_for("linux", "aarch64").unwrap_err();
        assert!(err.to_string().contains("no prebuilt binary"));
        assert!(release_target_for("windows", "x86_64").is_err());
    }

    #[test]
    fn parse_binary_version_output_parses_and_validates() {
        assert_eq!(
            parse_binary_version_output("agentfiles 1.1.0\n").unwrap(),
            SemVer::parse("1.1.0").unwrap()
        );
        assert_eq!(
            parse_binary_version_output("agentfiles 0.0.0-dev").unwrap(),
            SemVer::parse("0.0.0-dev").unwrap()
        );

        for bad in ["", "1.1.0", "other 1.1.0", "agentfiles not-a-version"] {
            assert!(
                parse_binary_version_output(bad).is_err(),
                "expected '{bad}' to fail"
            );
        }
    }
}
