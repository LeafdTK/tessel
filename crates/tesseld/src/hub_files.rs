use super::page_state::Up;
use super::*;
use std::path::{Path, PathBuf};
use tessel_proto::rpc::Download;
use tessel_proto::task::{Task, TaskEventKind as Kind, TaskFile, TaskState, builds, FailureClass};

const MOST_FILES: usize = 10;
const MOST_BYTES: u64 = 500 * 1024 * 1024;
pub const PART: u64 = 2 * 1024 * 1024;
pub const LANDED: &str = "download";

pub struct Wants {
    pub to: To,
    pub files: Vec<TaskFile>,
}

pub enum To {
    Asked(ClientId, u64),
    Told(String),
}

fn private(name: &str) -> bool {
    let low = name.to_lowercase();
    low.starts_with('.') || [".pem", ".key", ".p12", ".pfx", ".mobileprovision", ".env"].iter().any(|e| low.ends_with(e)) || low.starts_with("id_rsa") || low.starts_with("id_ed25519")
}

pub fn collected(dir: &Path) -> Vec<TaskFile> {
    let mut all: Vec<TaskFile> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| {
            let name = f.file_name().to_str().filter(|n| !private(n))?.to_owned();
            let meta = std::fs::symlink_metadata(f.path()).ok().filter(|m| m.is_file() && (1..=MOST_BYTES).contains(&m.len()))?;
            let at_ms = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
            Some(TaskFile { name, path: f.path().to_string_lossy().into_owned(), size: meta.len(), at_ms })
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all.truncate(MOST_FILES);
    all
}

pub fn part(f: &TaskFile, from: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read as _, Seek as _};
    let mut file = std::fs::File::open(&f.path)?;
    file.seek(std::io::SeekFrom::Start(from))?;
    let mut out = Vec::new();
    file.take(PART).read_to_end(&mut out)?;
    Ok(out)
}

pub async fn bring<F, Fut>(dir: &Path, t: &mut Task, fetch: F)
where
    F: Fn(String, u64) -> Fut,
    Fut: std::future::Future<Output = Option<Vec<u8>>>,
{
    let mut here = Vec::new();
    for mut f in std::mem::take(&mut t.files).into_iter().take(MOST_FILES).filter(|f| f.size <= MOST_BYTES && !private(&f.name)) {
        let at = dir.join(format!("{}-{}", f.at_ms, crate::door::safe(&f.name)));
        if std::fs::metadata(&at).is_ok_and(|m| m.len() == f.size) || copied(&at, f.size, |from| fetch(f.name.clone(), from)).await {
            f.path = at.to_string_lossy().into_owned();
            here.push(f);
        }
    }
    if !here.is_empty() {
        for old in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|o| !here.iter().any(|f| Path::new(&f.path) == o.path())) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    t.files = here;
}

async fn copied<F, Fut>(at: &Path, size: u64, fetch: F) -> bool
where
    F: Fn(u64) -> Fut,
    Fut: std::future::Future<Output = Option<Vec<u8>>>,
{
    use std::io::Write as _;
    let part = at.with_extension("part");
    let Some(dir) = at.parent() else { return false };
    let _ = std::fs::create_dir_all(dir);
    let Ok(mut out) = std::fs::File::create(&part) else { return false };
    let (mut had, mut misses) = (0u64, 0);
    while had < size {
        match fetch(had).await {
            Some(bytes) if !bytes.is_empty() && had + bytes.len() as u64 <= size => {
                if out.write_all(&bytes).is_err() {
                    break;
                }
                had += bytes.len() as u64;
            }
            _ if misses < 3 => misses += 1,
            _ => break,
        }
    }
    let whole = had == size && out.flush().is_ok() && std::fs::rename(&part, at).is_ok();
    if !whole {
        let _ = std::fs::remove_file(&part);
    }
    whole
}

fn weighs(size: u64) -> String {
    match size {
        s if s >= 1024 * 1024 => format!("{:.1} MB", s as f64 / 1048576.),
        s => format!("{} KB", s.div_ceil(1024)),
    }
}

impl Hub {
    pub(super) fn agent_files(&self, session: SessionId) -> PathBuf {
        self.cfg.paths.home.join("files").join(format!("{session}-agent"))
    }

    pub(super) fn files_now(&mut self, id: &str, session: SessionId) {
        let found = collected(&self.agent_files(session));
        if let Some(t) = self.tasks.get_mut(id).filter(|t| t.files != found && !found.is_empty()) {
            t.files = found;
            self.task_saved(id);
        }
    }

    pub(super) fn build_turned(&mut self, id: &str, session: SessionId) {
        let said = self.sessions.get(&session).and_then(|l| {
            l.state.items().iter().rev().find_map(|i| match &i.body {
                tessel_proto::ItemBody::Text { text, .. } if !text.trim().is_empty() => Some(crate::board::keep_ends(text.trim(), 3000)),
                _ => None,
            })
        });
        let Some(t) = self.tasks.get_mut(id) else { return };
        t.summary = said.clone().or(t.summary.take());
        if t.files.is_empty() {
            self.hold(id, FailureClass::NoDiff, said.unwrap_or_else(|| "it built nothing to download".into()));
        } else {
            t.landed = Some(LANDED.into());
            let ready = "ready to download";
            let _ = self.advance(id, TaskState::Proving, Kind::TurnEnded, "its agent built it");
            let _ = self.advance(id, TaskState::Landing, Kind::Proof, ready);
            let _ = self.advance_fact(id, TaskState::Landed, super::flow::Fact::new(Kind::Landed, ready));
        }
        self.task_saved(id);
        self.dispatch();
    }

    pub(super) fn file_part(&self, client: ClientId, id: &str, name: &str, from: u64) -> Result<Response, RpcError> {
        use base64::Engine as _;
        let gone = || RpcError::new(ErrorCode::NotFound, "there's no such file".to_owned());
        if self.asking_agent(client).is_some() {
            return Err(gone());
        }
        let f = self.tasks.get(id).and_then(|t| t.files.iter().find(|f| f.name == name)).ok_or_else(gone)?;
        let bytes = part(f, from).map_err(|_| gone())?;
        Ok(Response::FilePart { data: base64::engine::general_purpose::STANDARD.encode(bytes), size: f.size })
    }

    pub(super) fn download(&mut self, client: ClientId, id: u64, task: &str, fresh: bool, note: &str) -> Option<Result<Response, RpcError>> {
        let refuse = |why: String| Some(Err(RpcError::new(ErrorCode::Conflict, why)));
        let by = self.asking_agent(client);
        if by.is_some_and(|me| !self.is_foreman(me)) {
            return refuse(format!("only {} hands out downloads", tessel_proto::MAIN_AGENT));
        }
        let Some(t) = self.tasks.get(task) else { return Some(Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {task}")))) };
        let there = |t: &&Task| t.files.iter().any(|f| Path::new(&f.path).is_file());
        let newest = |t: &&Task| t.files.iter().map(|f| f.at_ms).max();
        let own = builds(&t.spec);
        let having = if own { Some(t).filter(there) } else { self.tasks.values().filter(|k| k.id == t.id || k.tweaks.as_ref() == Some(&t.id) && builds(&k.spec)).filter(there).max_by_key(newest) };
        if own && !t.state.finished() {
            return match t.state {
                TaskState::Review => refuse(t.ask.clone().unwrap_or_else(|| "it couldn't be built".into())),
                _ => Some(Ok(Response::Downloads { files: Vec::new(), task: Some(t.id.clone()) })),
            };
        }
        if let Some(k) = having.filter(|_| !fresh) {
            let files = k.files.clone();
            self.files_linked(Wants { to: To::Asked(client, id), files });
            return None;
        }
        let of = t.tweaks.clone().filter(|_| own).unwrap_or_else(|| t.id.clone());
        Some(self.tweak_made(&of, Some(note), "").map(|made| {
            if let Some(t) = self.tasks.get_mut(&made).filter(|_| by.is_some()) {
                t.filed_by = by;
                self.tweaks_up.insert(made.clone(), Up::now());
                self.task_saved(&made);
            }
            Response::Downloads { files: Vec::new(), task: Some(made) }
        }))
    }

    pub(super) fn files_linked(&mut self, wants: Wants) {
        let (home, tx) = (self.cfg.paths.home.clone(), self.tx.clone());
        tokio::spawn(async move {
            let routes = super::door_state::own_routes(&home).await;
            let _ = tx.send(HubMsg::Linked { wants, routes });
        });
    }

    pub(super) fn linked(&mut self, wants: Wants, routes: Result<std::collections::BTreeMap<u16, String>, String>) {
        let made = routes.and_then(|r| wants.files.iter().filter(|f| Path::new(&f.path).is_file()).map(|f| self.doors.file(&r, Path::new(&f.path), &f.name).map(|url| Download { name: f.name.clone(), url, size: f.size, at_ms: f.at_ms })).collect::<Result<Vec<_>, _>>());
        match wants.to {
            To::Asked(client, id) => self.respond(client, id, made.map(|files| Response::Downloads { files, task: None }).map_err(|e| RpcError::new(ErrorCode::Conflict, e))),
            To::Told(task) => {
                if let Ok(files) = made {
                    self.build_told(&task, &files);
                }
            }
        }
    }

    pub(super) fn build_tick(&mut self, id: &str) {
        let Some(t) = self.tasks.get(id) else { return };
        match t.state {
            TaskState::Landed if !t.files.is_empty() => {
                let files = t.files.clone();
                self.files_linked(Wants { to: To::Told(id.to_owned()), files });
            }
            TaskState::Landed | TaskState::Dropped => {
                self.tweaks_up.remove(id);
            }
            _ => {}
        }
    }

    fn build_told(&mut self, id: &str, files: &[Download]) {
        if self.tweaks_up.remove(id).is_none() {
            return;
        }
        let Some(t) = self.tasks.get(id).cloned() else { return };
        let Some(by) = t.filed_by.filter(|s| self.sessions.contains_key(s)) else { return };
        let said = t.summary.clone().unwrap_or_default();
        if self.in_a_dm(by) {
            let links = files.iter().map(|f| format!("<{}|{}> · {}", f.url, f.name, weighs(f.size))).collect::<Vec<_>>().join("\n");
            self.slack_says(id, format!("{links}\n{}", crate::support::brief(&said)));
        } else {
            let links = files.iter().map(|f| format!("[{}]({}) · {}", f.name, f.url, weighs(f.size))).collect::<Vec<_>>().join("\n");
            let _ = self.send_user(by, Uuid::new_v4(), format!("“{}” is ready:\n\n{links}\n\nIts agent says: {said}\n\nGive them each link exactly as it is, on a line of its own, and how to open it in a line.", t.title), Vec::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_plain_files_are_offered() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [("app-1.0-mac.zip", "zip"), (".env", "x"), ("prod.env", "x"), ("signing.p12", "x"), ("empty.zip", "")] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        std::fs::create_dir(dir.path().join("folder")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.path().join("hosts.txt")).unwrap();
        let got = collected(dir.path());
        assert_eq!(got.iter().map(|f| (f.name.as_str(), f.size)).collect::<Vec<_>>(), [("app-1.0-mac.zip", 3)]);
        assert_eq!(part(&got[0], 1).unwrap(), b"ip");
        assert!(collected(&dir.path().join("nowhere")).is_empty());
    }

    #[tokio::test]
    async fn a_build_comes_home_in_parts_once_and_a_newer_one_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let task = |at: u64, size: u64| -> Task { serde_json::from_value(serde_json::json!({"id": "t1", "title": "x", "repo": "/r", "created_ms": 1, "updated_ms": 1, "files": [{"name": "a/../b c.zip", "path": "/w/a", "size": size, "at_ms": at}, {"name": "gone.zip", "path": "/w/g", "size": 4, "at_ms": 1}]})).unwrap() };
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let fetch = |name: String, from: u64| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move { (!name.starts_with("gone")).then(|| b"abcdef"[from as usize..(from as usize + 4).min(6)].to_vec()) }
        };
        let mut t = task(1, 6);
        bring(dir.path(), &mut t, fetch).await;
        assert_eq!(t.files.len(), 1, "what didn't arrive isn't offered");
        assert!(Path::new(&t.files[0].path).parent() == Some(dir.path()), "{}", t.files[0].path);
        assert_eq!(std::fs::read(&t.files[0].path).unwrap(), b"abcdef");
        let before = asked.load(std::sync::atomic::Ordering::SeqCst);
        let mut again = task(1, 6);
        again.files.truncate(1);
        bring(dir.path(), &mut again, fetch).await;
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), before, "it's already here");
        let mut newer = task(2, 6);
        bring(dir.path(), &mut newer, fetch).await;
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
