//! The interactive TUI: `phpipam` with no subcommand, or `phpipam tui`.

mod app;
mod input;
mod tree;
mod ui;

use crate::api::{ApiError, Client};
use crate::config::{self, Config};
use crate::sync;
use anyhow::{Context, Result, bail};
use app::{App, Disk, Done, Job};
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::io::IsTerminal;
use std::sync::mpsc;
use std::time::Duration;

pub fn run(server: Option<&str>) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        bail!("the TUI needs a terminal; use the subcommands (see `phpipam --help`) in scripts");
    }
    // Load (and migrate) the config before the screen switches, so any note prints normally.
    Config::load()?;
    let (mut app, jobs) = App::new(Box::new(Disk), server);
    let (tx, rx) = mpsc::channel::<Done>();
    spawn_all(jobs, &tx);

    let mut terminal = ratatui::init();
    let result = (|| -> Result<()> {
        while !app.quit {
            terminal.draw(|f| ui::draw(f, &mut app)).context("drawing the screen")?;
            if event::poll(Duration::from_millis(120))?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                let jobs = app.on_key(k);
                spawn_all(jobs, &tx);
            }
            while let Ok(done) = rx.try_recv() {
                let jobs = app.on_done(done);
                spawn_all(jobs, &tx);
            }
            app.tick = app.tick.wrapping_add(1);
        }
        Ok(())
    })();
    ratatui::restore();
    result
}

fn spawn_all(jobs: Vec<Job>, tx: &mpsc::Sender<Done>) {
    for job in jobs {
        let tx = tx.clone();
        std::thread::spawn(move || {
            // The receiver only goes away when the TUI is quitting.
            let _ = tx.send(run_job(job));
        });
    }
}

/// Run a job. Sign-in is the only POST; syncing is GETs only.
fn run_job(job: Job) -> Done {
    match job {
        Job::SignIn { name, server, password } => {
            let result = sync::sign_in(&name, server, &password).map_err(|e| format!("{e:#}"));
            Done::SignedIn { name, result }
        }
        Job::Sync { name } => {
            let attempt = || -> Result<_> {
                let (_, server) = Config::load()?.resolve_server(Some(&name))?;
                let session = config::load_session(&name)?.context("not signed in")?;
                let client = Client::with_token(&server, &session.token)?;
                sync::sync(&name, &client)
            };
            match attempt() {
                Ok(snap) => Done::Synced { name, result: Ok(snap), unauthorized: false },
                Err(e) => {
                    Done::Synced { unauthorized: ApiError::is_unauthorized(&e), name, result: Err(format!("{e:#}")) }
                }
            }
        }
    }
}
