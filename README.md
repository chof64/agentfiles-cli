# agentfiles-cli

Sync **MCPs**, **skills**, and **instructions** across AI agent harnesses (`antigravity`, `claude`, `codex`, `gemini`, `opencode`) from one private GitHub library repository.

- **Remote library on demand:** Your GitHub repo (`<gh-user>/.agentfiles` by default) is the library. Operations clone shallowly into a temp directory and clean up immediately—only `~/.config/agentfiles/config.json` and `state.json` persist locally.
- **Selective per-harness installs:** Keep everything in your library and install only what you want into each harness (`--to codex,opencode`).
- **Surgical config edits:** Modifies only managed MCP entries (via `toml_edit` for Codex and object-level JSON patching for Claude, OpenCode v2, Antigravity, and Gemini CLI) without clobbering unrelated settings, comments, or machine state.
- **Canonical skills sync:** Syncs `~/.agents/skills/` and portable `.skill-lock.json` entries two-way between your machine and `<gh-user>/.agentfiles` using 3-way hash baseline detection (`local -> library`, `library -> local`, `diverged`).

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/chof64/agentfiles-cli/main/install.sh | sh
```

Installs the latest release to `~/.local/bin/agentfiles`; re-run to upgrade. Uninstall with:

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

# Sync global instructions (AGENTS.md / CLAUDE.md / GEMINI.md)
agentfiles instructions upload ~/.agents/AGENTS.md
agentfiles instructions add --to all
agentfiles instructions list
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
| `instructions upload [path]` | Upload instructions (default `~/.agents/AGENTS.md`) with `{{HOME}}` reverse-rendering. |
| `instructions add --to <targets>` | Install rendered instructions to `standard`, `all`, or specific harnesses. |
| `instructions list` | Show library status and whether each harness instruction file is `synced` or `drifted`. |
| `instructions remove [--from ...] [-y]` | Remove local instruction file(s) (`--from`) or confirm deleting from library. |

## Harness Paths

| Target | MCP Config | Skills Dir | Instructions |
|---|---|---|---|
| `standard` | — | `~/.agents/skills/` | `~/.agents/AGENTS.md` |
| `antigravity` | `~/.gemini/config/mcp_config.json` | `~/.agents/skills/` | `~/.gemini/config/AGENTS.md` |
| `codex` | `~/.codex/config.toml` | `~/.agents/skills/` | `~/.codex/AGENTS.md` |
| `gemini` | `~/.gemini/settings.json` | `~/.agents/skills/` | `~/.gemini/GEMINI.md` |
| `opencode` | `~/.config/opencode/opencode.json` | `~/.agents/skills/` | `~/.config/opencode/AGENTS.md` |
| `claude` | `~/.claude.json` | — | `~/.claude/CLAUDE.md` |

`agentfiles skills` syncs `~/.agents/skills/` only (per-harness skill directories like `~/.claude/skills/` are not managed).

## Build

```sh
mise install
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
```

Design notes: [docs/PLAN.md](docs/PLAN.md).
