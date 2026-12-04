use crate::prompt::{ConfirmPolicy, Selector};
use anyhow::{Result, bail};
use similar::TextDiff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStatus {
    Synced,
    LocalOnly,
    RemoteOnly,
    RemoteDeleted,
    LocalAhead,
    RemoteAhead,
    Diverged,
    Differs,
}

impl SyncStatus {
    pub fn label(self) -> &'static str {
        match self {
            SyncStatus::Synced => "synced",
            SyncStatus::LocalOnly => "local only",
            SyncStatus::RemoteOnly => "remote only",
            SyncStatus::RemoteDeleted => "deleted remotely",
            SyncStatus::LocalAhead => "local -> library",
            SyncStatus::RemoteAhead => "library -> local",
            SyncStatus::Diverged => "diverged",
            SyncStatus::Differs => "differs",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDirection {
    Push,
    Pull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveScope {
    Local,
    Remote,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
}

impl ChangeKind {
    pub fn sigil(self) -> char {
        match self {
            ChangeKind::Added => '+',
            ChangeKind::Modified => '~',
            ChangeKind::Removed => '-',
        }
    }
}

pub fn classify_status(
    local_hash: Option<&str>,
    remote_hash: Option<&str>,
    baseline_hash: Option<&str>,
) -> Option<SyncStatus> {
    match (local_hash, remote_hash) {
        (Some(l), Some(r)) if l == r => Some(SyncStatus::Synced),
        (Some(l), Some(r)) => match baseline_hash {
            Some(b) if r == b => Some(SyncStatus::LocalAhead),
            Some(b) if l == b => Some(SyncStatus::RemoteAhead),
            Some(_) => Some(SyncStatus::Diverged),
            None => Some(SyncStatus::Differs),
        },
        (Some(_), None) => match baseline_hash {
            Some(_) => Some(SyncStatus::RemoteDeleted),
            None => Some(SyncStatus::LocalOnly),
        },
        (None, Some(_)) => Some(SyncStatus::RemoteOnly),
        (None, None) => None,
    }
}

pub fn location_label(has_local: bool, has_remote: bool) -> &'static str {
    match (has_local, has_remote) {
        (true, true) => "both",
        (true, false) => "local",
        (false, true) => "library",
        (false, false) => "missing",
    }
}

pub fn format_status_summary(statuses: impl IntoIterator<Item = SyncStatus>) -> String {
    let mut to_push = 0usize;
    let mut to_pull = 0usize;
    let mut deleted_remotely = 0usize;
    let mut diverged = 0usize;
    let mut differs = 0usize;

    for status in statuses {
        match status {
            SyncStatus::LocalOnly | SyncStatus::LocalAhead => to_push += 1,
            SyncStatus::RemoteOnly | SyncStatus::RemoteAhead => to_pull += 1,
            SyncStatus::RemoteDeleted => deleted_remotely += 1,
            SyncStatus::Diverged => diverged += 1,
            SyncStatus::Differs => differs += 1,
            SyncStatus::Synced => {}
        }
    }

    let mut summary = Vec::new();
    if to_push > 0 {
        summary.push(format!("{to_push} to push"));
    }
    if to_pull > 0 {
        summary.push(format!("{to_pull} to pull"));
    }
    if deleted_remotely > 0 {
        summary.push(format!("{deleted_remotely} deleted remotely"));
    }
    if diverged > 0 {
        summary.push(format!("{diverged} diverged"));
    }
    if differs > 0 {
        summary.push(format!("{differs} differs"));
    }
    summary.join(", ")
}

pub fn format_unified_patch(
    rel: &str,
    kind: ChangeKind,
    old_bytes: Option<&[u8]>,
    new_bytes: Option<&[u8]>,
    old_prefix: &str,
    new_prefix: &str,
) -> String {
    let old_label = format!("{old_prefix}/{rel}");
    let new_label = format!("{new_prefix}/{rel}");

    let old_bytes = old_bytes.unwrap_or(&[]);
    let new_bytes = new_bytes.unwrap_or(&[]);
    let (Ok(old_str), Ok(new_str)) = (
        std::str::from_utf8(old_bytes),
        std::str::from_utf8(new_bytes),
    ) else {
        return match kind {
            ChangeKind::Added => format!("binary file added: {new_label}\n"),
            ChangeKind::Removed => format!("binary file removed: {old_label}\n"),
            ChangeKind::Modified => format!("binary file differs: {old_label} vs {new_label}\n"),
        };
    };

    TextDiff::from_lines(old_str, new_str)
        .unified_diff()
        .context_radius(3)
        .header(&old_label, &new_label)
        .to_string()
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_remove_scope(
    kind: &str,
    policy: ConfirmPolicy,
    remote_slug: &str,
    name: &str,
    exists_local: bool,
    exists_remote: bool,
    requested: Option<RemoveScope>,
    selector: &dyn Selector,
) -> Result<Option<RemoveScope>> {
    match requested {
        Some(RemoveScope::Local) => {
            if !exists_local {
                bail!("{kind} '{name}' is not installed locally");
            }
            Ok(Some(RemoveScope::Local))
        }
        Some(RemoveScope::Remote) => {
            if !exists_remote {
                bail!("{kind} '{name}' not found in {remote_slug}");
            }
            Ok(Some(RemoveScope::Remote))
        }
        Some(RemoveScope::Both) => {
            if !exists_local {
                bail!(
                    "{kind} '{name}' is missing locally (exists only in {remote_slug}); pass --remote instead"
                );
            }
            if !exists_remote {
                bail!(
                    "{kind} '{name}' is missing in {remote_slug} (exists only locally); pass --local instead"
                );
            }
            Ok(Some(RemoveScope::Both))
        }
        None => match (exists_local, exists_remote) {
            (true, false) => Ok(Some(RemoveScope::Local)),
            (false, true) => Ok(Some(RemoveScope::Remote)),
            (true, true) => {
                if policy != ConfirmPolicy::Interactive {
                    bail!(
                        "{kind} '{name}' exists both locally and in {remote_slug}; specify --local, --remote, or --both"
                    );
                }
                let choices = vec![
                    "Local only".to_string(),
                    "Remote only".to_string(),
                    "Both local and remote".to_string(),
                    "Cancel".to_string(),
                ];
                let pick = selector.select(
                    &format!("'{name}' exists locally and in {remote_slug}. Remove from"),
                    &choices,
                )?;
                Ok(match pick {
                    Some(0) => Some(RemoveScope::Local),
                    Some(1) => Some(RemoveScope::Remote),
                    Some(2) => Some(RemoveScope::Both),
                    _ => None,
                })
            }
            (false, false) => Ok(None),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_status_covers_all_three_way_cases() {
        assert_eq!(classify_status(None, None, None), None);
        assert_eq!(
            classify_status(Some("a"), None, None),
            Some(SyncStatus::LocalOnly)
        );
        assert_eq!(
            classify_status(Some("a"), None, Some("base")),
            Some(SyncStatus::RemoteDeleted)
        );
        assert_eq!(
            classify_status(None, Some("a"), None),
            Some(SyncStatus::RemoteOnly)
        );
        assert_eq!(
            classify_status(Some("a"), Some("a"), Some("b")),
            Some(SyncStatus::Synced)
        );
        assert_eq!(
            classify_status(Some("a"), Some("b"), None),
            Some(SyncStatus::Differs)
        );
        assert_eq!(
            classify_status(Some("a"), Some("base"), Some("base")),
            Some(SyncStatus::LocalAhead)
        );
        assert_eq!(
            classify_status(Some("base"), Some("b"), Some("base")),
            Some(SyncStatus::RemoteAhead)
        );
        assert_eq!(
            classify_status(Some("a"), Some("b"), Some("base")),
            Some(SyncStatus::Diverged)
        );
    }

    struct StubSelector {
        pick: Option<usize>,
    }

    impl Selector for StubSelector {
        fn multi_select(&self, _prompt: &str, _items: &[String]) -> Result<Vec<usize>> {
            Ok(Vec::new())
        }

        fn select(&self, _prompt: &str, _items: &[String]) -> Result<Option<usize>> {
            Ok(self.pick)
        }
    }

    #[test]
    fn resolve_remove_scope_handles_interactive_picker_and_flags() {
        for (pick, expected) in [
            (Some(0), Some(RemoveScope::Local)),
            (Some(1), Some(RemoveScope::Remote)),
            (Some(2), Some(RemoveScope::Both)),
            (Some(3), None),
            (None, None),
        ] {
            let got = resolve_remove_scope(
                "skill",
                ConfirmPolicy::Interactive,
                "alice/.agentfiles",
                "demo",
                true,
                true,
                None,
                &StubSelector { pick },
            )
            .unwrap();
            assert_eq!(got, expected);
        }

        assert!(
            resolve_remove_scope(
                "skill",
                ConfirmPolicy::AlwaysYes,
                "alice/.agentfiles",
                "demo",
                true,
                true,
                None,
                &StubSelector { pick: Some(0) },
            )
            .is_err()
        );
    }
}
