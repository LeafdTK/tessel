use crate::item::{Item, ItemBody, ToolStatus};
use crate::task::{LookStep, TaskLook};

const LINES: usize = 18;
const WIDE: usize = 200;
const CODE: usize = 1600;
const STEPS: usize = 8;
const STEP_WIDE: usize = 160;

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

fn tail(output: &str, most: usize) -> Vec<String> {
    let mut last: Vec<String> = output
        .lines()
        .rev()
        .take(most * 20)
        .map(|l| clean(l.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default()))
        .filter(|l| !l.trim().is_empty())
        .take(most)
        .collect();
    last.reverse();
    last
}

fn short(input: &serde_json::Value, wide: usize, code: usize) -> serde_json::Value {
    let Some(all) = input.as_object() else { return serde_json::Value::Null };
    all.iter()
        .filter_map(|(k, v)| {
            let v = match v {
                serde_json::Value::String(s) => {
                    let most = if matches!(k.as_str(), "old_string" | "new_string" | "content") { code } else { wide };
                    if most == 0 {
                        return None;
                    }
                    serde_json::json!(s.chars().take(most).collect::<String>())
                },
                serde_json::Value::Number(_) | serde_json::Value::Bool(_) => v.clone(),
                _ => return None,
            };
            Some((k.clone(), v))
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

pub fn look_at(id: &str, items: &[Item]) -> TaskLook {
    let mut look = TaskLook { id: id.to_owned(), ..Default::default() };
    let last = items.iter().rev().find_map(|i| match &i.body {
        ItemBody::Tool { tool, input, status, output, started_ms, .. } if *status != ToolStatus::Pending => Some((tool, input, status, output, started_ms)),
        _ => None,
    });
    if let Some((tool, input, status, output, started_ms)) = last {
        look.tool = Some(tool.clone());
        look.input = short(input, WIDE * 2, CODE);
        look.running = *status == ToolStatus::Running;
        look.since_ms = *started_ms;
        look.output = output.as_deref().map(|o| tail(o, LINES)).unwrap_or_default();
    }
    look.steps = items
        .iter()
        .rev()
        .filter_map(|i| match &i.body {
            ItemBody::Tool { tool, input, status, started_ms, .. } if *status != ToolStatus::Pending => Some(LookStep {
                tool: tool.clone(),
                input: short(input, STEP_WIDE, 0),
                running: *status == ToolStatus::Running,
                failed: matches!(status, ToolStatus::Failed | ToolStatus::Denied),
                at_ms: started_ms.unwrap_or(i.created_ms),
            }),
            _ => None,
        })
        .take(STEPS)
        .collect();
    look
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_output_is_its_last_lines_in_plain_text() {
        let said = "one\ntwo\n\n\u{1b}[32m   Compiling\u{1b}[0m tessel\nthree\nfour\n 10%\r 60%\r100%\r\nfive\n\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{7}\n";
        assert_eq!(tail(said, 6), ["   Compiling tessel", "three", "four", "100%", "five", "link"]);
        assert_eq!(tail(&"x".repeat(5_000), 6)[0].len(), WIDE);
        assert!(tail("\n\n  \n", 6).is_empty());
    }

    #[test]
    fn a_look_is_small_whatever_the_agent_wrote() {
        let input = serde_json::json!({"file_path": "/w/a.rs", "content": "é".repeat(90_000), "edits": [{"old": "x"}], "limit": 5});
        let s = short(&input, WIDE * 2, CODE);
        assert_eq!(s["file_path"], "/w/a.rs");
        assert_eq!(s["limit"], 5);
        assert!(s.get("edits").is_none() && s.to_string().len() < 4_000);
    }
    #[test]
    fn the_last_steps_come_newest_first_without_the_code_they_wrote() {
        let step = |n: u64, tool: &str, status: &str| -> Item {
            serde_json::from_value(serde_json::json!({"id": format!("i{n}"), "seq": n, "order": n, "created_ms": n, "kind": "tool", "tool": tool, "input": {"file_path": format!("/w/{n}.rs"), "new_string": "x"}, "status": status, "started_ms": n})).unwrap()
        };
        let mut items: Vec<Item> = (1..=10).map(|n| step(n, "Edit", "ok")).collect();
        items.push(step(11, "Bash", "failed"));
        items.push(step(12, "Read", "pending"));
        let look = look_at("t", &items);
        assert_eq!((look.steps.len(), look.steps[0].tool.as_str(), look.steps[0].failed, look.steps[1].at_ms), (STEPS, "Bash", true, 10));
        assert!(look.steps[1].input.get("new_string").is_none());
        assert_eq!(look.tool.as_deref(), Some("Bash"));
    }
}
