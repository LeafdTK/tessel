use crate::vercel::{Account, Sandbox, Saved};
use anyhow::Context;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_MS: u64 = 24 * 3600 * 1000;
const HANDOFF_MS: u64 = MAX_MS - 25 * 60 * 1000;
const AHEAD_MS: u64 = 40 * 60 * 1000;
const CHECK: Duration = Duration::from_secs(5 * 60);
const RELAY_FOR: Duration = Duration::from_secs(40 * 60);

pub fn start_script(home: &Path) -> PathBuf {
    home.join("remote").join("start.sh")
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn write_start(home: &Path, port: u16) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let mut s = String::from("#!/bin/sh\n");
    for k in ["TESSEL_HOME", "PATH", "SHELL", crate::net::ENV] {
        if let Ok(v) = std::env::var(k) {
            s.push_str(&format!("export {k}={}\n", quote(&v)));
        }
    }
    let log = home.join("remote").join("keep.log");
    s.push_str(&format!("exec {} remote keep --port {port} >> {} 2>&1\n", quote(&exe.to_string_lossy()), quote(&log.to_string_lossy())));
    let path = start_script(home);
    std::fs::create_dir_all(path.parent().context("no folder")?)?;
    let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o700).open(&path)?;
    f.write_all(s.as_bytes())?;
    Ok(())
}

fn hold(home: &Path) -> anyhow::Result<Option<std::fs::File>> {
    let dir = home.join("remote");
    std::fs::create_dir_all(&dir)?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("keep.lock"))?;
    use std::os::fd::AsRawFd;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Ok(None);
    }
    std::fs::write(dir.join("keep.pid"), std::process::id().to_string())?;
    Ok(Some(f))
}

pub fn always_on(home: &Path) -> Option<Sandbox> {
    let saved = Saved::load(home);
    let me = saved.me.filter(|_| saved.always_on)?;
    Some(Sandbox { name: me, team: saved.team, project: saved.project, vcpus: 2, path: None, persistent: true, image: None })
}

pub fn extension(now_ms: u64, started_ms: u64, timeout_ms: u64) -> Option<u64> {
    let age = now_ms.saturating_sub(started_ms);
    let want = (age + AHEAD_MS).min(MAX_MS - 60_000);
    (want > timeout_ms + 60_000).then(|| want - timeout_ms)
}

pub fn handing_off(now_ms: u64, started_ms: u64) -> bool {
    started_ms > 0 && now_ms.saturating_sub(started_ms) >= HANDOFF_MS
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub async fn keep(home: &Path, port: u16) -> anyhow::Result<()> {
    let Some(_lock) = hold(home)? else {
        eprintln!("tessel keep: another one keeps this box");
        return Ok(());
    };
    write_start(home, port)?;
    let exe = std::env::current_exe()?;
    {
        let exe = exe.clone();
        tokio::spawn(async move {
            loop {
                let _ = tokio::process::Command::new(&exe).arg("version").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
    }
    if let Some(me) = always_on(home) {
        let home = home.to_owned();
        tokio::spawn(async move {
            loop {
                if let Err(e) = stay(&home, &me).await {
                    eprintln!("tessel keep: keeping {} running: {e:#}", me.name);
                }
                tokio::time::sleep(CHECK).await;
            }
        });
    }
    loop {
        let status = tokio::process::Command::new(&exe).args(["remote", "serve-ws", "--port", &port.to_string()]).stdin(std::process::Stdio::null()).kill_on_drop(true).status().await;
        eprintln!("tessel keep: the service stopped ({status:?}); starting it again");
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn stay(home: &Path, me: &Sandbox) -> anyhow::Result<()> {
    let acct = Account::load(home, me)?;
    let now = acct.now(&me.name).await?.context("vercel doesn't know this sandbox")?;
    let t = now_ms();
    if handing_off(t, now.started_ms) {
        return hand_over(&acct, me, &now.session).await;
    }
    if let Some(by) = extension(t, now.started_ms, now.timeout_ms) {
        acct.extend(&now.session, Duration::from_millis(by)).await?;
    }
    Ok(())
}

async fn hand_over(acct: &Account, me: &Sandbox, session: &str) -> anyhow::Result<()> {
    relay(acct, me).await?;
    eprintln!("tessel keep: handed over to the relay; stopping for a fresh session");
    tokio::time::sleep(Duration::from_secs(60)).await;
    acct.stop(session).await
}

pub async fn handoff(home: &Path) -> anyhow::Result<()> {
    let me = always_on(home).context("this box isn't kept running (tesselctl host keep NAME on, from the mac)")?;
    let acct = Account::load(home, &me)?;
    let now = acct.now(&me.name).await?.context("vercel doesn't know this sandbox")?;
    hand_over(&acct, &me, &now.session).await
}

pub fn relay_name(hub: &str) -> String {
    format!("{hub}-relay")
}

async fn relay(acct: &Account, me: &Sandbox) -> anyhow::Result<()> {
    let name = relay_name(&me.name);
    acct.remove(&name).await?;
    let sb = Sandbox { name: name.clone(), team: me.team.clone(), project: me.project.clone(), vcpus: 1, path: None, persistent: false, image: None };
    let session = acct.create_for(&sb, RELAY_FOR).await?;
    let started = start_relay(acct, me, &session.id, &name).await;
    if started.is_err() {
        let _ = acct.remove(&name).await;
    }
    started
}

async fn start_relay(acct: &Account, me: &Sandbox, session: &str, name: &str) -> anyhow::Result<()> {
    let (code, out) = acct.run(session, "mkdir", &["-p", "/tmp/relay"], &[]).await?;
    anyhow::ensure!(code == 0, "making the relay's folder: {out}");
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("no folder")?;
    let tar = tokio::process::Command::new("tar").arg("-czf").arg("-").arg("-C").arg(dir).arg(exe.file_name().context("no name")?).output().await?;
    anyhow::ensure!(tar.status.success(), "packing tesselctl: {}", String::from_utf8_lossy(&tar.stderr));
    acct.upload(session, "/tmp/relay", tar.stdout, &mut |_| {}).await?;
    let token = crate::vercel::token().context("no vercel token here")?;
    let team = acct.team().to_owned();
    let project = acct.project().to_owned();
    let home = std::env::var("TESSEL_HOME").unwrap_or_else(|_| format!("{}/.tessel", crate::vercel::THERE));
    let env = [("VERCEL_TOKEN", token.as_str()), ("VERCEL_TEAM_ID", team.as_str()), ("VERCEL_PROJECT_ID", project.as_str()), ("TESSEL_HOME", "/tmp/relay-home")];
    let bin = format!("/tmp/relay/{}", exe.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| "tesselctl".into()));
    acct.start(session, &bin, &["remote", "relay", &me.name, &home, name], &env).await
}

pub async fn wake_hub(home: &Path, hub: &str, hub_home: &str, me: &str) -> anyhow::Result<()> {
    let sb = Sandbox { name: hub.to_owned(), team: None, project: None, vcpus: 2, path: None, persistent: true, image: None };
    let acct = Account::load(home, &sb)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
    loop {
        let now = acct.now(hub).await?.context("the hub is gone")?;
        if now.status == "stopped" {
            break;
        }
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "the hub never stopped (it's {})", now.status);
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    let session = acct.wake(&sb).await?.context("the hub is gone")?;
    let script = format!("{hub_home}/remote/start.sh");
    acct.start(&session.id, "sh", &[&script], &[]).await?;
    eprintln!("tessel relay: {hub} is running again ({})", session.id);
    acct.remove(me).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_pushed_out_ahead_of_its_age_and_never_past_a_day() {
        let start = 1_000_000;
        assert_eq!(extension(start + 60_000, start, 600_000), Some(AHEAD_MS + 60_000 - 600_000));
        assert_eq!(extension(start + 60_000, start, AHEAD_MS + 60_000), None, "far enough ahead already");
        assert_eq!(extension(start + MAX_MS - 10 * 60_000, start, MAX_MS - 60_000), None, "a day is the most vercel gives");
        assert!(extension(start + 20 * 3600 * 1000, start, 20 * 3600 * 1000).unwrap() + 20 * 3600 * 1000 <= MAX_MS - 60_000);
    }

    #[test]
    fn it_hands_over_before_the_day_runs_out() {
        let start = 1_000_000;
        assert!(!handing_off(start + 23 * 3600 * 1000, start));
        assert!(handing_off(start + HANDOFF_MS, start));
        const { assert!(HANDOFF_MS + 2 * 60_000 < MAX_MS, "the relay has time to start before the session ends") };
        assert!(!handing_off(start, 0), "a session it can't read never hands over");
    }

    #[test]
    fn the_start_script_quotes_what_it_was_given() {
        assert_eq!(quote("a b'c"), "'a b'\\''c'");
    }
}
