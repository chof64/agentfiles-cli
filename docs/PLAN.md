# agentfiles-cli

A Rust CLI that manages AI coding agent configuration around the standard `~/.agents/` directory: **backup & cross-device sync first, harness translation second.**

- Project: `chof64/agentfiles-cli`
- Binary: `agentfiles`
- Default upstream library: `<gh-user>/.agentfiles` (resolved via `gh api user --jq .login`, created private if missing)
- Canonical local root: `~/.agents/`
- Initial translation targets (Phase 2): `antigravity`, `opencode`

---

## 1. Core Decisions & Product Identity

1. **Backup & cross-device sync first, translation second.**
   `agentfiles` backs up and restores the canonical `~/.agents/` tree against a private GitHub library (`<gh-user>/.agentfiles`), then translates canonical instructions and MCP definitions into each target harness's native configuration format.

2. **Standard `~/.agents/` is canonical; `npx skills` stays standalone.**
   `agentfiles` is a pure Rust CLI with no Node/`npx` runtime coupling. Users install, update, and remove third-party skills directly with `npx skills`; `agentfiles` syncs `~/.agents/skills/` and the portable subset of `~/.agents/.skill-lock.json` across machines.

3. **Ephemeral remote clones; minimal local state.**
   Every library read/write performs a shallow clone into a temporary directory (`tempfile::TempDir`) and removes it automatically when the command finishes or errors. Only two files persist under `~/.config/agentfiles/`:
   - `config.json`: `{ "remote": "<owner>/<repo>", "branch": "main" }`
   - `state.json`: `{ "skills": { "<name>": "<sha256>" }, "instructions": { "<rel-path>": "<sha256>" } }` (minimal SHA-256 baseline hashes for 3-way sync direction detection)
   No `~/.local/share/agentfiles` or `~/.local/state/agentfiles` is created.

4. **Atomic writes & copy-by-default.**
   Synced directories and rendered harness files are copied (not symlinked) via staging + atomic rename (`persist`), cleanly replacing pre-existing symlinks without mutating symlink targets.

5. **Consistent CLI vocabulary.**
   `status`, `diff`, `push`, `pull`, and `remove` serve as the shared remote-sync verbs across subsystems, complemented by an offline `apply` translator command in Phase 2.

---

## 2. Canonical Layout (`~/.agents/` ↔ `<gh-user>/.agentfiles`)

```text
~/.agents/  <─── push / pull ───>  <gh-user>/.agentfiles/
├── skills/
│   └── <skill-name>/              # [Phase 1 - done] canonical skill directories (SKILL.md, scripts/, ...)
├── .skill-lock.json               # [Phase 1 - done] portable external skill lock entries (version: 3)
├── AGENTS.md                      # [Phase 2 - done] canonical global instructions ({{HOME}} on remote)
├── mcp.json                       # [Phase 2 - planned] canonical MCP definitions (mcpServers)
└── overrides/                     # [Phase 2 - instructions done; MCP planned] optional per-harness overrides
    ├── antigravity/
    │   ├── AGENTS.md              # [Phase 2 - done] optional whole-file replacement
    │   └── mcp.json               # [Phase 2 - planned] optional server-level canonical overlay
    └── opencode/
        ├── AGENTS.md              # [Phase 2 - done] optional whole-file replacement
        └── mcp.json               # [Phase 2 - planned] optional server-level canonical overlay
```

Local metadata:
- `~/.config/agentfiles/config.json`: remote repository and branch binding (switching remote/branch during `setup` clears stale `state.json`).
- `~/.config/agentfiles/state.json`: SHA-256 clean-tree baseline hashes used for 3-way sync detection.

Transitional legacy files (retained intact until Phase 2 MCP lands):
- `agentfiles.toml` (empty repository marker written by `setup_bind` to identify `agentfiles`-managed repos)
- `mcps.toml` (TOML MCP catalog managed by legacy `agentfiles mcp`)
- `instructions/AGENTS.md` (retired in Phase 2 instructions; migration hint emitted if present on remote without `AGENTS.md`)

---

## 3. Phase 1 — Canonical Skills Backup & 3-Way Sync (Completed)

Implemented across `src/skills.rs`, `src/config.rs`, `src/commands.rs`, `src/fs_util.rs`, `src/prompt.rs`, `src/main.rs`, and verified in `tests/skills.rs`.

### CLI Surface (`agentfiles skills`)

Replaced the old `skill` command and removed `--to` / `add` (since `antigravity` and `opencode` both load `~/.agents/skills/` natively).

| Command | Behavior |
|---|---|
| `skills list` | Deduplicated `local ∪ library` table showing location (`local`, `library`, `both`) and 3-way status. |
| `skills status` | Shows only non-synced skills plus summary counts (`to push`, `to pull`, `deleted remotely`, `diverged`, `differs`). |
| `skills diff [skill] [--stat]` | Shows `+`/`~`/`-` file change summaries and `similar::TextDiff` unified diffs oriented toward the ahead side (`--stat` omits patches). |
| `skills push [skill] [--all] [--dry-run] [--force] [-y]` | Pushes local skills (and portable lock entries) to `<remote>/skills/`. Opens multi-select when `skill` and `--all` are omitted. |
| `skills pull [skill] [--all] [--dry-run] [--force] [-y]` | Pulls library skills into `~/.agents/skills/` (merging lock entries). Opens multi-select when `skill` and `--all` are omitted. |
| `skills remove [skill] [--local\|--remote\|--both] [--dry-run] [-y]` | Single-select skill picker and interactive scope picker when present on both sides (or explicit scope flags), updating lockfiles and clearing `state.json`. |

### Implemented Mechanics

- **3-way hash baseline (`~/.config/agentfiles/state.json`):** `fs_util::hash_clean_files` computes deterministic SHA-256 digests over sorted relative paths and file bytes while ignoring denied entries (`.git`, `node_modules`, `sessions`, `logs`, `backups`, `.DS_Store`, `auth.json`, `installation_id`, `history.jsonl`, `*.sqlite*`). Any skill already identical on both sides automatically seeds its baseline (`seed_synced_baselines`), and `setup_bind` removes `state.json` if the remote/branch binding changes.
- **8 sync states:** `synced`, `local only`, `remote only`, `deleted remotely` (`RemoteDeleted`), `local -> library` (`LocalAhead`), `library -> local` (`RemoteAhead`), `diverged`, and `differs`.
- **Unified conflict guards & validation (`SyncOptions`):**
  - `push` blocks `RemoteAhead`, `Diverged`, `Differs`, and `RemoteDeleted` unless `--force` is passed.
  - `pull` blocks `LocalAhead`, `Diverged`, `Differs`, and existing local paths missing `SKILL.md` unless `--force` is passed.
  - `--all` automatically skips conflicted skills (with a warning) unless `--force` is passed.
  - Pre-push validation enforces `fs_util::validate_name` and a non-empty regular `SKILL.md` file with copyable contents.
- **Interactive prompts (`Selector` / `DialoguerSelector`):** Non-TTY guards refuse interactive `multi_select` / `select` calls unless explicit arguments or `--all` are supplied. When `remove` targets a skill present in both local and remote without a scope flag, interactive sessions present `Local only`, `Remote only`, `Both local and remote`, and `Cancel`.
- **Portable `.skill-lock.json` sync:**
  - On `push`, strips top-level machine keys (`dismissed`, `lastSelectedAgents`, etc.) and per-entry timestamps (`installedAt`, `updatedAt`), skips `sourceType == "local"` and self-hosted `source == remote`, and ensures `version: 3`.
  - On `pull`, merges remote entries into `~/.agents/.skill-lock.json` while preserving all local machine keys and existing `installedAt` timestamps so `npx skills update -g` continues working across machines.
  - On `remove`, removes the skill entry from local and/or remote `.skill-lock.json` (deleting the remote lockfile when its `skills` map becomes empty).
- **Transitional coexistence:** `setup`, `mcp`, and `instructions` remain intact and covered by existing tests until Phase 2 lands.

---

## 4. Phase 2 — Canonical `AGENTS.md` + `mcp.json` Sync, Overrides & Harness Translator (Instructions Done; MCP Planned)

### Implemented: Canonical Instructions Sync & Offline `apply`

Implemented across `src/instructions.rs`, `src/sync.rs`, `src/harness.rs` (`ApplyHarness`), `src/config.rs`, `src/fs_util.rs`, `src/main.rs`, and verified in `tests/instructions.rs`.

- **Commands:** `agentfiles instructions list|status|diff|push|pull|remove|apply` and top-level `agentfiles apply [--to antigravity,opencode] [--dry-run]`, plus `instructions pull --to <harnesses>` (pulls relevant canonical files into `~/.agents/` and applies them to those harness(es), supporting comma-separated targets) and `instructions pull --apply [--to ...]`.
- **Canonical paths & overrides:** Syncs `~/.agents/AGENTS.md` and optional per-harness whole-file replacements `~/.agents/overrides/{antigravity,opencode}/AGENTS.md` with `{{HOME}}` reverse-rendering/rendering and `state.json` (`instructions`) 3-way hash baselines.
- **Offline translation:** `apply` writes effective rendered instructions atomically to `~/.gemini/AGENTS.md` (`antigravity`) and `~/.config/opencode/AGENTS.md` (`opencode`), replacing pre-existing symlinks without mutating targets.
- **Legacy migration:** Emits a stderr migration note when a remote still contains `instructions/AGENTS.md` without `AGENTS.md`.

### Initial Target Harnesses

- `antigravity`
- `opencode`

Both natively read `~/.agents/skills/`, so Phase 2 translation focuses on instructions (`AGENTS.md`) and MCP configurations (`mcp.json`).

### Canonical `mcp.json` Schema (`~/.agents/mcp.json`)

Uses the de facto `mcpServers` JSON format:

```json
{
  "mcpServers": {
    "ddg_search": {
      "command": "uvx",
      "args": ["--with", "duckduckgo-mcp-server[browser]", "duckduckgo-mcp-server"],
      "env": { "HTTP_PROXY": "${HTTP_PROXY}" },
      "cwd": "/optional/dir",
      "disabled": false
    },
    "instabox-eupheme": {
      "url": "https://api.instabox.sh/mcp",
      "headers": {
        "X-API-Key": "${INSTABOX_API_KEY}",
        "Authorization": "Bearer ${API_TOKEN}"
      },
      "disabled": false
    }
  }
}
```

- **Stdio servers:** `command`, optional `args`, optional `env`, optional `cwd`.
- **Remote servers:** `url`, optional `headers`.
- **Shared fields:** optional `disabled: bool`.
- **Environment variable references:** `${VAR}` inside any `env` or `headers` value (supports `"${KEY}"`, `"Bearer ${TOKEN}"`, and custom prefixes without separate auth schema fields).
- **Pre-push secret guard:** Refuses pushing `mcp.json` or `overrides/*/mcp.json` if any secret-looking `env` or `headers` value contains a literal instead of a `${VAR}` reference.

### Per-Harness Overrides (`~/.agents/overrides/<harness>/`)

- `overrides/<harness>/AGENTS.md` — **whole-file replacement** for `~/.agents/AGENTS.md`.
- `overrides/<harness>/mcp.json` — **server-level overlay** using the same canonical `mcpServers` schema:
  - Server omitted from override → inherited from base `~/.agents/mcp.json`.
  - Server present as a partial object (e.g. `{"mem0": {"disabled": true}}`) → patches matching fields on the base entry.
  - Server mapped to `null` (e.g. `{"mem0": null}`) → excluded for that harness.
  - Server defined only in override → added exclusively for that harness.

### Offline Translation (`agentfiles apply [--to antigravity,opencode] [--dry-run]`)

1. **`antigravity`:**
   - **Instructions:** Atomic copy of effective `AGENTS.md` to `~/.gemini/AGENTS.md` (replaces existing symlinks safely).
   - **MCP (`~/.gemini/config/mcp_config.json`):** Authoritatively writes `mcpServers` (`command`/`args`/`env`/`cwd` or `url`/`headers`, `disabled`, keeping `${VAR}` syntax) while preserving sibling top-level keys if present.
2. **`opencode`:**
   - **Instructions:** Atomic copy of effective `AGENTS.md` to `~/.config/opencode/AGENTS.md`.
   - **MCP (`~/.config/opencode/opencode.json`):** Surgically replaces `mcp.servers` per the live OpenCode v2 schema (`https://opencode.ai/config.json`) while preserving unrelated sibling keys (`plugins`, `$schema`, `mcp.timeout`, etc.):
     - Stdio → `"type": "local"`, `"command": [cmd, ...args]`, `"environment"`, `"cwd"`, `"disabled"`, translating `${VAR}` → `{env:VAR}`.
     - Remote → `"type": "remote"`, `"url"`, `"headers"`, `"disabled"`, translating `${VAR}` → `{env:VAR}`.
     - **Important schema detail:** OpenCode v2 uses `disabled: boolean` with `additionalProperties: false` — **not** the deprecated v1 `enabled` field.

### Unified Sync & Migration Plan

- Extend the Phase 1 `status` / `diff` / `push` / `pull` / `remove` workflow (with `{{HOME}}` render/reverse-render on `AGENTS.md`, `mcp.json`, and `overrides/**`, plus `state.json` hash baselines) across all managed `~/.agents/` artifacts.
- Support `pull --apply` for one-step bootstrap onto a new machine, alongside offline `agentfiles apply [--to ...] [--dry-run]`.
- Retire legacy `mcps.toml`, `instructions/AGENTS.md`, and 5-harness bidirectional `import`/drift parsers (including `toml` / `toml_edit` dependencies once Codex/TOML support is removed).

### Definitive CI Verification (`.github/workflows/ci.yml`)

Two complementary test layers:
1. **Rust unit & integration tests (`ubuntu-latest` + `macos-latest`):** Canonical `mcp.json` parsing, server-level overlay merging (`patch` / `null` / harness-only), `${VAR}` → `{env:VAR}` conversion, sibling-key preservation (`plugins`), pre-push secret guard, `{{HOME}}` rendering, atomic symlink replacement, and bare-git sync round-trips.
2. **Real-harness CI verification job (`macos-latest`):** Publicly installs `opencode` (`homebrew-core`) and `antigravity-cli` (`homebrew-cask`) with zero auth/API keys, runs the compiled `agentfiles apply` binary against a fixture `~/.agents/` in an isolated `HOME` / `XDG_*` environment, and validates:
   - `HOME="$TMP" agy mcp list` contains every expected server, transport (`stdio` / `http`), status (`enabled` / `disabled`), and command/URL, and omits `null`-excluded servers.
   - `HOME="$TMP" XDG_CONFIG_HOME="$TMP/.config" ... opencode --standalone debug config` JSON output contains every expected server under `mcp.servers` with exact translated fields and preserved `plugins`.
   - Translated `AGENTS.md` files exist at `~/.gemini/AGENTS.md` and `~/.config/opencode/AGENTS.md` with expected canonical vs overridden text.
   - **Verified CLI catch:** Both `agy` and `opencode` exit `0` and silently drop malformed server entries rather than failing, so CI assertions must validate parsed output contents rather than relying on exit code alone.

---

## 5. Harness Target Matrix & Architecture

### Target Matrix

| Target | MCP Config | Skills Directory | Instructions File | Status |
|---|---|---|---|---|
| `standard` | `~/.agents/mcp.json` (canonical) | `~/.agents/skills/` | `~/.agents/AGENTS.md` | Phase 1 (skills) & Phase 2 (instructions) done / Phase 2 (MCP planned) |
| `antigravity` | `~/.gemini/config/mcp_config.json` | `~/.agents/skills/` (native) | `~/.gemini/AGENTS.md` | Phase 2 instructions done / MCP planned |
| `opencode` | `~/.config/opencode/opencode.json` | `~/.agents/skills/` (native) | `~/.config/opencode/AGENTS.md` | Phase 2 instructions done / MCP planned |

*(Legacy `codex`, `gemini`, and `claude` adapters remain in `src/mcp.rs` until Phase 2 MCP replaces them.)*

### Current Source Layout

```text
src/
├── main.rs          # clap CLI entrypoint (`setup`, `skills`, `instructions`, `apply`, transitional `mcp`)
├── lib.rs           # library module exports
├── commands.rs      # setup & execution context (`config.json`, `state.json`)
├── config.rs        # LocalConfig, SyncState, LibraryManifest, McpCatalog
├── fs_util.rs       # atomic writes, clean dir copy/compare/SHA-256 hash, hard deny list
├── harness.rs       # ApplyHarness (`antigravity`, `opencode`) + transitional Harness & McpTarget
├── instructions.rs  # canonical ~/.agents/AGENTS.md & overrides 3-way sync + offline apply
├── mcp.rs           # transitional MCP catalog ops + 5 adapters (replaced in Phase 2 MCP)
├── prompt.rs        # confirmation policy & Selector / DialoguerSelector
├── render.rs        # {{HOME}} rendering & reverse-rendering
├── repo.rs          # EphemeralRepo shallow clone + git/gh wrappers
├── skills.rs        # canonical ~/.agents/skills 3-way sync, diff, portable .skill-lock.json sync
└── sync.rs          # shared 3-way sync status, summary, unified diff, and remove-scope helpers
```
