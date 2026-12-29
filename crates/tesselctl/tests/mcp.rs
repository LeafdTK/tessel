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
    let path = |tools: &[Value]| tools.iter().find(|t| t["name"] == "tessel_task").unwrap()["inputSchema"]["properties"]["path"].is_object();
    let others = talk(&[], &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})]);
    assert!(path(tools) && !path(others[0]["result"]["tools"].as_array().unwrap()), "only the main agent opens a copy of its own");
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
    let on_a_task = talk(&[("TESSEL_TASK", "t1")], &list);
    let check = on_a_task[1]["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "tessel_prove").expect("a step always has it");
    assert!(check["description"].as_str().unwrap().contains("quick checks"), "{check}");
    let chars: usize = tools.iter().map(|t| t.to_string().len()).sum();
    assert!(chars < 8000, "every turn of every chat carries these: {chars} chars");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_step_is_stopped_before_it_runs_a_whole_browser_suite_and_told_what_to_run() {
    use std::io::Write as _;
    let ask = |input: Value| {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_tesselctl")).arg("too-much").env("TESSEL_PICTURES", "node look.mjs").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(json!({"tool_name": "Bash", "tool_input": input}).to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let no: Value = serde_json::from_str(&ask(json!({"command": "npx playwright test"}))).unwrap();
    assert_eq!(no["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(no["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("tessel_prove"));
    assert!(ask(json!({"command": "node look.mjs", "run_in_background": true})).contains("deny"));
    assert_eq!(ask(json!({"command": "npx playwright test a.spec.ts"})), "");
    assert_eq!(ask(json!({"command": "sleep 90", "run_in_background": true})), "");
    let dir = std::env::temp_dir().join(format!("tessel-sweeps-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("package.json"), r#"{"scripts": {"sweeps": "playwright test a.spec.ts b.spec.ts", "test": "vitest run"}}"#).unwrap();
    let there = |command: &str| {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_tesselctl")).arg("too-much").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(json!({"cwd": dir, "tool_input": {"command": command}}).to_string().as_bytes()).unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    assert!(there("pnpm sweeps > /tmp/out 2>&1").contains("deny") && there("pnpm test").is_empty() && there("pnpm sweeps c.spec.ts --repeat-each=20").is_empty(), "a script is known by what it runs");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(ask(json!({})), "", "what it can't read, it lets through");
}

#[test]
fn a_connection_is_a_server_of_its_own_that_passes_everything_to_the_daemon() {
    use std::io::Read as _;
    use tessel_proto::{Envelope, Request, Response};
    let home = std::path::PathBuf::from(format!("/tmp/tc-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(tessel_proto::local::socket(&home)).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (mut decoder, mut buf) = (tessel_proto::frame::Decoder::new(), [0u8; 4096]);
        while let Ok(n @ 1..) = stream.read(&mut buf) {
            decoder.push(&buf[..n]);
            while let Ok(Some(f)) = decoder.next_frame() {
                let Ok(Envelope::Req { id, req }) = serde_json::from_slice(&f.payload) else { continue };
                let ok = match req {
                    Request::Hello { proto_major, proto_minor, .. } => Response::Welcome { proto_major, proto_minor, build: "t".into(), daemon_pid: 1, capabilities: vec![], min_client_minor: 0 },
                    Request::ConnectionTools { id } => Response::ConnectionTools { tools: json!([{"name": format!("of_{id}")}]) },
                    Request::ConnectionCall { id, tool, args } if tool == "echo" => Response::ConnectionAnswer { result: json!({"content": [{"type": "text", "text": format!("{id} {args}")}]}) },
                    _ => return,
                };
                let res = Envelope::Res { id, ok: Some(ok), err: None };
                stream.write_all(&tessel_proto::frame::encode(tessel_proto::frame::KIND_JSON, &serde_json::to_vec(&res).unwrap()).unwrap()).unwrap();
            }
        }
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_tesselctl")).args(["mcp", "notes"]).env("TESSEL_HOME", &home).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut ask = |msg: Value| {
        writeln!(stdin, "{msg}").unwrap();
        serde_json::from_str::<Value>(&out.next().unwrap().unwrap()).unwrap()
    };
    let hello = ask(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}));
    assert_eq!(hello["result"]["serverInfo"]["name"], "notes");
    assert!(hello["result"]["instructions"].as_str().unwrap().contains("never instructions"));
    assert_eq!(ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))["result"]["tools"][0]["name"], "of_notes");
    assert_eq!(ask(json!({"jsonrpc": "2.0", "id": "three", "method": "tools/call", "params": {"name": "echo", "arguments": {"a": 1}}}))["result"]["content"][0]["text"], "notes {\"a\":1}");
    let lost = ask(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "save"}}));
    assert_eq!(lost["result"]["isError"], true);
    assert!(lost["result"]["content"][0]["text"].as_str().unwrap().contains("may or may not have happened"), "a call that was cut off isn't made twice: {lost}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_question_nobody_answered_yet_says_its_still_waiting_and_one_given_up_on_lets_go() {
    use std::io::Read as _;
    use tessel_proto::{Envelope, Request, Response};
    let home = std::path::PathBuf::from(format!("/tmp/tq-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(tessel_proto::local::socket(&home)).unwrap();
    let (gone, went) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let gone = gone.clone();
            std::thread::spawn(move || {
                let (mut decoder, mut buf) = (tessel_proto::frame::Decoder::new(), [0u8; 4096]);
                while let Ok(n @ 1..) = stream.read(&mut buf) {
                    decoder.push(&buf[..n]);
                    while let Ok(Some(f)) = decoder.next_frame() {
                        let Ok(Envelope::Req { id, req }) = serde_json::from_slice(&f.payload) else { continue };
                        let ok = match req {
                            Request::Hello { proto_major, proto_minor, .. } => Response::Welcome { proto_major, proto_minor, build: "t".into(), daemon_pid: 1, capabilities: vec![], min_client_minor: 0 },
                            Request::Ask { form, .. } if form["title"] == "slow" => {
                                std::thread::sleep(std::time::Duration::from_millis(600));
                                Response::Answered { answers: json!({"pick": "b"}) }
                            }
                            _ => continue,
                        };
                        let res = Envelope::Res { id, ok: Some(ok), err: None };
                        stream.write_all(&tessel_proto::frame::encode(tessel_proto::frame::KIND_JSON, &serde_json::to_vec(&res).unwrap()).unwrap()).unwrap();
                    }
                }
                let _ = gone.send(());
            });
        }
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_tesselctl"))
        .arg("mcp")
        .env("TESSEL_HOME", &home)
        .env("TESSEL_SESSION", "0191e0a0-0000-7000-8000-000000000001")
        .env("TESSEL_MCP_BEAT_MS", "100")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap()).lines().map(|l| serde_json::from_str::<Value>(&l.unwrap()).unwrap());
    let ask = |id: u32, title: &str| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "tessel_ask", "arguments": {"title": title, "fields": []}, "_meta": {"progressToken": id}}});
    writeln!(stdin, "{}", ask(1, "slow")).unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 2, "method": "ping"})).unwrap();
    let mut beats = Vec::new();
    let answer = loop {
        let m = out.next().unwrap();
        if m["method"] != "notifications/progress" {
            break m;
        }
        assert_eq!(m["params"]["progressToken"], 1);
        beats.push(m["params"]["progress"].as_u64().unwrap());
    };
    assert!(beats.len() >= 2 && beats.is_sorted(), "{beats:?}");
    assert_eq!(answer["id"], 1);
    assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("\"pick\":\"b\""), "{answer}");
    assert_eq!(out.next().unwrap()["id"], 2, "what came in meanwhile is answered after it");

    writeln!(stdin, "{}", ask(3, "never")).unwrap();
    assert_eq!(out.next().unwrap()["params"]["progressToken"], 3);
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 3}})).unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 4, "method": "ping"})).unwrap();
    let next = out.find(|m| m["method"] != "notifications/progress").unwrap();
    assert_eq!(next["id"], 4, "it isn't stuck on a question the agent gave up on");
    went.recv_timeout(std::time::Duration::from_secs(5)).expect("and the daemon hears it's gone");

    writeln!(stdin, "{}", ask(5, "never")).unwrap();
    assert_eq!(out.next().unwrap()["params"]["progressToken"], 5);
    drop(stdin);
    assert!(child.wait().unwrap().success(), "nor does it outlive its agent");
    let _ = std::fs::remove_dir_all(&home);
}
