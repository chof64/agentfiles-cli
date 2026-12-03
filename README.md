# agentfiles-cli

Sync **MCPs**, **skills**, and **instructions** across AI agent harnesses (`antigravity`, `claude`, `codex`, `gemini`, `opencode`) from one private GitHub library repository.

- **Remote library on demand:** Your GitHub repo (`<gh-user>/.agentfiles` by default) is the library. Operations clone shallowly into a temp directory and clean up immediately—only `~/.config/agentfiles/config.json` persists locally.
- **Selective per-harness installs:** Keep everything in your library and install only what you want into each harness (`--to codex,opencode`).
- **Surgical config edits:** Modifies only managed MCP entries (via `toml_edit` for Codex and object-level JSON patching for Claude, OpenCode v2, Antigravity, and Gemini CLI) without clobbering unrelated settings, comments, or machine state.
- **Standard-first skills:** Installs global skills to `~/.agents/skills/` for standard-compatible harnesses (`antigravity`, `codex`, `gemini`, `opencode`) and `~/.claude/skills/` for `claude`.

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

Requires `git` and authenticated `gh` (`gh auth login`). Fetching external skills wraps `npx skills`.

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

# Add external skills (wraps `npx skills`) or upload custom local skills
agentfiles skill add vercel-labs/agent-desktop --skill agent-desktop --to codex,claude
agentfiles skill upload ./my-custom-skill
agentfiles skill add my-custom-skill --to standard
agentfiles skill list
agentfiles skill update                  # check for outdated external skills
agentfiles skill update --apply          # update library and refresh local copies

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
| `skill add <source\|name> [--skill ...] [--to ...]` | Fetch an external skill into the library (via `npx skills`) or install a library skill locally. |
| `skill upload <path...> [--name ...] [--force]` | Upload custom local skill folder(s) containing `SKILL.md` to the library. |
| `skill list` | Show library skills, origins (`custom` vs upstream source), and local sync state. |
| `skill update [name] [--apply]` | Check external skills against upstream commits; `--apply` updates library + local copies. |
| `skill remove <name> [--from ...] [-y]` | Remove locally (`--from`, confirming shared standard removal) or confirm deleting from library. |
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
| `claude` | `~/.claude.json` | `~/.claude/skills/` | `~/.claude/CLAUDE.md` |

## Build

```sh
mise install
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
```

Design notes: [docs/PLAN.md](docs/PLAN.md).
