use agentfiles_cli::commands::{Context, OnExisting, setup_bind};
use agentfiles_cli::config::{LocalConfig, McpCatalog, McpServer};
use agentfiles_cli::harness::{Harness, McpTarget};
use agentfiles_cli::mcp::{self, McpAddSpec};
use agentfiles_cli::prompt::ConfirmPolicy;
use agentfiles_cli::repo::{self, EphemeralRepo};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TestEnv {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    bare: PathBuf,
    remote: String,
}

impl TestEnv {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bare = tmp.path().join("remote.git");
        std::fs::create_dir_all(&home).unwrap();
        repo::run("git", &["init", "--bare", bare.to_str().unwrap()], None).unwrap();
        let remote = bare.to_str().unwrap().to_string();
        let env = Self {
            _tmp: tmp,
            home,
            bare,
            remote,
        };
        let ctx = env.ctx(ConfirmPolicy::AlwaysYes);
        setup_bind(&ctx, &env.remote, "main", false, OnExisting::Cancel).unwrap();
        env
    }

    fn ctx(&self, confirm: ConfirmPolicy) -> Context {
        Context {
            home: self.home.clone(),
            cwd: self.home.clone(),
            config_dir: self.home.join(".config/agentfiles"),
            confirm,
        }
    }

    fn run_bin(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_agentfiles"))
            .args(args)
            .env("HOME", &self.home)
            .current_dir(&self.home)
            .output()
            .unwrap()
    }

    fn remote_catalog(&self) -> McpCatalog {
        let repo = EphemeralRepo::clone_shallow(&self.remote, "main").unwrap();
        McpCatalog::load_or_default(&repo.dir.join("mcps.toml")).unwrap()
    }

    fn assert_no_persistent_local_cache(&self) {
        assert!(!self.home.join(".local/share/agentfiles").exists());
        assert!(!self.home.join(".local/state/agentfiles").exists());
    }
}

#[test]
fn add_library_only_and_install_on_demand_across_all_harnesses() {
    let env = TestEnv::new();
    let ctx = env.ctx(ConfirmPolicy::AlwaysYes);

    // Pre-populate sensitive / unmanaged harness fields to verify surgical patching.
    let claude_path = Harness::Claude.mcp_config_path(&env.home);
    std::fs::write(
        &claude_path,
        r#"{"machineID":"m-999","mcpServers":{"existing":{"command":"keep"}}}"#,
    )
    .unwrap();

    let codex_path = Harness::Codex.mcp_config_path(&env.home);
    std::fs::create_dir_all(codex_path.parent().unwrap()).unwrap();
    std::fs::write(
        &codex_path,
        r#"# Keep this comment
model = "gpt-5.4"

[mcp_servers.paseo]
url = "http://localhost:7777/mcp"

[mcp_servers.eupheme.tools.search]
approval_mode = "approve"
"#,
    )
    .unwrap();

    let agy_path = Harness::Antigravity.mcp_config_path(&env.home);
    std::fs::create_dir_all(agy_path.parent().unwrap()).unwrap();
    std::fs::write(
        &agy_path,
        r#"{"mcpServers":{"eupheme":{"serverUrl":"https://old.example/mcp","disabled":true}}}"#,
    )
    .unwrap();

    let oc_path = Harness::Opencode.mcp_config_path(&env.home);
    std::fs::create_dir_all(oc_path.parent().unwrap()).unwrap();
    std::fs::write(
        &oc_path,
        r#"{"plugins":["my-plugin"],"mcp":{"servers":{"eupheme":{"disabled":true}}}}"#,
    )
    .unwrap();

    // 1. Add to library only (no --to).
    mcp::add(
        &ctx,
        "eupheme",
        McpAddSpec {
            url: Some("https://eupheme.example/mcp".into()),
            env_headers: vec!["X-API-Key=EUPHEME_KEY".into()],
            bearer_token_env_var: Some("EUPHEME_BEARER".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Should be in remote catalog, not yet in Claude or Gemini.
    assert!(env.remote_catalog().mcps.contains_key("eupheme"));
    assert!(!Harness::Gemini.mcp_config_path(&env.home).exists());
    let claude_before: Value =
        serde_json::from_str(&std::fs::read_to_string(&claude_path).unwrap()).unwrap();
    assert!(claude_before["mcpServers"].get("eupheme").is_none());

    // 2. Duplicate without --force must fail.
    assert!(
        mcp::add(
            &ctx,
            "eupheme",
            McpAddSpec {
                url: Some("https://other.example/mcp".into()),
                ..Default::default()
            }
        )
        .is_err()
    );

    // 3. Install existing library MCP to all harnesses.
    mcp::add(
        &ctx,
        "eupheme",
        McpAddSpec {
            to: vec![McpTarget::All],
            ..Default::default()
        },
    )
    .unwrap();

    // Add stdio MCP directly with --to codex,opencode.
    mcp::add(
        &ctx,
        "ddg_search",
        McpAddSpec {
            command: vec!["uvx".into(), "ddg-mcp".into()],
            env_vars: vec!["HTTP_PROXY".into()],
            to: vec![McpTarget::Codex, McpTarget::Opencode],
            ..Default::default()
        },
    )
    .unwrap();

    // Verify Codex preservation.
    let codex_text = std::fs::read_to_string(&codex_path).unwrap();
    assert!(codex_text.contains("# Keep this comment"));
    assert!(codex_text.contains("[mcp_servers.paseo]"));
    assert!(codex_text.contains("[mcp_servers.eupheme.tools.search]"));
    assert!(codex_text.contains("env_http_headers"));
    assert!(codex_text.contains("X-API-Key = \"EUPHEME_KEY\""));
    assert!(codex_text.contains("bearer_token_env_var = \"EUPHEME_BEARER\""));
    assert!(codex_text.contains("[mcp_servers.ddg_search]"));

    // Verify Gemini uses httpUrl.
    let gemini_json: Value = serde_json::from_str(
        &std::fs::read_to_string(Harness::Gemini.mcp_config_path(&env.home)).unwrap(),
    )
    .unwrap();
    assert_eq!(
        gemini_json["mcpServers"]["eupheme"]["httpUrl"],
        "https://eupheme.example/mcp"
    );
    assert_eq!(
        gemini_json["mcpServers"]["eupheme"]["headers"]["X-API-Key"],
        "${EUPHEME_KEY}"
    );
    assert!(gemini_json["mcpServers"].get("ddg_search").is_none());

    // Verify OpenCode v2 structure + preservation.
    let oc_json: Value = serde_json::from_str(&std::fs::read_to_string(&oc_path).unwrap()).unwrap();
    assert_eq!(oc_json["plugins"][0], "my-plugin");
    assert_eq!(oc_json["mcp"]["servers"]["eupheme"]["disabled"], true);
    assert_eq!(oc_json["mcp"]["servers"]["eupheme"]["type"], "remote");
    assert_eq!(oc_json["mcp"]["servers"]["ddg_search"]["type"], "local");
    assert_eq!(
        oc_json["mcp"]["servers"]["ddg_search"]["command"],
        serde_json::json!(["uvx", "ddg-mcp"])
    );
    assert_eq!(
        oc_json["mcp"]["servers"]["ddg_search"]["environment"]["HTTP_PROXY"],
        "{env:HTTP_PROXY}"
    );

    // Verify Antigravity migrated serverUrl -> url and kept disabled.
    let agy_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&agy_path).unwrap()).unwrap();
    assert_eq!(agy_json["mcpServers"]["eupheme"]["disabled"], true);
    assert!(agy_json["mcpServers"]["eupheme"].get("serverUrl").is_none());
    assert_eq!(
        agy_json["mcpServers"]["eupheme"]["url"],
        "https://eupheme.example/mcp"
    );

    // 4. Verify `agentfiles mcp list` reports installed & drifted cleanly.
    let out = env.run_bin(&["mcp", "list"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("eupheme"), "{stdout}");
    assert!(stdout.contains("ddg_search"), "{stdout}");
    assert!(!stdout.contains("drifted"), "{stdout}");

    // Induce drift in Gemini and verify `list` catches it.
    let mut g = gemini_json.clone();
    g["mcpServers"]["eupheme"]["httpUrl"] = Value::String("https://changed.example/mcp".into());
    std::fs::write(
        Harness::Gemini.mcp_config_path(&env.home),
        serde_json::to_string_pretty(&g).unwrap(),
    )
    .unwrap();
    let out2 = env.run_bin(&["mcp", "list"]);
    assert!(out2.status.success());
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(stdout2.contains("gemini (drifted)"), "{stdout2}");

    env.assert_no_persistent_local_cache();
}

#[test]
fn remove_from_harness_and_library_confirmation() {
    let env = TestEnv::new();
    let ctx_yes = env.ctx(ConfirmPolicy::AlwaysYes);

    mcp::add(
        &ctx_yes,
        "context7",
        McpAddSpec {
            url: Some("https://mcp.context7.com/mcp".into()),
            to: vec![McpTarget::Codex, McpTarget::Claude],
            ..Default::default()
        },
    )
    .unwrap();

    // Add an unmanaged server to Claude so we confirm surgical removal.
    let claude_path = Harness::Claude.mcp_config_path(&env.home);
    let mut claude_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&claude_path).unwrap()).unwrap();
    claude_json["mcpServers"]["unmanaged"] = serde_json::json!({"command": "echo"});
    std::fs::write(
        &claude_path,
        serde_json::to_string_pretty(&claude_json).unwrap(),
    )
    .unwrap();

    // Remove from Claude only -> library and Codex stay intact.
    mcp::remove(&ctx_yes, "context7", vec![McpTarget::Claude]).unwrap();
    let claude_after: Value =
        serde_json::from_str(&std::fs::read_to_string(&claude_path).unwrap()).unwrap();
    assert!(claude_after["mcpServers"].get("context7").is_none());
    assert!(claude_after["mcpServers"].get("unmanaged").is_some());
    assert!(env.remote_catalog().mcps.contains_key("context7"));

    // Non-TTY interactive remove without --yes must refuse.
    let out_interactive = env.run_bin(&["mcp", "remove", "context7"]);
    assert!(!out_interactive.status.success());
    assert!(env.remote_catalog().mcps.contains_key("context7"));

    // Declining confirmation keeps remote entry.
    mcp::remove(&env.ctx(ConfirmPolicy::AlwaysNo), "context7", vec![]).unwrap();
    assert!(env.remote_catalog().mcps.contains_key("context7"));

    // Confirming with --yes deletes from remote library, leaves Codex untouched.
    let out_yes = env.run_bin(&["mcp", "remove", "context7", "--yes"]);
    assert!(out_yes.status.success(), "{out_yes:?}");
    let stdout = String::from_utf8_lossy(&out_yes.stdout);
    assert!(stdout.contains("codex"), "{stdout}");
    assert!(!env.remote_catalog().mcps.contains_key("context7"));
    assert!(
        std::fs::read_to_string(Harness::Codex.mcp_config_path(&env.home))
            .unwrap()
            .contains("[mcp_servers.context7]")
    );

    env.assert_no_persistent_local_cache();
}

#[test]
fn import_normalizes_env_refs_and_skips_literal_secrets() {
    let env = TestEnv::new();
    let ctx = env.ctx(ConfirmPolicy::AlwaysYes);

    let codex_path = Harness::Codex.mcp_config_path(&env.home);
    std::fs::create_dir_all(codex_path.parent().unwrap()).unwrap();
    std::fs::write(
        &codex_path,
        r#"
[mcp_servers.safe_remote]
url = "https://safe.example/mcp"
bearer_token_env_var = "SAFE_TOKEN"

[mcp_servers.safe_remote.env_http_headers]
"X-API-Key" = "SAFE_KEY"

[mcp_servers.leaky_remote]
url = "https://leaky.example/mcp"

[mcp_servers.leaky_remote.http_headers]
Authorization = "Bearer hardcoded-secret-token"

[mcp_servers.leaky_stdio]
command = "node"
args = ["srv.js"]

[mcp_servers.leaky_stdio.env]
API_TOKEN = "plain-text-secret"
"#,
    )
    .unwrap();

    mcp::import(&ctx, Harness::Codex, false).unwrap();
    let catalog = env.remote_catalog();
    assert_eq!(
        catalog.mcps.get("safe_remote"),
        Some(&McpServer::Remote {
            url: "https://safe.example/mcp".into(),
            headers: BTreeMap::new(),
            env_headers: BTreeMap::from([("X-API-Key".into(), "SAFE_KEY".into())]),
            bearer_token_env_var: Some("SAFE_TOKEN".into()),
        })
    );
    assert!(!catalog.mcps.contains_key("leaky_remote"));
    assert!(!catalog.mcps.contains_key("leaky_stdio"));
    assert!(LocalConfig::load(&env.home.join(".config/agentfiles/config.json")).is_ok());
    let _ = Path::new(&env.bare);
    env.assert_no_persistent_local_cache();
}
