use super::*;
use tessel_proto::look::look_at;
use tessel_proto::task::{FileStat, TaskLook};

const FRAME: Duration = Duration::from_secs(5);
const CHANGED: Duration = Duration::from_secs(10);
const CHANGED_MOST: usize = 40;

async fn frame(bin: &std::path::Path, cwd: &std::path::Path) -> Option<String> {
    let at = std::env::temp_dir().join(format!("tessel-look-{}.jpg", Uuid::new_v4().simple()));
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(["screen", "shot", "--width", "960"]).arg(&at).current_dir(cwd).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true);
    let took = tokio::time::timeout(FRAME, cmd.status()).await;
    let bytes = tokio::fs::read(&at).await.ok();
    let _ = tokio::fs::remove_file(&at).await;
    let bytes = bytes.filter(|b| matches!(took, Ok(Ok(s)) if s.success()) && !b.is_empty())?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

pub(super) type Looked = Arc<std::sync::Mutex<HashMap<std::path::PathBuf, (std::time::Instant, Vec<FileStat>)>>>;

async fn changed(seen: &Looked, cwd: &std::path::Path) -> Vec<FileStat> {
    if let Some((at, files)) = seen.lock().unwrap().get(cwd)
        && at.elapsed() < CHANGED
    {
        return files.clone();
    }
    let files: Vec<FileStat> = crate::workspace::git_status(cwd).await.files.into_iter().take(CHANGED_MOST).map(|f| FileStat { path: f.path, added: f.added, removed: f.removed }).collect();
    let mut seen = seen.lock().unwrap();
    seen.retain(|_, (at, _)| at.elapsed() < CHANGED);
    seen.insert(cwd.to_owned(), (std::time::Instant::now(), files.clone()));
    files
}

impl Hub {
    pub(super) fn task_look(&mut self, client: ClientId, id: u64, task: String, framed: bool) -> Option<Result<Response, RpcError>> {
        let Some(t) = self.tasks.get(&task) else {
            return Some(Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {task}"))));
        };
        let tx = self.tx.clone();
        if let Some((at, fleet)) = self.placed.get(&task).cloned().zip(self.fleet.clone()) {
            let (answer, heard) = tokio::sync::oneshot::channel();
            let _ = fleet.send(crate::workers::Cmd::Look { worker: at.worker, remote: at.remote, frame: framed, answer });
            tokio::spawn(async move {
                let result = heard
                    .await
                    .unwrap_or_else(|_| Err("its worker is gone".into()))
                    .map(|look| Response::TaskLook { look: TaskLook { id: task, ..look } })
                    .map_err(|e| RpcError::new(ErrorCode::Internal, e));
                let _ = tx.send(HubMsg::Reply { client, id, result });
            });
            return None;
        }
        let live = t.session.and_then(|s| self.sessions.get(&s));
        let mut look = live.map(|l| look_at(&task, l.state.items())).unwrap_or(TaskLook { id: task, ..Default::default() });
        let own = live.filter(|l| l.state.meta.worktree.is_some());
        let Some(cwd) = live.map(|l| std::path::PathBuf::from(&l.state.meta.cwd)) else { return Some(Ok(Response::TaskLook { look })) };
        let bin = self.cfg.tools_bin.clone().filter(|_| framed);
        let (seen, counts) = (self.looked.clone(), own.is_some());
        tokio::spawn(async move {
            let (shot, changed) = tokio::join!(
                async {
                    match &bin {
                        Some(bin) => frame(bin, &cwd).await,
                        None => None,
                    }
                },
                async { if counts { changed(&seen, &cwd).await } else { Vec::new() } }
            );
            look.frame = shot;
            look.changed = changed;
            let _ = tx.send(HubMsg::Reply { client, id, result: Ok(Response::TaskLook { look }) });
        });
        None
    }

    pub(super) fn lessons_of(&self, task: &str) -> Vec<tessel_proto::task::Lesson> {
        let family: Vec<_> = self.tasks.values().filter(|t| t.id == task || t.parent.as_deref() == Some(task)).collect();
        let repos: std::collections::BTreeSet<&str> = family.iter().map(|t| t.repo.as_str()).collect();
        let ids: HashSet<&str> = family.iter().map(|t| t.id.as_str()).collect();
        let mut all: Vec<_> = repos.into_iter().flat_map(|r| crate::lessons::load(&self.cfg.paths.home, r)).filter(|l| ids.contains(l.task.as_str())).collect();
        all.sort_by_key(|l| l.at_ms);
        all.dedup();
        all
    }
}
