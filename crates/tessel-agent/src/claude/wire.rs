//! the lines we write to claude's stdin.

use tessel_proto::{Attachment, PermissionDecision, PermissionRequest};
use serde_json::{Value, json};

/// flags for a long-lived bidirectional session.
pub fn base_args() -> Vec<&'static str> {
    vec![
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--include-hook-events",
        // send permission prompts to us over stdio instead of a terminal
        "--permission-prompt-tool",
        "stdio",
        // without this the model's thinking arrives as empty, signed blocks.
        // with it we get a short summary of each thought. (not in the cli's
        // help, but it is what the official sdks pass; verified on 2.1.319.)
        "--thinking-display",
        "summarized",
        // what each subagent says and thinks, not only the tools it calls.
        "--forward-subagent-text",
        "--system-prompt-snapshot",
        "off",
        // the agent can't know what its replies are shown in unless told.
        "--append-system-prompt",
        HOST_NOTE,
    ]
}

/// what the agent is told about the app showing its replies. only what the
/// transcript really draws: promising more gets raw markup in front of the user.
pub const HOST_NOTE: &str = "Your replies are shown in a desktop app that draws markdown. \
A fenced ```mermaid block is drawn as a diagram. Display maths is typeset when it is written \
as $$ ... $$ on one line, or between a line holding only $$ and another line holding only $$. \
Inline $...$ maths is not typeset, so write short inline expressions as plain text or code. \
Use a diagram or a formula when it explains something better than prose, not for decoration.";

/// added to `HOST_NOTE` when the agent has tessel's tools.
pub const TOOLS_NOTE: &str = "\n\nThis app is tessel, and you have its tools. Use them on your own, without announcing them:\n\
- Draw results that read better seen than read (comparisons, checklists, progress) with tessel_surface, and update them in place.\n\
- Need an answer from the person to go on? Ask with tessel_ask and carry on in the same turn.\n\
- Run commands with your own Bash (run_in_background for servers). tessel_terminal is only for a terminal the person asks for.\n\
- Check UI you build with tessel_browser. The person may point at parts of the page: each arrives as a picked_element note with its selector and, in a dev build, its source file. Go to that source first.\n\
- Leave the window as the person arranged it unless they ask.\n\
- The person reads only your last message of a turn, so make it the answer. When they need to look (something to review) or you're blocked on them, call tessel_task op notify once with kind review or blocked and one line saying what.\n\
A one-line answer stays a line.";

pub const SERVERS_NOTE: &str = "\n- Start servers on this workspace's ports, $TESSEL_PORT to $TESSEL_PORT+9, never a fixed one. Its setup and run buttons live in .tessel/settings.toml.";

pub const TASK_NOTE: &str = "\n\nThis chat is a task from the board, in a workspace of its own. Make the whole change, commit it with a message in the repository's style, then stop with one plain line saying what someone can do now or what no longer goes wrong, for the whole task and not only your last round. tessel checks your work when you stop, and lands it after review. As soon as a first version of the main part works, commit it and call tessel_prove, with the rest still to do: it runs the quick checks, starts the whole browser suites on other computers when there are any, and on a big change a reviewer starts reading. What they find comes to you as a message while you carry on: fix it as you go. Commit and call it again after each big part, and once more before you stop: what passed on your last commit isn't run again. Never run whole suites or long lists of spec files yourself, and never sit waiting for one.";

pub const NO_COMMENTS_NOTE: &str = "\n- Don't write code comments: no inline comments, doc comments, docstrings or explanatory notes in code. Clear names carry the meaning, and the commit message carries the why. Leave existing comments as they are unless you're changing that code.";
pub const PROVE_NOTE: &str = "\n- This repository has house rules (.tessel/rules): when a change is finished, check it with tessel_prove, fix the real findings, and check again (twice at most).";

/// visual mode, said to the agent: the person is watching, so its commands
/// run where they can see them.
pub const VISUAL_NOTE: &str = "\n\nVisual mode is on: the person is watching you work. Your Bash commands, and what they print, \
show in a terminal beside the chat as they run, headed by each call's description, so keep descriptions plain and short. \
Use Bash as you always would. Do anything in a web page with tessel_browser, which they see too.";

/// a message from the user. with attachments it becomes a list of blocks:
/// the text, then each image or document.
pub fn user_message(text: &str, attachments: &[Attachment]) -> Value {
    if attachments.is_empty() {
        return json!({"type": "user", "message": {"role": "user", "content": text}});
    }
    // an empty text block is refused by the api: a screenshot on its own is just the screenshot.
    let mut blocks = Vec::new();
    if !text.trim().is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    for a in attachments {
        // a picked element: what it is and where, then its picture.
        if let Some(note) = &a.element {
            blocks.push(json!({"type": "text", "text": note}));
            if a.data.is_empty() || !a.media_type.starts_with("image/") {
                continue;
            }
        }
        let kind = if a.media_type.starts_with("image/") { "image" } else { "document" };
        blocks.push(json!({"type": kind, "source": {"type": "base64", "media_type": a.media_type, "data": a.data}}));
    }
    json!({"type": "user", "message": {"role": "user", "content": blocks}})
}

pub fn set_model(request_id: &str, model: &str) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "set_model", "model": model}})
}

/// change settings of a running agent: effort, fast mode.
pub fn apply_flag_settings(request_id: &str, settings: &Value) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "apply_flag_settings", "settings": settings}})
}

/// add (or replace) tool servers in a running agent. tessel's own server goes
/// in this way rather than `--mcp-config`: a server passed on the command line
/// makes the agent wait for *every* server, the person's broken ones included,
/// before it starts, which was twenty seconds on a real machine. added after,
/// it joins the person's in connecting in the background.
pub fn mcp_set_servers(request_id: &str, servers: &Value) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "mcp_set_servers", "servers": servers}})
}

pub fn mcp_status(request_id: &str) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "mcp_status"}})
}

/// the handshake the sdks open with. its answer lists the models on offer.
pub fn initialize(request_id: &str) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "initialize"}})
}

pub fn set_permission_mode(request_id: &str, mode: &str) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "set_permission_mode", "mode": mode}})
}

pub fn interrupt(request_id: &str) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "interrupt"}})
}

/// answer a `can_use_tool` request. on allow claude wants the (possibly
/// edited) tool input back, so an allow without edits echoes the original.
pub fn permission_response(request: &PermissionRequest, decision: &PermissionDecision) -> Value {
    let response = match decision {
        PermissionDecision::Allow { updated_input } => json!({
            "behavior": "allow",
            "updatedInput": updated_input.clone().unwrap_or_else(|| request.input.clone()),
        }),
        PermissionDecision::Deny { message } => json!({
            "behavior": "deny",
            "message": if message.is_empty() { "The person you're working with denied this, so it did not run. Don't do the same thing another way: carry on without it, or ask." } else { message.as_str() },
        }),
    };
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request.request_id.0, "response": response},
    })
}

/// reply to a control request we don't understand, so the cli never waits on us forever.
pub fn control_error(request_id: &str, message: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {"subtype": "error", "request_id": request_id, "error": message},
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessel_proto::RequestId;

    fn req() -> PermissionRequest {
        PermissionRequest {
            request_id: RequestId("r1".into()),
            tool_item: None,
            tool: "Bash".into(),
            input: json!({"command": "ls"}),
            description: None,
            is_question: false,
            plan: None,
            suggestions: vec![], always: vec![],
        }
    }

    #[test]
    fn a_message_with_attachments_becomes_blocks_and_one_without_stays_plain() {
        assert_eq!(user_message("hi", &[])["message"]["content"], "hi");
        let files = [
            Attachment { name: "shot.png".into(), media_type: "image/png".into(), data: "AAAA".into(), element: None },
            Attachment { name: "spec.pdf".into(), media_type: "application/pdf".into(), data: "BBBB".into(), element: None },
        ];
        let v = user_message("look", &files);
        let blocks = v["message"]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], json!({"type": "text", "text": "look"}));
        assert_eq!(blocks[1], json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}));
        assert_eq!(blocks[2]["type"], "document");
        let alone = user_message("  ", &files[..1]);
        assert_eq!(alone["message"]["content"].as_array().unwrap().len(), 1, "no empty text block: the api refuses those");
        assert!(files.iter().all(Attachment::is_supported));
        // a picked element: its note, then its picture.
        let el = Attachment { name: "button \"Go\"".into(), media_type: "image/png".into(), data: "CCCC".into(), element: Some("<picked_element>…</picked_element>".into()) };
        assert!(el.is_supported());
        let msg = user_message("make this bigger", &[el]);
        let blocks = msg["message"]["content"].as_array().unwrap();
        assert_eq!((blocks[1]["type"].as_str(), blocks[1]["text"].as_str()), (Some("text"), Some("<picked_element>…</picked_element>")));
        assert_eq!(blocks[2]["source"]["data"], "CCCC");
        assert!(!Attachment { name: "a.zip".into(), media_type: "application/zip".into(), data: String::new(), element: None }.is_supported());
    }

    #[test]
    fn model_and_mode_requests() {
        assert_eq!(set_model("r", "sonnet")["request"], json!({"subtype": "set_model", "model": "sonnet"}));
        assert_eq!(set_permission_mode("r", "plan")["request"], json!({"subtype": "set_permission_mode", "mode": "plan"}));
    }

    #[test]
    fn allow_echoes_original_input() {
        let v = permission_response(&req(), &PermissionDecision::Allow { updated_input: None });
        assert_eq!(v["response"]["request_id"], "r1");
        assert_eq!(v["response"]["response"]["behavior"], "allow");
        assert_eq!(v["response"]["response"]["updatedInput"]["command"], "ls");
    }

    #[test]
    fn allow_with_edit_sends_the_edit() {
        let d = PermissionDecision::Allow { updated_input: Some(json!({"command": "ls -la"})) };
        let v = permission_response(&req(), &d);
        assert_eq!(v["response"]["response"]["updatedInput"]["command"], "ls -la");
    }

    #[test]
    fn deny_always_has_a_message() {
        let v = permission_response(&req(), &PermissionDecision::Deny { message: String::new() });
        assert_eq!(v["response"]["response"]["behavior"], "deny");
        assert_eq!(v["response"]["response"]["message"], "The person you're working with denied this, so it did not run. Don't do the same thing another way: carry on without it, or ask.");
    }
}
