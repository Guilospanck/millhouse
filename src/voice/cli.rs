//! `millhouse voice setup | status | try`.

use super::record::{self, Heard};
use super::settings::{Listen, Settings, Speech, WHISPER_DIR, model_path, whisper};
use super::steps::Step;
use crate::programs::Places;
use crate::setup::install::{self, Installer, LinuxPackage, PaneCommand};
use crate::setup_state::{self, StepId, StepResult};
use crate::tui::actions::{Ui, clean};
use crate::tui::layout::Layout;
use crate::tui::run::{connect, load_board};
use crate::tui::state::App;
use crate::tui::voice::{Kit, context};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";
/// A speech model's size and SHA-256, put together from two halves so that no secret scanner
/// takes it for a key.
fn model_sum(m: Speech) -> (u64, [&'static str; 2]) {
    match m {
        Speech::Large => (
            574_041_195,
            [
                "394221709cd5ad1f40c46e6031ca61bc",
                "e88931e6e088c188294c6d5a55ffa7e2",
            ],
        ),
        Speech::Small => (
            190_085_487,
            [
                "ae85e4a935d7a567bd102fe55afc16bb",
                "595bdb618e11b2fc7591bc08120411bb",
            ],
        ),
    }
}

/// whisper.cpp's own builds for Linux: the processor, the file, its size and SHA-256 (in two
/// halves, as above).
const WHISPER_URL: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/";
const WHISPER_BUILDS: [(&str, &str, u64, [&str; 2]); 2] = [
    (
        "aarch64",
        "whisper-bin-ubuntu-arm64.tar.gz",
        4_623_550,
        [
            "da2e86ac058e1db0281167355428665b",
            "82c0d92e4506d186a3894bec55ceefef",
        ],
    ),
    (
        "x86_64",
        "whisper-bin-ubuntu-x64.tar.gz",
        10_413_708,
        [
            "a6199027fe5b4239c84171d2bca4c0ff",
            "44ec86a515494d5a39b237b212d429bd",
        ],
    ),
];
/// Without a byte for this long the download has failed.
const STALL: Duration = Duration::from_secs(60);

fn fail(m: impl std::fmt::Display) -> io::Result<ExitCode> {
    eprintln!("millhouse voice: {m}");
    Ok(ExitCode::FAILURE)
}

/// The system packages voice control lacks here (Linux).
fn packages(home: &Path) -> Vec<LinuxPackage> {
    let mut v = vec![];
    if cfg!(target_os = "macos") {
        return v;
    }
    if no_recorder().is_some() {
        v.push(LinuxPackage::Recorder);
    }
    // only whisper.cpp's own build needs it: an installed one came with what it needs
    let own = home.join("voice").join(WHISPER_DIR);
    if whisper(home).is_none_or(|p| p.starts_with(&own)) && !has_gomp() {
        v.push(LinuxPackage::Gomp);
    }
    v
}

/// `libgomp.so.1` is where the loader looks.
fn has_gomp() -> bool {
    let arch = std::env::consts::ARCH;
    [
        "/usr/lib".to_string(),
        "/usr/lib64".into(),
        "/lib64".into(),
        format!("/usr/lib/{arch}-linux-gnu"),
        format!("/lib/{arch}-linux-gnu"),
    ]
    .iter()
    .any(|d| Path::new(d).join("libgomp.so.1").exists())
}

fn packages_install(want: &[LinuxPackage]) -> Option<PaneCommand> {
    // SAFETY: only reads this process's user id.
    let root = unsafe { libc::geteuid() } == 0;
    install::linux_packages(want, root, |p| Places::real().find(Path::new(p)))
}

/// What `millhouse voice setup` would get, each as the owner reads it; empty when voice
/// control is ready. Runs nothing.
pub fn missing(home: &Path) -> Vec<String> {
    let places = Places::real();
    let mac = cfg!(target_os = "macos");
    let mut v = vec![];
    let want = packages(home);
    if !want.is_empty() {
        let what: Vec<&str> = want
            .iter()
            .map(|p| match p {
                LinuxPackage::Recorder => "a recording program",
                LinuxPackage::Gomp => "the library libgomp",
            })
            .collect();
        v.push(match packages_install(&want) {
            Some(c) => format!("{} ({})", what.join(" and "), c.shown),
            None => what.join(" and "),
        });
    }
    if places.find(Path::new("claude")).is_none() {
        v.push("Claude Code, which understands what you say".into());
    }
    if whisper(home).is_none() {
        v.push(if !mac {
            "whisper.cpp, which turns speech into text (from github.com)".into()
        } else if places.find(Path::new("brew")).is_some() {
            "whisper.cpp, which turns speech into text (brew install whisper.cpp)".into()
        } else {
            "whisper.cpp, which turns speech into text; it needs Homebrew (https://brew.sh), which this Mac does not have".into()
        });
    }
    let speech = Settings::load(home).unwrap_or_default().speech_model;
    if !model_path(home, speech).is_file() {
        v.push(format!(
            "a speech model ({} MB, from huggingface.co)",
            model_sum(speech).0 / 1_000_000
        ));
    }
    v
}

/// Install what voice control needs. `ask` says yes or no to a question.
pub async fn setup(home: &Path, ask: impl Fn(&str) -> bool) -> io::Result<ExitCode> {
    let mac = cfg!(target_os = "macos");
    let places = Places::real();
    let _lock = match only_one(home) {
        Ok(l) => l,
        Err(e) => return fail(e),
    };
    // first, while the owner is there to type the password
    let want = packages(home);
    if !want.is_empty() {
        let Some(c) = packages_install(&want) else {
            return fail(format!(
                "no package manager found that millhouse knows; install {}, then run this again",
                want.iter()
                    .map(|p| match p {
                        LinuxPackage::Recorder => record::INSTALL,
                        LinuxPackage::Gomp => "libgomp",
                    })
                    .collect::<Vec<_>>()
                    .join(" and ")
            ));
        };
        if !ask(&format!("Install what Linux needs for it ({})?", c.shown)) {
            return fail(format!("it is needed: {}", c.shown));
        }
        println!("running: {}", c.shown);
        let ended = install::RealInstaller.run(&c);
        if !packages(home).is_empty() {
            let why = match ended {
                Err(e) => e.to_string(),
                Ok(Some(n)) => format!("it ended with {n}"),
                Ok(None) => "it was stopped".into(),
            };
            return fail(format!(
                "that did not work ({why}); run it yourself: {}",
                c.shown
            ));
        }
    }
    let claude = || places.find(Path::new("claude")).is_some();
    let new_claude = !claude();
    if new_claude {
        let c = install::claude_install();
        if !ask(&format!(
            "Install Claude Code, which understands what you say ({})?",
            c.shown
        )) {
            return fail("Claude Code is needed");
        }
        println!("running: {}", c.shown);
        let ended = install::RealInstaller.run(&c);
        if !claude() {
            return fail(format!("Claude Code was not installed ({ended:?})"));
        }
    }
    if whisper(home).is_none() && !mac {
        let arch = std::env::consts::ARCH;
        let Some((_, file, bytes, sha)) = WHISPER_BUILDS.iter().find(|b| b.0 == arch) else {
            return fail(format!(
                "whisper.cpp has no build for {arch}; install it so that whisper-cli is on PATH"
            ));
        };
        let to = home.join("voice").join(WHISPER_DIR);
        if !ask(&format!(
            "Download whisper.cpp, which turns speech into text on this computer ({} MB, from github.com), to {}?",
            bytes / 1_000_000,
            to.display()
        )) {
            return fail("whisper.cpp is needed");
        }
        println!("downloading whisper.cpp");
        let url = format!("{WHISPER_URL}{file}");
        if let Err(e) = download_whisper(&url, &to, *bytes, &sha.concat()).await {
            return fail(e);
        }
    }
    if whisper(home).is_none() {
        let Some(brew) = places.find(Path::new("brew")) else {
            return fail(
                "whisper.cpp is installed with Homebrew, which was not found: get it from https://brew.sh, then run this again",
            );
        };
        if !ask(
            "Install whisper.cpp, which turns speech into text on this Mac (brew install whisper.cpp)?",
        ) {
            return fail("whisper.cpp is needed");
        }
        let done = tokio::process::Command::new(brew)
            .args(["install", "whisper.cpp"])
            .status()
            .await?;
        if !done.success() || whisper(home).is_none() {
            return fail(format!("brew install whisper.cpp failed ({done})"));
        }
    }
    if let Some(p) = whisper(home)
        && let Err(e) = starts(&p).await
    {
        return fail(format!("{} does not start: {e}", p.display()));
    }
    println!("whisper.cpp: ready");
    let s = match Settings::load(home) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let model = model_path(home, s.speech_model);
    let (bytes, sha) = model_sum(s.speech_model);
    if model.is_file() {
        println!("speech model: ready");
    } else {
        let q = format!(
            "Download the speech model ({} MB, from huggingface.co) to {}?",
            bytes / 1_000_000,
            model.display()
        );
        if !ask(&q) {
            return fail("the speech model is needed");
        }
        println!("downloading the speech model");
        let url = format!("{MODEL_URL}{}", s.speech_model.file());
        if let Err(e) = download(&url, &model, bytes, &sha.concat()).await {
            return fail(e);
        }
        println!("speech model: ready");
    }
    println!(
        "\n{}{}\n\
         What is said is written down on this computer. The text goes to Claude with your login,\n\
         with the names, ticket titles and agent output on the screen (titles = false in\n\
         {} leaves titles and output out).",
        match s.listen {
            Listen::Focused => format!(
                "The terminal app listens as long as it is the window in front: just talk. {} or\n\
                 \"stop listening\" mutes the microphone, {} opens it again. Everything that is said\n\
                 near it goes to Claude as text, which leaves alone what is not for millhouse;\n\
                 listen = \"key\" in voice.toml listens only after the key.",
                s.key, s.key
            ),
            Listen::Key => format!("In the terminal app press {} and talk.", s.key),
        },
        if mac {
            "\nmacOS asks once for the microphone."
        } else {
            ""
        },
        home.join(super::settings::FILE).display()
    );
    if new_claude {
        println!("\nClaude Code is new here: run claude once and log in.");
    }
    // the guided setup does not offer it any more
    let done = StepResult::Passed {
        at: time::OffsetDateTime::now_utc(),
    };
    if let Err(e) = setup_state::record(home, StepId::Voice, Some(done)) {
        eprintln!("millhouse voice: could not save the setup state: {e}");
    }
    Ok(ExitCode::SUCCESS)
}

/// One setup at a time; what a killed one had half downloaded goes.
fn only_one(home: &Path) -> Result<std::fs::File, String> {
    let dir = home.join("voice");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let lock = std::fs::File::create(dir.join("setup.lock")).map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|_| "another voice setup is running".to_string())?;
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(".tmp") {
            let p = e.path();
            let _ = std::fs::remove_file(&p).or_else(|_| std::fs::remove_dir_all(&p));
        }
    }
    Ok(lock)
}

/// A program that lacks a library says so only when it is run.
async fn starts(whisper: &Path) -> Result<(), String> {
    let run = tokio::process::Command::new(whisper)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let o = tokio::time::timeout(Duration::from_secs(30), run)
        .await
        .map_err(|_| "no answer".to_string())?
        .map_err(|e| e.to_string())?;
    if o.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&o.stderr);
    Err(clean(said.lines().next().unwrap_or("it failed")))
}

/// Why there is nothing to record with.
fn no_recorder() -> Option<String> {
    #[cfg(target_os = "macos")]
    return None;
    #[cfg(not(target_os = "macos"))]
    record::command::found()
        .is_empty()
        .then(|| format!("no recording program found; install {}", record::INSTALL))
}

/// Fetch whisper.cpp's archive and unpack it to the folder `to`, whole or not at all.
async fn download_whisper(url: &str, to: &Path, bytes: u64, sha: &str) -> Result<(), String> {
    let parent = to.parent().ok_or("no folder for whisper.cpp")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let tmp = tempfile::tempdir_in(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let (file, dir) = (tmp.path().join("whisper.tar.gz"), tmp.path().join("out"));
    download(url, &file, bytes, sha).await?;
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let done = tokio::process::Command::new("tar")
        .arg("-xzf")
        .arg(&file)
        .arg("-C")
        .arg(&dir)
        .arg("--strip-components=1")
        .status()
        .await
        .map_err(|e| format!("tar did not start: {e}"))?;
    if !done.success() || !dir.join("whisper-cli").is_file() {
        return Err("whisper.cpp could not be unpacked".into());
    }
    // what an interrupted setup left
    let _ = std::fs::remove_dir_all(to);
    std::fs::rename(&dir, to).map_err(|e| format!("{}: {e}", to.display()))
}

/// Fetch `url` to `to`: whole and with the right checksum, or not at all.
async fn download(url: &str, to: &Path, bytes: u64, sha: &str) -> Result<(), String> {
    let dir = to.parent().ok_or("no folder for the model")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut file =
        tempfile::NamedTempFile::new_in(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(STALL)
        .build()
        .map_err(|e| format!("the download failed: {e}"))?;
    let mut r = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("the download failed: {e}"))?;
    let (mut hash, mut got, mut shown) = (Sha256::new(), 0u64, 0u64);
    while let Some(c) = r
        .chunk()
        .await
        .map_err(|e| format!("the download stopped: {e}"))?
    {
        got += c.len() as u64;
        if got > bytes {
            return Err("the download is larger than the speech model".into());
        }
        hash.update(&c);
        file.write_all(&c).map_err(|e| format!("writing: {e}"))?;
        let pct = got * 100 / bytes.max(1);
        if pct >= shown + 5 {
            shown = pct;
            print!("\r{pct}%");
            let _ = io::stdout().flush();
        }
    }
    println!();
    let found: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != bytes || found != sha {
        return Err(
            "the download is not the expected file (its checksum differs); nothing was kept".into(),
        );
    }
    file.persist(to)
        .map_err(|e| format!("{}: {e}", to.display()))?;
    Ok(())
}

pub fn status(home: &Path) -> io::Result<ExitCode> {
    let mut ok = true;
    match no_recorder() {
        Some(why) => {
            ok = false;
            println!("microphone: {why}");
        }
        #[cfg(target_os = "macos")]
        None => {}
        #[cfg(not(target_os = "macos"))]
        None => {
            for (p, _) in record::command::found() {
                println!("recorder: {}", p.display());
            }
        }
    }
    let claude = Places::real().find(Path::new("claude"));
    for (p, found) in [("whisper-cli", whisper(home)), ("claude", claude)] {
        match found {
            Some(at) => println!("{p}: {}", at.display()),
            None => {
                ok = false;
                println!("{p}: missing");
            }
        }
    }
    let model = model_path(home, Settings::load(home).unwrap_or_default().speech_model);
    if model.is_file() {
        println!("speech model: {}", model.display());
    } else {
        ok = false;
        println!("speech model: missing");
    }
    match Settings::load(home) {
        Ok(s) => println!(
            "listens: {}, key: {}, language: {}, Claude model: {}",
            match s.listen {
                Listen::Focused => "while millhouse is in front",
                Listen::Key => "after the key",
            },
            s.key,
            s.language,
            s.model
        ),
        Err(e) => {
            ok = false;
            println!("{e}");
        }
    }
    println!(
        "{}",
        if ok {
            "voice control is ready"
        } else {
            "voice control is not ready: run millhouse voice setup"
        }
    );
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The board as the terminal app shows it at start; empty when the server does not answer.
async fn board(home: &Path) -> App {
    let mut app = App::new();
    let Ok(conn) = connect(home) else {
        eprintln!("(the server's token or port is not there: trying with an empty board)");
        return app;
    };
    let l = load_board(conn.api.clone(), app.board_gen).await;
    match (l.tickets, l.projects) {
        (Ok(t), Ok(p)) => {
            app.set_projects(p);
            app.set_tickets(t);
            app.loaded();
        }
        _ => eprintln!("(the server does not answer: trying with an empty board)"),
    }
    if let Ok(r) = l.runner {
        app.set_runner(r);
    }
    if let Ok(v) = conn.api.overview().await {
        app.set_overview(v);
    }
    app.project = crate::tui::view::project_names(&app).into_iter().next();
    app
}

/// Listen once (or read `file`, or take `text`) and print the steps. Nothing is run.
pub async fn try_it(
    home: &Path,
    file: Option<&Path>,
    text: Option<String>,
) -> io::Result<ExitCode> {
    let kit = match Kit::find(home) {
        Ok(k) => k,
        Err(e) => return fail(e),
    };
    let app = board(home).await;
    let names = context::names(&app);
    let said = match (text, file) {
        (Some(t), _) => Ok(Some(t)),
        (None, Some(f)) => kit.text_of(f, &names).await,
        (None, None) => {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let silence = Duration::from_secs_f32(kit.settings.silence_secs);
            println!("listening...");
            let _mic = record::start(
                silence,
                false,
                |_| (),
                move |h| {
                    let _ = tx.send(h);
                },
            );
            match rx.await {
                Ok(Heard::Speech(s, _)) => kit.text(&s, &names).await,
                Ok(Heard::Nothing) => Ok(None),
                Ok(Heard::NoAccess) => Err(record::NO_ACCESS.into()),
                Ok(Heard::Failed(m)) => Err(m),
                Err(_) => Err("the recording ended".into()),
            }
        }
    };
    let said = match said {
        Ok(Some(s)) => clean(&s),
        Ok(None) => return fail("nothing heard"),
        Err(e) => return fail(clean(&e)),
    };
    println!("heard: {said}");
    let mut input = context::context(
        &app,
        &Layout::default(),
        &Ui::default(),
        kit.settings.titles,
    );
    input["said"] = json!(said);
    match kit.steps(&input).await {
        Ok(steps) => {
            print_steps(&steps);
            println!("(nothing was run)");
            Ok(ExitCode::SUCCESS)
        }
        Err(e) => fail(clean(&e)),
    }
}

fn print_steps(steps: &[Step]) {
    for (i, s) in steps.iter().enumerate() {
        let s = serde_json::to_string(s).unwrap_or_default();
        println!("{}. {}", i + 1, clean(&s));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn one_setup_at_a_time_and_half_downloads_go() {
        let d = tempfile::tempdir().unwrap();
        let v = d.path().join("voice");
        std::fs::create_dir_all(v.join(".tmpdir/out")).unwrap();
        for f in [".tmpAbc", "ggml-small.bin"] {
            std::fs::write(v.join(f), "x").unwrap();
        }
        let first = only_one(d.path()).unwrap();
        assert!(!v.join(".tmpAbc").exists() && !v.join(".tmpdir").exists());
        assert!(v.join("ggml-small.bin").exists());
        assert!(only_one(d.path()).is_err());
        drop(first);
        // a program another test starts at this moment holds a copy until its `exec`
        let began = std::time::Instant::now();
        while only_one(d.path()).is_err() {
            assert!(began.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    async fn serve(body: &'static [u8]) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let _ = s.read(&mut [0; 2048]).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            s.write_all(head.as_bytes()).await.unwrap();
            s.write_all(body).await.unwrap();
        });
        format!("http://{at}/")
    }

    #[tokio::test]
    async fn only_the_right_file_is_kept() {
        let sha: String = Sha256::digest(b"model")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("voice/m.bin");
        for (body, size) in [(&b"modem"[..], 5), (b"model!", 5), (b"mode", 5)] {
            let url = serve(body).await;
            assert!(download(&url, &to, size, &sha).await.is_err());
            let left = std::fs::read_dir(to.parent().unwrap()).unwrap().count();
            assert_eq!(left, 0, "{body:?}");
        }
        download(&serve(b"model").await, &to, 5, &sha)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"model");
    }

    #[tokio::test]
    async fn whisper_is_unpacked_whole_or_not_at_all() {
        let d = tempfile::tempdir().unwrap();
        let pack = |name: &str| {
            let top = d.path().join("top");
            let _ = std::fs::remove_dir_all(&top);
            std::fs::create_dir(&top).unwrap();
            std::fs::write(top.join(name), "x").unwrap();
            let out = std::process::Command::new("tar")
                .args(["-czf", "-", "-C"])
                .arg(d.path())
                .arg("top")
                .output()
                .unwrap();
            let b: &'static [u8] = out.stdout.leak();
            let sha: String = Sha256::digest(b)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            (b, sha)
        };
        let to = d.path().join("voice").join(WHISPER_DIR);
        let (b, sha) = pack("something-else");
        let r = download_whisper(&serve(b).await, &to, b.len() as u64, &sha).await;
        assert!(r.is_err() && !to.exists());
        let (b, sha) = pack("whisper-cli");
        download_whisper(&serve(b).await, &to, b.len() as u64, &sha)
            .await
            .unwrap();
        assert!(to.join("whisper-cli").is_file());
        let left = std::fs::read_dir(to.parent().unwrap()).unwrap().count();
        assert_eq!(left, 1, "nothing else stays");
    }
}
