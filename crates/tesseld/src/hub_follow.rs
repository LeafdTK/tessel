use super::*;
use crate::ci::Ci;
use tessel_proto::{PrStanding, PrWatch};

const IDLE_EVERY: u32 = 3;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Follow {
    pub watch: PrWatch,
    #[serde(default)]
    told: String,
    #[serde(default)]
    since_ms: Millis,
}

fn path(home: &Path) -> std::path::PathBuf {
    home.join("followed_prs.json")
}

pub(super) fn load(home: &Path) -> HashMap<SessionId, Follow> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn over(s: PrStanding) -> bool {
    matches!(s, PrStanding::Merged | PrStanding::Closed)
}

fn number(url: &str) -> u64 {
    url.rsplit('/').next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

pub(super) fn news(watch: &PrWatch) -> Option<String> {
    let n = watch.number;
    match watch.standing {
        PrStanding::Failed => Some(match watch.failed.as_slice() {
            [one] => format!("{one} failed on #{n}"),
            all => format!("{} checks failed on #{n}: {}", all.len(), all.join(", ")),
        }),
        PrStanding::Conflicts => Some(format!("#{n} conflicts with its base branch")),
        _ => None,
    }
}

impl Hub {
    fn save_follows(&self) {
        if let Ok(b) = serde_json::to_vec(&self.follows) {
            let _ = std::fs::write(path(&self.cfg.paths.home), b);
        }
    }

    fn factory_follows(&self, session: SessionId) -> bool {
        self.tasks.values().any(|t| t.session == Some(session))
    }

    pub(super) fn follow_pr(&mut self, session: SessionId, url: String) {
        if !self.sessions.contains_key(&session) || self.factory_follows(session) || number(&url) == 0 {
            return;
        }
        if self.follows.get(&session).is_none_or(|f| f.watch.url != url || over(f.watch.standing)) {
            let watch = PrWatch { number: number(&url), url, standing: PrStanding::Open, failed: Vec::new(), merge: false };
            self.follows.insert(session, Follow { watch, told: String::new(), since_ms: now_ms() });
            self.save_follows();
            self.publish_summary(session, now_ms());
        }
        self.follow_polled.remove(&session);
    }

    pub(super) fn unfollow(&mut self, session: SessionId) {
        self.follow_polled.remove(&session);
        self.follow_looked.remove(&session);
        if self.follows.remove(&session).is_some() {
            self.save_follows();
        }
    }

    pub(super) fn merge_when_ready(&mut self, session: SessionId, on: bool) -> Result<Response, RpcError> {
        let Some(f) = self.follows.get_mut(&session).filter(|f| !over(f.watch.standing)) else {
            return Err(RpcError::new(ErrorCode::Invalid, "This chat has no open pull request."));
        };
        f.watch.merge = on;
        f.since_ms = now_ms();
        self.follow_polled.remove(&session);
        self.save_follows();
        self.publish_summary(session, now_ms());
        Ok(Response::Ack)
    }

    pub(super) fn follows_tick(&mut self) {
        self.look_for_prs();
        let every = self.cfg.pr_every;
        let due: Vec<(SessionId, String, std::path::PathBuf)> = self
            .follows
            .iter()
            .filter(|(id, f)| !over(f.watch.standing) && !self.archived.contains_key(id) && !self.follow_busy.contains(id))
            .filter(|(id, f)| {
                let fresh = now_ms().saturating_sub(f.since_ms) < crate::ci::NO_CHECKS_MS * 2;
                let wait = if f.watch.merge || f.watch.standing == PrStanding::Running || (fresh && f.watch.standing == PrStanding::Open) { every } else { every * IDLE_EVERY };
                self.follow_polled.get(id).is_none_or(|at| at.elapsed() >= wait)
            })
            .filter_map(|(id, f)| Some((*id, f.watch.url.clone(), self.sessions.get(id)?.state.meta.cwd.clone().into())))
            .collect();
        for (session, url, dir) in due {
            self.follow_polled.insert(session, std::time::Instant::now());
            self.follow_busy.insert(session);
            let required = self.sessions.get(&session).and_then(|l| l.state.meta.worktree.as_ref()).map(|w| crate::board::factory(Path::new(&w.repo)).required_checks).unwrap_or_default();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let result = crate::ci::poll(&dir, &url, &required).await;
                let _ = tx.send(HubMsg::Followed { session, url, result });
            });
        }
    }

    fn look_for_prs(&mut self) {
        let due: Vec<(SessionId, Millis, std::path::PathBuf)> = self
            .sessions
            .iter()
            .filter(|(id, l)| l.state.meta.worktree.is_some() && !l.state.turn_open() && !self.archived.contains_key(id))
            .filter(|(id, _)| self.follows.get(id).is_none_or(|f| over(f.watch.standing)) && !self.factory_follows(**id))
            .filter(|(id, l)| self.follow_looked.get(id).copied().unwrap_or(self.follow_from) < l.state.updated_ms)
            .map(|(id, l)| (*id, l.state.updated_ms, l.state.meta.cwd.clone().into()))
            .collect();
        for (session, at, dir) in due {
            self.follow_looked.insert(session, at);
            let tx = self.tx.clone();
            tokio::spawn(async move {
                if crate::ship::git(&dir, &["rev-parse", "--abbrev-ref", "@{upstream}"]).await.is_err() {
                    return;
                }
                if let Some(url) = crate::ci::open_pr(&dir).await {
                    let _ = tx.send(HubMsg::PrFound { session, url });
                }
            });
        }
    }

    pub(super) fn followed(&mut self, session: SessionId, url: String, result: Result<Ci, String>) {
        self.follow_busy.remove(&session);
        let busy = self.sessions.get(&session).is_none_or(|l| l.state.turn_open());
        let Some(f) = self.follows.get_mut(&session).filter(|f| f.watch.url == url) else { return };
        let before = f.clone();
        let mut mark = String::new();
        let mut merge = false;
        let quiet = now_ms().saturating_sub(f.since_ms) < crate::ci::NO_CHECKS_MS;
        f.watch.failed.clear();
        f.watch.standing = match result {
            Err(e) => {
                if f.watch.merge && e.starts_with("merge: ") {
                    f.watch.merge = false;
                    let said = format!("Couldn't merge #{}: {}", f.watch.number, e.trim_start_matches("merge: "));
                    self.save_follows();
                    self.pr_news(session, true, said);
                    return;
                }
                *f = before;
                return;
            }
            Ok(Ci::Failed(failed)) => {
                mark = failed.iter().map(|(n, l)| format!("{n} {l}")).collect::<Vec<_>>().join("\n");
                f.watch.failed = failed.into_iter().map(|(n, _)| n).collect();
                PrStanding::Failed
            }
            Ok(Ci::Conflicts) => {
                mark = "conflicts".into();
                PrStanding::Conflicts
            }
            Ok(Ci::Pending | Ci::Merging) => PrStanding::Running,
            Ok(Ci::Passed) => {
                merge = f.watch.merge;
                PrStanding::Passed
            }
            Ok(Ci::NoChecks) => {
                merge = f.watch.merge && !quiet;
                PrStanding::Open
            }
            Ok(Ci::Merged(_)) => PrStanding::Merged,
            Ok(Ci::Closed) => PrStanding::Closed,
        };
        let tell = if mark.is_empty() {
            f.told.clear();
            None
        } else if f.told != mark && !busy {
            f.told = mark;
            news(&f.watch)
        } else {
            None
        };
        let merged = f.watch.merge && f.watch.standing == PrStanding::Merged;
        if over(f.watch.standing) {
            f.watch.merge = false;
        }
        let (now, n, changed) = (f.watch.clone(), f.watch.number, *f != before);
        if changed {
            self.save_follows();
            self.publish_summary(session, now_ms());
        }
        if let Some(said) = tell {
            self.pr_news(session, true, said);
        }
        if merged {
            self.pr_news(session, false, format!("Merged #{n}"));
        }
        if merge && let Some(dir) = self.sessions.get(&session).map(|l| std::path::PathBuf::from(&l.state.meta.cwd)) {
            self.follow_busy.insert(session);
            let (tx, url) = (self.tx.clone(), now.url);
            tokio::spawn(async move {
                let result = crate::ci::merge(&dir, &url, None).await.map_err(|e| format!("merge: {e}"));
                let _ = tx.send(HubMsg::Followed { session, url, result });
            });
        }
    }

    fn pr_news(&mut self, session: SessionId, blocked: bool, text: String) {
        let _ = self.apply(session, Input::PrNews { blocked, text });
    }
}
