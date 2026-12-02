# dotfiles-cli

A Rust CLI that syncs dotfiles and agent configs to a single private GitHub repo, one item at a time, using `git` and `gh`.

- Project: `chof64/dotfiles-cli` (public, so `cargo install` works)
- Binary: `dotfiles`
- Default upstream: `chof64/dotfiles` (private, already exists)
- Status: design complete, implementation not started

---

## 1. Goal

Back up and restore `$HOME` config — agent skills, instruction files, tool configs — across machines, with scoped per-item operations:

```
dotfiles push .agents
dotfiles pull .codex/config.toml
dotfiles fetch
```

Non-goals: encryption, package installation, secret storage, a merge engine, Windows, per-machine branches, OS-specific divergence (deferred; no code now).

---

## 2. Decisions

Each of these was chosen against an alternative, and the reason is the part that matters later.

**Copy engine, not symlinks.** Stow/yadm-style symlinks would delete most of this design, but the tools being backed up (Codex, Warp, OpenCode) rewrite their own config files with write-temp-then-rename. That replaces the symlink with a real file, leaving the repo untouched and `git status` clean — an invisible backup failure. Copy mode sees the drift, which is the entire value of the tool.

**The repo mirrors `$HOME` exactly.** Item path == repo path. `dotfiles push .agents` from `~` writes `chof64/dotfiles/.agents/`. From `~/Developer/test` it writes `Developer/test/.agents/`. Selectors resolve against cwd, then are made home-relative. Absolute paths are rejected; `..` escaping `$HOME` is rejected.

**One tool-managed config file upstream.** `.dotfiles.toml` holds the item list and per-item options. It is rewritten whole by the tool, so comments are lost and unknown keys are dropped — accepted, in exchange for one file.

**Git is the state store.** No manifest, no per-file hash DB, no "seen" hashes. Sync history is the commit log; provenance is the commit message (`push .agents from Chads-Air (darwin)`); the non-fast-forward guard is a `git diff` over the fetched commits. Do not reintroduce a parallel state store.

**One commit per item.** `push` of N items makes N commits and one `git push`. This makes `git log -- <item>` exact and `git revert <sha>` restore a single item.

**Mirror push, with guards.** Pushing an item makes upstream byte-identical to local, deletions included. Guards: `--no-prune`, refuse an item that resolves to zero files, refuse when the fetched commits touch a file under an item being pushed unless `--force`.

**Tracking is local-only.** Which items this machine touches lives in `~/.config/dotfiles/config.json`. It is deliberately not synced; each machine chooses its own set.

**Two truths.** Upstream items (`remote-list`) and locally tracked items (`list`) are different sets. `pull` tracks; `add` tracks; `remove` untracks locally only; `remote-remove` deletes upstream only.

**Templating.** Repo files may contain `{{HOME}}` and `{{NAME}}` placeholders. `pull` renders them; `push` reverse-renders the home dir and every value in `secrets.env` back to placeholders. If an item's upstream copy contains a placeholder and `secrets.env` is absent, `push` **fails** for that item — a warning is not enough, a token in git history is permanent.

**The cache clone is disposable.** `$HOME` is the only source of truth. The cache at `~/.local/share/dotfiles/repo` can be reset and re-cloned at any time, so no operation needs to be crash-safe, resumable, or transactional.

---

## 3. Data model

### Upstream: `.dotfiles.toml` (repo root, tool-managed)

```toml
version = 1

[items.".agents"]
exclude = [".build", ".DS_Store"]

[items.".codex/config.toml"]

[items.".config/opencode"]
exclude = ["service.json", "plugins"]
on_conflict = "overwrite"
```

- Key: home-relative path, identical to the repo path.
- Empty table = item with defaults.
- `exclude`: globs/paths relative to the item root, applied on push and pull.
- `on_conflict`: `suffix` (default) | `overwrite`, used by pull.
- Serialized with a sorted map (`BTreeMap`) so diffs are stable.

Symlinks that are part of the setup rather than of an item go in a separate table, because they are machine state that cannot be committed as absolute paths:

```toml
[links]
".codex/AGENTS.md" = ".agents/AGENTS.md"
".config/opencode/AGENTS.md" = ".agents/AGENTS.md"
```

Key = link path, value = link target, both home-relative. `pull` creates them (absolute symlink, matching what already exists today); `push` never records them; `fetch` reports a link that is missing or points elsewhere. This is what makes `~/.codex/AGENTS.md` survive a machine restore.

"Reference only" needs no field: a repo file that is not an item is just a repo file. The only thing that deletes non-items is `setup --on-existing lean`.

### Local: `~/.config/dotfiles/config.json`

```json
{
  "remote": "chof64/dotfiles",
  "branch": "main",
  "cache": "~/.local/share/dotfiles/repo",
  "tracked": [".agents", ".codex/config.toml"]
}
```

### Paths

| What | Where |
|---|---|
| cache clone | `~/.local/share/dotfiles/repo` |
| local config | `~/.config/dotfiles/config.json` |
| backups (only for `overwrite`) | `~/.local/state/dotfiles/backups/<ts>/` |

### Repo-only allowlist

Never valid items, never deleted by `lean`, never pushed as item content:

`README.md`, `.dotfiles.toml`, `.gitignore`, `install.sh`, `secrets.env.example`

---

## 4. Commands

| Command | Behaviour |
|---|---|
| `setup [owner/repo]` | Bind to a repo. Create private if missing. Never syncs items. |
| `add <path...> [--exclude ...]` | Track locally and declare the item upstream (uncommitted). Offline. |
| `remove <path...>` | Untrack locally. Never touches upstream or local files. |
| `list` | Locally tracked items: exists locally, present upstream, file count. Offline. |
| `remote-list` | Upstream items: file count, last change, tracked here. Reads the clone. |
| `remote-remove <path...>` | Delete the item upstream and commit+push. Does not untrack locally. |
| `push [path...]` | Bare: all tracked items present locally. With args: push those, auto-tracking any untracked one. |
| `pull <path...>` | Required targets. Restore from upstream and mark tracked. |
| `fetch [path...]` | Compare local vs upstream. Read-only. Exit 1 on drift. |

`pull` with no target is an error: bare restore would overwrite a machine from an unrelated upstream state.

---

## 5. Flows

### setup

1. `gh auth status` preflight.
2. Resolve remote: argument → existing local config → `chof64/dotfiles`.
3. `gh repo view`:
   - **missing** → `gh repo create <remote> --private`; scaffold `README.md`, `.dotfiles.toml`, `.gitignore`, `install.sh`, `secrets.env.example`; commit and push.
   - **exists, `.dotfiles.toml` present** → adopt.
   - **exists, `.dotfiles.toml` absent** → unmanaged repo, ask:
     - `cancel` (default) — bind nothing, exit 1
     - `keep` — adopt as-is; existing content becomes upstream
     - `lean` — delete everything outside the repo-only allowlist, commit, push
     - non-interactive: `--on-existing cancel|keep|lean`
4. Write local config with `tracked: []`.
5. Print `next: dotfiles remote-list`.

### add

1. Resolve each selector against cwd → home-relative; must exist locally.
2. Reject `.`, `..`, paths outside `$HOME`, repo-only files, and overlap with an existing item (either direction of prefix).
3. Write `[items."<path>"]` into the cache's `.dotfiles.toml` (uncommitted) with options.
4. Append to local `tracked`.
5. Print `added <path> (N files)`.

### push

1. Resolve targets; bare = all tracked items that exist locally (skip missing with a hint).
2. Auto-track any explicitly named untracked path (same as `add`).
3. `git fetch` in cache.
4. If fetched commits touch files under any item being pushed → refuse unless `--force`.
5. Per item: reverse-render, copy into cache minus excludes, refuse if zero files, `git add -- <item> .dotfiles.toml`, commit `push <item> from <host> (<os>)`.
6. One `git push`.

Flags: `--dry-run` (print `+a ~m -d` per item and exit), `--no-prune`, `--force`.

### pull

1. `git fetch` in cache.
2. Per item: walk upstream, render `{{HOME}}`/secrets, compare with local.
3. Conflict handling: `suffix` writes incoming to `<path>.pulled` and leaves the original; `overwrite` backs up then replaces. Identical files are no-ops.
4. Create parent directories as needed.
5. Recreate any `[links]` entry whose path is missing or wrong.
6. Track the item.

Flags: `--dry-run`, `--on-conflict suffix|overwrite`.

### fetch

1. `git fetch`.
2. Per tracked item, compare local (reverse-rendered) with upstream.
3. States: `clean`, `local-only`, `remote-only`, `diverged`, `new` (tracked, never pushed), `missing` (tracked, absent locally).
4. Report upstream items that are not tracked here, as a hint.
5. Exit 1 if any drift.

Flags: `-v` (list affected paths).

### remote-remove

1. Delete the item path in the cache, remove its entry from `.dotfiles.toml`.
2. Commit `remote-remove <item>` and push.
3. Print a note if the item is still tracked locally: the next `push` will re-add it.

---

## 6. Safety rules

- **Hard deny, any depth:** `.git/`, `auth.json`, `*.lock`, `*.sqlite`, `*.sqlite-wal`, `*.sqlite-shm`, `.DS_Store`, `installation_id`, `history.jsonl`, `sessions/`, `logs/`, `backups/`, `*.pulled` (never pushed).
- **Empty push refused.** An item resolving to zero files is an error unless `--allow-empty`; this catches a reinstall wiping a config dir.
- **Secrets fail closed.** Placeholder upstream + missing `secrets.env` = error for that item.
- **Path guard.** No absolute paths, no `..` escaping `$HOME`, no symlinked target escaping `$HOME` (`EvalSymlinks` check).
- **Symlinks inside an item are skipped on push** and reported. The only symlinks recreated on pull are the `[links]` entries; nothing else is synthesized.
- **Cache reset on error.** Any failure resets the cache working tree; nothing is committed from a half-applied state.
- **`lean` is the only destructive path** and is never the default.

---

## 7. Rust project

Toolchain: rustc 1.100.1, edition 2024, pinned in `mise.toml` (`rust = "1.100"`). No `rust-toolchain.toml` — one pin.

```
Cargo.toml            package dotfiles-cli, [[bin]] name = "dotfiles"
mise.toml             rust = "1.100"
src/main.rs           clap parsing, ~80 lines
src/lib.rs            pub mod config, path, repo, sync, render
src/config.rs         .dotfiles.toml + local config structs
src/path.rs           home-relative normalization, ~ expansion
src/repo.rs           disposable cache clone, git/gh Command wrappers
src/sync.rs           walk, copy, compare, conflict modes
src/render.rs         {{HOME}} / {{SECRET}} substitution
tests/roundtrip.rs    temp $HOME + bare repo: add → push → pull
```

Dependencies: `clap` 4.6 (derive), `serde` 1.0, `toml` 1.2, `anyhow` 1.0, `walkdir` 2.5; dev `tempfile` 3.27. No `sha2` (byte comparison), no `regex` (four `contains` calls), no async, no shell strings.

Release profile: `strip`, `lto = true`, `codegen-units = 1`.

Notes:
- `BTreeMap<String, ItemOptions>` for items → deterministic file output.
- `Path::components()` drives normalization; `RootDir`/`Prefix` rejected, `ParentDir` must not escape home.
- `anyhow::Context` on every `?`.
- Logic in `lib.rs` so tests call functions, not the binary.

---

## 8. Testing

Unit:
1. `normalize_path` — `~/x` and `x` agree; `..` escaping home errors; absolute errors.
2. Config round-trip — serialized output contains `[items.".agents"]`; two serializations are byte-identical.
3. Render/reverse-render — round-trip is identity for `{{HOME}}` and a known secret.

Integration (`tests/roundtrip.rs`):
4. Temp `$HOME` + local bare repo: `add` → `push` → wipe → `pull` restores bytes and tracked list.
5. Pull conflict: local edit + `suffix` → original untouched, `.pulled` written.
6. Push guards: zero-file item refused; stale-fetch touching the item refused without `--force`.

No network in tests. `git` is required; `gh` is not.

---

## 9. Milestones

| # | Deliverable | Done when |
|---|---|---|
| 1 | Scaffold: `mise.toml`, `Cargo.toml`, modules, `path.rs` + tests | `cargo test` green, `clippy -D warnings` clean |
| 2 | `config.rs`: load/save both files, defaults, repo-only list | round-trip test green |
| 3 | `repo.rs`: clone/fetch/reset cache, `git`/`gh` wrappers, `setup` | `setup` binds to an existing repo |
| 4 | `add`, `remove`, `list`, `remote-list` | tracked list and upstream list correct |
| 5 | `fetch` + compare + drift exit code | drift reported on real `chof64/dotfiles` |
| 6 | `push` (per-item commits, guards, `--dry-run`) | round-trip test green |
| 7 | `pull` (render, conflicts, backups, links) | restore test green |
| 8 | `setup` create/scaffold, `lean`/`keep`, `remote-remove`, README/install.sh | fresh-repo test green |

---

## 10. Deferred

- OS-specific excludes (`exclude_by_os`); the manifest is gone, so this would be a field on `ItemOptions`.
- `push --squash` if N commits becomes noisy.
- Per-machine branches if two machines fight over one branch.
- `cargo-dist` / release automation.
- Windows.

## 11. Known risks

- **First push of `.agents`** deletes upstream skills that don't exist locally. `fetch`/`remote-list` first; `--no-prune` if unsure.
- **Wrong shared exclude** affects every machine until fixed.
- **`.dotfiles.toml` is tool-owned** — comments and unknown keys are lost on rewrite.
- **Tracking is local** — deleting `~/.config/dotfiles/config.json` loses the tracked set (upstream items remain).
- **`lean`** is recoverable only through the upstream repo's git history.

## 12. Implementation notes (v0.1)

Deviations from the design above, all deliberate:

- **`add` is fully offline.** Options live in the local config and `push` merges
  them into `.dotfiles.toml`. The cache is never left dirty, so read commands can
  reset it freely.
- **`.pulled` copies are per file**, not per item root: `skills/foo/SKILL.md.pulled`
  next to the conflicting file.
- **Commit identity fallback.** If `~/.gitconfig` is absent (fresh machine, before
  dotfiles are restored), the cache gets a local
  `<owner>@users.noreply.github.com` identity so `push` can still commit.
- **`$HOME` is kept as given** and canonicalized only inside path normalization,
  so `{{HOME}}` matches the spelling files actually contain.
- **`push` auto-tracks named untracked paths** and persists that before pushing;
  bare `push` only considers tracked paths that exist locally.
