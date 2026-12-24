//! `tesselctl mcp` as an agent sees it: json-rpc lines on stdin and stdout.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

/// send these messages, close stdin, and read every answer.
fn talk(env: &[(&str, &str)], msgs: &[Value]) -> Vec<Value> {
    talk_in(&std::env::temp_dir(), env, msgs)
}

fn talk_in(dir: &std::path::Path, env: &[(&str, &str)], msgs: &[Value]) -> Vec<Value> {
    let home = std::env::temp_dir().join(format!("tesselctl-mcp-{}", std::process::id()));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tesselctl"));
    cmd.current_dir(dir).arg("mcp").env("TESSEL_HOME", &home).env_remove("TESSEL_SESSION").stdin(Stdio::piped()).stdout(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for m in msgs {
        writeln!(stdin, "{m}").unwrap();
    }
    drop(stdin);
    let out: Vec<Value> = BufReader::new(child.stdout.take().unwrap()).lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    assert!(child.wait().unwrap().success(), "it ends cleanly when stdin closes");
    out
}

#[test]
fn an_agent_can_start_it_list_its_tools_and_hear_why_a_call_failed() {
    let out = talk(
        &[],
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            // no session: refused as a tool error, without touching a daemon.
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "tessel_surface", "arguments": {"op": "remove", "surface": "x"}}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "nonsense"}),
            // what loses work stays with people, refused before any daemon is asked.
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "tessel_window", "arguments": {"cmd": "session.delete", "args": {"session": "x"}}}}),
        ],
    );
    assert_eq!(out.len(), 5, "a notification gets no answer: {out:?}");
    assert_eq!(out[4]["result"]["isError"], true);
    assert!(out[4]["result"]["content"][0]["text"].as_str().unwrap().contains("for the person to do"));
    assert_eq!(out[0]["result"]["serverInfo"]["name"], "tessel");
    assert_eq!(out[0]["result"]["protocolVersion"], "2025-06-18");

    let names: Vec<&str> = out[1]["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["tessel_window", "tessel_layout", "tessel_terminal", "tessel_browser", "tessel_workflow_save", "tessel_task", "tessel_ask", "tessel_surface"], "proving is only offered where there are house rules");
    let surface = out[1]["result"]["tools"][7]["description"].as_str().unwrap();
    assert!(surface.contains("progress") && surface.contains("<surface-event"), "the kinds and the event are explained");

    assert_eq!(out[2]["id"], 3);
    assert_eq!(out[2]["result"]["isError"], true);
    assert!(out[2]["result"]["content"][0]["text"].as_str().unwrap().contains("wasn't started by tessel"));

    assert_eq!(out[3]["error"]["code"], -32601);
}

#[test]
fn the_main_agent_gets_the_teams_tool_and_reads_how_a_team_is_written() {
    let out = talk(
        &[("TESSEL_FOREMAN", "everywhere")],
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "tessel_team", "arguments": {"op": "guide"}}}),
        ],
    );
    let tools = out[0]["result"]["tools"].as_array().unwrap();
    let team: Vec<&Value> = tools.iter().filter(|t| t["name"] == "tessel_team").collect();
    assert!(team.len() == 1 && team[0]["description"].as_str().unwrap().contains("propose"), "{team:?}");
    let guide = out[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(guide.contains("## TEAM.yaml") && guide.contains("steps: a list"), "{guide}");
}

#[test]
fn a_repository_with_house_rules_gets_the_proving_tool_and_every_listing_stays_lean() {
    let dir = std::env::temp_dir().join(format!("tesselctl-mcp-rules-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".tessel/rules")).unwrap();
    std::fs::create_dir_all(dir.join("src/deep")).unwrap();
    let list = [json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})];
    let out = talk_in(&dir.join("src/deep"), &[], &list);
    let tools = out[1]["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "tessel_prove"), "found from a folder inside the repository");
    let chars: usize = tools.iter().map(|t| t.to_string().len()).sum();
    assert!(chars < 8000, "every turn of every chat carries these: {chars} chars");
    let _ = std::fs::remove_dir_all(&dir);
}
