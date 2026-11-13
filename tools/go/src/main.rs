//! `just go`: a terminal menu over the `just` recipes of this repository.
//! Developer tool, not part of the product. Unix only (macOS first, Linux second).

mod actions;
mod app;
mod proc;
mod status;
mod ui;

use app::App;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

/// The repository root: the nearest folder upwards that holds this tool.
fn find_root() -> io::Result<PathBuf> {
    let start = std::env::current_dir()?;
    start
        .ancestors()
        .find(|d| d.join("justfile").is_file() && d.join("tools/go/Cargo.toml").is_file())
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("run this from inside the millhouse repository (just go)"))
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> io::Result<()> {
    app.refresh(true);
    app.log.push(
        "millhouse go: pick an action and press Enter. Everything runs through `just`.".into(),
    );
    while !app.quit {
        app.pump();
        terminal.draw(|f| ui::draw(f, app))?;
        if event::poll(Duration::from_millis(100))?
            && let Event::Key(k) = event::read()?
            && k.kind == KeyEventKind::Press
        {
            app.handle_key(k);
        }
        app.tick();
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let root = find_root()?;
    let home = status::home_dir()
        .ok_or_else(|| io::Error::other("neither MILLHOUSE_HOME nor HOME is set"))?;
    let mut app = App::new(root, home);
    // `init` also installs a panic hook that restores the terminal; the app's Drop
    // stops the children while the panic unwinds.
    let mut terminal = ratatui::init();
    let result = run(&mut terminal, &mut app);
    ratatui::restore();
    app.shutdown();
    result
}
