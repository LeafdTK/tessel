//! the tessel daemon. owns sessions, agent processes and their history.
//! clients are disposable; this is not.

/// one-line descriptions of tool calls. lives in the protocol crate so clients describe tools the same way.
pub use tessel_proto::activity;
pub mod accept;
pub mod board;
pub mod tryout;
pub mod walk;
pub mod browser;
pub mod land;
pub mod learned;
pub mod link;
pub mod lessons;
pub mod checkpoint;
pub mod design;
pub mod checkup;
pub mod calendar;
pub mod ci;
pub mod connection;
pub mod door;
pub mod egress;
pub mod held;
pub mod evidence;
pub mod glance;
pub mod grades;
pub mod guard;
pub mod keys;
pub mod lab;
pub mod machine;
pub mod meter;
pub mod handoff;
pub mod hub;
pub mod ics;
pub mod issues;
pub mod mcp;
pub mod oauth;
pub mod orphans;
pub mod passed;
pub mod peer;
pub mod procs;
pub mod profile;
pub mod mentions;
pub mod support;
pub mod proof;
pub mod prwatch;
pub mod reach;
pub mod rules;
pub mod projects;
pub mod paths;
pub mod reducer;
pub mod sandbox;
pub mod server;
pub mod setup;
pub mod ship;
pub mod slack;
pub mod slack_files;
pub mod split;
pub mod start;
pub mod store;
pub mod surely;
pub mod team;
pub mod term;
pub mod triggers;
pub mod views;
pub mod web;
pub mod workspace;
pub mod workflow;
pub mod worktree;
pub mod workers;
pub mod titles;

use anyhow::Context;
use tessel_agent::Backend;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use tokio::net::UnixListener;
use tokio::sync::mpsc;

/// holds the single-instance lock for as long as it lives.
pub struct InstanceLock {
    _file: std::fs::File,
}

impl InstanceLock {
    /// the descriptor it's held by.
    pub fn fd(&self) -> std::os::fd::RawFd {
        self._file.as_raw_fd()
    }
}

/// take the lock that says "i am the daemon for this home". fails if another
/// daemon already holds it. the lock dies with the process, so a crashed
/// daemon never leaves a stale one behind.
pub fn lock_instance(paths: &paths::Paths) -> anyhow::Result<InstanceLock> {
    std::fs::create_dir_all(&paths.home).with_context(|| format!("creating {}", paths.home.display()))?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(paths.lock())?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    anyhow::ensure!(rc == 0, "another tesseld is already running for {}", paths.home.display());
    Ok(InstanceLock { _file: file })
}

/// a running daemon, for embedding in tests.
pub struct Running {
    pub hub: mpsc::UnboundedSender<hub::HubMsg>,
    pub done: tokio::task::JoinHandle<()>,
    _lock: InstanceLock,
}

/// start serving on the socket in `cfg.paths`. returns once it is accepting connections.
pub async fn start(cfg: hub::Config, backend: Arc<dyn Backend>) -> anyhow::Result<Running> {
    start_with(cfg, backend, None).await
}

/// what a previous daemon handed over: terminals and agents to carry on with.
pub type Handoff = (handoff::Manifest, Vec<std::os::fd::OwnedFd>);

/// start, carrying on with what the previous daemon handed over: once it has
/// let go of the lock, and before anyone can connect.
pub async fn start_with(mut cfg: hub::Config, backend: Arc<dyn Backend>, mut taken: Option<Handoff>) -> anyhow::Result<Running> {
    // the lock, handed over with everything else: already ours.
    let passed = match &mut taken {
        Some((m, fds)) if m.lock => fds.pop().map(|fd| {
            let file = std::fs::File::from(fd);
            // the same open file the old daemon locked: locking it again just confirms it.
            let held = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
            (file, held)
        }),
        _ => None,
    };
    let lock = match (&taken, passed) {
        (_, Some((file, true))) => InstanceLock { _file: file },
        (None, _) => lock_instance(&cfg.paths)?,
        (Some(_), _) => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                match lock_instance(&cfg.paths) {
                    Ok(l) => break l,
                    Err(e) if std::time::Instant::now() >= deadline => return Err(e.context("the previous daemon never let go")),
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
                }
            }
        }
    };
    if let Some((m, _)) = &taken {
        cfg.adopted = m.agents.iter().map(|a| a.session).collect();
        cfg.carried = m.agents.iter().filter(|a| a.state.is_some()).map(|a| a.session).collect();
    }
    cfg.lock_fd = Some(lock._file.as_raw_fd());
    let handed_over = cfg.handed_over.clone();
    let socket = cfg.paths.socket();
    paths::check_socket_path(&socket)?;
    // we hold the lock, so any socket file here was left by a daemon that is gone.
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).with_context(|| format!("binding {}", socket.display()))?;

    let store = store::Store::open(&cfg.paths.db())?;
    let (tx, rx) = mpsc::unbounded_channel();
    let mut hub = hub::Hub::load(cfg, store, backend, tx.clone()).await?;
    if let Some((m, fds)) = taken {
        hub.adopt(m, fds);
    }
    let server = tokio::spawn(server::serve(listener, tx.clone()));
    let done = tokio::spawn(async move {
        hub.run(rx).await;
        server.abort();
        // handed over: the path is the new daemon's socket now.
        if !handed_over.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = std::fs::remove_file(socket);
        }
    });
    Ok(Running { hub: tx, done, _lock: lock })
}
