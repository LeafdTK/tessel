use crate::hub::HubMsg;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tessel_client::Client;
use tessel_proto::task::{Task, TaskAct};
use tessel_proto::{Event, Request, Response};
use tessel_remote::hosts::{Host, Hosts};
use tessel_remote::setup::{Options, Said};
use tessel_remote::vercel::{Account, Sandbox};
use tokio::sync::mpsc;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Config {
    #[serde(default = "four")]
    pub vcpus: u32,
    #[serde(default)]
    pub images: HashMap<String, String>,
}

fn four() -> u32 {
    4
}

impl Config {
    pub fn image_for(&self, repo: &str) -> Option<String> {
        self.images.get(repo).or_else(|| self.images.get("*")).cloned()
    }
}

pub fn config(home: &Path) -> Option<Config> {
    serde_json::from_slice(&std::fs::read(home.join("workers.json")).ok()?).ok()
}

pub fn is_worker(home: &Path) -> bool {
    home.join("worker").is_file()
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Placement {
    pub worker: String,
    pub remote: String,
    #[serde(default)]
    pub notes_before: usize,
}

fn placed_path(home: &Path) -> PathBuf {
    home.join("placed.json")
}

pub fn load_placed(home: &Path) -> HashMap<String, Placement> {
    std::fs::read(placed_path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_placed(home: &Path, placed: &HashMap<String, Placement>) {
    if let Ok(b) = serde_json::to_vec_pretty(placed) {
        let _ = std::fs::write(placed_path(home), b);
    }
}

pub fn worker_name(task: &str) -> String {
    format!("w-{}", task.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>())
}

const UNANSWERED: u32 = 6;

pub enum Cmd {
    Place { task: Box<Task>, image: String, vcpus: u32, notes_before: usize },
    Watch { task: String, at: Placement },
    Act { worker: String, remote: String, act: TaskAct },
    Retire { worker: String },
}

pub enum Heard {
    Placed { task: String, at: Placement },
    Failed { task: String, why: String },
    Mirrored { task: String, remote: Box<Task> },
    ActFailed { task: String, why: String },
    Gone { task: String },
}

type Links = Arc<Mutex<HashMap<String, Arc<Client>>>>;

pub fn start(home: PathBuf, hub: mpsc::UnboundedSender<HubMsg>) -> mpsc::UnboundedSender<Cmd> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
    let links: Links = Arc::default();
    let mut watching: HashMap<String, tokio::task::AbortHandle> = HashMap::new();
    tokio::spawn(async move {
        while let Some(cmd) = rx.recv().await {
            match cmd {
                Cmd::Place { task, image, vcpus, notes_before } => {
                    let (home, hub, links) = (home.clone(), hub.clone(), links.clone());
                    let id = task.id.clone();
                    let worker = worker_name(&id);
                    let watch = tokio::spawn(async move {
                        match place(&home, &task, &image, vcpus).await {
                            Ok(remote) => {
                                let at = Placement { worker: worker_name(&task.id), remote, notes_before };
                                let _ = hub.send(HubMsg::Fleet(Heard::Placed { task: task.id.clone(), at: at.clone() }));
                                watch(&home, &task.id, &at, &hub, &links).await;
                            }
                            Err(e) => {
                                if let Err(r) = retire(&home, &worker_name(&id)).await {
                                    eprintln!("tesseld: cleaning up {}: {r:#}", worker_name(&id));
                                }
                                let _ = hub.send(HubMsg::Fleet(Heard::Failed { task: id, why: format!("{e:#}") }));
                            }
                        }
                    });
                    watching.insert(worker, watch.abort_handle());
                }
                Cmd::Watch { task, at } => {
                    let (home, hub, links) = (home.clone(), hub.clone(), links.clone());
                    let worker = at.worker.clone();
                    let watch = tokio::spawn(async move { watch(&home, &task, &at, &hub, &links).await });
                    watching.insert(worker, watch.abort_handle());
                }
                Cmd::Act { worker, remote, act } => {
                    let (hub, links) = (hub.clone(), links.clone());
                    tokio::spawn(async move {
                        let client = links.lock().unwrap().get(&worker).cloned();
                        let result = match client {
                            Some(c) => c.request(Request::TaskAct { id: remote.clone(), act }).await.map(|_| ()).map_err(|e| e.to_string()),
                            None => Err(format!("{worker} isn't reachable right now")),
                        };
                        if let Err(why) = result {
                            let _ = hub.send(HubMsg::Fleet(Heard::ActFailed { task: remote, why }));
                        }
                    });
                }
                Cmd::Retire { worker } => {
                    if let Some(w) = watching.remove(&worker) {
                        w.abort();
                    }
                    links.lock().unwrap().remove(&worker);
                    let home = home.clone();
                    tokio::spawn(async move {
                        if let Err(e) = retire(&home, &worker).await {
                            eprintln!("tesseld: retiring {worker}: {e:#}");
                        }
                    });
                }
            }
        }
    });
    tx
}

async fn watch(home: &Path, task: &str, at: &Placement, hub: &mpsc::UnboundedSender<HubMsg>, links: &Links) {
    let mut misses = 0;
    loop {
        let host = Hosts::load(home).get(&at.worker).cloned();
        let Some(host) = host else {
            let _ = hub.send(HubMsg::Fleet(Heard::Gone { task: task.to_owned() }));
            return;
        };
        if misses >= 3 && !exists(home, &host).await {
            let _ = hub.send(HubMsg::Fleet(Heard::Gone { task: task.to_owned() }));
            return;
        }
        if misses >= UNANSWERED {
            if let Err(e) = retire(home, &at.worker).await {
                eprintln!("tesseld: retiring {} that stopped answering: {e:#}", at.worker);
            }
            let _ = hub.send(HubMsg::Fleet(Heard::Gone { task: task.to_owned() }));
            return;
        }
        match tessel_remote::connect(home, &host, "tessel-hub").await {
            Ok(mut c) => {
                misses = 0;
                let client = Arc::new(c.client);
                links.lock().unwrap().insert(at.worker.clone(), client.clone());
                if let Ok(Response::Tasks { tasks }) = client.request(Request::TaskList).await
                    && let Some(t) = tasks.into_iter().find(|t| t.id == at.remote)
                {
                    let _ = hub.send(HubMsg::Fleet(Heard::Mirrored { task: task.to_owned(), remote: Box::new(t) }));
                }
                while let Some(ev) = c.events.recv().await {
                    if let Event::TaskUpdated { task: t } = ev
                        && t.id == at.remote
                    {
                        let _ = hub.send(HubMsg::Fleet(Heard::Mirrored { task: task.to_owned(), remote: Box::new(t) }));
                    }
                }
                links.lock().unwrap().remove(&at.worker);
                drop(c.link);
            }
            Err(e) => {
                misses += 1;
                eprintln!("tesseld: reaching {}: {e:#}", at.worker);
            }
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

async fn exists(home: &Path, host: &Host) -> bool {
    let Some(sb) = host.vercel.clone() else { return true };
    match Account::load(home, &sb) {
        Ok(acct) => !matches!(acct.now(&sb.name).await, Ok(None)),
        Err(_) => true,
    }
}

async fn place(home: &Path, task: &Task, image: &str, vcpus: u32) -> anyhow::Result<String> {
    let name = worker_name(&task.id);
    let acct = Account::load(home, &Sandbox { name: image.to_owned(), team: None, project: None, vcpus, path: None, persistent: true })?;
    let snapshot = acct.snapshot_of(image).await?;
    acct.remove(&name).await?;
    let fresh = acct.create_from(&name, vcpus, &snapshot).await?;
    let (code, out) = acct.run(&fresh.id, "sh", &["-c", tessel_remote::vercel::FRESH_IDENTITY], &[]).await?;
    anyhow::ensure!(code == 0, "giving {name} its own identity: {out}");
    let mut host = Host::sandbox(&name, vcpus);
    host.id = name.clone();
    if let Some(sb) = host.vercel.as_mut() {
        sb.persistent = false;
    }
    let mut hosts = Hosts::load(home);
    hosts.remove(&name);
    hosts.put(host.clone());
    hosts.save(home)?;
    let opts = Options { claude: false, ..Options::default() };
    let result = tessel_remote::setup::setup(home, &mut host, &opts, &mut |s| {
        if let Said::Step(s) = s {
            eprintln!("tesseld: {name}: {s}");
        }
    })
    .await;
    let mut hosts = Hosts::load(home);
    hosts.put(host.clone());
    hosts.save(home)?;
    result?;
    let sb = host.vercel.clone().unwrap_or_default();
    let session = acct.wake(&sb).await?.ok_or_else(|| anyhow::anyhow!("{name} went away"))?;
    let read = |f: &str| std::fs::read_to_string(home.join("remote").join(f)).unwrap_or_default().trim().to_owned();
    let (claude, gh) = (read("claude-token"), read("gh-token"));
    let url = crate::board::git(Path::new(&task.repo), &["remote", "get-url", "origin"]).unwrap_or_default();
    let env = [("CLAUDE", claude.as_str()), ("GHT", gh.as_str()), ("REPO", task.repo.as_str()), ("URL", url.trim())];
    let (code, out) = acct.run(&session.id, "sh", &["-c", MAKE_WORKER], &env).await?;
    anyhow::ensure!(code == 0, "getting {name} ready: {}", out.trim().lines().last().unwrap_or("it failed"));
    let create = Request::TaskCreate {
        repo: task.repo.clone(),
        title: task.title.clone(),
        spec: task.spec.clone(),
        deps: Vec::new(),
        parent: None,
        ready: true,
        budget_usd: task.budget_usd,
        plan: false,
        from: None,
        attachments: Vec::new(),
        land: task.land.clone(),
    };
    let mut last = String::new();
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let c = match tessel_remote::connect(home, &host, "tessel-hub").await {
            Ok(c) => c,
            Err(e) => {
                last = format!("{e:#}");
                continue;
            }
        };
        match c.client.request(create.clone()).await {
            Ok(Response::Task { task }) => return Ok(task.id),
            Ok(other) => anyhow::bail!("{name} didn't take the task: {other:?}"),
            Err(e) => last = e.to_string(),
        }
    }
    anyhow::bail!("{name} didn't take the task: {last}")
}

async fn retire(home: &Path, worker: &str) -> anyhow::Result<()> {
    let mut hosts = Hosts::load(home);
    let sb = hosts.get(worker).and_then(|h| h.vercel.clone()).unwrap_or(Sandbox { name: worker.to_owned(), team: None, project: None, vcpus: 1, path: None, persistent: false });
    if hosts.remove(worker) {
        hosts.save(home)?;
    }
    let _ = std::fs::remove_file(home.join("remote").join(format!("{worker}.token")));
    Account::load(home, &sb)?.remove(&sb.name).await
}

const MAKE_WORKER: &str = r#"set -e
umask 077
t="$HOME/.tessel"
mkdir -p "$t/remote"
: > "$t/worker"
[ -n "$CLAUDE" ] && printf %s "$CLAUDE" > "$t/remote/claude-token"
[ -n "$GHT" ] && printf %s "$GHT" > "$t/remote/gh-token"
rm -f "$t/tessel.db" "$t/tessel.db-wal" "$t/tessel.db-shm" "$t/support.json" "$t/placed.json" "$t/workers.json"
rm -rf "$t/mentions"
if [ ! -d "$REPO/.git" ] && [ -n "$URL" ]; then
  mkdir -p "$(dirname "$REPO")"
  GH_TOKEN="$GHT" gh repo clone "$URL" "$REPO"
fi
TESSEL_HOME="$t" PATH="$t/bin:$HOME/.local/bin:$PATH" "$t/bin/tesselctl" daemon restart --now >/dev/null 2>&1 || true
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_is_named_for_its_task_in_what_vercel_takes() {
        assert_eq!(worker_name("tC8a5"), "w-tc8a5");
        assert_eq!(worker_name("t-1_2"), "w-t12");
    }

    #[test]
    fn an_image_is_the_repos_own_or_the_default() {
        let c = Config { vcpus: 4, images: HashMap::from([("/r/orchard".into(), "orcharddev".into()), ("*".into(), "base".into())]) };
        assert_eq!(c.image_for("/r/orchard").as_deref(), Some("orcharddev"));
        assert_eq!(c.image_for("/r/other").as_deref(), Some("base"));
        assert_eq!(Config { vcpus: 4, images: HashMap::new() }.image_for("/r/x"), None);
    }

    #[test]
    fn placements_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("tessel-placed-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut p = HashMap::new();
        p.insert("t1".to_owned(), Placement { worker: "w-t1".into(), remote: "tab".into(), notes_before: 2 });
        save_placed(&dir, &p);
        assert_eq!(load_placed(&dir), p);
        let _ = std::fs::remove_dir_all(dir);
    }
}
