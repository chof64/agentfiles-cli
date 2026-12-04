use agentfiles_cli::commands::{self, Context, OnExisting};
use agentfiles_cli::harness::{Harness, McpTarget, Target};
use agentfiles_cli::instructions;
use agentfiles_cli::mcp::{self, McpAddSpec};
use agentfiles_cli::prompt::ConfirmPolicy;
use agentfiles_cli::skills::{self, PullOptions, PushOptions, RemoveOptions, RemoveScope};
use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "agentfiles",
    version = option_env!("AGENTFILES_VERSION")
        .filter(|v| !v.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION")),
    about = "Sync MCPs, skills, and instructions across AI agent harnesses"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Bind this machine to a remote agentfiles library repository
    Setup {
        /// owner/repo (defaults to <gh-user>/.agentfiles)
        repo: Option<String>,
        /// What to do if the repository exists without agentfiles.toml
        #[arg(long, value_enum, default_value = "cancel")]
        on_existing: OnExisting,
    },
    /// Manage MCP servers in the library and local harnesses
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
    /// Manage canonical skills (~/.agents/skills/) against the remote library
    Skills {
        #[command(subcommand)]
        command: SkillsCommand,
    },
    /// Manage global agent instructions (AGENTS.md / CLAUDE.md / GEMINI.md)
    Instructions {
        #[command(subcommand)]
        command: InstructionsCommand,
    },
}

#[derive(Subcommand)]
enum McpCommand {
    /// Add an MCP to the library, or install an existing library MCP with --to
    Add {
        name: String,
        /// Remote streamable HTTP URL
        #[arg(long)]
        url: Option<String>,
        /// Literal environment variable for a stdio server (KEY=VALUE)
        #[arg(long = "env")]
        env: Vec<String>,
        /// Host environment variable name to pass to a stdio server
        #[arg(long = "env-var")]
        env_vars: Vec<String>,
        /// Static HTTP header for a remote server (KEY=VALUE)
        #[arg(long = "header")]
        headers: Vec<String>,
        /// HTTP header sourced from a host environment variable (HEADER=ENV_VAR)
        #[arg(long = "env-header")]
        env_headers: Vec<String>,
        /// Host environment variable containing a remote Bearer token
        #[arg(long)]
        bearer_token_env_var: Option<String>,
        /// Install immediately to target harness(es)
        #[arg(long, value_delimiter = ',')]
        to: Vec<McpTarget>,
        /// Overwrite an existing MCP definition in the library
        #[arg(long)]
        force: bool,
        /// Command and arguments for a stdio server (after `--`)
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// List MCPs in the remote library and their local harness status
    List,
    /// Remove an MCP from local harness(es) (--from) or from the remote library
    Remove {
        name: String,
        /// Remove only from the specified local harness(es)
        #[arg(long, value_delimiter = ',')]
        from: Vec<McpTarget>,
        /// Skip confirmation prompts
        #[arg(short, long)]
        yes: bool,
    },
    /// Import existing MCP servers from a local harness into the remote library
    Import {
        #[arg(value_enum)]
        harness: Harness,
        /// Overwrite existing library entries
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum SkillsCommand {
    /// List local and library skills and their sync state
    List,
    /// Show skills that differ between local and the remote library
    Status,
    /// Show changes between local skills and the remote library
    Diff {
        /// Specific skill name to diff (defaults to all non-synced skills)
        skill: Option<String>,
        /// Show file change summary only without unified diffs
        #[arg(long)]
        stat: bool,
    },
    /// Push local skill(s) to the remote library
    Push {
        /// Specific skill name to push (opens multi-select if omitted)
        skill: Option<String>,
        /// Push all non-conflicting local changes without multi-select
        #[arg(long, conflicts_with = "skill")]
        all: bool,
        /// Preview changes without writing or pushing
        #[arg(long)]
        dry_run: bool,
        /// Overwrite remote changes on conflicted skills
        #[arg(long)]
        force: bool,
        /// Skip confirmation prompts
        #[arg(short, long)]
        yes: bool,
    },
    /// Pull skill(s) from the remote library into ~/.agents/skills/
    Pull {
        /// Specific skill name to pull (opens multi-select if omitted)
        skill: Option<String>,
        /// Pull all non-conflicting remote changes without multi-select
        #[arg(long, conflicts_with = "skill")]
        all: bool,
        /// Preview changes without writing locally
        #[arg(long)]
        dry_run: bool,
        /// Overwrite local changes on conflicted skills
        #[arg(long)]
        force: bool,
        /// Skip confirmation prompts
        #[arg(short, long)]
        yes: bool,
    },
    /// Remove a skill locally, from the remote library, or both
    Remove {
        /// Specific skill name to remove (opens selection if omitted)
        skill: Option<String>,
        /// Remove only the local skill
        #[arg(long, group = "scope")]
        local: bool,
        /// Remove only from the remote library
        #[arg(long, group = "scope")]
        remote: bool,
        /// Remove both locally and from the remote library
        #[arg(long, group = "scope")]
        both: bool,
        /// Preview removal without modifying files
        #[arg(long)]
        dry_run: bool,
        /// Skip confirmation prompts
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum InstructionsCommand {
    /// Upload a local instructions file (defaults to ~/.agents/AGENTS.md) to the remote library
    Upload { path: Option<String> },
    /// Install instructions from the remote library to target harness(es)
    Add {
        #[arg(long, required = true, value_delimiter = ',')]
        to: Vec<Target>,
    },
    /// Show remote library instructions status and local harness sync state
    List,
    /// Remove instructions locally (--from) or from the remote library
    Remove {
        /// Remove only from the specified local target(s)
        #[arg(long, value_delimiter = ',')]
        from: Vec<Target>,
        /// Skip confirmation prompts
        #[arg(short, long)]
        yes: bool,
    },
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn confirm_policy(yes: bool) -> ConfirmPolicy {
    if yes {
        ConfirmPolicy::AlwaysYes
    } else {
        ConfirmPolicy::Interactive
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Command::Setup { repo, on_existing } => {
            let ctx = Context::discover(ConfirmPolicy::Interactive)?;
            commands::setup(&ctx, repo, on_existing)
        }
        Command::Mcp { command } => match command {
            McpCommand::Add {
                name,
                url,
                env,
                env_vars,
                headers,
                env_headers,
                bearer_token_env_var,
                to,
                force,
                command,
            } => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                mcp::add(
                    &ctx,
                    &name,
                    McpAddSpec {
                        url,
                        command,
                        env,
                        env_vars,
                        headers,
                        env_headers,
                        bearer_token_env_var,
                        to,
                        force,
                    },
                )
            }
            McpCommand::List => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                mcp::list(&ctx)
            }
            McpCommand::Remove { name, from, yes } => {
                let ctx = Context::discover(confirm_policy(yes))?;
                mcp::remove(&ctx, &name, from)
            }
            McpCommand::Import { harness, force } => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                mcp::import(&ctx, harness, force)
            }
        },
        Command::Skills { command } => match command {
            SkillsCommand::List => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                skills::list(&ctx)
            }
            SkillsCommand::Status => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                skills::status(&ctx)
            }
            SkillsCommand::Diff { skill, stat } => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                skills::diff(&ctx, skill, stat)
            }
            SkillsCommand::Push {
                skill,
                all,
                dry_run,
                force,
                yes,
            } => {
                let ctx = Context::discover(confirm_policy(yes))?;
                skills::push(
                    &ctx,
                    PushOptions {
                        skill,
                        all,
                        dry_run,
                        force,
                    },
                )
            }
            SkillsCommand::Pull {
                skill,
                all,
                dry_run,
                force,
                yes,
            } => {
                let ctx = Context::discover(confirm_policy(yes))?;
                skills::pull(
                    &ctx,
                    PullOptions {
                        skill,
                        all,
                        dry_run,
                        force,
                    },
                )
            }
            SkillsCommand::Remove {
                skill,
                local,
                remote,
                both,
                dry_run,
                yes,
            } => {
                let scope = if local {
                    Some(RemoveScope::Local)
                } else if remote {
                    Some(RemoveScope::Remote)
                } else if both {
                    Some(RemoveScope::Both)
                } else {
                    None
                };
                let ctx = Context::discover(confirm_policy(yes))?;
                skills::remove(
                    &ctx,
                    RemoveOptions {
                        skill,
                        scope,
                        dry_run,
                    },
                )
            }
        },
        Command::Instructions { command } => match command {
            InstructionsCommand::Upload { path } => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                instructions::upload(&ctx, path)
            }
            InstructionsCommand::Add { to } => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                instructions::add(&ctx, to)
            }
            InstructionsCommand::List => {
                let ctx = Context::discover(ConfirmPolicy::Interactive)?;
                instructions::list(&ctx)
            }
            InstructionsCommand::Remove { from, yes } => {
                let ctx = Context::discover(confirm_policy(yes))?;
                instructions::remove(&ctx, from)
            }
        },
    }
}
