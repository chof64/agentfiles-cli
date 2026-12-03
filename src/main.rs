use anyhow::Result;
use clap::{Parser, Subcommand};
use dotfiles_cli::commands::{self, Context, OnExisting, PullFlags, PushFlags};
use dotfiles_cli::config::Conflict;

#[derive(Parser)]
#[command(
    name = "dotfiles",
    version,
    about = "Sync dotfiles and agent configs to one private repository"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Bind this machine to a dotfiles repository
    Setup {
        /// owner/repo (defaults to the configured repository, then chof64/dotfiles)
        repo: Option<String>,
        /// what to do when the repository exists but was not created by dotfiles
        #[arg(long, value_enum, default_value = "cancel")]
        on_existing: OnExisting,
    },
    /// Track a path for syncing (does not push)
    Add {
        #[arg(required = true)]
        paths: Vec<String>,
        #[arg(long = "exclude")]
        exclude: Vec<String>,
    },
    /// Stop tracking a path on this machine
    Remove {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// List locally tracked paths
    List,
    /// List paths available upstream
    RemoteList,
    /// Delete a path upstream
    RemoteRemove {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Push tracked paths upstream
    Push {
        paths: Vec<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        no_prune: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        allow_empty: bool,
    },
    /// Pull paths from upstream
    Pull {
        #[arg(required = true)]
        paths: Vec<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long, value_enum)]
        on_conflict: Option<Conflict>,
    },
    /// Compare local and upstream without changing anything
    Fetch {
        paths: Vec<String>,
        #[arg(long, short)]
        verbose: bool,
    },
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let ctx = Context::discover()?;

    match cli.command {
        Command::Setup { repo, on_existing } => commands::setup(&ctx, repo, on_existing),
        Command::Add { paths, exclude } => commands::add(&ctx, paths, exclude),
        Command::Remove { paths } => commands::remove(&ctx, paths),
        Command::List => commands::list(&ctx),
        Command::RemoteList => commands::remote_list(&ctx),
        Command::RemoteRemove { paths } => commands::remote_remove(&ctx, paths),
        Command::Push {
            paths,
            dry_run,
            no_prune,
            force,
            allow_empty,
        } => commands::push(
            &ctx,
            paths,
            PushFlags {
                dry_run,
                no_prune,
                force,
                allow_empty,
            },
        ),
        Command::Pull {
            paths,
            dry_run,
            on_conflict,
        } => commands::pull(
            &ctx,
            paths,
            PullFlags {
                dry_run,
                on_conflict,
            },
        ),
        Command::Fetch { paths, verbose } => {
            if commands::fetch(&ctx, paths, verbose)? {
                std::process::exit(1);
            }
            Ok(())
        }
    }
}
