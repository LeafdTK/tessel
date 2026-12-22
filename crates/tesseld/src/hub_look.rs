use super::*;
use tessel_proto::ItemBody;
use tessel_proto::item::ToolStatus;
use tessel_proto::task::TaskLook;

const LINES: usize = 6;
const WIDE: usize = 200;
const FRAME: Duration = Duration::from_secs(5);

fn clean(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    chars.by_ref().find(|c| ('\u{40}'..='\u{7e}').contains(c));
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => out.push_str("  "),
            c if c.is_control() => {}
            c => out.push(c),
        }
        if out.len() > WIDE * 4 {
            break;
        }
    }
    out.trim_end().chars().take(WIDE).collect()
}

fn tail(output: &str) -> Vec<String> {
    let mut last: Vec<String> = output
        .lines()
        .rev()
        .take(LINES * 20)
        .map(|l| clean(l.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default()))
        .filter(|l| !l.trim().is_empty())
        .take(LINES)
        .collect();
    last.reverse();
    last
}

fn short(input: &serde_json::Value) -> serde_json::Value {
    let Some(all) = input.as_object() else { return serde_json::Value::Null };
    all.iter()
        .filter_map(|(k, v)| {
            let v = match v {
                serde_json::Value::String(s) => serde_json::json!(s.chars().take(WIDE * 2).collect::<String>()),
                serde_json::Value::Number(_) | serde_json::Value::Bool(_) => v.clone(),
                _ => return None,
            };
            Some((k.clone(), v))
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn look_at(id: &str, items: &[tessel_proto::Item]) -> TaskLook {
    let mut look = TaskLook { id: id.to_owned(), ..Default::default() };
    let last = items.iter().rev().find_map(|i| match &i.body {
        ItemBody::Tool { tool, input, status, output, started_ms, .. } if *status != ToolStatus::Pending => Some((tool, input, status, output, started_ms)),
        _ => None,
    });
    if let Some((tool, input, status, output, started_ms)) = last {
        look.tool = Some(tool.clone());
        look.input = short(input);
        look.running = *status == ToolStatus::Running;
        look.since_ms = *started_ms;
        look.output = output.as_deref().map(tail).unwrap_or_default();
    }
    look
}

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
        let shot = live.filter(|_| framed).map(|l| std::path::PathBuf::from(&l.state.meta.cwd)).zip(self.cfg.tools_bin.clone());
        let Some((cwd, bin)) = shot else { return Some(Ok(Response::TaskLook { look })) };
        tokio::spawn(async move {
            look.frame = frame(&bin, &cwd).await;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_output_is_its_last_lines_in_plain_text() {
        let said = "one\ntwo\n\n\u{1b}[32m   Compiling\u{1b}[0m tessel\nthree\nfour\n 10%\r 60%\r100%\r\nfive\n\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{7}\n";
        assert_eq!(tail(said), ["   Compiling tessel", "three", "four", "100%", "five", "link"]);
        assert_eq!(tail(&"x".repeat(5_000))[0].len(), WIDE);
        assert!(tail("\n\n  \n").is_empty());
    }

    #[test]
    fn a_look_is_small_whatever_the_agent_wrote() {
        let input = serde_json::json!({"file_path": "/w/a.rs", "content": "é".repeat(90_000), "edits": [{"old": "x"}], "limit": 5});
        let s = short(&input);
        assert_eq!(s["file_path"], "/w/a.rs");
        assert_eq!(s["limit"], 5);
        assert!(s.get("edits").is_none() && s.to_string().len() < 2_000);
    }
}
