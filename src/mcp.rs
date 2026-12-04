use crate::commands::Context;
use crate::config::{McpCatalog, McpServer};
use crate::fs_util;
use crate::harness::{Harness, McpTarget, resolve_mcp_targets};
use crate::prompt;
use crate::repo::{self, EphemeralRepo};
use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use toml_edit::{Array, DocumentMut, Item, Table, value};

#[derive(Debug, Clone, Default)]
pub struct McpAddSpec {
    pub url: Option<String>,
    pub command: Vec<String>,
    pub env: Vec<String>,
    pub env_vars: Vec<String>,
    pub headers: Vec<String>,
    pub env_headers: Vec<String>,
    pub bearer_token_env_var: Option<String>,
    pub to: Vec<McpTarget>,
    pub force: bool,
}

impl McpAddSpec {
    fn has_definition(&self) -> bool {
        self.url.is_some() || !self.command.is_empty()
    }

    fn has_transport_options(&self) -> bool {
        !self.env.is_empty()
            || !self.env_vars.is_empty()
            || !self.headers.is_empty()
            || !self.env_headers.is_empty()
            || self.bearer_token_env_var.is_some()
    }
}

pub fn add(ctx: &Context, name: &str, spec: McpAddSpec) -> Result<()> {
    fs_util::validate_name(name, "MCP")?;

    if spec.url.is_some() && !spec.command.is_empty() {
        bail!("cannot specify both --url and a stdio command");
    }

    let local = ctx.load()?;

    if spec.has_definition() {
        let server = build_server(&spec)?;
        let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
        let catalog_path = repo.dir.join("mcps.toml");
        let mut catalog = McpCatalog::load_or_default(&catalog_path)?;

        let existed = catalog.mcps.contains_key(name);
        if existed && !spec.force {
            bail!(
                "MCP '{name}' already exists in {}; pass --force to overwrite",
                local.remote
            );
        }
        catalog.mcps.insert(name.to_string(), server.clone());
        catalog.save(&catalog_path)?;

        let msg = if existed {
            format!("update mcp {name}")
        } else {
            format!("add mcp {name}")
        };
        if repo.commit_and_push(&["mcps.toml"], &msg, repo::owner_from_slug(&local.remote))? {
            if existed {
                println!("updated {name} in {}", local.remote);
            } else {
                println!("added {name} to {}", local.remote);
            }
        } else {
            println!("{name} unchanged in {}", local.remote);
        }

        if !spec.to.is_empty() {
            install_to_targets(&ctx.home, name, &server, &spec.to)?;
        }
        return Ok(());
    }

    if spec.has_transport_options() {
        bail!(
            "--env, --env-var, --header, --env-header, and --bearer-token-env-var require --url or `-- <command...>`"
        );
    }
    if spec.to.is_empty() {
        bail!(
            "specify --to <harness,...> to install '{name}' from {}, or provide --url / `-- <command...>` to add it to the library",
            local.remote
        );
    }

    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let catalog = McpCatalog::load_or_default(&repo.dir.join("mcps.toml"))?;
    let server = catalog.mcps.get(name).with_context(|| {
        format!(
            "MCP '{name}' not found in {} — add it first with --url or `-- <command...>`",
            local.remote
        )
    })?;
    install_to_targets(&ctx.home, name, server, &spec.to)
}

pub fn list(ctx: &Context) -> Result<()> {
    let local = ctx.load()?;
    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let catalog = McpCatalog::load_or_default(&repo.dir.join("mcps.toml"))?;

    if catalog.mcps.is_empty() {
        println!("no MCPs in {}", local.remote);
        return Ok(());
    }

    for (name, server) in &catalog.mcps {
        let summary = describe_server(server);
        let mut installed = Vec::new();
        for harness in Harness::ALL {
            match read_harness_mcp(&ctx.home, harness, name)? {
                Some(ReadServer::Parsed(local_server)) => {
                    if &local_server == server {
                        installed.push(harness.as_str().to_string());
                    } else {
                        installed.push(format!("{} (drifted)", harness.as_str()));
                    }
                }
                Some(ReadServer::Unsupported(_)) => {
                    installed.push(format!("{} (drifted)", harness.as_str()));
                }
                None => {}
            }
        }
        let target_col = if installed.is_empty() {
            "not installed".to_string()
        } else {
            installed.join(", ")
        };
        println!("{name:<22} {summary:<40} [{target_col}]");
    }
    Ok(())
}

pub fn remove(ctx: &Context, name: &str, from: Vec<McpTarget>) -> Result<()> {
    fs_util::validate_name(name, "MCP")?;

    if !from.is_empty() {
        let harnesses = resolve_mcp_targets(&from);
        let mut removed_any = false;
        for harness in harnesses {
            if remove_harness_mcp(&ctx.home, harness, name)? {
                println!(
                    "removed {name} from {harness} ({})",
                    harness.mcp_config_path(&ctx.home).display()
                );
                removed_any = true;
            } else {
                println!("{name}: not installed in {harness}");
            }
        }
        if !removed_any {
            bail!("MCP '{name}' was not installed in any requested harness");
        }
        return Ok(());
    }

    let local = ctx.load()?;
    let ok = prompt::confirm(
        ctx.confirm,
        &format!(
            "Remove MCP '{name}' from the remote library ({})? Local harness installations will not be removed.",
            local.remote
        ),
    )?;
    if !ok {
        println!("cancelled");
        return Ok(());
    }

    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let catalog_path = repo.dir.join("mcps.toml");
    let mut catalog = McpCatalog::load_or_default(&catalog_path)?;
    if catalog.mcps.remove(name).is_none() {
        bail!("MCP '{name}' not found in {}", local.remote);
    }
    catalog.save(&catalog_path)?;
    repo.commit_and_push(
        &["mcps.toml"],
        &format!("remove mcp {name}"),
        repo::owner_from_slug(&local.remote),
    )?;
    println!("removed {name} from {}", local.remote);

    let still_installed = installed_harnesses(&ctx.home, name)?;
    if !still_installed.is_empty() {
        let names: Vec<_> = still_installed.iter().map(|h| h.as_str()).collect();
        println!(
            "note: {name} is still installed locally in: {}",
            names.join(", ")
        );
    }
    Ok(())
}

pub fn import(ctx: &Context, harness: Harness, force: bool) -> Result<()> {
    let local = ctx.load()?;
    let path = harness.mcp_config_path(&ctx.home);
    if !path.exists() {
        bail!("no MCP config found for {harness} at {}", path.display());
    }

    let entries = read_all_harness_mcps(&ctx.home, harness)?;
    if entries.is_empty() {
        println!("no MCPs found in {harness}");
        return Ok(());
    }

    let repo = EphemeralRepo::clone_shallow(&local.remote, &local.branch)?;
    let catalog_path = repo.dir.join("mcps.toml");
    let mut catalog = McpCatalog::load_or_default(&catalog_path)?;

    let mut imported = Vec::new();
    let mut overwritten = Vec::new();
    let mut skipped_existing = Vec::new();
    let mut skipped_secret = 0usize;

    for (name, outcome) in entries {
        if let Err(err) = fs_util::validate_name(&name, "MCP") {
            eprintln!("warning: skipping invalid MCP name '{name}': {err:#}");
            continue;
        }
        match outcome {
            ReadServer::Unsupported(reason) => {
                eprintln!("warning: skipping '{name}' from {harness}: {reason}");
                skipped_secret += 1;
            }
            ReadServer::Parsed(server) => {
                if catalog.mcps.contains_key(&name) {
                    if force {
                        catalog.mcps.insert(name.clone(), server);
                        overwritten.push(name);
                    } else {
                        skipped_existing.push(name);
                    }
                } else {
                    catalog.mcps.insert(name.clone(), server);
                    imported.push(name);
                }
            }
        }
    }

    if imported.is_empty() && overwritten.is_empty() {
        if !skipped_existing.is_empty() {
            println!(
                "all {} MCP(s) already in {} (pass --force to overwrite)",
                skipped_existing.len(),
                local.remote
            );
        } else if skipped_secret > 0 {
            println!("no safe MCPs imported");
        }
        return Ok(());
    }

    catalog.save(&catalog_path)?;
    repo.commit_and_push(
        &["mcps.toml"],
        &format!("import mcps from {harness}"),
        repo::owner_from_slug(&local.remote),
    )?;

    if !imported.is_empty() {
        println!("imported from {harness}: {}", imported.join(", "));
    }
    if !overwritten.is_empty() {
        println!("overwrote from {harness}: {}", overwritten.join(", "));
    }
    if !skipped_existing.is_empty() {
        println!(
            "skipped existing (use --force to overwrite): {}",
            skipped_existing.join(", ")
        );
    }
    Ok(())
}

fn install_to_targets(
    home: &Path,
    name: &str,
    server: &McpServer,
    targets: &[McpTarget],
) -> Result<()> {
    for harness in resolve_mcp_targets(targets) {
        write_harness_mcp(home, harness, name, server)?;
        println!(
            "installed {name} -> {harness} ({})",
            harness.mcp_config_path(home).display()
        );
    }
    Ok(())
}

fn installed_harnesses(home: &Path, name: &str) -> Result<Vec<Harness>> {
    let mut found = Vec::new();
    for harness in Harness::ALL {
        if read_harness_mcp(home, harness, name)?.is_some() {
            found.push(harness);
        }
    }
    Ok(found)
}

fn describe_server(server: &McpServer) -> String {
    match server {
        McpServer::Stdio { command, args, .. } => {
            if args.is_empty() {
                format!("stdio: {command}")
            } else {
                format!("stdio: {command} {}", args.join(" "))
            }
        }
        McpServer::Remote { url, .. } => format!("remote: {url}"),
    }
}

fn build_server(spec: &McpAddSpec) -> Result<McpServer> {
    if let Some(url) = &spec.url {
        if !spec.env.is_empty() || !spec.env_vars.is_empty() {
            bail!("--env and --env-var are only supported for stdio MCP servers");
        }
        let headers = parse_kv_pairs(&spec.headers, "header")?;
        let env_headers = parse_kv_pairs(&spec.env_headers, "env-header")?;
        if let Some(var) = &spec.bearer_token_env_var {
            validate_env_var(var)?;
        }
        for var in env_headers.values() {
            validate_env_var(var)?;
        }
        if spec.bearer_token_env_var.is_some()
            && (headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("authorization"))
                || env_headers
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case("authorization")))
        {
            bail!("cannot combine --bearer-token-env-var with an Authorization header");
        }
        for k in headers.keys() {
            if env_headers.contains_key(k) {
                bail!("duplicate header '{k}' in --header and --env-header");
            }
        }
        return Ok(McpServer::Remote {
            url: url.clone(),
            headers,
            env_headers,
            bearer_token_env_var: spec.bearer_token_env_var.clone(),
        });
    }

    if !spec.headers.is_empty()
        || !spec.env_headers.is_empty()
        || spec.bearer_token_env_var.is_some()
    {
        bail!("--header, --env-header, and --bearer-token-env-var are only supported with --url");
    }

    let (cmd, rest) = spec
        .command
        .split_first()
        .context("stdio MCP requires a command")?;
    let env = parse_kv_pairs(&spec.env, "env")?;
    let mut env_vars = BTreeSet::new();
    for var in &spec.env_vars {
        validate_env_var(var)?;
        if env.contains_key(var) {
            bail!("'{var}' cannot appear in both --env and --env-var");
        }
        env_vars.insert(var.clone());
    }
    Ok(McpServer::Stdio {
        command: cmd.clone(),
        args: rest.to_vec(),
        env,
        env_vars: env_vars.into_iter().collect(),
    })
}

fn parse_kv_pairs(pairs: &[String], flag: &str) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for raw in pairs {
        let (k, v) = raw
            .split_once('=')
            .with_context(|| format!("--{flag} expects KEY=VALUE, got '{raw}'"))?;
        let k = k.trim();
        if k.is_empty() {
            bail!("--{flag} key cannot be empty in '{raw}'");
        }
        map.insert(k.to_string(), v.to_string());
    }
    Ok(map)
}

fn validate_env_var(var: &str) -> Result<()> {
    let mut chars = var.chars();
    let Some(first) = chars.next() else {
        bail!("environment variable name cannot be empty");
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        bail!("invalid environment variable name '{var}'");
    }
    Ok(())
}

fn is_valid_env_var(var: &str) -> bool {
    validate_env_var(var).is_ok()
}

fn parse_env_ref(val: &str, open_code: bool) -> Option<&str> {
    let inner = if open_code {
        val.strip_prefix("{env:")?.strip_suffix('}')?
    } else {
        val.strip_prefix("${")?.strip_suffix('}')?
    };
    is_valid_env_var(inner).then_some(inner)
}

fn parse_bearer_env_ref(val: &str, open_code: bool) -> Option<&str> {
    let rest = val
        .strip_prefix("Bearer ")
        .or_else(|| val.strip_prefix("bearer "))?;
    parse_env_ref(rest.trim(), open_code)
}

fn looks_like_secret_header(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower == "authorization"
        || lower == "x-api-key"
        || lower == "api-key"
        || lower == "x-auth-token"
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("key")
}

fn looks_like_secret_env(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.contains("KEY")
        || upper.contains("TOKEN")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
}

enum ReadServer {
    Parsed(McpServer),
    Unsupported(String),
}

fn read_harness_mcp(home: &Path, harness: Harness, name: &str) -> Result<Option<ReadServer>> {
    let mut all = read_all_harness_mcps(home, harness)?;
    Ok(all.remove(name))
}

fn read_all_harness_mcps(home: &Path, harness: Harness) -> Result<BTreeMap<String, ReadServer>> {
    let path = harness.mcp_config_path(home);
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }

    match harness {
        Harness::Codex => read_codex_mcps(&path, &text),
        Harness::Opencode => read_json_mcps(&path, &text, harness),
        Harness::Claude | Harness::Antigravity | Harness::Gemini => {
            read_json_mcps(&path, &text, harness)
        }
    }
}

fn read_codex_mcps(path: &Path, text: &str) -> Result<BTreeMap<String, ReadServer>> {
    let parsed: toml::Value =
        toml::from_str(text).with_context(|| format!("parsing {}", path.display()))?;
    let mut out = BTreeMap::new();
    let Some(servers) = parsed.get("mcp_servers").and_then(|v| v.as_table()) else {
        return Ok(out);
    };

    for (name, val) in servers {
        let Some(tbl) = val.as_table() else {
            out.insert(
                name.clone(),
                ReadServer::Unsupported("entry is not a TOML table".into()),
            );
            continue;
        };
        out.insert(name.clone(), parse_codex_table(tbl));
    }
    Ok(out)
}

fn parse_codex_table(tbl: &toml::map::Map<String, toml::Value>) -> ReadServer {
    if let Some(cmd) = tbl.get("command").and_then(|v| v.as_str()) {
        let args = match tbl.get("args") {
            Some(v) => match toml_string_array(v) {
                Ok(a) => a,
                Err(msg) => return ReadServer::Unsupported(msg),
            },
            None => Vec::new(),
        };
        let env = match tbl.get("env") {
            Some(v) => match toml_string_map(v) {
                Ok(m) => m,
                Err(msg) => return ReadServer::Unsupported(msg),
            },
            None => BTreeMap::new(),
        };
        let mut env_vars = match tbl.get("env_vars") {
            Some(v) => match toml_string_array(v) {
                Ok(a) => a,
                Err(msg) => return ReadServer::Unsupported(msg),
            },
            None => Vec::new(),
        };
        env_vars.sort();
        env_vars.dedup();
        for k in env.keys() {
            if looks_like_secret_env(k) {
                return ReadServer::Unsupported(format!(
                    "contains literal secret env '{k}'; re-add with `--env-var {k}`"
                ));
            }
        }
        return ReadServer::Parsed(McpServer::Stdio {
            command: cmd.to_string(),
            args,
            env,
            env_vars,
        });
    }

    if let Some(url) = tbl.get("url").and_then(|v| v.as_str()) {
        if tbl.contains_key("bearer_token") {
            return ReadServer::Unsupported(
                "contains literal bearer_token; re-add with --bearer-token-env-var".into(),
            );
        }
        let headers = match tbl.get("http_headers") {
            Some(v) => match toml_string_map(v) {
                Ok(m) => m,
                Err(msg) => return ReadServer::Unsupported(msg),
            },
            None => BTreeMap::new(),
        };
        for k in headers.keys() {
            if looks_like_secret_header(k) {
                return ReadServer::Unsupported(format!(
                    "contains literal secret header '{k}'; re-add with --env-header or --bearer-token-env-var"
                ));
            }
        }
        let env_headers = match tbl.get("env_http_headers") {
            Some(v) => match toml_string_map(v) {
                Ok(m) => m,
                Err(msg) => return ReadServer::Unsupported(msg),
            },
            None => BTreeMap::new(),
        };
        let bearer_token_env_var = tbl
            .get("bearer_token_env_var")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        return ReadServer::Parsed(McpServer::Remote {
            url: url.to_string(),
            headers,
            env_headers,
            bearer_token_env_var,
        });
    }

    ReadServer::Unsupported("missing command or url".into())
}

fn toml_string_array(val: &toml::Value) -> std::result::Result<Vec<String>, String> {
    let arr = val
        .as_array()
        .ok_or_else(|| "expected string array".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| "expected string in array".to_string())?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn toml_string_map(val: &toml::Value) -> std::result::Result<BTreeMap<String, String>, String> {
    let tbl = val
        .as_table()
        .ok_or_else(|| "expected string table".to_string())?;
    let mut out = BTreeMap::new();
    for (k, v) in tbl {
        let s = v
            .as_str()
            .ok_or_else(|| format!("expected string value for '{k}'"))?;
        out.insert(k.clone(), s.to_string());
    }
    Ok(out)
}

fn read_json_mcps(
    path: &Path,
    text: &str,
    harness: Harness,
) -> Result<BTreeMap<String, ReadServer>> {
    let parsed: Value =
        serde_json::from_str(text).with_context(|| format!("parsing {}", path.display()))?;
    let mut out = BTreeMap::new();

    let servers_opt = match harness {
        Harness::Opencode => parsed
            .get("mcp")
            .and_then(|v| v.get("servers"))
            .and_then(|v| v.as_object()),
        Harness::Claude | Harness::Antigravity | Harness::Gemini => {
            parsed.get("mcpServers").and_then(|v| v.as_object())
        }
        Harness::Codex => unreachable!(),
    };

    let Some(servers) = servers_opt else {
        return Ok(out);
    };

    for (name, val) in servers {
        let Some(obj) = val.as_object() else {
            out.insert(
                name.clone(),
                ReadServer::Unsupported("entry is not a JSON object".into()),
            );
            continue;
        };
        out.insert(name.clone(), parse_json_server(obj, harness));
    }
    Ok(out)
}

fn parse_json_server(obj: &Map<String, Value>, harness: Harness) -> ReadServer {
    let open_code = matches!(harness, Harness::Opencode);

    if open_code {
        let kind = obj.get("type").and_then(|v| v.as_str());
        if kind == Some("local") || obj.get("command").and_then(|v| v.as_array()).is_some() {
            let Some(arr) = obj.get("command").and_then(|v| v.as_array()) else {
                return ReadServer::Unsupported(
                    "OpenCode local server missing command array".into(),
                );
            };
            let mut cmd_parts = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return ReadServer::Unsupported("non-string item in command array".into());
                };
                cmd_parts.push(s.to_string());
            }
            let Some((cmd, args)) = cmd_parts.split_first() else {
                return ReadServer::Unsupported("empty command array".into());
            };
            let env_obj = obj.get("environment");
            return parse_json_env_into_stdio(cmd, args, env_obj, true);
        }
        if kind == Some("remote") || obj.get("url").and_then(|v| v.as_str()).is_some() {
            let Some(url) = obj.get("url").and_then(|v| v.as_str()) else {
                return ReadServer::Unsupported("OpenCode remote server missing url".into());
            };
            return parse_json_headers_into_remote(url, obj.get("headers"), true);
        }
        return ReadServer::Unsupported("unknown OpenCode MCP format".into());
    }

    if let Some(cmd) = obj.get("command").and_then(|v| v.as_str()) {
        let args = match obj.get("args") {
            Some(v) => match json_string_array(v) {
                Ok(a) => a,
                Err(msg) => return ReadServer::Unsupported(msg),
            },
            None => Vec::new(),
        };
        return parse_json_env_into_stdio(cmd, &args, obj.get("env"), false);
    }

    let url_opt = match harness {
        Harness::Gemini => obj
            .get("httpUrl")
            .or_else(|| obj.get("url"))
            .and_then(|v| v.as_str()),
        Harness::Antigravity => obj
            .get("url")
            .or_else(|| obj.get("serverUrl"))
            .and_then(|v| v.as_str()),
        Harness::Claude => obj.get("url").and_then(|v| v.as_str()),
        Harness::Codex | Harness::Opencode => unreachable!(),
    };
    if let Some(url) = url_opt {
        return parse_json_headers_into_remote(url, obj.get("headers"), false);
    }

    ReadServer::Unsupported("missing command or url".into())
}

fn parse_json_env_into_stdio(
    cmd: &str,
    args: &[String],
    env_val: Option<&Value>,
    open_code: bool,
) -> ReadServer {
    let mut env = BTreeMap::new();
    let mut env_vars = BTreeSet::new();

    if let Some(val) = env_val {
        let map = match json_string_map(val) {
            Ok(m) => m,
            Err(msg) => return ReadServer::Unsupported(msg),
        };
        for (k, v) in map {
            if let Some(var) = parse_env_ref(&v, open_code)
                && var == k
            {
                env_vars.insert(var.to_string());
                continue;
            }
            if looks_like_secret_env(&k) {
                return ReadServer::Unsupported(format!(
                    "contains literal secret env '{k}'; re-add with `--env-var {k}`"
                ));
            }
            env.insert(k, v);
        }
    }

    ReadServer::Parsed(McpServer::Stdio {
        command: cmd.to_string(),
        args: args.to_vec(),
        env,
        env_vars: env_vars.into_iter().collect(),
    })
}

fn parse_json_headers_into_remote(
    url: &str,
    headers_val: Option<&Value>,
    open_code: bool,
) -> ReadServer {
    let mut headers = BTreeMap::new();
    let mut env_headers = BTreeMap::new();
    let mut bearer_token_env_var = None;

    if let Some(val) = headers_val {
        let map = match json_string_map(val) {
            Ok(m) => m,
            Err(msg) => return ReadServer::Unsupported(msg),
        };
        for (k, v) in map {
            if k.eq_ignore_ascii_case("authorization")
                && let Some(var) = parse_bearer_env_ref(&v, open_code)
            {
                bearer_token_env_var = Some(var.to_string());
                continue;
            }
            if let Some(var) = parse_env_ref(&v, open_code) {
                env_headers.insert(k, var.to_string());
                continue;
            }
            if looks_like_secret_header(&k) {
                return ReadServer::Unsupported(format!(
                    "contains literal secret header '{k}'; re-add with --env-header or --bearer-token-env-var"
                ));
            }
            headers.insert(k, v);
        }
    }

    ReadServer::Parsed(McpServer::Remote {
        url: url.to_string(),
        headers,
        env_headers,
        bearer_token_env_var,
    })
}

fn json_string_array(val: &Value) -> std::result::Result<Vec<String>, String> {
    let arr = val
        .as_array()
        .ok_or_else(|| "expected string array".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| "expected string in array".to_string())?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn json_string_map(val: &Value) -> std::result::Result<BTreeMap<String, String>, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "expected string map".to_string())?;
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let s = v
            .as_str()
            .ok_or_else(|| format!("expected string value for '{k}'"))?;
        out.insert(k.clone(), s.to_string());
    }
    Ok(out)
}

fn write_harness_mcp(home: &Path, harness: Harness, name: &str, server: &McpServer) -> Result<()> {
    let path = harness.mcp_config_path(home);
    match harness {
        Harness::Codex => write_codex_mcp(&path, name, server),
        Harness::Opencode | Harness::Claude | Harness::Antigravity | Harness::Gemini => {
            write_json_mcp(&path, harness, name, server)
        }
    }
}

fn remove_harness_mcp(home: &Path, harness: Harness, name: &str) -> Result<bool> {
    let path = harness.mcp_config_path(home);
    if !path.exists() {
        return Ok(false);
    }
    match harness {
        Harness::Codex => remove_codex_mcp(&path, name),
        Harness::Opencode | Harness::Claude | Harness::Antigravity | Harness::Gemini => {
            remove_json_mcp(&path, harness, name)
        }
    }
}

fn write_codex_mcp(path: &Path, name: &str, server: &McpServer) -> Result<()> {
    let text = if path.exists() {
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?
    } else {
        String::new()
    };
    let mut doc: DocumentMut = text
        .parse()
        .with_context(|| format!("parsing {}", path.display()))?;

    let mcp_servers_item = doc.entry("mcp_servers").or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let mcp_servers = mcp_servers_item
        .as_table_mut()
        .context("expected [mcp_servers] to be a TOML table")?;

    if !mcp_servers.contains_key(name) {
        mcp_servers.insert(name, Item::Table(Table::new()));
    } else if let Some(inline) = mcp_servers.get(name).and_then(|i| i.as_inline_table()) {
        let tbl = inline.clone().into_table();
        mcp_servers.insert(name, Item::Table(tbl));
    }

    let tbl = mcp_servers
        .get_mut(name)
        .and_then(|i| i.as_table_mut())
        .with_context(|| format!("expected [mcp_servers.{name}] to be a TOML table"))?;

    for managed_key in [
        "command",
        "args",
        "env",
        "env_vars",
        "url",
        "http_headers",
        "env_http_headers",
        "bearer_token_env_var",
    ] {
        tbl.remove(managed_key);
    }

    match server {
        McpServer::Stdio {
            command,
            args,
            env,
            env_vars,
        } => {
            tbl.insert("command", value(command.as_str()));
            if !args.is_empty() {
                let mut arr = Array::new();
                for arg in args {
                    arr.push(arg.as_str());
                }
                tbl.insert("args", Item::Value(toml_edit::Value::Array(arr)));
            }
            if !env.is_empty() {
                let mut sub = Table::new();
                for (k, v) in env {
                    sub.insert(k, value(v.as_str()));
                }
                tbl.insert("env", Item::Table(sub));
            }
            if !env_vars.is_empty() {
                let mut arr = Array::new();
                for var in env_vars {
                    arr.push(var.as_str());
                }
                tbl.insert("env_vars", Item::Value(toml_edit::Value::Array(arr)));
            }
        }
        McpServer::Remote {
            url,
            headers,
            env_headers,
            bearer_token_env_var,
        } => {
            tbl.insert("url", value(url.as_str()));
            if let Some(var) = bearer_token_env_var {
                tbl.insert("bearer_token_env_var", value(var.as_str()));
            }
            if !headers.is_empty() {
                let mut sub = Table::new();
                for (k, v) in headers {
                    sub.insert(k, value(v.as_str()));
                }
                tbl.insert("http_headers", Item::Table(sub));
            }
            if !env_headers.is_empty() {
                let mut sub = Table::new();
                for (k, var) in env_headers {
                    sub.insert(k, value(var.as_str()));
                }
                tbl.insert("env_http_headers", Item::Table(sub));
            }
        }
    }

    fs_util::write_atomic(path, doc.to_string().as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

fn remove_codex_mcp(path: &Path, name: &str) -> Result<bool> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(false);
    }
    let mut doc: DocumentMut = text
        .parse()
        .with_context(|| format!("parsing {}", path.display()))?;
    let Some(servers) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) else {
        return Ok(false);
    };
    if servers.remove(name).is_none() {
        return Ok(false);
    }
    fs_util::write_atomic(path, doc.to_string().as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

fn load_json_root(path: &Path) -> Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => bail!("expected JSON object in {}", path.display()),
    }
}

fn json_servers_map_mut<'a>(
    root: &'a mut Map<String, Value>,
    harness: Harness,
    path: &Path,
) -> Result<&'a mut Map<String, Value>> {
    match harness {
        Harness::Opencode => {
            let mcp_val = root
                .entry("mcp")
                .or_insert_with(|| Value::Object(Map::new()));
            let mcp_obj = mcp_val
                .as_object_mut()
                .with_context(|| format!("expected 'mcp' to be an object in {}", path.display()))?;
            let servers_val = mcp_obj
                .entry("servers")
                .or_insert_with(|| Value::Object(Map::new()));
            servers_val.as_object_mut().with_context(|| {
                format!(
                    "expected 'mcp.servers' to be an object in {}",
                    path.display()
                )
            })
        }
        Harness::Claude | Harness::Antigravity | Harness::Gemini => {
            let servers_val = root
                .entry("mcpServers")
                .or_insert_with(|| Value::Object(Map::new()));
            servers_val.as_object_mut().with_context(|| {
                format!(
                    "expected 'mcpServers' to be an object in {}",
                    path.display()
                )
            })
        }
        Harness::Codex => unreachable!(),
    }
}

fn write_json_mcp(path: &Path, harness: Harness, name: &str, server: &McpServer) -> Result<()> {
    let mut root = load_json_root(path)?;
    let servers = json_servers_map_mut(&mut root, harness, path)?;

    let mut entry = match servers.get(name) {
        Some(Value::Object(existing)) => existing.clone(),
        _ => Map::new(),
    };

    for managed_key in [
        "type",
        "command",
        "args",
        "env",
        "environment",
        "url",
        "httpUrl",
        "serverUrl",
        "headers",
    ] {
        entry.remove(managed_key);
    }

    let open_code = matches!(harness, Harness::Opencode);
    match server {
        McpServer::Stdio {
            command,
            args,
            env,
            env_vars,
        } => {
            let mut rendered_env = Map::new();
            for (k, v) in env {
                rendered_env.insert(k.clone(), Value::String(v.clone()));
            }
            for var in env_vars {
                let expr = if open_code {
                    format!("{{env:{var}}}")
                } else {
                    format!("${{{var}}}")
                };
                rendered_env.insert(var.clone(), Value::String(expr));
            }

            if open_code {
                entry.insert("type".into(), Value::String("local".into()));
                let mut cmd_arr = Vec::with_capacity(1 + args.len());
                cmd_arr.push(Value::String(command.clone()));
                for arg in args {
                    cmd_arr.push(Value::String(arg.clone()));
                }
                entry.insert("command".into(), Value::Array(cmd_arr));
                if !rendered_env.is_empty() {
                    entry.insert("environment".into(), Value::Object(rendered_env));
                }
            } else {
                if matches!(harness, Harness::Claude) {
                    entry.insert("type".into(), Value::String("stdio".into()));
                }
                entry.insert("command".into(), Value::String(command.clone()));
                if !args.is_empty() {
                    entry.insert(
                        "args".into(),
                        Value::Array(args.iter().map(|s| Value::String(s.clone())).collect()),
                    );
                }
                if !rendered_env.is_empty() {
                    entry.insert("env".into(), Value::Object(rendered_env));
                }
            }
        }
        McpServer::Remote {
            url,
            headers,
            env_headers,
            bearer_token_env_var,
        } => {
            let mut rendered_headers = Map::new();
            for (k, v) in headers {
                rendered_headers.insert(k.clone(), Value::String(v.clone()));
            }
            for (k, var) in env_headers {
                let expr = if open_code {
                    format!("{{env:{var}}}")
                } else {
                    format!("${{{var}}}")
                };
                rendered_headers.insert(k.clone(), Value::String(expr));
            }
            if let Some(var) = bearer_token_env_var {
                let expr = if open_code {
                    format!("Bearer {{env:{var}}}")
                } else {
                    format!("Bearer ${{{var}}}")
                };
                rendered_headers.insert("Authorization".into(), Value::String(expr));
            }

            match harness {
                Harness::Opencode => {
                    entry.insert("type".into(), Value::String("remote".into()));
                    entry.insert("url".into(), Value::String(url.clone()));
                }
                Harness::Claude => {
                    entry.insert("type".into(), Value::String("http".into()));
                    entry.insert("url".into(), Value::String(url.clone()));
                }
                Harness::Antigravity => {
                    entry.insert("url".into(), Value::String(url.clone()));
                }
                Harness::Gemini => {
                    entry.insert("httpUrl".into(), Value::String(url.clone()));
                }
                Harness::Codex => unreachable!(),
            }
            if !rendered_headers.is_empty() {
                entry.insert("headers".into(), Value::Object(rendered_headers));
            }
        }
    }

    servers.insert(name.to_string(), Value::Object(entry));
    let text = serde_json::to_string_pretty(&Value::Object(root))
        .context("serializing harness MCP config")?;
    fs_util::write_atomic(path, format!("{text}\n").as_bytes())
        .with_context(|| format!("writing {}", path.display()))
}

fn remove_json_mcp(path: &Path, harness: Harness, name: &str) -> Result<bool> {
    let mut root = load_json_root(path)?;
    let removed = match harness {
        Harness::Opencode => root
            .get_mut("mcp")
            .and_then(|v| v.as_object_mut())
            .and_then(|mcp| mcp.get_mut("servers"))
            .and_then(|v| v.as_object_mut())
            .and_then(|servers| servers.remove(name))
            .is_some(),
        Harness::Claude | Harness::Antigravity | Harness::Gemini => root
            .get_mut("mcpServers")
            .and_then(|v| v.as_object_mut())
            .and_then(|servers| servers.remove(name))
            .is_some(),
        Harness::Codex => unreachable!(),
    };
    if !removed {
        return Ok(false);
    }
    let text = serde_json::to_string_pretty(&Value::Object(root))
        .context("serializing harness MCP config")?;
    fs_util::write_atomic(path, format!("{text}\n").as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_patch_preserves_comments_and_unmanaged_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let codex_path = Harness::Codex.mcp_config_path(home);
        std::fs::create_dir_all(codex_path.parent().unwrap()).unwrap();
        std::fs::write(
            &codex_path,
            r#"# User comment
model = "gpt-5.4"

[mcp_servers.paseo]
url = "http://localhost:9999/mcp"

[mcp_servers.ddg_search]
url = "https://stale.example/mcp"

[mcp_servers.ddg_search.tools.search]
approval_mode = "approve"
"#,
        )
        .unwrap();

        let server = McpServer::Stdio {
            command: "uvx".into(),
            args: vec!["ddg-mcp".into()],
            env: BTreeMap::new(),
            env_vars: vec!["HTTP_PROXY".into()],
        };
        write_harness_mcp(home, Harness::Codex, "ddg_search", &server).unwrap();

        let updated = std::fs::read_to_string(&codex_path).unwrap();
        assert!(updated.contains("# User comment"));
        assert!(updated.contains("model = \"gpt-5.4\""));
        assert!(updated.contains("[mcp_servers.paseo]"));
        assert!(updated.contains("[mcp_servers.ddg_search.tools.search]"));
        assert!(updated.contains("approval_mode = \"approve\""));
        assert!(!updated.contains("https://stale.example/mcp"));

        let Some(ReadServer::Parsed(read_back)) =
            read_harness_mcp(home, Harness::Codex, "ddg_search").unwrap()
        else {
            panic!("expected parsed server");
        };
        assert_eq!(read_back, server);
    }

    #[test]
    fn all_json_harnesses_roundtrip_remote_and_preserve_unmanaged_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        let claude_path = Harness::Claude.mcp_config_path(home);
        std::fs::write(
            &claude_path,
            r#"{"machineID":"abc-123","userID":"u-1","mcpServers":{"keep":{"command":"x"}}}"#,
        )
        .unwrap();

        let agy_path = Harness::Antigravity.mcp_config_path(home);
        std::fs::create_dir_all(agy_path.parent().unwrap()).unwrap();
        std::fs::write(
            &agy_path,
            r#"{"mcpServers":{"api":{"serverUrl":"https://old.example/mcp","disabled":true}}}"#,
        )
        .unwrap();

        let oc_path = Harness::Opencode.mcp_config_path(home);
        std::fs::create_dir_all(oc_path.parent().unwrap()).unwrap();
        std::fs::write(
            &oc_path,
            r#"{"plugins":["foo"],"mcp":{"servers":{"api":{"enabled":false}}}}"#,
        )
        .unwrap();

        let server = McpServer::Remote {
            url: "https://api.example.com/mcp".into(),
            headers: BTreeMap::from([("X-Client".into(), "agentfiles".into())]),
            env_headers: BTreeMap::from([("X-API-Key".into(), "API_KEY".into())]),
            bearer_token_env_var: Some("BEARER_TOK".into()),
        };

        for harness in [
            Harness::Claude,
            Harness::Antigravity,
            Harness::Opencode,
            Harness::Gemini,
        ] {
            write_harness_mcp(home, harness, "api", &server).unwrap();
            let Some(ReadServer::Parsed(read_back)) =
                read_harness_mcp(home, harness, "api").unwrap()
            else {
                panic!("expected parsed server for {harness}");
            };
            assert_eq!(read_back, server, "mismatch for {harness}");
        }

        let claude_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude_path).unwrap()).unwrap();
        assert_eq!(claude_json["machineID"], "abc-123");
        assert_eq!(claude_json["mcpServers"]["keep"]["command"], "x");

        let agy_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&agy_path).unwrap()).unwrap();
        assert_eq!(agy_json["mcpServers"]["api"]["disabled"], true);
        assert!(agy_json["mcpServers"]["api"].get("serverUrl").is_none());
        assert_eq!(
            agy_json["mcpServers"]["api"]["url"],
            "https://api.example.com/mcp"
        );

        let oc_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&oc_path).unwrap()).unwrap();
        assert_eq!(oc_json["plugins"][0], "foo");
        assert_eq!(oc_json["mcp"]["servers"]["api"]["enabled"], false);
        assert_eq!(
            oc_json["mcp"]["servers"]["api"]["headers"]["X-API-Key"],
            "{env:API_KEY}"
        );
        assert_eq!(
            oc_json["mcp"]["servers"]["api"]["headers"]["Authorization"],
            "Bearer {env:BEARER_TOK}"
        );
    }
}
