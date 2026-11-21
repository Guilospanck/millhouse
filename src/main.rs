use clap::{Parser, Subcommand};
use millhouse::config::{self, Config};
use millhouse::http;
use millhouse::mcp::HostPaths;
use millhouse::playbooks;
use millhouse::runner;
use millhouse::runner_state::RunnerStatus;
use millhouse::setup::{RealOptions, RealShell, SetupOpts, all_clear, render, run_setup};
use millhouse::store::Store;
use millhouse::watch;
use std::io::{IsTerminal, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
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
    /// Check the prerequisites (osh, tokens, providers) and fix what can be fixed.
    Setup {
        /// Do not ask before starting osh's MCP server or changing osh settings.
        #[arg(long)]
        yes: bool,
        /// Also let osh share the tickets folder with sandboxes (for attachments).
        #[arg(long)]
        attachments: bool,
        /// Folder holding the ticket files (required on first run, then saved).
        #[arg(long, value_name = "PATH")]
        tickets_dir: Option<PathBuf>,
    },
    /// Answer the question of a ticket that waits in needs_you (asks the running server).
    Answer {
        /// Ticket id, e.g. T-0007.
        ticket_id: String,
        /// The answer, 1 to 4000 characters.
        text: String,
    },
    /// Inspect playbooks.
    Playbook {
        #[command(subcommand)]
        command: PlaybookCmd,
    },
}

#[derive(Subcommand)]
enum PlaybookCmd {
    /// Print the playbook files that fit a ticket and the steps the runner would run.
    Show {
        /// Ticket id, e.g. T-0007.
        ticket_id: String,
        /// Folder holding the ticket files (only needed when there is no config yet).
        #[arg(long, value_name = "PATH")]
        tickets_dir: Option<PathBuf>,
    },
}

/// Ask y/N on the terminal; "no" when stdin is not one.
fn ask(question: &str) -> bool {
    if !std::io::stdin().is_terminal() {
        return false;
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}

async fn setup(
    yes: bool,
    attachments: bool,
    tickets_dir: Option<PathBuf>,
) -> std::io::Result<ExitCode> {
    let home = config::default_home()?;
    let cfg = Config::load_or_init(&home, tickets_dir)?;
    let opts = SetupOpts {
        yes,
        attachments,
        confirm: Box::new(ask),
        interactive: std::io::stdin().is_terminal(),
    };
    let options = RealOptions {
        url: cfg.osh.url.clone(),
        token_file: home.join(&cfg.osh.token_file),
    };
    let checks = run_setup(&cfg, &home, &RealShell, &opts, &options).await;
    print!("{}", render(&checks));
    Ok(if all_clear(&checks) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Read-only: writes nothing, creates nothing. Reads `config.toml` when there is one
/// (`load_or_init` only writes when it is missing); without it, defaults apply and the
/// tickets folder must be given.
fn playbook_show(id: &str, tickets_dir: Option<PathBuf>) -> std::io::Result<ExitCode> {
    let home = config::default_home()?;
    let (dir, max_bytes) = if home.join("config.toml").exists() {
        let cfg = Config::load_or_init(&home, tickets_dir)?;
        (cfg.tickets_dir.clone(), cfg.max_attachment_bytes())
    } else {
        let dir = tickets_dir.ok_or_else(|| {
            std::io::Error::other(format!(
                "no config at {}; pass --tickets-dir PATH",
                home.join("config.toml").display()
            ))
        })?;
        (std::path::absolute(dir)?, 25 * 1024 * 1024)
    };
    // `Store::open` creates a missing folder; showing must not.
    if !dir.is_dir() {
        return Err(std::io::Error::other(format!(
            "tickets folder {} does not exist",
            dir.display()
        )));
    }
    let store = Store::open(dir, max_bytes)?;
    let ticket = store
        .get(id)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let files =
        playbooks::load_dir(&home.join(runner::PLAYBOOKS_DIR)).map_err(std::io::Error::other)?;
    print!(
        "{}",
        playbooks::describe(&playbooks::select(&files, &ticket))
    );
    Ok(ExitCode::SUCCESS)
}

/// The port `serve` listens on: `port` in `<home>/config.toml`, else the default. Reads
/// only; a missing file is the default.
fn server_port(home: &std::path::Path) -> std::io::Result<u16> {
    let text = match std::fs::read_to_string(home.join("config.toml")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(7878),
        Err(e) => return Err(e),
    };
    let table: toml::Table = text.parse().map_err(std::io::Error::other)?;
    match table.get("port") {
        None => Ok(7878),
        Some(v) => v
            .as_integer()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| std::io::Error::other("config.toml: port is not a valid port")),
    }
}

/// One `POST /api/tickets/<id>/answer` over plain HTTP to the local server. The token
/// goes in a header, never in the command line. Returns the status code and the body.
/// The whole call (connect, write, read) is limited to `ANSWER_WAIT`, and the reply to
/// `ANSWER_REPLY_MAX` bytes: whatever listens on the port may be another program.
const ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
const ANSWER_REPLY_MAX: u64 = 1 << 20;

async fn post_answer(
    port: u16,
    token: &str,
    id: &str,
    text: &str,
    wait: std::time::Duration,
    reply_max: u64,
) -> std::io::Result<(u16, String)> {
    tokio::time::timeout(
        wait,
        post_answer_unlimited(port, token, id, text, reply_max),
    )
    .await
    .map_err(|_| {
        std::io::Error::other(format!(
            "the server did not answer in {} seconds",
            wait.as_secs()
        ))
    })?
}

async fn post_answer_unlimited(
    port: u16,
    token: &str,
    id: &str,
    text: &str,
    reply_max: u64,
) -> std::io::Result<(u16, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let body = serde_json::json!({ "text": text }).to_string();
    let request = format!(
        "POST /api/tickets/{id}/answer HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {token}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut reply = Vec::new();
    (&mut stream)
        .take(reply_max + 1)
        .read_to_end(&mut reply)
        .await?;
    if reply.len() as u64 > reply_max {
        return Err(std::io::Error::other("the server's reply is too large"));
    }
    let reply = String::from_utf8_lossy(&reply);
    let (head, body) = reply.split_once("\r\n\r\n").unwrap_or((&reply, ""));
    let code = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| std::io::Error::other("the server sent no HTTP status"))?;
    Ok((code, body.to_string()))
}

async fn answer(id: &str, text: &str) -> std::io::Result<ExitCode> {
    // The id goes into the request path: only the characters a ticket id has.
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(std::io::Error::other(format!("not a ticket id: {id}")));
    }
    let home = config::default_home()?;
    let port = server_port(&home)?;
    let token = std::fs::read_to_string(home.join("token")).map_err(|e| {
        std::io::Error::new(
            e.kind(),
            format!("no token at {}: {e}", home.join("token").display()),
        )
    })?;
    let token = token.trim();
    if token.is_empty() || token.chars().any(char::is_control) {
        return Err(std::io::Error::other(
            "the token file is empty or malformed",
        ));
    }
    let (code, body) = post_answer(port, token, id, text, ANSWER_WAIT, ANSWER_REPLY_MAX)
        .await
        .map_err(|e| {
            std::io::Error::other(format!("cannot reach the server on port {port}: {e}"))
        })?;
    if code == 200 {
        println!("answered {id}");
        return Ok(ExitCode::SUCCESS);
    }
    let message = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| format!("HTTP {code}"));
    Err(std::io::Error::other(message))
}

async fn serve(tickets_dir: Option<PathBuf>) -> std::io::Result<()> {
    let home = config::default_home()?;
    // One instance only, held until the process ends: a second one would block or cancel
    // the first one's runs. Taken before the tickets or the runner are touched.
    let _lock = config::lock_serve(&home)?;
    let cfg = Config::load_or_init(&home, tickets_dir)?;
    let token = config::load_or_create_token(&home)?;
    let store = Store::open(cfg.tickets_dir.clone(), cfg.max_attachment_bytes())?;
    let web_dir = config::resolve_web_dir(&cfg.web_dir)?;
    let (changes, _) = broadcast::channel(64);
    // Held until the process ends: dropping it would stop the folder watch.
    let _watcher = watch::watch(store.clone(), changes.clone()).map_err(std::io::Error::other)?;
    // The tickets folder is refused by the MCP tools themselves.
    let host_paths = HostPaths::new(&cfg.attachment_roots(), std::slice::from_ref(&home));
    // One status shared by the board (`/api/runner`) and the runner that sets it.
    let status = RunnerStatus::default();
    let projects = millhouse::projects::Projects::new(
        &home,
        store.clone(),
        &cfg,
        millhouse::gh::Gh::new(cfg.gh.program.clone()),
        changes.clone(),
    );
    let app = http::guard_host(
        http::router_with_projects(
            store.clone(),
            token.clone(),
            web_dir,
            changes.clone(),
            host_paths,
            status.clone(),
            Some(millhouse::transcripts::Transcripts::new(&home)),
            Some(projects),
        ),
        cfg.port,
    );
    // Localhost only: never reachable from another machine. Bound before the runner
    // starts, so a port in use stops the process before it claims any ticket.
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, cfg.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    // Keep the handle alive for the whole process; a runner that cannot start leaves
    // the board and MCP running.
    let _runner = match runner::start(store, &cfg, &home, changes, status.clone()).await {
        Ok(h) => Some(h),
        Err(reason) => {
            eprintln!("runner off: {reason}");
            status.set_stopped(reason);
            None
        }
    };
    // Old saved transcripts: removed at start, then once a day.
    let _cleanup = tokio::spawn(millhouse::transcripts::prune_every(
        millhouse::transcripts::Transcripts::new(&home),
        cfg.runner.keep_transcripts_days,
        Duration::from_secs(24 * 3600),
    ));
    println!("millhouse serving {}", cfg.tickets_dir.display());
    println!("board: http://127.0.0.1:{}/#token={token}", cfg.port);
    println!("MCP:   http://127.0.0.1:{}/mcp", cfg.port);
    axum::serve(listener, app).await
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let r = match cli.command {
        Command::Serve { tickets_dir } => serve(tickets_dir).await.map(|()| ExitCode::SUCCESS),
        Command::Setup {
            yes,
            attachments,
            tickets_dir,
        } => setup(yes, attachments, tickets_dir).await,
        Command::Answer { ticket_id, text } => answer(&ticket_id, &text).await,
        Command::Playbook {
            command:
                PlaybookCmd::Show {
                    ticket_id,
                    tickets_dir,
                },
        } => playbook_show(&ticket_id, tickets_dir),
    };
    match r {
        Ok(code) => code,
        Err(e) => {
            eprintln!("millhouse: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn listener() -> (tokio::net::TcpListener, u16) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    #[tokio::test]
    async fn a_server_that_never_replies_times_out() {
        let (l, port) = listener().await;
        let hold = tokio::spawn(async move {
            let (_s, _) = l.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let e = post_answer(port, "t", "T-1", "x", Duration::from_millis(200), 1024)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("did not answer in 0 seconds"), "{e}");
        hold.abort();
    }

    #[tokio::test]
    async fn an_over_size_reply_is_refused() {
        let (l, port) = listener().await;
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
            let _ = s.write_all(&vec![b'x'; 4096]).await;
        });
        let e = post_answer(port, "t", "T-1", "x", Duration::from_secs(5), 1024)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("too large"), "{e}");
    }

    #[tokio::test]
    async fn a_normal_reply_is_read() {
        let (l, port) = listener().await;
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 409 Conflict\r\n\r\n{\"error\":\"no\"}")
                .await;
        });
        let (code, body) = post_answer(port, "t", "T-1", "x", Duration::from_secs(5), 1024)
            .await
            .unwrap();
        assert_eq!((code, body.as_str()), (409, "{\"error\":\"no\"}"));
    }
}
