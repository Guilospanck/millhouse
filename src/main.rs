use clap::{Parser, Subcommand};
use millhouse::config::{self, Config};
use millhouse::http;
use millhouse::mcp::HostPaths;
use millhouse::store::Store;
use millhouse::watch;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use tokio::sync::broadcast;

#[derive(Parser)]
#[command(
    name = "millhouse",
    about = "Agent-first ticketing: Markdown tickets, MCP, board"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the board, its API and the MCP endpoint on 127.0.0.1.
    Serve {
        /// Folder holding the ticket files (required on first run, then saved).
        #[arg(long, value_name = "PATH")]
        tickets_dir: Option<PathBuf>,
    },
}

async fn serve(tickets_dir: Option<PathBuf>) -> std::io::Result<()> {
    let home = config::default_home()?;
    let cfg = Config::load_or_init(&home, tickets_dir)?;
    let token = config::load_or_create_token(&home)?;
    let store = Store::open(cfg.tickets_dir.clone(), cfg.max_attachment_bytes())?;
    let web_dir = config::resolve_web_dir(&cfg.web_dir)?;
    let (changes, _) = broadcast::channel(64);
    // Held until the process ends: dropping it would stop the folder watch.
    let _watcher = watch::watch(store.clone(), changes.clone()).map_err(std::io::Error::other)?;
    // The tickets folder is refused by the MCP tools themselves.
    let host_paths = HostPaths::new(&cfg.attachment_roots(), std::slice::from_ref(&home));
    let app = http::guard_host(
        http::router(store, token.clone(), web_dir, changes, host_paths),
        cfg.port,
    );
    // Localhost only: never reachable from another machine.
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, cfg.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("millhouse serving {}", cfg.tickets_dir.display());
    println!("board: http://127.0.0.1:{}/#token={token}", cfg.port);
    println!("MCP:   http://127.0.0.1:{}/mcp", cfg.port);
    axum::serve(listener, app).await
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let r = match cli.command {
        Command::Serve { tickets_dir } => serve(tickets_dir).await,
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("millhouse: {e}");
            ExitCode::FAILURE
        }
    }
}
