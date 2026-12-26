use serde_json::{Map, Value, json};
use tessel_proto::LeanSetup;

pub const NOTE: &str = "You are a background worker in tessel's factory. Nobody reads your prose: a reviewer reads only your final message and the diff. \
Work silently: reply only with tool calls. No explanations, no narration between tool calls, no summaries of what you read, no plans, no markdown headers. \
Read only what you need, and search before you read whole files. \
Your final message is what the person sees of this task, so it covers the whole of it, not only your last round. \
Its first line, under 100 characters, says what someone can do now or what no longer goes wrong, in plain words: no file names, no commits, no mention of a review. \
Then at most 3 short lines: what they should know, and what's left if anything.";

pub const JOB_NOTE: &str = "\n\nWork silently: no narration between tool calls and no preamble. Answer only in the form asked for, as briefly as it allows.";

pub const BASH_CHARS: u32 = 12_000;
pub const COMPACT_AT: u32 = 300_000;
pub const CACHE_FOR: (&str, &str) = ("CLAUDE_CODE_PROMPT_CACHE_TTL", "5m");

const NEVER: [&str; 11] = ["NotebookEdit", "CronCreate", "CronDelete", "CronList", "ScheduleWakeup", "RemoteTrigger", "PushNotification", "DesignSync", "EnterWorktree", "ExitWorktree", "Workflow"];
pub const WEB: [&str; 2] = ["WebSearch", "WebFetch"];
const SUBAGENTS: [&str; 4] = ["Task", "Agent", "SendMessage", "ListAgents"];

const CARRIED: [&str; 5] = ["permissions", "env", "apiKeyHelper", "effortLevel", "modelSettings"];
const DROPPED_ENV: [&str; 1] = ["CLAUDE_CODE_PLUGIN_DIRS"];

pub fn denied(lean: &LeanSetup) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = NEVER.to_vec();
    if !lean.web {
        out.extend(WEB);
    }
    if !lean.subagents {
        out.extend(SUBAGENTS);
    }
    out
}

pub fn env() -> Vec<(String, String)> {
    vec![("BASH_MAX_OUTPUT_LENGTH".into(), BASH_CHARS.to_string()), ("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into())]
}

pub fn dropped_env() -> &'static [&'static str] {
    &DROPPED_ENV
}

pub fn left_out() -> Vec<String> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let mut out: Vec<String> = config_dir().into_iter().chain(home).map(|d| d.join("CLAUDE.md").to_string_lossy().into_owned()).collect();
    out.dedup();
    out
}

fn config_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".claude")))
}

pub fn settings(user: &Value, settings: &mut Value) {
    let Some(out) = settings.as_object_mut() else { return };
    if let Some(user) = user.as_object() {
        for key in CARRIED {
            if let Some(v) = user.get(key)
                && !out.contains_key(key)
            {
                out.insert(key.to_owned(), v.clone());
            }
        }
    }
    let mut env: Map<String, Value> = out.get("env").and_then(Value::as_object).cloned().unwrap_or_default();
    for k in DROPPED_ENV {
        env.remove(k);
    }
    for (k, v) in env_values() {
        env.insert(k, v);
    }
    out.insert("env".into(), Value::Object(env));
}

fn env_values() -> Vec<(String, Value)> {
    env().into_iter().map(|(k, v)| (k, json!(v))).collect()
}

pub fn user_settings() -> Value {
    config_dir().and_then(|d| std::fs::read(d.join("settings.json")).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}
