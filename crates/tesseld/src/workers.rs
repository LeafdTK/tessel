use crate::hub::HubMsg;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tessel_client::Client;
use tessel_proto::task::{Task, TaskAct, TaskLook};
use tessel_proto::checks::{CheckRan, ChecksAsk};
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
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub from: HashMap<String, String>,
}

const BASE: &str = include_str!("base.sh");
const BASE_IMAGE: &str = "vercel/sandbox/universal:latest";
const BASE_FOR: Duration = Duration::from_secs(30 * 60);

pub fn base_name() -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (BASE_IMAGE, BASE).hash(&mut h);
    format!("base-{:08x}", h.finish() as u32)
}

fn is_base(image: &str) -> bool {
    image.starts_with("base-")
}

fn four() -> u32 {
    4
}

impl Config {
    pub fn image_for(&self, repo: &str) -> Option<String> {
        let any = self.images.get("*").map(|i| if i == "base" { base_name() } else { i.clone() });
        let own = self.images.get(repo).filter(|i| any.as_ref().is_none_or(|a| !is_base(a) || !i.starts_with("warm-") || self.from.get(*i) == Some(a)));
        own.cloned().or(any)
    }
}

pub fn can_clone(repo: &str) -> bool {
    crate::board::git(Path::new(repo), &["remote", "get-url", "origin"]).is_some_and(|url| !url.is_empty())
}

pub fn config(home: &Path) -> Option<Config> {
    serde_json::from_slice(&std::fs::read(home.join("workers.json")).ok()?).ok()
}

pub fn use_image(home: &Path, repo: &str, image: &str, from: &str) -> anyhow::Result<Option<String>> {
    let mut cfg = config(home).ok_or_else(|| anyhow::anyhow!("there's no workers.json"))?;
    let old = cfg.images.insert(repo.to_owned(), image.to_owned());
    let started = if is_base(from) { Some(from.to_owned()) } else { cfg.from.get(from).cloned() };
    if let Some(old) = &old {
        cfg.from.remove(old);
    }
    if let Some(b) = started {
        cfg.from.insert(image.to_owned(), b);
    }
    std::fs::write(home.join("workers.json"), serde_json::to_vec_pretty(&cfg)?)?;
    Ok(old)
}

pub const WARM_EVERY: Duration = Duration::from_secs(60 * 60);

pub fn wants_warm(image: &str, last: Option<std::time::Instant>, now: std::time::Instant, merged: bool) -> bool {
    match last {
        Some(at) => merged && now.duration_since(at) >= WARM_EVERY,
        None => !image.starts_with("warm-") || merged,
    }
}

pub fn warm_name(repo: &str, now_ms: u64) -> String {
    let slug: String = Path::new(repo).file_name().map(|f| f.to_string_lossy().to_ascii_lowercase()).unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric()).take(20).collect();
    format!("warm-{slug}-{:x}", now_ms / 60_000)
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
    #[serde(default)]
    pub repo: String,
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

const UNANSWERED: u32 = 10;
const KEEP_WITHIN: Duration = Duration::from_secs(120);
const HEARTBEAT: Duration = Duration::from_secs(60);
const ANSWER: Duration = Duration::from_secs(30);

pub enum Cmd {
    Place { task: Box<Task>, image: String, vcpus: u32, notes_before: usize },
    Watch { task: String, at: Placement },
    Act { worker: String, remote: String, act: TaskAct },
    Look { worker: String, remote: String, frame: bool, answer: tokio::sync::oneshot::Sender<Result<TaskLook, String>> },
    Link { worker: String, remote: String, port: Option<u16>, close: bool, edits: bool, see: String, answer: tokio::sync::oneshot::Sender<Result<Response, String>> },
    Retire { worker: String, keep: Option<Keep> },
    Warm { repo: String, image: String, vcpus: u32 },
}

#[derive(Clone, Debug)]
pub struct Keep {
    pub task: String,
    pub remote: String,
    pub repo: String,
}

pub enum Heard {
    Placed { task: String, at: Placement },
    Failed { task: String, why: String },
    Mirrored { task: String, remote: Box<Task> },
    ActFailed { task: String, why: String },
    Gone { task: String },
    Usage { windows: Vec<tessel_proto::UsageWindow> },
    Kept { task: String, at: String },
    Warmed { repo: String, image: String, secs: u64, said: String },
    Filed { task: String, remote: Box<Task> },
    WarmFailed { repo: String, why: String },
}

type Links = Arc<Mutex<HashMap<String, Arc<Client>>>>;

pub fn start(home: PathBuf, hub: mpsc::UnboundedSender<HubMsg>) -> mpsc::UnboundedSender<Cmd> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
    if config(&home).is_some() && !is_worker(&home) {
        tokio::spawn(sweep(home.clone()));
    }
    let links: Links = Arc::default();
    let mut watching: HashMap<String, tokio::task::AbortHandle> = HashMap::new();
    let mut retiring: HashMap<String, tokio::task::JoinHandle<()>> = HashMap::new();
    tokio::spawn(async move {
        while let Some(cmd) = rx.recv().await {
            match cmd {
                Cmd::Place { task, image, vcpus, notes_before } => {
                    let (home, hub, links) = (home.clone(), hub.clone(), links.clone());
                    let id = task.id.clone();
                    let worker = worker_name(&id);
                    if let Some(before) = watching.remove(&worker) {
                        before.abort();
                        before_ends(&before).await;
                    }
                    links.lock().unwrap().remove(&worker);
                    let leaving = retiring.remove(&worker);
                    let watch = tokio::spawn(async move {
                        if let Some(l) = leaving {
                            let _ = l.await;
                        }
                        match place(&home, &task, &image, vcpus).await {
                            Ok(remote) => {
                                let at = Placement { worker: worker_name(&task.id), remote, notes_before, repo: task.repo.clone() };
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
                        let link = || links.lock().unwrap().get(&worker).cloned();
                        let tries = relay(link, &worker, &remote, &act, ACT_TRIES, ACT_RETRY).await;
                        if let Err(why) = tries {
                            let _ = hub.send(HubMsg::Fleet(Heard::ActFailed { task: remote, why }));
                        }
                    });
                }
                Cmd::Look { worker, remote, frame, answer } => {
                    let link = links.lock().unwrap().get(&worker).cloned();
                    tokio::spawn(async move {
                        let _ = answer.send(look(link, &worker, &remote, frame).await);
                    });
                }
                Cmd::Link { worker, remote, port, close, edits, see, answer } => {
                    let (home, link) = (home.clone(), links.lock().unwrap().get(&worker).cloned());
                    tokio::spawn(async move {
                        let _ = answer.send(app_link(&home, link, &worker, &remote, port, close, edits, see).await);
                    });
                }
                Cmd::Warm { repo, image, vcpus } => {
                    let (home, hub) = (home.clone(), hub.clone());
                    tokio::spawn(async move {
                        let began = std::time::Instant::now();
                        match warm(&home, &repo, &image, vcpus).await {
                            Ok((made, said)) => {
                                match use_image(&home, &repo, &made, &image) {
                                    Ok(Some(old)) if old.starts_with("warm-") && old != made => {
                                        if let Ok(acct) = Account::load(&home, &Sandbox { name: old.clone(), team: None, project: None, vcpus, path: None, persistent: true, image: None }) {
                                            let _ = acct.remove(&old).await;
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(e) => {
                                        let _ = hub.send(HubMsg::Fleet(Heard::WarmFailed { repo, why: format!("{e:#}") }));
                                        return;
                                    }
                                }
                                let _ = hub.send(HubMsg::Fleet(Heard::Warmed { repo, image: made, secs: began.elapsed().as_secs(), said }));
                            }
                            Err(e) => {
                                let _ = hub.send(HubMsg::Fleet(Heard::WarmFailed { repo, why: format!("{e:#}") }));
                            }
                        }
                    });
                }
                Cmd::Retire { worker, keep } => {
                    if let Some(w) = watching.remove(&worker) {
                        w.abort();
                    }
                    links.lock().unwrap().remove(&worker);
                    let (home, hub) = (home.clone(), hub.clone());
                    if let Some(k) = &keep {
                        KEEPING.lock().unwrap().insert(k.task.clone(), Kept::Copying);
                    }
                    retiring.retain(|_, r| !r.is_finished());
                    let name = worker.clone();
                    let leaves = tokio::spawn(async move {
                        if let Some(k) = keep {
                            keep_work(&home, &worker, &k, &hub).await;
                        }
                        if let Err(e) = retire(&home, &worker).await {
                            eprintln!("tesseld: retiring {worker}: {e:#}");
                        }
                    });
                    retiring.insert(name, leaves);
                }
            }
        }
    });
    tx
}

struct Lent {
    home: PathBuf,
    name: String,
}

impl Lent {
    fn new(home: &Path, name: String) -> Self {
        LENT.lock().unwrap().insert(name.clone());
        Self { home: home.to_owned(), name }
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        let (home, name) = (self.home.clone(), self.name.clone());
        tokio::spawn(async move {
            if let Err(e) = write_off(&home, &named(&name)).await {
                eprintln!("tesseld: removing {name}: {e:#}");
            }
            LENT.lock().unwrap().remove(&name);
        });
    }
}

static LENT: LazyLock<Mutex<std::collections::HashSet<String>>> = LazyLock::new(Default::default);
const SWEEPS: Duration = Duration::from_secs(20 * 60);
const SAID_AGAIN: Duration = Duration::from_secs(45);

async fn sweep(home: PathBuf) {
    if tessel_remote::vercel::Saved::load(&home).me.is_none() {
        return;
    }
    loop {
        if let Ok(acct) = Account::load(&home, &named("h-"))
            && let Ok(there) = acct.named(HELPER).await
        {
            let gone = strays(&there, &LENT.lock().unwrap());
            let mut going = tokio::task::JoinSet::new();
            for name in gone {
                let home = home.clone();
                going.spawn(async move {
                    match write_off(&home, &named(&name)).await {
                        Ok(()) => eprintln!("tesseld: {} removed {name}, which nobody was using", clock()),
                        Err(e) => eprintln!("tesseld: removing {name}: {e:#}"),
                    }
                });
            }
            going.join_all().await;
        }
        tokio::time::sleep(SWEEPS).await;
    }
}

const HELPER: &str = "h-";

fn strays(there: &[String], lent: &std::collections::HashSet<String>) -> Vec<String> {
    there.iter().filter(|n| n.starts_with(HELPER) && n.matches('-').count() == 3 && !lent.contains(*n)).cloned().collect()
}
const MOST_BUSY: usize = 40;
const BOX_TRIES: u32 = 3;
const ON_ITS_OWN: &str = "there: ";
const HELP_FOR: Duration = Duration::from_secs(50 * 60);
const GLANCE: Duration = Duration::from_secs(6);
const BLIND: u32 = 10;

fn named(name: &str) -> Sandbox {
    Sandbox { name: name.to_owned(), team: None, project: None, vcpus: 1, path: None, persistent: false, image: None }
}

async fn help(home: PathBuf, worker: String, links: Links, ask: ChecksAsk) {
    let repo = ask.repo.clone();
    let image = config(&home).and_then(|c| Some((c.image_for(&repo)?, c.vcpus)));
    let took = crate::split::times(&home).remove(&repo).unwrap_or_default();
    let free = MOST_BUSY.saturating_sub(LENT.lock().unwrap().len());
    let plan = crate::split::plan(&ask.heavy, &took, crate::split::MOST_BOXES.min(free));
    let ready = image.filter(|_| free > 0 && !plan.is_empty() && !ask.sha.is_empty());
    let said = tell(&links, &worker, Request::ChecksTaken { id: ask.id.clone(), yes: ready.is_some() }).await;
    let Some((image, vcpus)) = ready.filter(|_| said) else { return };
    let short: String = ask.id.chars().take(8).chain(uuid::Uuid::new_v4().simple().to_string().chars().take(4)).collect();
    let boxes: Vec<Lent> = (0..plan.len()).map(|n| Lent::new(&home, format!("{HELPER}{}-{short}-{n}", worker.trim_start_matches("w-")))).collect();
    eprintln!("tesseld: {} {worker}: {} checks on {} boxes at {}", clock(), ask.heavy.len(), plan.len(), ask.sha.chars().take(9).collect::<String>());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut going = tokio::task::JoinSet::new();
    let queue: Queue = Arc::new(Mutex::new(crate::split::queue(&plan)));
    let still = Arc::new(std::sync::atomic::AtomicUsize::new(boxes.len()));
    for lent in boxes {
        let (home, ask, image, tx, queue, still) = (home.clone(), ask.clone(), image.clone(), tx.clone(), queue.clone(), still.clone());
        going.spawn(async move {
            let mut now = None;
            let mut lent = lent;
            for again in 1..=BOX_TRIES {
                let Err(e) = on_a_box(&home, &lent.name, &image, vcpus, &ask, &queue, &mut now, &tx).await else { break };
                let more = again < BOX_TRIES && !e.to_string().starts_with(ON_ITS_OWN);
                eprintln!("tesseld: {} {}: {e:#}{}", clock(), lent.name, if more { ": trying another box" } else { "" });
                if !more {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
                lent = Lent::new(&home, format!("{}r{again}", lent.name.split('r').next().unwrap_or(&lent.name)));
            }
            drop(lent);
            let last = still.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1;
            let nobodys: Vec<crate::split::Piece> = if last { queue.lock().unwrap().drain(..).collect() } else { Vec::new() };
            for p in now.into_iter().chain(nobodys) {
                let _ = tx.send(CheckRan { command: p.command, ..Default::default() });
            }
        });
    }
    drop(tx);
    let mut gathered = crate::split::Gathered::new(&plan);
    let mut learned = took;
    while let Some(part) = rx.recv().await {
        let Some((whole, sum)) = gathered.add(part) else { continue };
        if whole.ran && whole.ok {
            let pieces = plan.iter().flatten().filter(|p| p.command == whole.command).count();
            if ask.heavy.iter().any(|h| h.command == whole.command && h.specs == 0) {
                crate::split::learn(&mut learned, &whole.command, pieces, sum, whole.ms);
                crate::split::keep_times(&home, &repo, learned.clone());
            }
        }
        eprintln!("tesseld: {} {worker}: {} {} in {} s", clock(), short_name(&whole.command), if whole.ok { "passed" } else if whole.ran { "failed" } else { "couldn't run" }, whole.ms / 1000);
        tell(&links, &worker, Request::ChecksDone { id: ask.id.clone(), ran: whole }).await;
    }
}

fn clock() -> String {
    let day = crate::hub::now_ms() / 1000 % 86_400;
    format!("{:02}:{:02} UTC", day / 3600, day / 60 % 60)
}

fn short_name(command: &str) -> String {
    let at = ["pnpm ", "npm ", "yarn ", "bun ", "npx ", "cargo ", "go "].iter().filter_map(|w| command.rfind(&format!(" {w}")).map(|i| i + 1)).max().unwrap_or(0);
    let said: String = command[at..].chars().take(90).collect();
    if said.len() < command.len() - at { format!("{said}…") } else { said }
}

async fn tell(links: &Links, worker: &str, said: Request) -> bool {
    for _ in 0..12 {
        let link = links.lock().unwrap().get(worker).cloned();
        if let Some(c) = link {
            match tokio::time::timeout(ANSWER, c.request(said.clone())).await {
                Ok(Ok(_)) => return true,
                Ok(Err(tessel_client::ClientError::Rpc(_))) => return false,
                _ => {}
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    false
}

type Queue = Arc<Mutex<std::collections::VecDeque<crate::split::Piece>>>;

#[allow(clippy::too_many_arguments)]
async fn on_a_box(home: &Path, name: &str, image: &str, vcpus: u32, ask: &ChecksAsk, queue: &Queue, now: &mut Option<crate::split::Piece>, tx: &mpsc::UnboundedSender<CheckRan>) -> anyhow::Result<()> {
    use base64::Engine as _;
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    let next = || queue.lock().unwrap().pop_front();
    if now.is_none() && queue.lock().unwrap().is_empty() {
        return Ok(());
    }
    let acct = Account::load(home, &Sandbox { name: image.to_owned(), team: None, project: None, vcpus, path: None, persistent: true, image: None })?;
    let snapshot = snapshot_for(home, &acct, image).await?;
    acct.remove(name).await?;
    let made = acct.lend(name, vcpus, &snapshot, HELP_FOR).await?;
    if now.is_none() {
        *now = next();
    }
    let Some(piece) = now.as_ref() else { return Ok(()) };
    let items = b64(&piece.run);
    let _ = acct.run(&made.id, "sh", &["-c", SWAP], &[]).await;
    let gh = std::fs::read_to_string(home.join("remote").join("gh-token")).unwrap_or_default().trim().to_owned();
    let first = ask.first.iter().map(|c| b64(c)).collect::<Vec<_>>().join(" ");
    let setup = if ask.setup.trim().is_empty() { String::new() } else { b64(&ask.setup) };
    let there = tessel_remote::vercel::service_env("/vercel", None);
    let mut env = vec![("GHT", gh.as_str()), ("REPO", ask.repo.as_str()), ("AT", ask.at.as_str()), ("SHA", ask.sha.as_str()), ("SETUP", setup.as_str()), ("FIRST", first.as_str()), ("ITEMS", items.as_str()), ("PYTHONDONTWRITEBYTECODE", "1")];
    env.extend(there.iter().filter(|(k, _)| k == "SHELL").map(|(k, v)| (k.as_str(), v.as_str())));
    acct.start(&made.id, "sh", &["-c", crate::split::RUN], &env).await?;
    let (mut n, mut blind) = (0, 0);
    while now.is_some() {
        tokio::time::sleep(GLANCE).await;
        let at = n.to_string();
        let text = match acct.run(&made.id, "sh", &["-c", crate::split::LOOK], &[("N", at.as_str())]).await {
            Ok((_, text)) => text,
            Err(e) => {
                blind += 1;
                anyhow::ensure!(blind < BLIND, "it stopped answering: {e:#}");
                continue;
            }
        };
        blind = 0;
        match crate::split::seen(&text) {
            crate::split::Seen::Waiting => {}
            crate::split::Seen::Failed(why) => anyhow::bail!("{ON_ITS_OWN}{why}"),
            crate::split::Seen::Done { ok, ms, output } => {
                if let Some(p) = now.take() {
                    let _ = tx.send(CheckRan { command: p.command, ran: true, ok, ms, output });
                }
                n += 1;
                *now = next();
                if let Some(p) = now.as_ref() {
                    let (at, item) = (n.to_string(), b64(&p.run));
                    let mut env = vec![("REPO", ask.repo.as_str()), ("N", at.as_str()), ("ITEM", item.as_str()), ("PYTHONDONTWRITEBYTECODE", "1")];
                    env.extend(there.iter().filter(|(k, _)| k == "SHELL").map(|(k, v)| (k.as_str(), v.as_str())));
                    acct.start(&made.id, "sh", &["-c", crate::split::MORE], &env).await?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Helping(HashMap<String, tokio::task::JoinHandle<()>>);

impl Drop for Helping {
    fn drop(&mut self) {
        for (_, h) in self.0.drain() {
            h.abort();
        }
    }
}

async fn before_ends(task: &tokio::task::AbortHandle) -> bool {
    for _ in 0..50 {
        if task.is_finished() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

async fn watch(home: &Path, task: &str, at: &Placement, hub: &mpsc::UnboundedSender<HubMsg>, links: &Links) {
    let mut misses = 0;
    let mut helping = Helping::default();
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
            if !at.repo.is_empty() {
                keep_work(home, &at.worker, &Keep { task: task.to_owned(), remote: at.remote.clone(), repo: at.repo.clone() }, hub).await;
            }
            if let Err(e) = retire(home, &at.worker).await {
                eprintln!("tesseld: retiring {} that stopped answering: {e:#}", at.worker);
            }
            let _ = hub.send(HubMsg::Fleet(Heard::Gone { task: task.to_owned() }));
            return;
        }
        match tessel_remote::connect(home, &host, "tessel-hub").await {
            Ok(mut c) => {
                let client = Arc::new(c.client);
                links.lock().unwrap().insert(at.worker.clone(), client.clone());
                let kept = kept_dir(home, task);
                let files = files_dir(home, task);
                let mut adopted: std::collections::HashSet<String> = std::collections::HashSet::new();
                let mut unsaid: std::collections::HashSet<String> = helping.0.keys().cloned().collect();
                let heard_by = std::time::Instant::now() + SAID_AGAIN;
                if let Ok(Ok(Response::Usage { windows, .. })) = tokio::time::timeout(ANSWER, client.request(Request::Usage)).await {
                    let _ = hub.send(HubMsg::Fleet(Heard::Usage { windows }));
                }
                if let Ok(Ok(Response::Tasks { tasks })) = tokio::time::timeout(ANSWER, client.request(Request::TaskList)).await {
                    misses = 0;
                    for t in adopt(&tasks, &at.remote, &mut adopted) {
                        let _ = hub.send(HubMsg::Fleet(Heard::Filed { task: task.to_owned(), remote: Box::new(t) }));
                    }
                    if let Some(mut t) = tasks.into_iter().find(|t| t.id == at.remote) {
                        bring_home(&kept, &mut t, |path| shot_from(&client, path)).await;
                        crate::hub::files_state::bring(&files, &mut t, |name, from| file_from(&client, &at.remote, name, from)).await;
                        let _ = hub.send(HubMsg::Fleet(Heard::Mirrored { task: task.to_owned(), remote: Box::new(t) }));
                    }
                }
                loop {
                    if !unsaid.is_empty() && std::time::Instant::now() >= heard_by {
                        for id in unsaid.drain() {
                            if let Some(h) = helping.0.remove(&id) {
                                eprintln!("tesseld: {} {}: nobody there waits for its checks any more", clock(), at.worker);
                                h.abort();
                            }
                        }
                    }
                    let ev = match tokio::time::timeout(HEARTBEAT, c.events.recv()).await {
                        Ok(Some(ev)) => ev,
                        Ok(None) => break,
                        Err(_) if alive(&client).await => continue,
                        Err(_) => {
                            misses += 1;
                            break;
                        }
                    };
                    let mut t = match ev {
                        Event::TaskUpdated { task } => task,
                        Event::ChecksWanted { ask } => {
                            unsaid.remove(&ask.id);
                            helping.0.retain(|_, h| !h.is_finished());
                            if helping.0.contains_key(&ask.id) {
                                let (links, worker) = (links.clone(), at.worker.clone());
                                tokio::spawn(async move { tell(&links, &worker, Request::ChecksTaken { id: ask.id, yes: true }).await });
                            } else {
                                helping.0.insert(ask.id.clone(), tokio::spawn(help(home.to_owned(), at.worker.clone(), links.clone(), ask)));
                            }
                            continue;
                        }
                        Event::ChecksOver { id } => {
                            if let Some(h) = helping.0.remove(&id) {
                                h.abort();
                            }
                            continue;
                        }
                        Event::Usage { windows, .. } => {
                            let _ = hub.send(HubMsg::Fleet(Heard::Usage { windows }));
                            continue;
                        }
                        _ => continue,
                    };
                    if t.id == at.remote {
                        bring_home(&kept, &mut t, |path| shot_from(&client, path)).await;
                        crate::hub::files_state::bring(&files, &mut t, |name, from| file_from(&client, &at.remote, name, from)).await;
                        let _ = hub.send(HubMsg::Fleet(Heard::Mirrored { task: task.to_owned(), remote: Box::new(t) }));
                    } else {
                        for t in adopt(std::slice::from_ref(&t), &at.remote, &mut adopted) {
                            let _ = hub.send(HubMsg::Fleet(Heard::Filed { task: task.to_owned(), remote: Box::new(t) }));
                        }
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

async fn alive(client: &Client) -> bool {
    matches!(tokio::time::timeout(ANSWER, client.request(Request::TaskEvents { since: None, task: None, limit: 1 })).await, Ok(Ok(Response::TaskEvents { .. })))
}

pub fn adopt(tasks: &[Task], placed: &str, adopted: &mut std::collections::HashSet<String>) -> Vec<Task> {
    tasks.iter().filter(|t| t.id != placed && !t.state.finished() && !t.plan && (t.filed_by.is_some() || t.source.is_some() || !t.deps.is_empty()) && adopted.insert(t.id.clone())).cloned().collect()
}

pub fn push_work(ws: PathBuf) {
    tokio::spawn(async move {
        let _ = push_now(&ws).await;
    });
}

pub async fn push_now(ws: &Path) -> Result<String, String> {
    let branch = crate::board::git(ws, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    if !branch.starts_with("tessel/") {
        return Err(format!("{branch} isn't a task's own branch"));
    }
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C").arg(ws).args(["push", "-q", "--force", "origin", &format!("HEAD:refs/heads/{branch}")]).stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(120), cmd.output()).await {
        Ok(Ok(o)) if o.status.success() => Ok(branch),
        Ok(Ok(o)) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("the push took over two minutes".into()),
    }
}

fn files_dir(home: &Path, task: &str) -> PathBuf {
    home.join("files").join("kept").join(task)
}

pub fn kept_dir(home: &Path, task: &str) -> PathBuf {
    home.join("shots").join("kept").join(task)
}

const ACT_TRIES: u32 = 30;
const ACT_RETRY: Duration = Duration::from_secs(10);

pub async fn relay(link: impl Fn() -> Option<Arc<Client>>, worker: &str, remote: &str, act: &TaskAct, tries: u32, wait: Duration) -> Result<(), String> {
    let cmd_id = uuid::Uuid::new_v4();
    let mut why = format!("{worker} isn't reachable right now");
    for attempt in 0..tries {
        if attempt > 0 {
            tokio::time::sleep(wait).await;
        }
        let Some(c) = link() else { continue };
        let once = c.request(Request::TaskActOnce { cmd_id, id: remote.to_owned(), act: act.clone() });
        match tokio::time::timeout(Duration::from_secs(60), once).await {
            Ok(Ok(_)) => return Ok(()),
            Ok(Err(tessel_client::ClientError::Rpc(e))) if e.message.contains("does not know that request") => {
                return c.request(Request::TaskAct { id: remote.to_owned(), act: act.clone() }).await.map(drop).map_err(|e| e.to_string());
            }
            Ok(Err(tessel_client::ClientError::Rpc(e))) => return Err(e.message),
            Ok(Err(e)) => why = e.to_string(),
            Err(_) => why = format!("{worker} didn't answer in a minute"),
        }
    }
    Err(why)
}

const LOOK: Duration = Duration::from_secs(8);

pub async fn look(link: Option<Arc<Client>>, worker: &str, remote: &str, frame: bool) -> Result<TaskLook, String> {
    let c = link.ok_or_else(|| format!("{worker} isn't reachable right now"))?;
    match tokio::time::timeout(LOOK, c.request(Request::TaskLook { id: remote.to_owned(), frame })).await {
        Ok(Ok(Response::TaskLook { look })) => Ok(look),
        Ok(Ok(_)) => Err(format!("{worker} answered something else")),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("{worker} didn't answer in time")),
    }
}

const LINK: Duration = Duration::from_secs(45);

#[allow(clippy::too_many_arguments)]
async fn app_link(home: &Path, link: Option<Arc<Client>>, worker: &str, remote: &str, port: Option<u16>, close: bool, edits: bool, see: String) -> Result<Response, String> {
    let c = link.ok_or_else(|| format!("{worker} isn't reachable right now"))?;
    let mut routes = Vec::new();
    if !close {
        let sb = Hosts::load(home).get(worker).and_then(|h| h.vercel.clone()).ok_or_else(|| format!("{worker} isn't a vercel sandbox"))?;
        let acct = Account::load(home, &sb).map_err(|e| format!("{e:#}"))?;
        routes = acct.open_gates(&sb.name).await.map_err(|e| format!("couldn't get {worker} a public address: {e:#}"))?.into_iter().collect();
    }
    match tokio::time::timeout(LINK, c.request(Request::AppLink { task: Some(remote.to_owned()), session: None, port, close, edits, routes, see, place: None })).await {
        Ok(Ok(r @ Response::AppLink { .. })) => Ok(r),
        Ok(Ok(_)) => Err(format!("{worker} answered something else")),
        Ok(Err(tessel_client::ClientError::Rpc(e))) if e.message.contains("does not know that request") => Err("its sandbox started before links existed: update it with `tesselctl host update`, or ask on the next task".into()),
        Ok(Err(tessel_client::ClientError::Rpc(e))) => Err(e.message),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("{worker} didn't answer in time")),
    }
}

pub const KEPT_DAYS: u64 = 30;

pub fn sweep_kept(home: &Path, now: u64, task: impl Fn(&str) -> Option<(bool, u64)>) {
    let old = |d: &std::fs::DirEntry| d.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t > Duration::from_secs(KEPT_DAYS * 86_400));
    for d in std::fs::read_dir(home.join("files")).into_iter().flatten().flatten().filter(|d| d.file_name().to_string_lossy().ends_with("-agent") && old(d)) {
        let _ = std::fs::remove_dir_all(d.path());
    }
    for d in ["shots", "files"].iter().flat_map(|k| std::fs::read_dir(home.join(k).join("kept"))).flatten().flatten() {
        let id = d.file_name().to_string_lossy().into_owned();
        let stale = match task(&id) {
            None => true,
            Some((finished, at)) => finished && now.saturating_sub(at) > KEPT_DAYS * 86_400_000,
        };
        if stale {
            let _ = std::fs::remove_dir_all(d.path());
        }
    }
}

async fn shot_from(client: &Client, path: String) -> Option<Vec<u8>> {
    use base64::Engine as _;
    match client.request(Request::Shot { path }).await {
        Ok(Response::Shot { png, .. }) => base64::engine::general_purpose::STANDARD.decode(png).ok(),
        _ => None,
    }
}

async fn file_from(client: &Client, id: &str, name: String, from: u64) -> Option<Vec<u8>> {
    use base64::Engine as _;
    match tokio::time::timeout(Duration::from_secs(60), client.request(Request::TaskFile { id: id.to_owned(), name, from })).await {
        Ok(Ok(Response::FilePart { data, .. })) => base64::engine::general_purpose::STANDARD.decode(data).ok(),
        _ => None,
    }
}

fn kept_name(path: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    let file = Path::new(path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| "shot.png".into());
    format!("{:012x}-{file}", h.finish() & 0xffff_ffff_ffff)
}

pub async fn bring_home<F, Fut>(dir: &Path, t: &mut Task, fetch: F)
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Option<Vec<u8>>>,
{
    let mut paths: Vec<&mut String> = t.shots.iter_mut().collect();
    paths.extend(t.options.iter_mut().flat_map(|o| o.shots.iter_mut()));
    for path in paths {
        if path.starts_with(&*dir.to_string_lossy()) {
            continue;
        }
        let local = dir.join(kept_name(path));
        if !local.is_file() {
            let Some(bytes) = fetch(path.clone()).await else { continue };
            if std::fs::create_dir_all(dir).is_err() || std::fs::write(&local, bytes).is_err() {
                continue;
            }
        }
        *path = local.to_string_lossy().into_owned();
    }
}

pub fn kept_ref(task: &str) -> String {
    format!("refs/tessel/kept/{task}")
}

#[derive(Clone, Copy, PartialEq)]
enum Kept {
    Copying,
    Here,
}

static KEEPING: LazyLock<Mutex<HashMap<String, Kept>>> = LazyLock::new(Default::default);
const KEEP_FOR: Duration = Duration::from_secs(120);

async fn offer_kept(home: &Path, task: &Task) {
    let Some(branch) = task.resume.as_deref() else { return };
    let until = std::time::Instant::now() + KEEP_FOR;
    while KEEPING.lock().unwrap().get(&task.id) == Some(&Kept::Copying) && std::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    if KEEPING.lock().unwrap().remove(&task.id) != Some(Kept::Here) {
        return;
    }
    if let Err(e) = push_kept(home, Path::new(&task.repo), &task.id, branch).await {
        eprintln!("tesseld: handing {}'s work to its next sandbox: {e:#}", task.id);
    }
}

async fn push_kept(home: &Path, repo: &Path, task: &str, branch: &str) -> anyhow::Result<bool> {
    let git = |args: Vec<String>| {
        let mut cmd = std::process::Command::new("git");
        crate::projects::github_helper(&mut cmd);
        crate::projects::github_auth(home, &mut cmd);
        cmd.arg("-C").arg(repo).args(args).stdin(std::process::Stdio::null());
        async move { tokio::time::timeout(KEEP_FOR, tokio::process::Command::from(cmd).kill_on_drop(true).output()).await }
    };
    let head = format!("refs/heads/{branch}");
    if !crate::board::factory(repo).decides_itself && !git(vec!["ls-remote".into(), "--exit-code".into(), "origin".into(), head.clone()]).await??.status.success() {
        return Ok(false);
    }
    let out = git(vec!["push".into(), "-q".into(), "origin".into(), format!("+{}:{head}", kept_ref(task))]).await??;
    anyhow::ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(true)
}

pub fn forget_early(home: &Path, repo: &str, at: &str) {
    let Some(family) = at.strip_prefix(crate::worktree::EARLY).and_then(|r| r.rsplit_once('-')).map(|(id, _)| format!("{}{id}-", crate::worktree::EARLY)) else { return };
    let (home, repo) = (home.to_owned(), repo.to_owned());
    tokio::spawn(async move {
        let git = |args: Vec<String>| {
            let mut cmd = std::process::Command::new("git");
            crate::projects::github_helper(&mut cmd);
            crate::projects::github_auth(&home, &mut cmd);
            cmd.arg("-C").arg(&repo).args(args).stdin(std::process::Stdio::null());
            async move { tokio::time::timeout(KEEP_FOR, tokio::process::Command::from(cmd).kill_on_drop(true).output()).await.ok()?.ok() }
        };
        let Some(there) = git(vec!["ls-remote".into(), "origin".into(), format!("{family}*")]).await else { return };
        let gone: Vec<String> = String::from_utf8_lossy(&there.stdout).lines().filter_map(|l| l.split_whitespace().nth(1)).filter(|r| r.starts_with(&family)).map(|r| format!(":{r}")).collect();
        if !gone.is_empty() {
            let mut push: Vec<String> = ["push", "-q", "origin"].map(str::to_owned).to_vec();
            push.extend(gone);
            git(push).await;
        }
    });
}

async fn keep_work(home: &Path, worker: &str, k: &Keep, hub: &mpsc::UnboundedSender<HubMsg>) {
    let kept = tokio::time::timeout(KEEP_WITHIN, keep_from(home, worker, k)).await.unwrap_or_else(|_| Err(anyhow::anyhow!("the machine didn't answer")));
    if let Ok(Some(_)) = &kept {
        KEEPING.lock().unwrap().insert(k.task.clone(), Kept::Here);
    } else {
        KEEPING.lock().unwrap().remove(&k.task);
    }
    match kept {
        Ok(Some(at)) => {
            let _ = hub.send(HubMsg::Fleet(Heard::Kept { task: k.task.clone(), at }));
        }
        Ok(None) => {}
        Err(e) => eprintln!("tesseld: keeping the work in {worker}: {e:#}"),
    }
}

async fn keep_from(home: &Path, worker: &str, k: &Keep) -> anyhow::Result<Option<String>> {
    let sb = Sandbox { name: worker.to_owned(), team: None, project: None, vcpus: 1, path: None, persistent: false, image: None };
    let acct = Account::load(home, &sb)?;
    let Some(now) = acct.now(worker).await? else { return Ok(None) };
    if now.status != "running" {
        return Ok(None);
    }
    let (code, out) = acct.run(&now.session, "sh", &["-c", BUNDLE_WORK], &[("REPO", k.repo.as_str()), ("TASK", k.remote.as_str())]).await?;
    anyhow::ensure!(code == 0, "bundling it: {}", out.trim().lines().last().unwrap_or("it failed"));
    take_bundle(Path::new(&k.repo), &out, &k.remote, &k.task).await
}

pub async fn take_bundle(repo: &Path, printed: &str, remote: &str, task: &str) -> anyhow::Result<Option<String>> {
    let Some(b64) = printed.split_once("BUNDLE\n").map(|(_, b)| b.trim().to_owned()).filter(|b| !b.is_empty()) else { return Ok(None) };
    let dir = std::env::temp_dir().join(format!("tessel-kept-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir)?;
    let (text, bundle) = (dir.join("b64"), dir.join("work.bundle"));
    std::fs::write(&text, b64)?;
    let decoded = tokio::process::Command::new("sh").arg("-c").arg("base64 -d < \"$1\" > \"$2\"").arg("sh").arg(&text).arg(&bundle).output().await?;
    anyhow::ensure!(decoded.status.success(), "decoding the bundle: {}", String::from_utf8_lossy(&decoded.stderr).trim());
    let _ = tokio::process::Command::new("git").arg("-C").arg(repo).args(["fetch", "-q", "origin"]).output().await;
    let to = kept_ref(task);
    let fetched = tokio::process::Command::new("git").arg("-C").arg(repo).arg("fetch").arg("-q").arg(&bundle).arg(format!("+{}:{to}", kept_ref(remote))).output().await?;
    let _ = std::fs::remove_dir_all(&dir);
    anyhow::ensure!(fetched.status.success(), "fetching the bundle: {}", String::from_utf8_lossy(&fetched.stderr).trim());
    Ok(Some(to))
}

pub const BUNDLE_WORK: &str = r#"set -e
cd "$REPO"
wt=$(git worktree list --porcelain | awk -v b="branch refs/heads/tessel/$TASK-" 'index($0, "worktree ") == 1 { w = substr($0, 10) } index($0, b) == 1 { print w }' | head -n 1)
[ -n "$wt" ] || { echo NOTHING; exit 0; }
cd "$wt"
idx=$(mktemp)
GIT_INDEX_FILE="$idx" git read-tree HEAD
GIT_INDEX_FILE="$idx" git add -A
tree=$(GIT_INDEX_FILE="$idx" git write-tree)
rm -f "$idx"
if [ "$tree" = "$(git rev-parse 'HEAD^{tree}')" ]; then
  c=$(git rev-parse HEAD)
else
  c=$(git -c user.name=tessel -c user.email=tessel@users.noreply.github.com commit-tree "$tree" -p HEAD -m "tessel: work kept from its sandbox")
fi
git update-ref "refs/tessel/kept/$TASK" "$c"
base=$(git merge-base "$c" origin/HEAD 2>/dev/null || git merge-base "$c" origin/main 2>/dev/null || true)
f=$(mktemp)
if [ -n "$base" ] && [ "$base" != "$c" ]; then
  git bundle create "$f" "refs/tessel/kept/$TASK" "^$base" >/dev/null 2>&1
else
  git bundle create "$f" "refs/tessel/kept/$TASK" >/dev/null 2>&1
fi
echo BUNDLE
base64 < "$f" | tr -d '
'
echo
rm -f "$f"
"#;

async fn exists(home: &Path, host: &Host) -> bool {
    let Some(sb) = host.vercel.clone() else { return true };
    match Account::load(home, &sb) {
        Ok(acct) => !matches!(acct.now(&sb.name).await, Ok(None)),
        Err(_) => true,
    }
}

async fn snapshot_for(home: &Path, acct: &Account, image: &str) -> anyhow::Result<String> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    if !is_base(image) {
        return acct.snapshot_of(image).await;
    }
    let _one = ONE.lock().await;
    let made = home.join("base-image");
    let last = std::fs::read_to_string(&made).unwrap_or_default().trim().to_owned();
    if last == image
        && let Ok(s) = acct.snapshot_of(image).await
    {
        return Ok(s);
    }
    eprintln!("tesseld: building {image}, what workers start from");
    let began = std::time::Instant::now();
    acct.remove(image).await?;
    let sb = Sandbox { name: image.to_owned(), team: None, project: None, vcpus: 4, path: None, persistent: true, image: Some(BASE_IMAGE.to_owned()) };
    let session = acct.create_for(&sb, BASE_FOR).await?;
    let built = acct.run(&session.id, "bash", &["-c", BASE], &[]).await;
    let ok = matches!(&built, Ok((0, out)) if out.trim_end().ends_with("ready"));
    if !ok {
        let (_, log) = acct.run(&session.id, "sh", &["-c", "tail -n 5 /tmp/tessel-base.log"], &[]).await.unwrap_or_default();
        let _ = acct.remove(image).await;
        let said = built.map(|(code, out)| format!("exit {code}: {}", out.trim().lines().last().unwrap_or(""))).unwrap_or_else(|e| format!("{e:#}"));
        anyhow::bail!("couldn't build what workers start from: {said} {}", log.trim().lines().last().unwrap_or(""));
    }
    acct.stop(&session.id).await?;
    let snapshot = snapshot_after(acct, image, "").await?;
    std::fs::write(&made, image)?;
    eprintln!("tesseld: built {image} in {} s", began.elapsed().as_secs());
    if is_base(&last) && last != image {
        let _ = acct.remove(&last).await;
    }
    Ok(snapshot)
}

async fn snapshot_after(acct: &Account, name: &str, before: &str) -> anyhow::Result<String> {
    for _ in 0..120 {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if let Ok(snap) = acct.snapshot_of(name).await
            && snap != before
        {
            return Ok(snap);
        }
    }
    let _ = acct.remove(name).await;
    anyhow::bail!("vercel took no snapshot of {name} in 10 minutes")
}

async fn place(home: &Path, task: &Task, image: &str, vcpus: u32) -> anyhow::Result<String> {
    let name = worker_name(&task.id);
    let acct = Account::load(home, &Sandbox { name: image.to_owned(), team: None, project: None, vcpus, path: None, persistent: true, image: None })?;
    let snapshot = snapshot_for(home, &acct, image).await?;
    acct.remove(&name).await?;
    let fresh = acct.create_from(&name, vcpus, &snapshot).await?;
    let (code, out) = acct.run(&fresh.id, "sh", &["-c", tessel_remote::vercel::FRESH_IDENTITY], &[]).await?;
    anyhow::ensure!(code == 0, "giving {name} its own identity: {out}");
    let mut host = Host::sandbox(&name, vcpus);
    host.id = name.clone();
    if let Some(sb) = host.vercel.as_mut() {
        sb.persistent = false;
    }
    Hosts::change(home, |h| {
        h.remove(&name);
        h.put(host.clone());
    })?;
    let carry = tessel_remote::carry::Carry { claude_md: true, permissions: true, skills: true, commands: true, agents: true, git: true, ..Default::default() };
    let opts = Options { claude: false, carry: Some(carry), ..Options::default() };
    let result = tessel_remote::setup::setup(home, &mut host, &opts, &mut |s| {
        if let Said::Step(s) = s {
            eprintln!("tesseld: {name}: {s}");
        }
    })
    .await;
    Hosts::change(home, |h| h.put(host.clone()))?;
    result?;
    offer_kept(home, task).await;
    let sb = host.vercel.clone().unwrap_or_default();
    let session = acct.wake(&sb).await?.ok_or_else(|| anyhow::anyhow!("{name} went away"))?;
    let read = |f: &str| std::fs::read_to_string(home.join("remote").join(f)).unwrap_or_default().trim().to_owned();
    let (claude, gh) = (read("claude-token"), read("gh-token"));
    let url = crate::board::git(Path::new(&task.repo), &["remote", "get-url", "origin"]).unwrap_or_default();
    if crate::board::factory(Path::new(&task.repo)).decides_itself
        && let Err(e) = crate::hub::bring_up_to_date(Path::new(&task.repo), Some(gh.as_str()).filter(|t| !t.is_empty())).await
    {
        eprintln!("tesseld: keeping {} current: {e}", task.repo);
    }
    let carry = |f: &str| {
        use base64::Engine as _;
        std::fs::read(home.join(f)).map(|b| base64::engine::general_purpose::STANDARD.encode(b)).unwrap_or_default()
    };
    let (taste, steer) = (carry(crate::board::TASTE), carry("steering.md"));
    let set = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(settings_to_send(home))
    };
    let cc = claude_here().await;
    let env = [("CLAUDE_V", cc.as_str()), ("CLAUDE", claude.as_str()), ("GHT", gh.as_str()), ("REPO", task.repo.as_str()), ("URL", url.trim()), ("TASTE", taste.as_str()), ("STEER", steer.as_str()), ("SET", set.as_str())];
    match acct.run(&session.id, "sh", &["-c", SWAP], &[]).await {
        Ok((0, _)) => {}
        Ok((_, out)) => eprintln!("tesseld: {name} runs without swap: {}", out.trim().lines().last().unwrap_or("it didn't say why")),
        Err(e) => eprintln!("tesseld: {name} runs without swap: {e:#}"),
    }
    let (code, out) = acct.run(&session.id, "sh", &["-c", &script(MAKE_WORKER)], &env).await?;
    anyhow::ensure!(code == 0, "getting {name} ready: {}", out.trim().lines().last().unwrap_or("it failed"));
    let create = handed(home, task);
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
            Ok(Response::Task { task: made }) => {
                if let Some(on) = &task.stands {
                    c.client.request(Request::TaskAct { id: made.id.clone(), act: TaskAct::Stand { on: on.clone() } }).await.map_err(|e| anyhow::anyhow!("{name} didn't take what it starts from: {e}"))?;
                }
                if let Some(b) = &task.resume {
                    c.client.request(Request::TaskEdit { id: made.id.clone(), title: None, spec: None, deps: None, note: None, resume: Some(b.clone()) }).await.map_err(|e| anyhow::anyhow!("{name} didn't take where to carry on from: {e}"))?;
                }
                if !starts_at_once(task) {
                    c.client.request(Request::TaskAct { id: made.id.clone(), act: TaskAct::Ready }).await.map_err(|e| anyhow::anyhow!("{name} didn't start it: {e}"))?;
                }
                return Ok(made.id);
            }
            Ok(other) => anyhow::bail!("{name} didn't take the task: {other:?}"),
            Err(e) => last = e.to_string(),
        }
    }
    anyhow::bail!("{name} didn't take the task: {last}")
}

fn settings_to_send(home: &Path) -> Vec<u8> {
    let ours: tessel_proto::DaemonSettings = std::fs::read(home.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let theirs = tessel_proto::DaemonSettings { roles: ours.roles, lean: ours.lean, lean_roles: ours.lean_roles, models: ours.models, no_comments: ours.no_comments, autonomy: ours.autonomy, bother: ours.bother, pr_format: ours.pr_format, ..Default::default() };
    serde_json::to_vec_pretty(&theirs).unwrap_or_default()
}

fn starts_at_once(task: &Task) -> bool {
    task.resume.is_none() && task.stands.is_none()
}

fn handed(home: &Path, task: &Task) -> Request {
    Request::TaskCreate {
        repo: task.repo.clone(),
        title: task.title.clone(),
        spec: task.spec.clone(),
        deps: Vec::new(),
        parent: None,
        ready: starts_at_once(task),
        budget_usd: task.budget_usd,
        plan: false,
        from: None,
        attachments: crate::board::load_attachments(home, task),
        land: task.land.clone(),
        accept: task.accept.clone(),
        walk: task.walk,
        about: task.about.clone().unwrap_or_default(),
    }
}

async fn retire(home: &Path, worker: &str) -> anyhow::Result<()> {
    let sb = Hosts::change(home, |h| {
        let sb = h.get(worker).and_then(|h| h.vercel.clone());
        h.remove(worker);
        sb
    })?
    .unwrap_or(Sandbox { name: worker.to_owned(), team: None, project: None, vcpus: 1, path: None, persistent: false, image: None });
    let _ = std::fs::remove_file(home.join("remote").join(format!("{worker}.token")));
    write_off(home, &sb).await
}

async fn write_off(home: &Path, sb: &Sandbox) -> anyhow::Result<()> {
    let acct = Account::load(home, sb)?;
    match acct.spent(&sb.name).await {
        Ok(s) if s.hours > 0.0 => {
            use std::io::Write as _;
            let line = format!("{}\n", serde_json::json!({"worker": sb.name, "ended_ms": crate::hub::now_ms(), "hours": s.hours, "cpu_hours": s.cpu_hours, "vcpus": s.vcpus, "usd": s.usd()}));
            let _ = std::fs::OpenOptions::new().create(true).append(true).open(home.join("boxes.jsonl")).and_then(|mut f| f.write_all(line.as_bytes()));
        }
        _ => {}
    }
    acct.remove(&sb.name).await
}

const WARM_FOR: Duration = Duration::from_secs(60 * 60);

async fn warm(home: &Path, repo: &str, image: &str, vcpus: u32) -> anyhow::Result<(String, String)> {
    let name = warm_name(repo, crate::hub::now_ms());
    let acct = Account::load(home, &Sandbox { name: image.to_owned(), team: None, project: None, vcpus, path: None, persistent: true, image: None })?;
    let base = snapshot_for(home, &acct, image).await?;
    acct.remove(&name).await?;
    let made = acct.image_from(&name, vcpus, &base, WARM_FOR).await?;
    let built = async {
        let gh = std::fs::read_to_string(home.join("remote").join("gh-token")).unwrap_or_default().trim().to_owned();
        let url = crate::board::git(Path::new(repo), &["remote", "get-url", "origin"]).unwrap_or_default();
        let cc = claude_here().await;
        let env = [("GHT", gh.as_str()), ("REPO", repo), ("URL", url.trim()), ("CLAUDE_V", cc.as_str())];
        acct.start(&made.id, "sh", &["-c", &script(WARM)], &env).await?;
        let deadline = std::time::Instant::now() + WARM_FOR - Duration::from_secs(5 * 60);
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let (_, out) = acct.run(&made.id, "sh", &["-c", "cat \"$HOME/.cache/tessel-warm\" 2>/dev/null"], &[]).await?;
            match out.trim() {
                "" => anyhow::ensure!(std::time::Instant::now() < deadline, "the build took over 55 minutes"),
                "0" => {
                    let (_, sum) = acct.run(&made.id, "sh", &["-c", "cat \"$HOME/.cache/tessel-warm.sum\" 2>/dev/null"], &[]).await?;
                    let (_, tail) = acct.run(&made.id, "sh", &["-c", "tail -n 40 \"$HOME/.cache/tessel-warm.log\" 2>/dev/null"], &[]).await?;
                    return warm_said(&sum, &tail).map_err(|e| anyhow::anyhow!(e));
                }
                code => anyhow::bail!("the build stopped with {code}: see $HOME/.cache/tessel-warm.log there"),
            }
        }
    };
    let said = match built.await {
        Ok(said) => said,
        Err(e) => {
            let _ = acct.remove(&name).await;
            return Err(e);
        }
    };
    acct.stop(&made.id).await?;
    snapshot_after(&acct, &name, &base).await?;
    Ok((name, said))
}

const SAME_CLAUDE: &str = r#"have=$(PATH="$HOME/.local/bin:$PATH" claude --version 2>/dev/null | cut -d' ' -f1)
if [ -n "$CLAUDE_V" ] && [ "$have" != "$CLAUDE_V" ] && [ "$(printf '%s\n' "$have" "$CLAUDE_V" | sort -V | tail -n 1)" = "$CLAUDE_V" ]; then
  mkdir -p "$HOME/.local"
  npm install -g --prefix "$HOME/.local" --no-audit --no-fund "@anthropic-ai/claude-code@$CLAUDE_V" >/dev/null 2>&1 || true
fi"#;

async fn claude_here() -> String {
    let out = tokio::process::Command::new("claude").arg("--version").stdin(std::process::Stdio::null()).output().await;
    out.ok().filter(|o| o.status.success()).map(|o| version_said(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

fn version_said(said: &str) -> String {
    let v = said.split_whitespace().next().unwrap_or_default();
    if !v.is_empty() && v.split('.').count() == 3 && v.chars().all(|c| c.is_ascii_digit() || c == '.') { v.to_owned() } else { String::new() }
}

const LEFTOVERS: &str = r#"ws="${TESSEL_WORKSPACES:-$HOME/tessel/workspaces}"
for d in "$ws"/*/*; do
  [ -d "$d" ] || continue
  git -C "$REPO" worktree remove --force "$d" 2>/dev/null || rm -rf "$d"
done
git -C "$REPO" worktree prune 2>/dev/null || true
mark="$HOME/.tessel/worker"
[ -f "$mark" ] && find "${TMPDIR:-/tmp}" -mindepth 1 -maxdepth 1 ! -newer "$mark" -user "$(id -u)" -exec rm -rf {} + 2>/dev/null || true"#;

fn script(body: &str) -> String {
    body.replace("LEFTOVERS", LEFTOVERS).replace("SAME_CLAUDE", SAME_CLAUDE)
}

const WARM: &str = r#"mkdir -p "$HOME/.cache"
rm -f "$HOME/.cache/tessel-warm"
(
set -e
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
auth() { git -c credential.helper= -c "credential.helper=!f() { echo username=x-access-token; echo password=$GHT; }; f" "$@"; }
if [ ! -d "$REPO/.git" ]; then
  mkdir -p "$(dirname "$REPO")"
  GH_TOKEN="$GHT" gh repo clone "$URL" "$REPO"
fi
cd "$REPO"
export CARGO_TARGET_DIR="$REPO/target"
LEFTOVERS
SAME_CLAUDE
auth fetch -q origin
git checkout -q --detach origin/HEAD 2>/dev/null || git checkout -q --detach origin/main
: > "$HOME/.cache/tessel-warm.sum"
if [ -f Cargo.toml ]; then
  cargo build --workspace --all-targets --keep-going && b=0 || b=$?
  cargo test --workspace --no-run --keep-going && t=0 || t=$?
  echo "cargo build $b, test build $t" >> "$HOME/.cache/tessel-warm.sum"
fi
fetch=
if [ -f pnpm-lock.yaml ]; then fetch="pnpm fetch"
elif [ -f yarn.lock ]; then fetch="yarn install --frozen-lockfile --ignore-scripts"
elif [ -f bun.lock ] || [ -f bun.lockb ]; then fetch="bun install --frozen-lockfile --ignore-scripts"
elif [ -f package-lock.json ]; then fetch="npm ci --ignore-scripts --no-audit --no-fund"
fi
if [ -n "$fetch" ]; then CI=1 $fetch && p=0 || p=$?; echo "packages $p" >> "$HOME/.cache/tessel-warm.sum"; fi
if [ -x .tessel/warm.sh ]; then ./.tessel/warm.sh && w=0 || w=$?; echo "warm.sh $w" >> "$HOME/.cache/tessel-warm.sum"; fi
echo "built $(du -sm "$CARGO_TARGET_DIR" 2>/dev/null | cut -f1) MB" >> "$HOME/.cache/tessel-warm.sum"
) > "$HOME/.cache/tessel-warm.log" 2>&1
echo $? > "$HOME/.cache/tessel-warm"
"#;

pub fn warm_said(sum: &str, log_tail: &str) -> Result<String, String> {
    let said = sum.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(", ");
    let mb = sum.lines().find_map(|l| l.trim().strip_prefix("built ")?.strip_suffix(" MB")?.trim().parse::<u64>().ok()).unwrap_or(0);
    let failed = sum.lines().any(|l| l.contains("cargo build ") && !l.contains("cargo build 0,"));
    if failed && mb < 200 {
        return Err(format!("{said}: {}", log_tail.lines().rev().find(|l| l.contains("error")).unwrap_or(log_tail.lines().last().unwrap_or("")).trim()));
    }
    Ok(said)
}

const SWAP: &str = r#"grep -q '^/' /proc/swaps && exit 0
sudo -n sh -c 'rm -f /swapfile && fallocate -l 12G /swapfile && chmod 600 /swapfile && mkswap /swapfile && swapon /swapfile' 2>&1
"#;

const MAKE_WORKER: &str = r#"set -e
umask 077
t="$HOME/.tessel"
mkdir -p "$t/remote"
: > "$t/worker"
[ -n "$CLAUDE" ] && printf %s "$CLAUDE" > "$t/remote/claude-token"
if [ -n "$GHT" ]; then
  printf %s "$GHT" > "$t/remote/gh-token"
  git config --global credential.https://github.com.helper '!f() { test -n "$GH_TOKEN" && echo username=x-access-token && echo "password=$GH_TOKEN"; }; f'
fi
[ -n "$TASTE" ] && printf %s "$TASTE" | base64 -d > "$t/taste.md"
[ -n "$STEER" ] && printf %s "$STEER" | base64 -d > "$t/steering.md"
[ -n "$SET" ] && printf %s "$SET" | base64 -d > "$t/settings.json"
rm -f "$t/tessel.db" "$t/tessel.db-wal" "$t/tessel.db-shm" "$t/support.json" "$t/placed.json" "$t/workers.json"
rm -rf "$t/mentions"
if [ ! -d "$REPO/.git" ] && [ -n "$URL" ]; then
  mkdir -p "$(dirname "$REPO")"
  GH_TOKEN="$GHT" gh repo clone "$URL" "$REPO"
elif [ -d "$REPO/.git" ]; then
  git -C "$REPO" -c credential.helper= -c "credential.helper=!f() { echo username=x-access-token; echo password=$GHT; }; f" fetch -q origin || true
fi
LEFTOVERS
SAME_CLAUDE
TESSEL_HOME="$t" PATH="$t/bin:$HOME/.local/bin:$PATH" "$t/bin/tesselctl" daemon restart --now >/dev/null 2>&1 || true
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_names_a_check_without_what_comes_before_it() {
        assert_eq!(short_name("PORT=${P:-1} C=$(command -v chromium || true) pnpm --filter docs test:e2e"), "pnpm --filter docs test:e2e");
        assert_eq!(short_name("npx playwright test"), "npx playwright test");
    }

    #[test]
    fn only_helpers_nobody_uses_are_swept_away() {
        let there = ["h-t1-aaaaaaaa-0", "h-t1-aaaaaaaa-1", "h-mine", "w-t1", "tessel-hub", "h-a-b"].map(str::to_owned);
        assert_eq!(strays(&there, &std::collections::HashSet::from(["h-t1-aaaaaaaa-1".to_owned()])), ["h-t1-aaaaaaaa-0"]);
    }

    #[test]
    fn a_worker_is_named_for_its_task_in_what_vercel_takes() {
        assert_eq!(worker_name("tC8a5"), "w-tc8a5");
        assert_eq!(worker_name("t-1_2"), "w-t12");
    }

    #[test]
    fn an_image_is_the_repos_own_or_the_default() {
        let c = Config { vcpus: 4, images: HashMap::from([("/r/orchard".into(), "orcharddev".into()), ("*".into(), "plain".into())]), from: HashMap::new() };
        assert_eq!(c.image_for("/r/orchard").as_deref(), Some("orcharddev"));
        assert_eq!(c.image_for("/r/other").as_deref(), Some("plain"));
        assert_eq!(Config { vcpus: 4, images: HashMap::new(), from: HashMap::new() }.image_for("/r/x"), None);
    }

    #[test]
    fn a_warm_image_made_from_an_older_base_is_left_for_the_new_one() {
        let base = base_name();
        assert!(base.len() == 13 && is_base(&base), "{base}");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("workers.json"), r#"{"vcpus": 4, "images": {"*": "base", "/r/old": "warm-old-1"}}"#).unwrap();
        let c = || config(dir.path()).unwrap();
        assert_eq!(c().image_for("/r/new"), Some(base.clone()));
        assert_eq!(c().image_for("/r/old"), Some(base.clone()), "nobody knows what it was made from");
        use_image(dir.path(), "/r/old", "warm-old-2", &base).unwrap();
        assert_eq!(c().image_for("/r/old").as_deref(), Some("warm-old-2"));
        assert_eq!(use_image(dir.path(), "/r/old", "warm-old-3", "warm-old-2").unwrap().as_deref(), Some("warm-old-2"));
        assert_eq!(c().image_for("/r/old").as_deref(), Some("warm-old-3"), "warmed again from itself, on the same base");
        let mut later = c();
        later.from.insert("warm-old-3".into(), "base-00000000".into());
        assert_eq!(later.image_for("/r/old"), Some(base));
    }

    #[test]
    fn a_sandbox_works_with_your_models_and_asks_you_only_what_you_said() {
        let home = tempfile::tempdir().unwrap();
        let read = || serde_json::from_slice::<tessel_proto::DaemonSettings>(&settings_to_send(home.path())).unwrap();
        assert_eq!((read().role("build"), read().role("tough"), read().role("test")), (tessel_proto::CODING.to_owned(), tessel_proto::TOUGH.to_owned(), tessel_proto::MEDIUM.to_owned()));
        std::fs::write(home.path().join("settings.json"), r#"{"roles": {"build": "opus", "check": "haiku"}, "autonomy": "ui", "projects": ["/r"], "paused": true}"#).unwrap();
        let sent = read();
        assert_eq!((sent.role("build"), sent.role("check")), (tessel_proto::CODING.to_owned(), "haiku".to_owned()));
        assert_eq!((sent.autonomy.as_str(), sent.paused, sent.projects.unwrap_or_default().len()), ("ui", false, 0));
    }

    #[test]
    fn a_tasks_pictures_go_with_it_to_its_sandbox() {
        let home = tempfile::tempdir().unwrap();
        let mut t: Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "x", "repo": "/r", "land": "branch:feat/x", "created_ms": 1, "updated_ms": 1})).unwrap();
        let shot = tessel_proto::Attachment { name: "shot.png".into(), media_type: "image/png".into(), data: "b25l".into(), element: None };
        t.attachments = crate::board::save_attachments(home.path(), "t1", &[shot]).unwrap();
        let Request::TaskCreate { attachments, land, ready, .. } = handed(home.path(), &t) else { panic!() };
        assert_eq!(attachments.iter().map(|a| (a.name.as_str(), a.data.as_str())).collect::<Vec<_>>(), [("shot.png", "b25l")]);
        assert_eq!((land.as_deref(), ready), (Some("branch:feat/x"), true));
    }

    #[tokio::test]
    async fn a_workers_screenshots_are_copied_home_once_and_point_there() {
        let dir = std::env::temp_dir().join(format!("tessel-kept-{}", uuid::Uuid::new_v4().simple()));
        let mut t: Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "x", "repo": "/r", "created_ms": 1, "updated_ms": 1,
            "shots": ["/w/shots/s1/home.png", "/w/shots/s1/gone.png"],
            "options": [{"label": "A", "shots": ["/w/shots/s1/option-0/home.png"]}]})).unwrap();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fetch = |path: String| {
            let asked = asked.clone();
            async move {
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                (!path.ends_with("gone.png")).then(|| path.into_bytes())
            }
        };
        bring_home(&dir, &mut t, fetch).await;
        assert!(t.shots[0].starts_with(&*dir.to_string_lossy()) && t.shots[0].ends_with("home.png"));
        assert_eq!(std::fs::read_to_string(&t.shots[0]).unwrap(), "/w/shots/s1/home.png");
        assert_eq!(t.shots[1], "/w/shots/s1/gone.png", "what couldn't be fetched keeps pointing where it was");
        assert_ne!(t.options[0].shots[0], t.shots[0], "two files of one name stay two files");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);

        let mut again: Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "x", "repo": "/r", "created_ms": 1, "updated_ms": 1, "shots": ["/w/shots/s1/home.png"]})).unwrap();
        bring_home(&dir, &mut again, fetch).await;
        assert_eq!(again.shots[0], t.shots[0]);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3, "a file already home isn't fetched again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_repo_is_warmed_once_at_first_then_after_merges_at_most_hourly() {
        let now = std::time::Instant::now();
        assert!(wants_warm("orcharddev", None, now, false), "the first worker for a repo starts its warm image");
        assert!(!wants_warm("warm-mooring-1", None, now, false), "one already made isn't made again on a restart");
        assert!(wants_warm("warm-mooring-1", None, now, true));
        assert!(!wants_warm("warm-mooring-1", Some(now), now, true), "not twice in an hour");
        assert!(wants_warm("warm-mooring-1", Some(now - WARM_EVERY), now, true));
        assert!(!wants_warm("warm-mooring-1", Some(now - WARM_EVERY), now, false), "nothing merged, nothing to warm");
        assert_eq!(warm_name("/home/v/apps/Mooring_IDE", 120_000), "warm-mooringide-2");
    }

    #[test]
    fn a_warm_build_says_what_it_built_and_one_that_built_nothing_is_a_failure() {
        assert_eq!(warm_said("cargo build 0, test build 0\nbuilt 2400 MB\n", ""), Ok("cargo build 0, test build 0, built 2400 MB".into()));
        assert_eq!(warm_said("cargo build 101, test build 101\nbuilt 1800 MB\n", "").map(|s| s.contains("101")), Ok(true), "most of it built: still worth starting from");
        let bad = warm_said("cargo build 101, test build 101\nbuilt 3 MB\n", "Compiling objc2\nerror: objc2 only builds for Apple targets\n   Compiling x");
        assert_eq!(bad, Err("cargo build 101, test build 101, built 3 MB: error: objc2 only builds for Apple targets".into()));
        assert_eq!(warm_said("warm.sh 0\nbuilt 0 MB\n", ""), Ok("warm.sh 0, built 0 MB".into()), "a repo that isn't Rust isn't judged by its target");
    }

    #[test]
    fn a_new_worker_drops_the_task_workspaces_its_image_came_with_and_keeps_the_repos_build() {
        let root = std::env::temp_dir().join(format!("tessel-mkworker-{}", uuid::Uuid::new_v4().simple()));
        let (home, repo) = (root.join("home"), root.join("home/apps/app"));
        std::fs::create_dir_all(home.join("tessel/workspaces/orchard/t1-old/target")).unwrap();
        std::fs::write(home.join("tessel/workspaces/orchard/t1-old/target/big"), "x").unwrap();
        std::fs::create_dir_all(root.join("tmp/pgdata")).unwrap();
        std::fs::write(root.join("tmp/pgdata/base"), "old").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::create_dir_all(repo.join("target/debug")).unwrap();
        std::fs::write(repo.join("target/debug/warm"), "built").unwrap();
        assert!(std::process::Command::new("git").arg("-C").arg(&repo).args(["init", "-q"]).status().unwrap().success());
        let taste = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "- Look like Linear, not Apple Music.\n");
        let out = std::process::Command::new("sh").arg("-c").arg(script(MAKE_WORKER)).env("HOME", &home).env("REPO", &repo).env("GHT", "").env("URL", "").env("CLAUDE", "").env("TASTE", &taste).env("STEER", "").env("TMPDIR", root.join("tmp")).env_remove("TESSEL_WORKSPACES").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(!home.join("tessel/workspaces/orchard/t1-old").exists(), "another task's workspace from the image is gone");
        assert_eq!(std::fs::read_to_string(repo.join("target/debug/warm")).unwrap(), "built", "the warm build the workspaces share stays");
        assert!(!root.join("tmp/pgdata").exists(), "what the image left in its temp folder goes too");
        assert_eq!(std::fs::read_to_string(home.join(".tessel/taste.md")).unwrap(), "- Look like Linear, not Apple Music.\n", "the person's taste comes with the worker");
        assert!(!home.join(".tessel/steering.md").exists(), "and nothing is written that wasn't sent");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_workers_branch_is_pushed_after_every_turn_so_a_dead_box_loses_nothing() {
        let root = std::env::temp_dir().join(format!("tessel-push-{}", uuid::Uuid::new_v4().simple()));
        let (origin, ws) = (root.join("origin.git"), root.join("ws"));
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        std::fs::create_dir_all(&ws).unwrap();
        git(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        git(&ws, &["init", "-q", "-b", "main"]);
        git(&ws, &["remote", "add", "origin", origin.to_str().unwrap()]);
        std::fs::write(ws.join("a.txt"), "one\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-qm", "start"]);
        assert!(push_now(&ws).await.is_err(), "main isn't a task's branch to push");
        git(&ws, &["checkout", "-q", "-b", "tessel/t1-shell"]);
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        git(&ws, &["commit", "-qam", "half done"]);
        assert_eq!(push_now(&ws).await.as_deref(), Ok("tessel/t1-shell"));
        assert_eq!(git(&origin, &["log", "-1", "--format=%s", "tessel/t1-shell"]), "half done");
        git(&ws, &["commit", "-q", "--amend", "-m", "rewritten"]);
        assert!(push_now(&ws).await.is_ok(), "its own branch is pushed even after a rebase rewrote it");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_warm_image_replaces_the_repos_own_and_leaves_the_rest() {
        let home = std::env::temp_dir().join(format!("tessel-warmcfg-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("workers.json"), r#"{"vcpus": 4, "images": {"*": "orcharddev"}}"#).unwrap();
        assert_eq!(use_image(&home, "/apps/mooring", "warm-mooring-1", "plain").unwrap(), None);
        assert_eq!(use_image(&home, "/apps/mooring", "warm-mooring-2", "warm-mooring-1").unwrap().as_deref(), Some("warm-mooring-1"));
        let cfg = config(&home).unwrap();
        assert_eq!((cfg.image_for("/apps/mooring").as_deref(), cfg.image_for("/apps/other").as_deref()), (Some("warm-mooring-2"), Some("orcharddev")));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_warm_script_brings_the_repo_to_main_runs_its_own_warm_step_and_says_it_finished() {
        let root = std::env::temp_dir().join(format!("tessel-warmsh-{}", uuid::Uuid::new_v4().simple()));
        let (origin, home) = (root.join("origin"), root.join("home"));
        let repo = home.join("apps/app");
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        std::fs::create_dir_all(origin.join(".tessel")).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join(".tessel/warm.sh"), "#!/bin/sh\necho warmed > \"$HOME/.cache/ran\"\n").unwrap();
        std::fs::set_permissions(origin.join(".tessel/warm.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::write(origin.join("package-lock.json"), "{}\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-qm", "start"]);
        let npm = home.join(".local/bin/npm");
        std::fs::create_dir_all(npm.parent().unwrap()).unwrap();
        std::fs::write(&npm, "#!/bin/sh\necho \"$@\" > \"$HOME/.cache/fetched\"\n").unwrap();
        std::fs::set_permissions(&npm, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(repo.parent().unwrap()).unwrap();
        git(&root, &["clone", "-q", origin.to_str().unwrap(), repo.to_str().unwrap()]);
        std::fs::write(origin.join("new.txt"), "later\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-qm", "later"]);
        let out = std::process::Command::new("sh").arg("-c").arg(script(WARM)).env("HOME", &home).env("REPO", &repo).env("GHT", "").env("URL", "").output().unwrap();
        assert!(out.status.success());
        assert_eq!(std::fs::read_to_string(home.join(".cache/tessel-warm")).unwrap().trim(), "0", "{}", std::fs::read_to_string(home.join(".cache/tessel-warm.log")).unwrap_or_default());
        assert!(repo.join("new.txt").is_file(), "it builds what's on main now, not what the image had");
        assert_eq!(std::fs::read_to_string(home.join(".cache/ran")).unwrap().trim(), "warmed");
        let sum = std::fs::read_to_string(home.join(".cache/tessel-warm.sum")).unwrap();
        assert!(std::fs::read_to_string(home.join(".cache/fetched")).unwrap().starts_with("ci --ignore-scripts"), "its packages are there before anyone needs them");
        assert!(sum.contains("packages 0") && sum.contains("warm.sh 0") && sum.contains("built "), "{sum}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_computer_gets_the_hubs_claude_code_when_its_own_is_older() {
        assert_eq!((version_said("2.1.358 (Claude Code)\n"), version_said("command not found"), version_said("")), ("2.1.358".into(), String::new(), String::new()));
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let put = |name: &str, body: &str| {
            std::fs::write(bin.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(bin.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        };
        put("claude", "echo '2.1.99 (Claude Code)'");
        put("npm", "echo \"$@\" >> \"$HOME/asked\"; exit 1");
        let run = |cc: &str| {
            let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
            let out = std::process::Command::new("sh").arg("-c").arg(script("set -e\nSAME_CLAUDE\necho on")).env("HOME", home.path()).env("PATH", path).env("CLAUDE_V", cc).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "on", "a computer with an older one still works");
            std::fs::read_to_string(home.path().join("asked")).unwrap_or_default()
        };
        assert_eq!((run(""), run("2.1.99"), run("2.1.98")), (String::new(), String::new(), String::new()));
        assert!(run("2.1.358").trim().ends_with("@anthropic-ai/claude-code@2.1.358"));
    }

    #[test]
    fn kept_screenshots_go_with_their_task_a_month_after_it_finishes() {
        let home = std::env::temp_dir().join(format!("tessel-sweep-{}", uuid::Uuid::new_v4().simple()));
        for id in ["live", "old", "recent", "orphan"] {
            std::fs::create_dir_all(kept_dir(&home, id)).unwrap();
        }
        let day = 86_400_000;
        let now = 100 * day;
        sweep_kept(&home, now, |id| match id {
            "live" => Some((false, 0)),
            "old" => Some((true, now - 31 * day)),
            "recent" => Some((true, now - 2 * day)),
            _ => None,
        });
        let left: std::collections::BTreeSet<String> = std::fs::read_dir(home.join("shots/kept")).unwrap().flatten().map(|d| d.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["live", "recent"].into_iter().map(String::from).collect());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn work_left_in_a_worker_comes_back_with_its_uncommitted_and_new_files() {
        let root = std::env::temp_dir().join(format!("tessel-keep-{}", uuid::Uuid::new_v4().simple()));
        let (origin, worker_repo, hub_repo) = (root.join("origin"), root.join("worker"), root.join("hub"));
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join("a.txt"), "one\n").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-qm", "start"]);
        for to in [&worker_repo, &hub_repo] {
            let out = std::process::Command::new("git").args(["clone", "-q"]).arg(&origin).arg(to).output().unwrap();
            assert!(out.status.success());
        }
        let other = root.join("wt1");
        git(&worker_repo, &["worktree", "add", "-q", "-b", "tessel/tr1-do-it", other.to_str().unwrap()]);
        std::fs::write(other.join("a.txt"), "not this one\n").unwrap();
        let wt = root.join("wt2");
        git(&worker_repo, &["worktree", "add", "-q", "-b", "tessel/tr2-do-it", wt.to_str().unwrap()]);
        std::fs::write(wt.join("a.txt"), "two\n").unwrap();
        std::fs::write(wt.join("new.txt"), "fresh\n").unwrap();
        let out = std::process::Command::new("sh").arg("-c").arg(BUNDLE_WORK).env("REPO", &worker_repo).env("TASK", "tr2").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let printed = String::from_utf8_lossy(&out.stdout).into_owned();
        let kept = take_bundle(&hub_repo, &printed, "tr2", "thub").await.unwrap().expect("something was kept");
        assert_eq!(kept, "refs/tessel/kept/thub");
        assert_eq!(git(&hub_repo, &["show", &format!("{kept}:a.txt")]), "two", "the uncommitted edit came back");
        assert_eq!(git(&hub_repo, &["show", &format!("{kept}:new.txt")]), "fresh", "and the new file");
        assert!(!push_kept(&root, &hub_repo, "thub", "tessel/tr2-do-it").await.unwrap(), "someone else's repository gets no branch it didn't have");
        std::fs::create_dir_all(hub_repo.join(".tessel")).unwrap();
        std::fs::write(hub_repo.join(".tessel/settings.toml"), "[factory]\ndecide = \"self\"\n").unwrap();
        assert!(push_kept(&root, &hub_repo, "thub", "tessel/tr2-do-it").await.unwrap());
        assert_eq!(git(&origin, &["show", "tessel/tr2-do-it:new.txt"]), "fresh", "the next sandbox carries on from it");
        let none = std::process::Command::new("sh").arg("-c").arg(BUNDLE_WORK).env("REPO", &worker_repo).env("TASK", "tzz").output().unwrap();
        assert!(String::from_utf8_lossy(&none.stdout).contains("NOTHING"), "a task with no worktree keeps nothing");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn placements_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("tessel-placed-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut p = HashMap::new();
        p.insert("t1".to_owned(), Placement { worker: "w-t1".into(), remote: "tab".into(), notes_before: 2, repo: "/r".into() });
        save_placed(&dir, &p);
        assert_eq!(load_placed(&dir), p);
        let _ = std::fs::remove_dir_all(dir);
    }
}
