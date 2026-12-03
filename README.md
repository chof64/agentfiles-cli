# dotfiles-cli

Sync dotfiles and agent configs to one private GitHub repository, one item at a time.

```sh
dotfiles setup chof64/dotfiles      # bind this machine to a repository
dotfiles remote-list                # what is available upstream
dotfiles pull .agents               # restore an item and track it
dotfiles add Developer/x/.agents    # track a project-level config
dotfiles push                       # push every tracked item
dotfiles fetch .agents -v           # compare without changing anything
```

Paths are relative to `$HOME`, and the repository mirrors `$HOME` exactly: `dotfiles push .agents` from `~/Developer/test` writes `Developer/test/.agents/` upstream.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/chof64/dotfiles-cli/main/install.sh | sh
```

Installs the latest release to `~/.local/bin`; re-run the same line to upgrade. Uninstall with:

```sh
curl -fsSL https://raw.githubusercontent.com/chof64/dotfiles-cli/main/install.sh | sh -s -- --uninstall
```

That removes the binary and all local state (`~/.config/dotfiles`, `~/.local/share/dotfiles`, `~/.local/state/dotfiles`).

Prebuilt binaries are also attached to every [release](https://github.com/chof64/dotfiles-cli/releases/latest) for manual download: `dotfiles-aarch64-apple-darwin`, `dotfiles-x86_64-apple-darwin`, and `dotfiles-x86_64-unknown-linux-gnu`. From source:

```sh
cargo install --git https://github.com/chof64/dotfiles-cli
```

## Commands

| Command | Behaviour |
|---|---|
| `setup [owner/repo]` | Bind to a repository; create it private if missing. Never syncs. |
| `add <path...> [--exclude ...]` | Track locally and declare the item upstream (uncommitted). Offline. |
| `remove <path...>` | Untrack on this machine. Does not touch upstream or local files. |
| `list` | Locally tracked items. Offline. |
| `remote-list` | Items available upstream, with last change date. |
| `remote-remove <path...>` | Delete an item upstream. Does not untrack locally. |
| `push [path...]` | Push tracked items. Named untracked paths are tracked first. |
| `pull <path...>` | Restore items and track them. Requires a target. |
| `fetch [path...]` | Compare local and upstream; exit 1 on drift. |

`push` mirrors the item (deletions included), refuses an item that resolves to zero files, refuses when upstream changed that item since your last sync (unless `--force`), and makes one commit per item. `--no-prune` makes it append-only. `--dry-run` on `push`/`pull` writes nothing.

`pull` renders `{{HOME}}` and `{{NAME}}` placeholders. Conflicts default to writing `<path>.pulled` next to the original; `--on-conflict overwrite` backs up and replaces instead.

## Layout

- Upstream: `.dotfiles.toml` (items and options, tool-managed), `secrets.env.example`, `README.md`, `install.sh`, and the mirrored items.
- Local: `~/.config/dotfiles/config.json` (remote, branch, tracked paths).
- Cache: `~/.local/share/dotfiles/repo`, disposable — `$HOME` is the source of truth.
- Backups: `~/.local/state/dotfiles/backups/`, only for `--on-conflict overwrite`.

Design notes and decisions: [docs/PLAN.md](docs/PLAN.md).

## Build

```sh
mise install
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release   # target/release/dotfiles
```
