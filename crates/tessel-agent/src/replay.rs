//! a stand-in for claude that plays back a recording.
//!
//! it speaks through the same `Transport` as a real process, so everything
//! above the pipe (protocol, normalizer, daemon) runs for real. used by tests
//! and for poking at the ui without spending tokens.
//!
//! playback follows the recording's shape: where the recording shows us
//! writing something (a message, an answer to a prompt, an interrupt), the
//! player waits for the daemon to write *something* before carrying on.

use crate::backend::{Backend, SpawnOpts, Spawned};
use crate::claude::{Transport, drive};
use crate::recording::{Dir, RecLine};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot};

pub struct ReplayBackend {
    /// one recording per spawn, in order; the last one repeats.
    recordings: Vec<Vec<RecLine>>,
    spawns: AtomicUsize,
    /// 0 = as fast as possible. otherwise the longest pause between lines.
    max_gap: Duration,
    /// everything written to any spawned agent, for tests to inspect.
    pub written: Arc<Mutex<Vec<String>>>,
    pub spawned: Arc<Mutex<Vec<SpawnOpts>>>,
    /// every one-off question asked, and the model it was asked of.
    pub asked: Arc<Mutex<Vec<(String, String)>>>,
    pub reviews: Arc<Mutex<Vec<(String, String)>>>,
    pub jobs: Arc<Mutex<Vec<(String, bool, Vec<std::path::PathBuf>, bool)>>>,
    again: bool,
    pub shares: Arc<AtomicBool>,
    pub carried: Arc<Mutex<Vec<(String, Option<String>)>>>,
}

impl ReplayBackend {
    pub fn new(recordings: Vec<Vec<RecLine>>) -> Self {
        assert!(!recordings.is_empty());
        Self {
            recordings,
            spawns: AtomicUsize::new(0),
            max_gap: Duration::ZERO,
            written: Default::default(),
            spawned: Default::default(),
            asked: Default::default(),
            reviews: Default::default(),
            jobs: Default::default(),
            again: false,
            shares: Default::default(),
            carried: Default::default(),
        }
    }

    pub fn again(mut self) -> Self {
        self.again = true;
        self
    }

    /// keep the recording's pacing, but never wait longer than `max_gap` between lines.
    pub fn paced(mut self, max_gap: Duration) -> Self {
        self.max_gap = max_gap;
        self
    }
}

impl Backend for ReplayBackend {
    fn one_shot(&self, prompt: String, model: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send>> {
        self.asked.lock().unwrap().push((prompt, model.to_owned()));
        Box::pin(async { Ok("fix: what the replay agent would say".to_owned()) })
    }

    fn job(&self, job: crate::backend::Job) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<crate::backend::Reviewed>> + Send>> {
        let prompt = job.prompt;
        self.carried.lock().unwrap().push((prompt.clone(), job.after.map(|h| h.session)));
        let session = format!("job-{}", self.carried.lock().unwrap().len());
        let answer = self.reviews.lock().unwrap().iter().find(|(key, _)| prompt.contains(key.as_str())).map(|(_, a)| a.clone()).unwrap_or_else(|| "```json\n[]\n```".into());
        self.jobs.lock().unwrap().push((job.tools, job.act, job.dirs, job.sandbox.is_some()));
        self.asked.lock().unwrap().push((prompt, job.model));
        Box::pin(async move { Ok(crate::backend::Reviewed { text: answer, cost_usd: 0.01, usage: tessel_proto::TurnUsage { input: 10, output: 5, cache_read: 0, cache_write: 0 }, session }) })
    }

    fn carries_on(&self) -> bool {
        self.shares.load(Ordering::SeqCst)
    }

    fn models(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<tessel_proto::Catalog>> + Send>> {
        let all: Vec<String> = tessel_proto::EFFORTS.iter().map(|e| (*e).to_owned()).collect();
        let model = |value: &str, id: &str, name: &str, description: &str, fast: bool| tessel_proto::ModelInfo {
            value: value.into(),
            id: id.into(),
            name: name.into(),
            description: description.into(),
            efforts: all.clone(),
            fast,
        };
        let models = vec![
            model("default", "claude-opus-5-5", "Default (recommended)", "Opus 5.5 · Best for everyday, complex tasks", true),
            model("opus", "claude-opus-5-5", "Opus 5.5", "For complex work and everyday tasks", true),
            model("claude-fable-5-2", "claude-fable-5-2", "Fable 5.2", "For your toughest challenges", false),
            model("sonnet", "claude-sonnet-5-5", "Sonnet 5.5", "Most efficient for simpler tasks", false),
            model("haiku", "claude-haiku-5-5", "Haiku 5.5", "Fastest for quick answers", false),
        ];
        let commands = vec![
            tessel_proto::SlashCommand { name: "review".into(), description: "Review the changes on this branch".into(), hint: String::new() },
            tessel_proto::SlashCommand { name: "compact".into(), description: "Summarise the conversation so far to free up context".into(), hint: "<instructions>".into() },
        ];
        Box::pin(async move { Ok(tessel_proto::Catalog { models, commands }) })
    }

    fn spawn(&self, opts: SpawnOpts) -> anyhow::Result<Spawned> {
        let n = self.spawns.fetch_add(1, Ordering::SeqCst);
        let recs = self.recordings[n.min(self.recordings.len() - 1)].clone();
        self.spawned.lock().unwrap().push(opts.clone());

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let (stdout_tx, stdout_rx) = mpsc::unbounded_channel::<String>();
        let (exit_tx, exit_rx) = oneshot::channel();
        let killed = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(Notify::new());
        let written = self.written.clone();
        let max_gap = self.max_gap;
        let again = self.again;

        let (k, w) = (killed.clone(), wake.clone());
        tokio::spawn(async move {
            // a bare capture has no record of our side: it still needs a first message.
            let scripted_input = recs.iter().any(|r| r.dir == Dir::In);
            let mut need_input = !scripted_input;
            let mut last_t = 0;
            let mut code = Some(0);
            for rec in &recs {
                if k.load(Ordering::SeqCst) {
                    code = None;
                    break;
                }
                let wait_for_input = match rec.dir {
                    Dir::In => true,
                    Dir::Out => std::mem::take(&mut need_input),
                    Dir::Meta => false,
                };
                if wait_for_input {
                    tokio::select! {
                        line = stdin_rx.recv() => match line {
                            Some(l) => written.lock().unwrap().push(l),
                            None => { code = None; break; }
                        },
                        _ = w.notified() => { code = None; break; }
                    }
                }
                match rec.dir {
                    Dir::Out => {
                        if !max_gap.is_zero() {
                            let gap = Duration::from_millis(rec.t.saturating_sub(last_t)).min(max_gap);
                            tokio::select! {
                                _ = tokio::time::sleep(gap) => {}
                                _ = w.notified() => { code = None; break; }
                            }
                        }
                        last_t = rec.t;
                        if let Some(text) = rec.text()
                            && stdout_tx.send(text.to_owned()).is_err()
                        {
                            break;
                        }
                    }
                    Dir::Meta => {
                        if let Some(c) = rec.line.get("exit") {
                            code = c.as_i64().map(|c| c as i32);
                        }
                    }
                    Dir::In => {}
                }
            }
            let mut round = 0;
            if !k.load(Ordering::SeqCst) && code.is_some() {
                // a real agent stays up between turns until its input closes or it is told to stop.
                loop {
                    tokio::select! {
                        line = stdin_rx.recv() => match line {
                            Some(l) => {
                                written.lock().unwrap().push(l);
                                if again {
                                    round += 1;
                                    let start = recs.iter().position(|r| r.text().is_some_and(|t| t.contains("\"subtype\":\"init\""))).map_or(0, |i| i + 1);
                                    for rec in recs[start..].iter().filter(|r| r.dir == Dir::Out) {
                                        if let Some(text) = rec.text()
                                            && stdout_tx.send(text.replace("msg_", &format!("msg_r{round}_"))).is_err()
                                        {
                                            break;
                                        }
                                    }
                                }
                            }
                            None => break,
                        },
                        _ = w.notified() => { code = None; break; }
                    }
                }
            }
            drop(stdout_tx);
            let _ = exit_tx.send(code);
        });

        let kill: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            killed.store(true, Ordering::SeqCst);
            wake.notify_one();
        });
        Ok(drive(Transport { stdin: stdin_tx, stdout: stdout_rx, exit: exit_rx, pid: None, kill, releaser: None }, opts.raw_log))
    }
}
