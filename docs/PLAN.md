# agentfiles-cli

A Rust CLI that manages **MCPs**, **skills**, and **instructions** across AI coding agent harnesses (`antigravity`, `claude`, `codex`, `gemini`, `opencode`) using an on-demand private GitHub repository (`<gh-user>/.agentfiles`) as the canonical library.

- Project: `chof64/agentfiles-cli`
- Binary: `agentfiles`
- Default upstream library: `<gh-user>/.agentfiles` (resolved via `gh api user --jq .login`, created private if missing)

---

## 1. Core Decisions

1. **Remote repo = the Library; no persistent local clone.**
   Every library read/write performs a shallow clone into a temporary directory (`tempfile::TempDir`) and removes it automatically when the command finishes or errors. Only `~/.config/agentfiles/config.json` (`remote`, `branch`) and `~/.config/agentfiles/state.json` (minimal SHA-256 skill baseline hashes for 3-way sync direction detection) persist locally. No `~/.local/share/agentfiles` or `~/.local/state/agentfiles`.

2. **Opt-in local installation with immediate apply.**
   - Adding an item without `--to` stores it only in the remote library.
   - Adding with `--to <targets>` writes immediately to the requested local harness(es).
   - Running `add <name> --to <targets>` installs an existing library item on demand.

3. **Copy-by-default & atomic writes.**
   Skills and instructions are copied locally (not symlinked), and config/instruction writes go through a sibling temp file + rename (`persist`), so existing symlinks are replaced cleanly without mutating symlink targets.

4. **Surgical harness adapters.**
   Each harness keeps its native format and unmanaged keys intact:
   - `codex`: `~/.codex/config.toml` (`[mcp_servers.<name>]` via `toml_edit`, preserving comments, `[projects]`, and `[mcp_servers.<name>.tools]`)
   - `opencode`: `~/.config/opencode/opencode.json` (`mcp.servers.<name>` v2 schema: `type: "local"|"remote"`, `command: [...]`, `environment`, `{env:VAR}`, preserving `plugins` & `enabled`)
   - `claude`: `~/.claude.json` (`mcpServers.<name>`, preserving `machineID`, `userID`, `projects`, etc.)
   - `antigravity`: `~/.gemini/config/mcp_config.json` (`mcpServers.<name>`, `url` / legacy `serverUrl` import, preserving `disabled`)
   - `gemini`: `~/.gemini/settings.json` (`mcpServers.<name>`, `httpUrl`, preserving unrelated keys)

5. **Canonical skills sync (`~/.agents/skills/` + portable `.skill-lock.json`).**
   `agentfiles skills` treats `~/.agents/skills/<name>/` as the canonical local skill tree and syncs it two-way with `<remote>/skills/<name>/`, using `~/.config/agentfiles/state.json` for 3-way direction detection (`synced`, `local -> library`, `library -> local`, `diverged`, `differs`, `local only`, `remote only`, `deleted remotely`), conflict guards (`--force` to overwrite), unified diffs, and interactive selection. Portable `.skill-lock.json` entries (with machine-local fields stripped) sync per skill alongside `skills/`.

6. **Explicit confirmations for destructive/shared removals.**
   - `skills remove [name] [--local|--remote|--both]` confirms before removing locally, remotely, or both (and prompts for scope when present in both).
   - `remove <name>` for `mcp` / `instructions` without `--from` confirms before deleting directly from the remote library (leaving local installs intact).
   - `instructions remove --from standard` confirms if any harness instruction path symlinks to `~/.agents/AGENTS.md`.
   - `-y` / `--yes` skips prompts; non-TTY stdin refuses without `--yes`.

---

## 2. Repository Layout

```text
<user>/.agentfiles/
├── README.md
├── .gitignore
├── agentfiles.toml        # library manifest (kept for setup compatibility)
├── mcps.toml              # canonical MCP catalog (transport, env var references only)
├── .skill-lock.json       # portable external skill lock entries (machine fields stripped)
├── instructions/
│   └── AGENTS.md          # canonical global instructions (with {{HOME}} placeholders)
└── skills/
    └── <skill-name>/      # canonical skill directories
```

Local configuration:
- `~/.config/agentfiles/config.json`: `{ "remote": "<owner>/<repo>", "branch": "main" }`
- `~/.config/agentfiles/state.json`: `{ "skills": { "<name>": "<sha256>" } }`

---

## 3. Harness Matrix (Global User-Level)

| Target | MCP Config | Skills Directory | Instructions File |
|---|---|---|---|
| `standard` | — | `~/.agents/skills/` | `~/.agents/AGENTS.md` |
| `antigravity` | `~/.gemini/config/mcp_config.json` | `~/.agents/skills/` (standard) | `~/.gemini/config/AGENTS.md` |
| `codex` | `~/.codex/config.toml` | `~/.agents/skills/` (standard) | `~/.codex/AGENTS.md` |
| `gemini` | `~/.gemini/settings.json` | `~/.agents/skills/` (standard) | `~/.gemini/GEMINI.md` |
| `opencode` | `~/.config/opencode/opencode.json` | `~/.agents/skills/` (standard) | `~/.config/opencode/AGENTS.md` |
| `claude` | `~/.claude.json` | — | `~/.claude/CLAUDE.md` |

`agentfiles skills` syncs `~/.agents/skills/` only (per-harness skill directories like `~/.claude/skills/` are not managed).

---

## 4. Architecture

```text
src/
├── main.rs          # clap CLI entrypoint
├── lib.rs           # library module exports
├── commands.rs      # setup & execution context
├── config.rs        # LocalConfig, SyncState, LibraryManifest, McpCatalog
├── fs_util.rs       # atomic writes, clean dir copy/compare/hash, hard deny list
├── harness.rs       # Harness & Target enums and path mapping
├── instructions.rs  # instructions upload / add / list / remove
├── mcp.rs           # MCP catalog ops + 5 harness adapters + secret guards
├── prompt.rs        # confirmation prompt policy & interactive selector trait
├── render.rs        # {{HOME}} rendering & reverse-rendering
├── repo.rs          # EphemeralRepo shallow clone + git/gh wrappers
└── skills.rs        # canonical ~/.agents/skills 3-way sync, diff, portable lock sync
```
