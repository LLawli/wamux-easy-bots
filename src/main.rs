//! `wamux-easy-bots`: check bot files, or run them against wamux.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tracing::{error, info};
use wamux_easy_bots::load::{bot_files, load};
use wamux_easy_bots::relay::Relay;
use wamux_easy_bots::runtime::{Options, Runtime};
use wamux_easy_bots::store::Store;

#[derive(Parser)]
#[command(version, about = "WhatsApp bots for the wamux daemon")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Checks bot files and shows every problem with its line and column.
    Check {
        /// Bot files, or directories searched for `.kdl` files.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Runs the bots until stopped.
    Run {
        /// Bot files, or directories searched for `.kdl` files.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// The wamux socket [default: ~/.local/state/wamux/wamux.sock]
        #[arg(long, env = "WAMUX_SOCKET")]
        socket: Option<PathBuf>,
        /// Where the bots keep their memory
        /// [default: ~/.local/state/wamux-easy-bots/bots.sqlite]
        #[arg(long, env = "WAMUX_EASY_BOTS_DB")]
        db: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Check { paths } => check(&paths),
        Command::Run { paths, socket, db } => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| "info".into()),
                )
                .init();
            match tokio::runtime::Runtime::new() {
                Ok(rt) => rt.block_on(run(&paths, socket, db)),
                Err(e) => {
                    eprintln!("cannot start: {e}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

fn check(paths: &[PathBuf]) -> ExitCode {
    let loaded = bot_files(paths)
        .map_err(|e| vec![e])
        .and_then(|files| load(&files));
    match loaded {
        Ok(bots) => {
            for loaded in bots {
                println!("ok: {} ({})", loaded.bot.name, loaded.dir.display());
            }
            ExitCode::SUCCESS
        }
        Err(problems) => {
            for problem in problems {
                eprintln!("{problem}");
            }
            ExitCode::FAILURE
        }
    }
}

async fn run(paths: &[PathBuf], socket: Option<PathBuf>, db: Option<PathBuf>) -> ExitCode {
    let bots = match bot_files(paths)
        .map_err(|e| vec![e])
        .and_then(|files| load(&files))
    {
        Ok(bots) => bots,
        Err(problems) => {
            for problem in problems {
                eprintln!("{problem}");
            }
            return ExitCode::FAILURE;
        }
    };
    let Some(state) = state_dir() else {
        error!("cannot tell where the state directory is: set HOME or XDG_STATE_HOME");
        return ExitCode::FAILURE;
    };
    let socket = socket.unwrap_or_else(|| state.join("wamux/wamux.sock"));
    let db = db.unwrap_or_else(|| state.join("wamux-easy-bots/bots.sqlite"));
    if let Some(parent) = db.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        error!("cannot create {}: {e}", parent.display());
        return ExitCode::FAILURE;
    }
    let started = async {
        let relay = Relay::connect(&socket).await?;
        let store = Store::open(&db)?;
        info!("{} bot(s), memory in {}", bots.len(), db.display());
        Ok::<_, Box<dyn std::error::Error>>(
            Runtime::start(bots, relay, store, Options::default()).await?,
        )
    };
    let runtime = match started.await {
        Ok(runtime) => runtime,
        Err(e) => {
            error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    tokio::select! {
        () = runtime.run() => ExitCode::SUCCESS,
        _ = tokio::signal::ctrl_c() => {
            // Positions are saved as they change, so stopping loses nothing.
            info!("stopping");
            ExitCode::SUCCESS
        }
    }
}

fn state_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
}
