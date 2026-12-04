# agentfiles-cli

A Rust CLI that manages **MCPs**, **skills**, and **instructions** across AI coding agent harnesses (`antigravity`, `claude`, `codex`, `gemini`, `opencode`) using an on-demand private GitHub repository (`<gh-user>/.agentfiles`) as the canonical library.

- Project: `chof64/agentfiles-cli`
- Binary: `agentfiles`
- Default upstream library: `<gh-user>/.agentfiles` (resolved via `gh api user --jq .login`, created private if missing)

---

## 1. Core Decisions

1. **Remote repo = the Library; no persistent local clone.**
   Every library read/write performs a shallow clone into a temporary directory (`tempfile::TempDir`) and removes it automatically when the command finishes or errors. The only persistent file owned by `agentfiles` is `~/.config/agentfiles/config.json` (`remote`, `branch`). No `~/.local/share/agentfiles` or `~/.local/state/agentfiles`.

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

5. **Standard-first for global skills.**
   `antigravity`, `codex`, `gemini`, and `opencode` natively scan `~/.agents/skills/` globally. Only `claude` requires its own global directory (`~/.claude/skills/`). Targeting any standard harness installs once to `~/.agents/skills/<name>` and reports all covered standard harnesses.

6. **Explicit confirmations for destructive/shared removals.**
   - `remove <name>` without `--from` confirms before deleting directly from the remote library (leaving local installs intact).
   - `skill remove <name> --from <target>` confirms when deleting from shared `~/.agents/skills/<name>`.
   - `instructions remove --from standard` confirms if any harness instruction path symlinks to `~/.agents/AGENTS.md`.
   - `-y` / `--yes` skips prompts; non-TTY stdin refuses without `--yes`.

---

## 2. Repository Layout

```text
<user>/.agentfiles/
├── README.md
├── .gitignore
├── agentfiles.toml        # library manifest + external skill provenance/commit tracking
├── mcps.toml              # canonical MCP catalog (transport, env var references only)
├── instructions/
│   └── AGENTS.md          # canonical global instructions (with {{HOME}} placeholders)
└── skills/
    └── <skill-name>/      # vendored custom and external skills
```

Local configuration:
- `~/.config/agentfiles/config.json`: `{ "remote": "<owner>/<repo>", "branch": "main" }`

---

## 3. Harness Matrix (Global User-Level)

| Target | MCP Config | Skills Directory | Instructions File |
|---|---|---|---|
| `standard` | — | `~/.agents/skills/` | `~/.agents/AGENTS.md` |
| `antigravity` | `~/.gemini/config/mcp_config.json` | `~/.agents/skills/` (standard) | `~/.gemini/config/AGENTS.md` |
| `codex` | `~/.codex/config.toml` | `~/.agents/skills/` (standard) | `~/.codex/AGENTS.md` |
| `gemini` | `~/.gemini/settings.json` | `~/.agents/skills/` (standard) | `~/.gemini/GEMINI.md` |
| `opencode` | `~/.config/opencode/opencode.json` | `~/.agents/skills/` (standard) | `~/.config/opencode/AGENTS.md` |
| `claude` | `~/.claude.json` | `~/.claude/skills/` | `~/.claude/CLAUDE.md` |

---

## 4. Architecture

```text
src/
├── main.rs          # clap CLI entrypoint
├── lib.rs           # library module exports
├── commands.rs      # setup & execution context
├── config.rs        # LocalConfig, LibraryManifest, McpCatalog
├── fs_util.rs       # atomic writes, clean dir copy/compare, hard deny list
├── harness.rs       # Harness & Target enums and path mapping
├── instructions.rs  # instructions upload / add / list / remove
├── mcp.rs           # MCP catalog ops + 5 harness adapters + secret guards
├── prompt.rs        # confirmation prompt policy
├── render.rs        # {{HOME}} rendering & reverse-rendering
├── repo.rs          # EphemeralRepo shallow clone + git/gh wrappers
└── skill.rs         # npx skills wrapper, upload, install, update, remove
```
