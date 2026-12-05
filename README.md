# agentfiles-cli

Sync **MCPs**, **skills**, and **instructions** across AI agent harnesses (`antigravity`, `claude`, `codex`, `gemini`, `opencode`) from one private GitHub library repository.

- **Remote library on demand:** Your GitHub repo (`<gh-user>/.agentfiles` by default) is the library. Operations clone shallowly into a temp directory and clean up immediately—only `~/.config/agentfiles/config.json` and `state.json` persist locally.
- **Selective per-harness installs:** Keep everything in your library and install only what you want into each harness (`--to codex,opencode`).
- **Surgical config edits:** Modifies only managed MCP entries (via `toml_edit` for Codex and object-level JSON patching for Claude, OpenCode v2, Antigravity, and Gemini CLI) without clobbering unrelated settings, comments, or machine state.
- **Canonical skills & instructions sync:** Syncs `~/.agents/skills/` (plus portable `.skill-lock.json` entries) and canonical `~/.agents/AGENTS.md` / `~/.agents/overrides/<harness>/AGENTS.md` two-way between your machine and `<gh-user>/.agentfiles` using 3-way hash baseline detection (`local -> library`, `library -> local`, `diverged`), with offline harness translation (`agentfiles apply`) to `antigravity` and `opencode`.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/chof64/agentfiles-cli/main/install.sh | sh
```

Installs the latest release to `~/.local/bin/agentfiles`. Upgrade anytime with `agentfiles self update` (or re-run the installer). Uninstall with:

```sh
curl -fsSL https://raw.githubusercontent.com/chof64/agentfiles-cli/main/install.sh | sh -s -- --uninstall
```

From source:

```sh
cargo install --git https://github.com/chof64/agentfiles-cli
```

Requires `git` and authenticated `gh` (`gh auth login`).

## Quickstart

```sh
# Bind this machine to <your-gh-user>/.agentfiles (creates private repo if missing)
agentfiles setup

# Add MCPs to your library (and optionally install immediately)
agentfiles mcp add context7 --url https://mcp.context7.com/mcp --to codex,opencode
agentfiles mcp add ddg_search -- uvx ddg-mcp
agentfiles mcp add instabox-eupheme --url https://example.com/mcp --env-header X-API-Key=INSTABOX_API_KEY
agentfiles mcp import codex
agentfiles mcp list
agentfiles mcp add ddg_search --to claude
agentfiles mcp remove context7 --from opencode

# Sync canonical global skills (~/.agents/skills/ <-> library)
agentfiles skills list
agentfiles skills status
agentfiles skills diff [skill] [--stat]
agentfiles skills push [skill] [--all] [--dry-run] [--force] [-y]
agentfiles skills pull [skill] [--all] [--dry-run] [--force] [-y]
agentfiles skills remove [skill] [--local|--remote|--both] [--dry-run] [-y]

# Sync canonical global instructions (~/.agents/AGENTS.md & overrides <-> library)
agentfiles instructions list
agentfiles instructions status
agentfiles instructions diff [target] [--stat]
agentfiles instructions push [target] [--all] [--dry-run] [--force] [-y]
agentfiles instructions pull --to opencode[,antigravity] [--dry-run] [--force] [-y]
agentfiles instructions pull [target] [--all] [--apply] [--dry-run] [--force] [-y]
agentfiles instructions remove [target] [--local|--remote|--both] [--dry-run] [-y]
agentfiles apply [--to antigravity,opencode] [--dry-run]
```

## Commands

| Command | Behaviour |
|---|---|
| `setup [owner/repo]` | Bind to `<gh-user>/.agentfiles` (or named repo); create private if missing. |
| `mcp add <name> [...] [--to ...]` | Add an MCP to the remote library (`--url` or `-- <cmd...>`) or install an existing library MCP (`--to`). |
| `mcp list` | Show remote MCPs and which harnesses have each installed (or drifted). |
| `mcp remove <name> [--from ...] [-y]` | Remove from `--from` harness(es), or confirm deleting from the remote library. |
| `mcp import <harness> [--force]` | Import non-secret MCP definitions from a local harness into the remote library. |
| `skills list` | List local (`~/.agents/skills/`) and remote library skills with 3-way sync state. |
| `skills status` | Show only skills that differ between local and the remote library. |
| `skills diff [skill] [--stat]` | Show file changes and unified diffs between local and library skills. |
| `skills push [skill] [--all] [--dry-run] [--force] [-y]` | Push local skill(s) (and stripped `.skill-lock.json` entries) to the remote library; opens multi-select if omitted. |
| `skills pull [skill] [--all] [--dry-run] [--force] [-y]` | Pull library skill(s) into `~/.agents/skills/` (merging `.skill-lock.json` entries); opens multi-select if omitted. |
| `skills remove [skill] [--local\|--remote\|--both] [--dry-run] [-y]` | Remove a skill locally, from the remote library, or both (single-select and interactive scope prompt when omitted). |
| `instructions list` | List canonical `~/.agents/AGENTS.md` and `overrides/<harness>/AGENTS.md` sync state plus harness target status. |
| `instructions status` | Show canonical instructions that differ between local and the remote library, plus out-of-date harness targets. |
| `instructions diff [target] [--stat]` | Show changes and unified diffs (normalized to `{{HOME}}`) between local and library instructions. |
| `instructions push [target] [--all] [--dry-run] [--force] [-y]` | Push local instruction(s) (with `{{HOME}}` reverse-rendering) to the remote library; opens multi-select if omitted. |
| `instructions pull [target] [--all] [--apply] [--to ...] [--dry-run] [--force] [-y]` | Pull library instruction(s) into `~/.agents/` (with `$HOME` rendering); `--to <harnesses>` pulls relevant instructions and applies them to those harness(es). |
| `instructions remove [target] [--local\|--remote\|--both] [--dry-run] [-y]` | Remove an instruction file locally, from the remote library, or both. |
| `instructions apply [--to ...] [--dry-run]` / `apply` | Offline translation of `~/.agents/AGENTS.md` (or `overrides/<harness>/AGENTS.md`) to `antigravity` and `opencode`. |
| `self update [--check] [--force]` | Check for a newer GitHub release and atomically update the `agentfiles` binary in place. |

## Harness Paths

| Target | MCP Config | Skills Dir | Instructions |
|---|---|---|---|
| `standard` | — | `~/.agents/skills/` | `~/.agents/AGENTS.md` |
| `antigravity` | `~/.gemini/config/mcp_config.json` | `~/.agents/skills/` | `~/.gemini/AGENTS.md` |
| `codex` | `~/.codex/config.toml` | `~/.agents/skills/` | — |
| `gemini` | `~/.gemini/settings.json` | `~/.agents/skills/` | — |
| `opencode` | `~/.config/opencode/opencode.json` | `~/.agents/skills/` | `~/.config/opencode/AGENTS.md` |
| `claude` | `~/.claude.json` | — | — |

`agentfiles skills` syncs `~/.agents/skills/` only (per-harness skill directories like `~/.claude/skills/` are not managed).
`agentfiles instructions` and `agentfiles apply` manage `~/.agents/AGENTS.md` (+ `overrides/{antigravity,opencode}/AGENTS.md`) and translate to `antigravity` and `opencode` only.

## Build

```sh
mise install
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
```

Design notes: [docs/PLAN.md](docs/PLAN.md).
