use crate::prompt::{ConfirmPolicy, Selector};
use anyhow::{Result, bail};
use similar::TextDiff;
use std::collections::{BTreeMap, BTreeSet};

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

pub fn conflict_reason(
    direction: SyncDirection,
    status: SyncStatus,
    has_local_content: bool,
    local_path_exists: bool,
    missing_local_reason: &'static str,
) -> Option<&'static str> {
    match direction {
        SyncDirection::Push => matches!(
            status,
            SyncStatus::RemoteAhead
                | SyncStatus::Diverged
                | SyncStatus::Differs
                | SyncStatus::RemoteDeleted
        )
        .then(|| status.label()),
        SyncDirection::Pull => {
            if !has_local_content && local_path_exists {
                Some(missing_local_reason)
            } else if matches!(
                status,
                SyncStatus::LocalAhead | SyncStatus::Diverged | SyncStatus::Differs
            ) {
                Some(status.label())
            } else {
                None
            }
        }
    }
}

pub fn seed_baselines<'a>(
    baselines: &mut BTreeMap<String, String>,
    items: impl IntoIterator<Item = (&'a str, SyncStatus, Option<&'a str>)>,
) -> bool {
    let mut changed = false;
    for (key, status, hash_opt) in items {
        if status == SyncStatus::Synced
            && let Some(hash) = hash_opt
            && baselines.get(key).map(String::as_str) != Some(hash)
        {
            baselines.insert(key.to_string(), hash.to_string());
            changed = true;
        }
    }
    changed
}

pub fn guard_conflicts(
    direction: SyncDirection,
    diff_cmd: &str,
    blocked: &[String],
    force: bool,
) -> Result<()> {
    if force || blocked.is_empty() {
        return Ok(());
    }
    let (verb, target) = match direction {
        SyncDirection::Push => ("push over remote changes", "remote"),
        SyncDirection::Pull => ("pull over local changes", "local"),
    };
    bail!(
        "refusing to {verb} for {}; inspect with `{diff_cmd}` or re-run with --force to overwrite {target}",
        blocked.join(", ")
    );
}

pub struct SelectLabels<'a> {
    pub singular: &'a str,
    pub plural: &'a str,
    pub diff_cmd: &'a str,
    pub remote_slug: &'a str,
}

pub struct MultiSelectOutcome<T> {
    pub selected: Vec<T>,
    pub cancelled: bool,
}

pub fn select_many<T>(
    direction: SyncDirection,
    labels: &SelectLabels<'_>,
    changed: Vec<T>,
    all: bool,
    force: bool,
    selector: &dyn Selector,
    describe: impl Fn(&T) -> (String, SyncStatus, Option<&'static str>),
) -> Result<MultiSelectOutcome<T>> {
    let (verb, scope_label) = match direction {
        SyncDirection::Push => ("push", "local"),
        SyncDirection::Pull => ("pull", "library"),
    };

    if all {
        let mut selected = Vec::new();
        let mut skipped = Vec::new();
        for item in changed {
            let (name, _status, reason) = describe(&item);
            if let Some(reason) = reason
                && !force
            {
                skipped.push(format!("{name} ({reason})"));
            } else {
                selected.push(item);
            }
        }
        if !skipped.is_empty() {
            eprintln!(
                "warning: skipped conflicted {}(s): {} (inspect with `{}` or pass --force)",
                labels.singular,
                skipped.join(", "),
                labels.diff_cmd,
            );
        }
        if selected.is_empty() {
            if skipped.is_empty() {
                println!(
                    "nothing to {verb} (all {scope_label} {} synced with {})",
                    labels.plural, labels.remote_slug
                );
            } else {
                println!(
                    "nothing to {verb} (all changed {} were skipped due to conflicts)",
                    labels.plural
                );
            }
        }
        return Ok(MultiSelectOutcome {
            selected,
            cancelled: false,
        });
    }

    if changed.is_empty() {
        println!(
            "nothing to {verb} (all {scope_label} {} synced with {})",
            labels.plural, labels.remote_slug
        );
        return Ok(MultiSelectOutcome {
            selected: Vec::new(),
            cancelled: false,
        });
    }

    let items: Vec<String> = changed
        .iter()
        .map(|item| {
            let (name, status, _) = describe(item);
            format!("{name}  [{}]", status.label())
        })
        .collect();
    let prompt_msg = format!("Select {} to {verb}", labels.plural);
    let indices = selector.multi_select(&prompt_msg, &items)?;
    if indices.is_empty() {
        println!("cancelled");
        return Ok(MultiSelectOutcome {
            selected: Vec::new(),
            cancelled: true,
        });
    }

    let wanted: BTreeSet<usize> = indices.into_iter().collect();
    let selected = changed
        .into_iter()
        .enumerate()
        .filter(|(i, _)| wanted.contains(i))
        .map(|(_, item)| item)
        .collect();
    Ok(MultiSelectOutcome {
        selected,
        cancelled: false,
    })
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
