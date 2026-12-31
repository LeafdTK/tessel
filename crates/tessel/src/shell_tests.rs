//! the window, driven the way a person drives it: clicks on what is on
//! screen, real key presses through the real key bindings, typed text.
//!
//! each test stands in for the daemon. it feeds the window events and checks
//! what the window asks the daemon to do.

use crate::bridge::{Bridge, Cmd, UiEvent};
use crate::shell::{Launch, Shell};
use gpui_kit::test::TestWindowExt as _;
// named imports only: a wildcard would bring in the library's own `test`
// item, which the test attribute then expands into forever.
use crate::shell::Tab;
use gpui_kit::{AnyWindowHandle, AppContext as _, ClipboardItem, ElementId, Entity, Image, ImageFormat, SharedString, TestAppContext, WindowOptions};
use tessel_proto::*;
use std::time::Duration;
use tokio::sync::mpsc;

struct Rig {
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    events: mpsc::UnboundedSender<UiEvent>,
    cmds: mpsc::UnboundedReceiver<Cmd>,
}

fn sid(n: u128) -> SessionId {
    SessionId(uuid::Uuid::from_u128(n))
}

fn session(n: u128, goal: &str, state: RunState, attention: Option<AttentionReason>) -> SessionSummary {
    SessionSummary {
        id: sid(n),
        goal: goal.into(),
        // each in a workspace of its own (a worktree of one repository), as sessions are by default.
        cwd: format!("/work/api-{n}"),
        worktree: Some(tessel_proto::WorktreeInfo { repo: "/work/api".into(), branch: format!("tessel/s{n}") }),
        parent: None,
        activity: match state {
            RunState::Working => Some("running cargo test".into()),
            RunState::NeedsPermission => Some("wants to: delete the build folder".into()),
            _ => None,
        },
        activity_since_ms: Some(1),
        run_state: state,
        attention: attention.map(|reason| Attention { reason, since_ms: 1, seq: 1, note: None }),
        warm: true,
        background_tasks: 0,
        model: None,
        permission_mode: None,
        effort: None,
        fast: false,
        context_used: None,
        context_window: None,
        tasks: vec![], mcp: vec![], linked_dirs: vec![], visual: false,
        cost_usd: 0.0,
        trace: vec![],
        asking: None,
        run: None,
        origin: None,
        queued: Vec::new(), snoozed_until: None, archived_ms: None, pr: None, waiting: None, carry_on_off: false,
        proof: None,
        last_seq: 5,
        created_ms: n as u64,
        updated_ms: 0,
    }
}

fn permission(id: &str) -> PermissionRequest {
    PermissionRequest {
        request_id: RequestId::from(id),
        tool_item: None,
        tool: "Bash".into(),
        input: serde_json::json!({"command": "rm -rf build", "description": "Delete the build folder"}),
        description: None,
        is_question: false,
        plan: None,
        suggestions: vec![], always: vec![],
    }
}

fn question(id: &str) -> PermissionRequest {
    PermissionRequest {
        request_id: RequestId::from(id),
        tool_item: None,
        tool: "AskUserQuestion".into(),
        input: serde_json::json!({"questions": [{"question": "Red or blue?", "options": [{"label": "Red"}, {"label": "Blue"}]}]}),
        description: None,
        is_question: true,
        plan: None,
        suggestions: vec![], always: vec![],
    }
}

fn snapshot(summary: SessionSummary, pending: Vec<PermissionRequest>) -> UiEvent {
    let item = Item { id: ItemId::from("u1"), parent: None, seq: 1, order: 1, created_ms: 0, body: ItemBody::User { text: "do the thing".into(), attachments: vec![] } };
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary, items: vec![item], has_more: false, pending }))
}

impl Rig {
    fn new(cx: &mut TestAppContext) -> Self {
        Self::launched(cx, Launch::default())
    }

    fn launched(cx: &mut TestAppContext, launch: Launch) -> Self {
        let (cmd_tx, cmds) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let (window, shell) = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::bind_keys(cx);
            let (window, shell) = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Shell::new(Bridge { cmds: cmd_tx }, event_rx, launch, window, cx))
            })
            .unwrap();
            crate::bind_actions(shell.downgrade(), cx);
            (window, shell)
        });
        // never this mac's own hosts.json: a home of the test's own.
        let home = std::env::temp_dir().join(format!("tessel-test-home-{}", uuid::Uuid::new_v4()));
        cx.update(|cx| shell.update(cx, |s, _| s.hosts = crate::shell::hosts::HostsView::new(home)));
        // a window you are looking at. (seeing a finished session only counts in one.)
        cx.update_window(window, |_, window, _| window.activate_window()).unwrap();
        let mut rig = Self { window, shell, events, cmds };
        rig.settle(cx);
        rig
    }

    /// let everything that is queued happen, and let anything moving come to rest.
    fn settle(&mut self, cx: &mut TestAppContext) {
        for _ in 0..40 {
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(50));
            self.frame(cx);
        }
        cx.run_until_parked();
    }

    fn frame(&mut self, cx: &mut TestAppContext) {
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx)).unwrap();
    }

    fn feed(&mut self, cx: &mut TestAppContext, events: Vec<UiEvent>) {
        for ev in events {
            self.events.send(ev).unwrap();
        }
        self.settle(cx);
    }

    fn click(&mut self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        cx.update_window(self.window, |_, window, cx| window.click(id, cx)).unwrap();
        self.settle(cx);
    }

    fn chat_menu(&mut self, cx: &mut TestAppContext, id: &'static str) {
        self.click(cx, "pane-conversation-more");
        self.click(cx, id);
    }

    fn press(&mut self, cx: &mut TestAppContext, key: &str) {
        cx.update_window(self.window, |_, window, cx| window.press(key, cx)).unwrap();
        self.settle(cx);
    }

    fn typed(&mut self, cx: &mut TestAppContext, text: &str) {
        cx.update_window(self.window, |_, window, cx| window.input(text, cx)).unwrap();
        self.settle(cx);
    }

    fn exists(&mut self, cx: &mut TestAppContext, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        cx.update_window(self.window, |_, window, _| window.try_find(id).is_some()).unwrap()
    }

    /// everything the window has asked the daemon to do since last asked.
    /// what was asked, without the follows that keep chats you left loaded.
    fn opened(&mut self) -> Vec<Cmd> {
        self.asked().into_iter().filter(|c| !matches!(c, Cmd::Follow(_))).collect()
    }

    fn asked(&mut self) -> Vec<Cmd> {
        let mut out = Vec::new();
        while let Ok(c) = self.cmds.try_recv() {
            // asking whether a folder is a repository is the form's own plumbing.
            if !matches!(c, Cmd::Ask { tag: "pr.feedback" | "folder.info" | "usage" | "deleted.list" | "workflows" | "tasks" | "metrics" | "calendar", .. } | Cmd::Ask { req: tessel_proto::Request::Scripts { .. }, .. }) {
                out.push(c);
            }
        }
        out
    }

    /// draw the window from this layout from now on.
    fn layout(&mut self, cx: &mut TestAppContext, json: &str) {
        let shell = self.shell.clone();
        cx.update_window(self.window, |_, window, cx| shell.update(cx, |s, cx| s.use_ui_text(json, window, cx))).unwrap().expect("the layout parses");
        self.settle(cx);
    }

    /// a window showing three sessions with `open` on screen.
    fn with_sessions(cx: &mut TestAppContext, open: SessionSummary, pending: Vec<PermissionRequest>) -> Self {
        Self::with_sessions_launched(cx, open, pending, Launch::default())
    }

    fn with_sessions_launched(cx: &mut TestAppContext, open: SessionSummary, pending: Vec<PermissionRequest>, launch: Launch) -> Self {
        let mut rig = Self::launched(cx, launch);
        let sessions = vec![
            open.clone(),
            session(2, "Split the auth module", RunState::Idle, None),
            session(3, "Write the docs", RunState::Idle, Some(AttentionReason::Finished)),
        ];
        rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(sessions)]);
        // connecting asks which models there are; that is not what these tests are about.
        rig.asked();
        rig.click(cx, open.id.0);
        assert!(matches!(rig.asked().as_slice(), [Cmd::Open(Some(id))] if *id == open.id), "clicking a row opens it");
        rig.feed(cx, vec![snapshot(open, pending)]);
        rig.asked();
        rig
    }
}

#[gpui_kit::test]
fn low_power_mode_doesnt_halve_the_frame_rate(cx: &mut TestAppContext) {
    cx.update(|cx| assert_eq!(crate::window_options(cx).low_power_frame_interval, None));
}

#[gpui_kit::test]
fn clicking_a_session_opens_it(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.feed(cx, vec![UiEvent::Sessions(vec![session(1, "Fix login", RunState::Idle, None), session(2, "Split auth", RunState::Idle, None)])]);
    rig.click(cx, sid(2).0);
    assert!(matches!(rig.asked().as_slice(), [Cmd::Open(Some(id))] if *id == sid(2)));
    // clicking the one that is already open asks for nothing.
    rig.feed(cx, vec![snapshot(session(2, "Split auth", RunState::Idle, None), vec![])]);
    rig.click(cx, sid(2).0);
    assert!(rig.asked().is_empty());
}

#[gpui_kit::test]
fn allow_and_deny_send_the_right_answer_for_the_right_request(cx: &mut TestAppContext) {
    let blocked = session(1, "Clean up", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission));
    let mut rig = Rig::with_sessions(cx, blocked.clone(), vec![permission("first"), permission("second")]);

    rig.click(cx, "allow-1");
    match rig.asked().as_slice() {
        [Cmd::Answer { session, request_id, decision: PermissionDecision::Allow { updated_input: None } }] => {
            assert_eq!((*session, request_id.0.as_str()), (blocked.id, "second"), "the second card's button answers the second request");
        }
        other => panic!("{other:?}"),
    }
    rig.click(cx, "deny-0");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Answer { request_id, decision: PermissionDecision::Deny { .. }, .. }] if request_id.0 == "first"));
}

#[gpui_kit::test]
fn command_return_allows_the_oldest_request_and_never_answers_a_question(cx: &mut TestAppContext) {
    let blocked = session(1, "Clean up", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission));
    let mut rig = Rig::with_sessions(cx, blocked, vec![question("q"), permission("p1"), permission("p2")]);
    rig.press(cx, "cmd-enter");
    assert!(
        matches!(rig.asked().as_slice(), [Cmd::Answer { request_id, decision: PermissionDecision::Allow { .. }, .. }] if request_id.0 == "p1"),
        "the question is skipped: a shortcut must not invent an answer"
    );

    // with only a question pending, the shortcut does nothing at all.
    let asking = session(1, "Clean up", RunState::NeedsInput, Some(AttentionReason::NeedsInput));
    rig.feed(cx, vec![UiEvent::Pending { session: asking.id, pending: vec![question("q")] }]);
    rig.press(cx, "cmd-enter");
    assert!(rig.asked().is_empty());
}

#[gpui_kit::test]
fn picking_an_option_answers_the_question_with_that_option(cx: &mut TestAppContext) {
    let asking = session(1, "Choose", RunState::NeedsInput, Some(AttentionReason::NeedsInput));
    let mut rig = Rig::with_sessions(cx, asking, vec![question("q")]);
    // the second option of the first question of the first card.
    rig.click(cx, "send-answers-0");
    assert!(rig.asked().is_empty(), "nothing to send until something is picked");
    rig.click(cx, "option-1");
    assert!(rig.asked().is_empty(), "a pick can still be changed");
    rig.click(cx, "send-answers-0");
    match rig.asked().as_slice() {
        [Cmd::Answer { request_id, decision: PermissionDecision::Allow { updated_input: Some(input) }, .. }] => {
            assert_eq!(request_id.0, "q");
            assert_eq!(input["answers"]["Red or blue?"], "Blue");
            assert_eq!(input["questions"][0]["options"].as_array().unwrap().len(), 2, "the original question is sent back with the answer");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn a_question_that_takes_several_answers_sends_them_all(cx: &mut TestAppContext) {
    let asking = session(1, "Choose", RunState::NeedsInput, Some(AttentionReason::NeedsInput));
    let mut ask = question("q");
    ask.input["questions"][0]["multiSelect"] = true.into();
    let mut rig = Rig::with_sessions(cx, asking, vec![ask]);
    for id in ["option-0", "option-1", "option-0", "option-0"] {
        rig.click(cx, id);
    }
    rig.click(cx, "send-answers-0");
    match rig.asked().as_slice() {
        [Cmd::Answer { decision: PermissionDecision::Allow { updated_input: Some(input) }, .. }] => assert_eq!(input["answers"]["Red or blue?"], "Blue, Red"),
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn a_stuck_chat_can_be_nudged_or_restarted(cx: &mut TestAppContext) {
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Stalled, None), vec![]);
    rig.click(cx, "stuck-nudge");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Send { queue: false, .. }]));
    rig.click(cx, "stuck-restart");
    assert!(matches!(rig.asked().first(), Some(Cmd::Interrupt(_))), "it's stopped before anything else is sent");
}

#[gpui_kit::test]
fn typing_and_return_sends_the_message_and_clears_the_field(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.click(cx, "composer");
    rig.typed(cx, "now run the tests");
    assert!(rig.asked().is_empty(), "typing alone sends nothing");
    rig.press(cx, "enter");
    match rig.asked().as_slice() {
        [Cmd::Send { session, text, .. }] => assert_eq!((*session, text.as_str()), (idle.id, "now run the tests")),
        other => panic!("{other:?}"),
    }
    // the field is empty again: sending twice does not resend.
    rig.press(cx, "enter");
    assert!(rig.asked().is_empty(), "an empty message is not sent");

    // the send button does the same as return.
    rig.typed(cx, "and commit");
    rig.click(cx, "send");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Send { text, .. }] if text == "and commit"));
}

#[gpui_kit::test]
fn what_you_send_while_it_works_waits_above_the_field_and_can_be_taken_back(cx: &mut TestAppContext) {
    let mut working = session(1, "Coupons", RunState::Working, None);
    let mut rig = Rig::with_sessions(cx, working.clone(), vec![]);
    rig.click(cx, "composer");
    rig.typed(cx, "also gift cards");
    rig.press(cx, "enter");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Send { queue: true, .. }]), "a busy agent gets it after its turn");

    working.queued = vec!["also gift cards".into(), "then the diff".into()];
    rig.feed(cx, vec![UiEvent::Sessions(vec![working.clone(), session(2, "Split the auth module", RunState::Idle, None)])]);
    assert!(rig.exists(cx, ("queued", 1usize)), "both wait above the field");

    rig.click(cx, ("queued-now", 0usize));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Ask { req: Request::SessionSendNow { index: 0, text, .. }, .. }] if text == "also gift cards"), "it can go now instead");

    rig.click(cx, ("queued-remove", 1usize));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Unqueue { session, index: 1, text }] if *session == working.id && text == "then the diff"));

    rig.click(cx, "composer");
    rig.typed(cx, "half a thought");
    rig.click(cx, ("queued-edit", 0usize));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Unqueue { index: 0, .. }]), "editing takes it out of the queue");
    assert_eq!(rig.shell.read_with(cx, |s, cx| s.composer_text(cx)), "also gift cards\nhalf a thought", "and puts it back in the field, keeping what you were typing");

    let shot = tessel_proto::Attachment { name: "cart.png".into(), media_type: "image/png".into(), data: "aGk=".into(), element: None };
    rig.shell.update(cx, |s, _| s.attachments = vec![shot.clone()]);
    rig.click(cx, "composer");
    rig.typed(cx, "\nlook here");
    rig.press(cx, "enter");
    let sent = rig.asked().into_iter().find_map(|c| match c { Cmd::Send { text, queue: true, .. } => Some(text), _ => None }).expect("it queues");
    working.queued = vec![sent];
    rig.feed(cx, vec![UiEvent::Sessions(vec![working.clone()])]);
    rig.click(cx, ("queued-edit", 0usize));
    assert_eq!(rig.shell.read_with(cx, |s, _| s.attachments.clone()), [shot], "its picture comes back too");
}

#[gpui_kit::test]
fn what_waits_can_be_put_in_another_order_by_hand_or_by_key(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, point, px};
    let mut working = session(1, "Coupons", RunState::Working, None);
    working.queued = vec!["gift cards".into(), "the diff".into(), "the docs".into()];
    let mut rig = Rig::with_sessions(cx, working.clone(), vec![]);
    let order = |rig: &Rig, cx: &TestAppContext| rig.shell.read_with(cx, |s, _| s.model.summary(sid(1)).unwrap().queued.clone());
    let row = |rig: &mut Rig, cx: &mut TestAppContext, i: usize| cx.update_window(rig.window, |_, window, _| window.find(("queued", i)).bounds()).unwrap();
    let mouse = |rig: &mut Rig, cx: &mut TestAppContext, ev: gpui_kit::PlatformInput| {
        cx.update_window(rig.window, |_, window, cx| {
            window.dispatch_event(ev, cx);
            window.render_frame(cx);
        })
        .unwrap();
    };
    let to = |position| gpui_kit::MouseMoveEvent { position, pressed_button: Some(gpui_kit::MouseButton::Left), modifiers: Default::default() }.to_platform_input();
    let down = |position| gpui_kit::MouseDownEvent { button: gpui_kit::MouseButton::Left, position, modifiers: Default::default(), click_count: 1, first_mouse: false }.to_platform_input();
    let up = |position| gpui_kit::MouseUpEvent { button: gpui_kit::MouseButton::Left, position, modifiers: Default::default(), click_count: 1 }.to_platform_input();

    let (first, last) = (row(&mut rig, cx, 0), row(&mut rig, cx, 2));
    let below = point(last.center().x, last.bottom() - px(2.));
    for ev in [down(first.center()), to(first.center() + point(px(0.), px(6.))), to(below), up(below)] {
        mouse(&mut rig, cx, ev);
    }
    assert!(rig.asked().is_empty() && order(&rig, cx) == working.queued, "an older daemon can't move them");

    crate::bridge::MOVES_QUEUED.store(true, std::sync::atomic::Ordering::Relaxed);
    rig.settle(cx);
    for ev in [down(first.center()), to(first.center() + point(px(0.), px(6.)))] {
        mouse(&mut rig, cx, ev);
    }
    assert!(!rig.exists(cx, "queued-line"), "where it already is isn't a place to go");
    mouse(&mut rig, cx, to(below));
    assert!(rig.exists(cx, "queued-line"));
    mouse(&mut rig, cx, to(first.center()));
    mouse(&mut rig, cx, up(first.center()));
    assert!(rig.asked().is_empty(), "let go where it was, it neither moves nor opens for editing");

    for ev in [down(first.center()), to(below)] {
        mouse(&mut rig, cx, ev);
    }
    mouse(&mut rig, cx, to(below));
    mouse(&mut rig, cx, up(below));
    assert!(matches!(rig.asked().as_slice(), [Cmd::MoveQueued { index: 0, text, to: 2, .. }] if text == "gift cards"));
    assert_eq!(order(&rig, cx), ["the diff", "the docs", "gift cards"]);
    assert!(!rig.exists(cx, "queued-line"));

    rig.click(cx, "composer");
    rig.press(cx, "shift-tab");
    rig.press(cx, "alt-up");
    assert!(matches!(rig.asked().as_slice(), [Cmd::MoveQueued { index: 2, text, to: 1, .. }] if text == "gift cards"));
    rig.press(cx, "alt-up");
    assert!(matches!(rig.asked().as_slice(), [Cmd::MoveQueued { index: 1, text, to: 0, .. }] if text == "gift cards"), "the keys stay with the message they moved");
    rig.press(cx, "alt-up");
    assert!(rig.asked().is_empty(), "it's already first");
    rig.press(cx, "down");
    rig.press(cx, "alt-down");
    assert!(matches!(rig.asked().as_slice(), [Cmd::MoveQueued { index: 1, text, to: 2, .. }] if text == "the diff"));
    assert_eq!(order(&rig, cx), ["gift cards", "the docs", "the diff"]);

    working.queued.truncate(1);
    rig.feed(cx, vec![UiEvent::Sessions(vec![working])]);
    rig.click(cx, "composer");
    rig.press(cx, "shift-tab");
    rig.press(cx, "alt-down");
    assert!(rig.asked().is_empty(), "one message has nowhere to go");
}

#[gpui_kit::test]
fn command_return_sends_into_the_turn_that_is_running(cx: &mut TestAppContext) {
    let working = session(1, "Coupons", RunState::Working, None);
    let mut rig = Rig::with_sessions(cx, working, vec![]);
    rig.click(cx, "composer");
    rig.typed(cx, "use the sandbox key");
    rig.press(cx, "cmd-enter");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Send { queue: false, text, .. }] if text == "use the sandbox key"));
    assert_eq!(rig.shell.read_with(cx, |s, cx| s.composer_text(cx)), "", "and the field is empty again");
}

#[gpui_kit::test]
fn always_allow_shows_its_rules_and_sends_back_exactly_those(cx: &mut TestAppContext) {
    let blocked = session(1, "Coupons", RunState::NeedsPermission, None);
    let rule = tessel_proto::AllowRule { tool: "Bash".into(), rule: "cargo test *".into() };
    let once = permission("r1");
    let mut rig = Rig::with_sessions(cx, blocked.clone(), vec![once.clone()]);
    assert!(!rig.exists(cx, eid("always-0")), "one that can only be allowed once doesn't offer more");
    rig.feed(cx, vec![snapshot(blocked, vec![PermissionRequest { always: vec![rule.clone()], ..once }])]);
    rig.asked();
    rig.click(cx, eid("always-0"));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Ask { req: Request::PermissionAlways { rules, .. }, .. }] if *rules == [rule]));
}

#[gpui_kit::test]
fn command_period_stops_a_busy_agent_and_only_a_busy_one(cx: &mut TestAppContext) {
    let working = session(1, "Run tests", RunState::Working, None);
    let mut rig = Rig::with_sessions(cx, working.clone(), vec![]);
    assert!(rig.exists(cx, "stop"), "a busy session shows Stop");
    rig.press(cx, "cmd-.");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Interrupt(id)] if *id == working.id));
    rig.click(cx, "stop");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Interrupt(_)]));

    rig.feed(cx, vec![UiEvent::Session(session(1, "Run tests", RunState::Idle, None))]);
    assert!(!rig.exists(cx, "stop"), "an idle session has nothing to stop");
    rig.press(cx, "cmd-.");
    assert!(rig.asked().iter().all(|c| !matches!(c, Cmd::Interrupt(_))));
}

#[gpui_kit::test]
fn looking_at_a_finished_session_marks_it_seen(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let done = session(3, "Write the docs", RunState::Idle, Some(AttentionReason::Finished));
    rig.feed(cx, vec![UiEvent::Sessions(vec![done.clone(), session(2, "Other", RunState::Idle, None)])]);
    rig.click(cx, done.id.0);
    rig.feed(cx, vec![snapshot(done.clone(), vec![])]);
    let asked = rig.asked();
    assert!(
        asked.iter().any(|c| matches!(c, Cmd::MarkSeen { session, seq } if *session == done.id && *seq == done.last_seq)),
        "opening it is looking at it: {asked:?}"
    );
}

#[gpui_kit::test]
fn command_j_goes_to_whoever_has_waited_longest(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let mut old = session(1, "Old question", RunState::NeedsInput, Some(AttentionReason::NeedsInput));
    old.attention.as_mut().unwrap().since_ms = 10;
    let mut newer = session(2, "Newer prompt", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission));
    newer.attention.as_mut().unwrap().since_ms = 500;
    rig.feed(cx, vec![UiEvent::Sessions(vec![newer, old, session(3, "Quiet", RunState::Idle, None)])]);
    rig.press(cx, "cmd-j");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Open(Some(id))] if *id == sid(1)), "the one that has waited longest first");
}

#[gpui_kit::test]
fn deleting_takes_two_presses(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-info");
    assert!(rig.exists(cx, "delete-session"), "the panel is open on the session's own page");
    rig.asked();
    rig.click(cx, "delete-session");
    assert!(rig.asked().iter().all(|c| !matches!(c, Cmd::Delete { .. })), "one press only arms it");
    rig.click(cx, "delete-session");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Delete { session, remove_worktree: true }] if *session == idle.id));
}

#[gpui_kit::test]
fn opening_another_session_disarms_a_half_pressed_delete(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-info");
    rig.click(cx, "delete-session");
    rig.click(cx, sid(2).0);
    rig.feed(cx, vec![snapshot(session(2, "Split the auth module", RunState::Idle, None), vec![])]);
    rig.asked();
    rig.click(cx, "delete-session");
    assert!(rig.asked().iter().all(|c| !matches!(c, Cmd::Delete { .. })), "the arming belonged to the other session");
}

#[gpui_kit::test]
fn the_sidebar_and_inspector_open_and_close_from_keys_and_toolbar(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    assert!(rig.exists(cx, sid(2).0), "sidebar rows are on screen");
    rig.press(cx, "alt-cmd-s");
    assert!(!rig.exists(cx, sid(2).0), "the sidebar is gone once it has finished closing");
    rig.click(cx, "toolbar-sidebar");
    assert!(rig.exists(cx, sid(2).0), "and back");

    assert!(!rig.exists(cx, "tab-changes"));
    rig.chat_menu(cx, "toolbar-inspector");
    assert!(rig.exists(cx, "tab-changes"));
    rig.press(cx, "alt-cmd-i");
    assert!(!rig.exists(cx, "tab-changes"));

    // focus hides both; again brings the sidebar back.
    rig.chat_menu(cx, "toolbar-inspector");
    rig.press(cx, "shift-cmd-f");
    assert!(!rig.exists(cx, sid(2).0) && !rig.exists(cx, "delete-session"));
    rig.press(cx, "shift-cmd-f");
    assert!(rig.exists(cx, sid(2).0));
}

#[gpui_kit::test]
fn a_new_session_is_created_from_the_form(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(vec![])]);
    rig.asked();
    rig.click(cx, "new-prompt");
    rig.typed(cx, "fix the flaky test");
    rig.click(cx, "create");
    assert!(rig.asked().is_empty(), "with no project there's nowhere to start: nothing is guessed, and what was typed stays");

    // the projects are the sidebar's, the latest first; one is picked.
    let mut api = session(1, "Fix login", RunState::Idle, None);
    api.updated_ms = 2;
    let mut web = session(2, "Polish", RunState::Idle, None);
    web.cwd = "/work/web".into();
    web.worktree = None;
    web.updated_ms = 1;
    rig.feed(cx, vec![UiEvent::Sessions(vec![api, web])]);
    rig.press(cx, "cmd-n");
    rig.click(cx, "new-project");
    assert!(rig.exists(cx, "new-project-0") && rig.exists(cx, "new-project-1") && !rig.exists(cx, "new-project-2"));
    assert!(rig.exists(cx, "new-project-open") && rig.exists(cx, "new-project-github") && rig.exists(cx, "new-project-create"), "and the ways to another, as the + menu has them");
    rig.click(cx, "new-project-1");
    rig.click(cx, "worktree-toggle");
    rig.click(cx, "create");
    match rig.asked().as_slice() {
        [Cmd::Create { cwd, worktree: true, prompt, .. }] => assert_eq!((cwd.as_str(), prompt.as_str()), ("/work/web", "fix the flaky test")),
        other => panic!("{other:?}"),
    }
    // command-n brings the form back from a session.
    let idle = session(1, "Fix login", RunState::Idle, None);
    rig.feed(cx, vec![UiEvent::Sessions(vec![idle.clone()]), UiEvent::Created, snapshot(idle, vec![])]);
    assert!(!rig.exists(cx, "create"));
    rig.press(cx, "cmd-n");
    assert!(rig.exists(cx, "create"));
}

#[gpui_kit::test]
fn rows_hold_their_places_under_the_pointer_and_settle_when_it_leaves(cx: &mut TestAppContext) {
    use crate::model::Entry;
    let mut rig = Rig::new(cx);
    let quiet = |n, goal| session(n, goal, RunState::Idle, None);
    rig.feed(cx, vec![UiEvent::Sessions(vec![quiet(1, "One"), quiet(2, "Two"), quiet(3, "Three")])]);
    let order = |rig: &Rig, cx: &mut TestAppContext| -> Vec<u128> {
        rig.shell.read_with(cx, |s, _| s.shown_for_test().entries.iter().filter_map(|e| match e { Entry::Row(id) => Some(id.0.as_u128()), _ => None }).collect())
    };
    assert_eq!(order(&rig, cx), [3, 2, 1]);

    // the pointer comes to rest on a row; then session 1 starts needing you.
    cx.update_window(rig.window, |_, window, cx| window.hover(sid(2).0, cx)).unwrap();
    rig.settle(cx);
    rig.feed(cx, vec![UiEvent::Session(session(1, "One", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission)))]);
    assert_eq!(order(&rig, cx), [3, 2, 1], "nothing moved under the pointer");
    // the click lands on the row that was there when the pointer arrived.
    rig.click(cx, sid(2).0);
    assert!(matches!(rig.opened().as_slice(), [Cmd::Open(Some(id))] if *id == sid(2)));

    // the pointer leaves the list: still nothing moves; its mark says it wants you.
    cx.update_window(rig.window, |_, window, cx| window.hover("toolbar-sidebar", cx)).unwrap();
    rig.settle(cx);
    assert_eq!(order(&rig, cx), [3, 2, 1], "it stays in its place in its project");
}

#[gpui_kit::test]
fn folding_a_project_happens_at_once_with_the_pointer_on_the_list(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let quiet = |n, goal| session(n, goal, RunState::Idle, None);
    rig.feed(cx, vec![UiEvent::Sessions(vec![quiet(1, "One"), quiet(2, "Two")])]);
    let rows = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.shown_for_test().rows().count());
    assert_eq!(rows(&rig, cx), 2);
    // the pointer is on the header it clicks: the rows still go, and come back, straight away.
    cx.update_window(rig.window, |_, window, cx| window.hover("project-api", cx)).unwrap();
    rig.settle(cx);
    rig.click(cx, "project-api");
    assert_eq!(rows(&rig, cx), 0, "folded at once");
    assert!(rig.exists(cx, "project-api"), "and its header stays to unfold it");
    rig.click(cx, "project-api");
    assert_eq!(rows(&rig, cx), 2, "unfolded at once");
}

// ---- the overview -------------------------------------------------------------

fn card(n: u128) -> ElementId {
    ElementId::from(gpui_kit::SharedString::from(format!("card-{}", sid(n))))
}

#[gpui_kit::test]
fn the_overview_shows_every_session_and_picking_a_card_opens_it(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    assert!(!rig.exists(cx, card(2)));

    rig.press(cx, "shift-cmd-\\");
    for n in [1, 2, 3] {
        assert!(rig.exists(cx, card(n)), "session {n} has a card");
    }
    rig.click(cx, card(2));
    assert!(matches!(rig.opened().as_slice(), [Cmd::Open(Some(id))] if *id == sid(2)));
    assert!(!rig.exists(cx, card(2)), "the overview has gone once it finished closing");
    assert!(rig.exists(cx, sid(2).0), "and the sidebar row is back in reach");
}

#[gpui_kit::test]
fn a_long_request_can_be_read_to_its_end(cx: &mut TestAppContext) {
    let blocked = session(1, "Answer Ana", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission));
    let reply = |lines: usize| PermissionRequest { tool: "mcp__mail__send_reply".into(), input: serde_json::json!({"to": "ana@example.com", "body": "A line of the reply\n".repeat(lines)}), ..permission("p1") };
    let mut rig = Rig::with_sessions(cx, blocked.clone(), vec![reply(3)]);
    rig.settle(cx);
    assert!(rig.exists(cx, "ask-whole-0") && !rig.exists(cx, "ask-more"), "all of it fits");
    rig.feed(cx, vec![snapshot(blocked, vec![PermissionRequest { request_id: RequestId::from("p2"), ..reply(80) }])]);
    rig.settle(cx);
    assert!(rig.exists(cx, "ask-more"), "says there is more below");
    cx.update_window(rig.window, |_, window, cx| window.scroll("ask-whole-0", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-5000.))), cx)).unwrap();
    rig.settle(cx);
    assert!(!rig.exists(cx, "ask-more"), "read to the end");
}

#[gpui_kit::test]
fn the_overview_puts_who_needs_you_first_and_answers_from_the_card(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let mut asks = session(3, "Write the docs", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission));
    asks.asking = Some(RequestId::from("r9"));
    asks.activity = Some("wants to: running rm -rf build".into());
    let mut plan = session(4, "Plan it", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission));
    plan.activity = Some("has a plan for you to review".into());
    plan.attention.as_mut().unwrap().since_ms = 5;
    rig.feed(cx, vec![UiEvent::Sessions(vec![idle, session(2, "Split auth", RunState::Idle, None), asks, plan])]);
    rig.asked();
    rig.click(cx, "nav-all");
    let at = |rig: &Rig, cx: &mut TestAppContext, n: u128| cx.update_window(rig.window, |_, window, _| window.find(card(n)).bounds().origin).unwrap();
    let (docs, planned, login) = (at(&rig, cx, 3), at(&rig, cx, 4), at(&rig, cx, 1));
    assert!((docs.y, docs.x) < (planned.y, planned.x) && (planned.y, planned.x) < (login.y, login.x), "the longest wait comes first");
    rig.click(cx, ElementId::from(gpui_kit::SharedString::from(format!("card-allow-{}", sid(3)))));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Answer { session, request_id, decision: PermissionDecision::Allow { .. } }] if *session == sid(3) && request_id.0 == "r9"));
    assert!(rig.exists(cx, card(3)), "answering keeps you on the overview");
    rig.click(cx, ElementId::from(gpui_kit::SharedString::from(format!("card-answer-{}", sid(4)))));
    assert!(matches!(rig.opened().as_slice(), [Cmd::Open(Some(id))] if *id == sid(4)), "a plan needs the whole chat");
}

#[gpui_kit::test]
fn escape_leaves_the_overview_without_changing_what_is_open(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.click(cx, "nav-all");
    assert!(rig.exists(cx, card(1)));
    rig.press(cx, "escape");
    assert!(!rig.exists(cx, card(1)));
    assert!(rig.asked().is_empty(), "nothing was opened, nothing was asked of the daemon");
    // the toolbar button toggles: once more opens it, once more closes it.
    rig.click(cx, "nav-all");
    assert!(rig.exists(cx, card(1)));
    rig.press(cx, "shift-cmd-\\");
    assert!(!rig.exists(cx, card(1)));
}

#[gpui_kit::test]
fn arrows_and_return_pick_a_card_from_the_keyboard(cx: &mut TestAppContext) {
    use crate::model::Entry;
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    // cards are in the sidebar's order.
    let order: Vec<SessionId> = rig.shell.read_with(cx, |s, _| s.shown_for_test().entries.iter().filter_map(|e| match e { Entry::Row(id) => Some(*id), _ => None }).collect());
    assert_eq!(order.len(), 3);
    let open_at = order.iter().position(|id| *id == sid(1)).unwrap();

    rig.press(cx, "shift-cmd-\\");
    // the cursor starts on the session that was open; return on it changes nothing but closes.
    rig.press(cx, "enter");
    assert!(rig.asked().is_empty(), "it was already open");
    assert!(!rig.exists(cx, card(1)));

    rig.press(cx, "shift-cmd-\\");
    // move to a different card. left or right, whichever exists from here.
    let (key, target) = if open_at + 1 < order.len() { ("right", order[open_at + 1]) } else { ("left", order[open_at - 1]) };
    rig.press(cx, key);
    rig.press(cx, "enter");
    assert!(matches!(rig.opened().as_slice(), [Cmd::Open(Some(id))] if *id == target), "return opens the card the arrows landed on");
}

#[gpui_kit::test]
fn arrow_keys_in_the_message_field_do_not_drive_the_overview(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.click(cx, "composer");
    rig.typed(cx, "hello");
    rig.press(cx, "left");
    rig.press(cx, "escape");
    rig.press(cx, "enter");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Send { text, .. }] if text == "hello"), "with the overview closed, these keys belong to the field");
}

// ---- the divider ----------------------------------------------------------------

#[gpui_kit::test]
fn dragging_the_divider_resizes_the_sidebar_and_throwing_it_left_closes_it(cx: &mut TestAppContext) {
    use gpui_kit::{point, px};
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    let width = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.sidebar_width_for_test());
    let grip = |rig: &Rig, cx: &mut TestAppContext| {
        let b = cx.update_window(rig.window, |_, window, _| window.find("sidebar-divider-grip").bounds()).unwrap();
        point(b.origin.x + b.size.width / 2.0, b.origin.y + b.size.height / 2.0)
    };
    let start = width(&rig, cx);
    assert_eq!(start, crate::theme::SIDEBAR_W);

    // drag it 50 points to the right: the sidebar is 50 points wider and stays there.
    let from = grip(&rig, cx);
    cx.update_window(rig.window, |_, window, cx| window.drag(from, point(from.x + px(50.), from.y), cx)).unwrap();
    rig.settle(cx);
    assert!((width(&rig, cx) - (start + 50.0)).abs() < 2.0, "sidebar is {} wide", width(&rig, cx));
    assert!(rig.exists(cx, sid(2).0));

    // it will not grow past its limit however far you pull.
    let from = grip(&rig, cx);
    cx.update_window(rig.window, |_, window, cx| window.drag(from, point(from.x + px(600.), from.y), cx)).unwrap();
    rig.settle(cx);
    assert_eq!(width(&rig, cx), crate::theme::SIDEBAR_MAX);

    // dragged most of the way shut, it closes the rest of the way itself.
    let from = grip(&rig, cx);
    cx.update_window(rig.window, |_, window, cx| window.drag(from, point(px(40.), from.y), cx)).unwrap();
    rig.settle(cx);
    assert_eq!(width(&rig, cx), 0.0);
    assert!(!rig.exists(cx, sid(2).0), "the sidebar is closed");

    // and the toolbar button brings it back at a usable width, not the sliver it was dragged to.
    rig.click(cx, "toolbar-sidebar");
    assert!(width(&rig, cx) >= crate::theme::SIDEBAR_MIN);
    assert!(rig.exists(cx, sid(2).0));
}

// ---- the workspace panel ----------------------------------------------------

fn eid(text: impl Into<String>) -> ElementId {
    ElementId::from(SharedString::from(text.into()))
}

fn change(path: &str, status: ChangeStatus, added: u32, removed: u32) -> FileChange {
    FileChange { path: path.into(), status, added, removed, binary: false }
}

fn git(files: Vec<FileChange>) -> GitSummary {
    let (added, removed) = (files.iter().map(|f| f.added).sum(), files.iter().map(|f| f.removed).sum());
    GitSummary { is_repo: true, branch: Some("tessel/fix-login".into()), base: Some("origin/main".into()), ahead: 2, files, added, removed }
}

const PATCH: &str = "diff --git a/src/login.rs b/src/login.rs\n--- a/src/login.rs\n+++ b/src/login.rs\n@@ -1,3 +1,3 @@\n fn login() {\n-    old();\n+    new();\n }\n";

fn tool(id: &str, order: u64, name: &str, input: serde_json::Value, status: ToolStatus) -> Item {
    Item {
        id: ItemId::from(id),
        parent: None,
        seq: order,
        order,
        created_ms: 0,
        body: ItemBody::Tool { tool: name.into(), input, status, output: None, started_ms: Some(1), finished_ms: Some(2) },
    }
}

fn snapshot_of(summary: SessionSummary, items: Vec<Item>, pending: Vec<PermissionRequest>) -> UiEvent {
    UiEvent::Snapshot(Box::new(SessionSnapshot { summary, items, has_more: false, pending }))
}

#[gpui_kit::test]
fn a_change_that_disappears_is_never_asked_for(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.asked();
    let both = vec![change("build/cache.pyc", ChangeStatus::Untracked, 0, 0), change("src/login.rs", ChangeStatus::Modified, 1, 1)];
    rig.feed(cx, vec![UiEvent::Git { session: idle.id, summary: git(both) }]);
    assert!(matches!(rig.asked().as_slice(), [Cmd::Diff { path, .. }] if path == "build/cache.pyc"));

    // the agent touches the folder; meanwhile the picked file is deleted.
    rig.shell.update(cx, |s, _| {
        s.workspace_touched();
        s.workspace_tick();
    });
    assert!(matches!(rig.asked().as_slice(), [Cmd::Git(_)]), "the status first, not a diff of a file that may be gone");
    rig.feed(cx, vec![UiEvent::Git { session: idle.id, summary: git(vec![change("src/login.rs", ChangeStatus::Modified, 1, 1)]) }]);
    assert!(matches!(rig.asked().as_slice(), [Cmd::Diff { path, .. }] if path == "src/login.rs"), "it moves to what's still there");
}

#[gpui_kit::test]
fn the_panel_shows_what_changed_and_the_diff_of_the_file_you_pick(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    assert!(rig.asked().is_empty(), "a closed panel asks for nothing");
    rig.press(cx, "alt-cmd-i");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Git(id)] if *id == idle.id), "opening it looks at the folder");

    let files = vec![change("src/login.rs", ChangeStatus::Modified, 1, 1), change("notes.md", ChangeStatus::Untracked, 4, 0)];
    rig.feed(cx, vec![UiEvent::Git { session: idle.id, summary: git(files) }]);
    assert!(rig.exists(cx, eid("change-src/login.rs")) && rig.exists(cx, eid("change-notes.md")));
    // the first change is shown without being asked for.
    assert!(matches!(rig.asked().as_slice(), [Cmd::Diff { path, .. }] if path == "src/login.rs"));
    let diff = FileDiff { path: "src/login.rs".into(), old: None, new: None, unified: PATCH.into(), binary: false, truncated: false };
    rig.feed(cx, vec![UiEvent::Diff { session: idle.id, diff }]);
    assert!(rig.shell.read_with(cx, |s, _| s.ws.diff.is_some() && s.ws.diff_note.is_none()), "the patch was understood");
    assert!(rig.exists(cx, "diff-view"), "and is on screen");

    rig.click(cx, eid("change-notes.md"));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Diff { path, .. }] if path == "notes.md"));
    // an answer for a file you have since left is not shown over the one you chose.
    let late = FileDiff { path: "src/login.rs".into(), old: None, new: None, unified: PATCH.into(), binary: false, truncated: false };
    rig.feed(cx, vec![UiEvent::Diff { session: idle.id, diff: late }]);
    assert!(rig.shell.read_with(cx, |s, _| s.ws.diff.is_none()));
    let binary = FileDiff { path: "notes.md".into(), old: None, new: None, unified: String::new(), binary: true, truncated: false };
    rig.feed(cx, vec![UiEvent::Diff { session: idle.id, diff: binary }]);
    assert!(rig.shell.read_with(cx, |s, _| s.ws.diff_note.as_deref() == Some("This is a binary file.")));

    rig.click(cx, "diff-mode");
    assert!(rig.shell.read_with(cx, |s, _| s.ws.split), "side by side");
}

#[gpui_kit::test]
fn comments_stay_on_their_lines_and_go_to_the_agent_together(cx: &mut TestAppContext) {
    use crate::shell::remarks::About;
    use gpui_kit::component::diff::{DiffLineRange, DiffSide};
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.feed(cx, vec![UiEvent::Git { session: idle.id, summary: git(vec![change("src/login.rs", ChangeStatus::Modified, 1, 1)]) }]);
    let diff = FileDiff { path: "src/login.rs".into(), old: None, new: None, unified: PATCH.into(), binary: false, truncated: false };
    rig.feed(cx, vec![UiEvent::Diff { session: idle.id, diff }]);
    rig.asked();
    let about = About::Chat(idle.id);
    let on = |rig: &mut Rig, cx: &mut TestAppContext, side: DiffSide, from: usize, to: usize| {
        let (shell, about) = (rig.shell.clone(), about.clone());
        cx.update_window(rig.window, |_, window, cx| shell.update(cx, |s, cx| s.remark_on(about, &DiffLineRange::new("src/login.rs", side, from, to), window, cx))).unwrap();
        rig.settle(cx);
    };
    on(&mut rig, cx, DiffSide::Modified, 1, 2);
    assert!(rig.exists(cx, "remark-writing"), "it's written on the line, not in the message box");
    rig.typed(cx, "Name what it does");
    rig.press(cx, "enter");
    on(&mut rig, cx, DiffSide::Original, 2, 2);
    rig.typed(cx, "This was fine");
    on(&mut rig, cx, DiffSide::Modified, 3, 3);
    rig.typed(cx, "never mind");
    rig.press(cx, "escape");
    assert!(!rig.exists(cx, "remark-writing"));
    assert!(rig.asked().is_empty(), "nothing goes until you send it");
    on(&mut rig, cx, DiffSide::Modified, 3, 3);
    rig.typed(cx, "still thinking");
    rig.click(cx, "remarks-send");
    let asked = rig.asked();
    let [Cmd::Send { text, queue: false, .. }] = asked.as_slice() else { panic!("{asked:?}") };
    assert_eq!(text, "`src/login.rs:1-2`\nName what it does\n\n`src/login.rs:2` (as it was before)\nThis was fine");
    assert!(!rig.exists(cx, "remarks-bar"), "and they're gone once sent");
    assert!(rig.exists(cx, "remark-writing"), "what isn't added yet stays open");
    assert_eq!(rig.shell.read_with(cx, |s, cx| s.remarks.input.read(cx).value().to_string()), "still thinking");
}

#[gpui_kit::test]
fn a_comment_is_written_with_its_buttons_in_view(cx: &mut TestAppContext) {
    use crate::shell::remarks::About;
    use gpui_kit::component::diff::{DiffLineRange, DiffSide};
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.feed(cx, vec![UiEvent::Git { session: idle.id, summary: git(vec![change("src/login.rs", ChangeStatus::Modified, 80, 0)]) }]);
    let unified = format!("diff --git a/src/login.rs b/src/login.rs\n--- a/src/login.rs\n+++ b/src/login.rs\n@@ -1,1 +1,81 @@\n fn login() {{\n{}", (1..=80).map(|n| format!("+line {n}\n")).collect::<String>());
    rig.feed(cx, vec![UiEvent::Diff { session: idle.id, diff: FileDiff { path: "src/login.rs".into(), old: None, new: None, unified, binary: false, truncated: false } }]);
    let mut seen = 0;
    for n in 1..=60 {
        let shell = rig.shell.clone();
        cx.update_window(rig.window, |_, window, cx| shell.update(cx, |s, cx| s.remark_on(About::Chat(idle.id), &DiffLineRange::new("src/login.rs", DiffSide::Modified, n, n), window, cx))).unwrap();
        rig.settle(cx);
        rig.settle(cx);
        if rig.exists(cx, "remark-keep") {
            seen += 1;
            let (keep, view) = cx.update_window(rig.window, |_, window, _| (window.find("remark-keep").bounds(), window.find("diff-view").bounds())).unwrap();
            assert!(keep.bottom() <= view.bottom(), "line {n}: {keep:?} in {view:?}");
        }
    }
    assert!(seen > 10, "{seen}");
}

#[gpui_kit::test]
fn return_goes_to_the_folder_you_typed(cx: &mut TestAppContext) {
    use crate::shell::projects::Sheet;
    let mut rig = Rig::new(cx);
    let shell = rig.shell.clone();
    cx.update_window(rig.window, |_, window, cx| {
        shell.update(cx, |s, cx| {
            s.open_sheet(Sheet::Folder, cx);
            s.project_parent.update(cx, |i, cx| {
                i.set_value("~/code", window, cx);
                i.focus(window, cx);
            });
        })
    })
    .unwrap();
    rig.settle(cx);
    rig.asked();
    rig.press(cx, "enter");
    let asked = rig.asked();
    assert!(matches!(asked.as_slice(), [Cmd::Ask { req: tessel_proto::Request::Folders { path }, .. }] if path == "~/code"), "{asked:?}");
}

#[gpui_kit::test]
fn what_you_were_writing_survives_a_restart(cx: &mut TestAppContext) {
    use crate::shell::remarks::About;
    use gpui_kit::component::diff::{DiffLineRange, DiffSide};
    let dir = layout_dir("unsent");
    let launch = || Launch { ui: Some(dir.join("ui.json")), ..Launch::default() };
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], launch());
    rig.click(cx, "composer");
    rig.typed(cx, "half a thought");
    let range = DiffLineRange::new("src/login.rs", DiffSide::Modified, 4, 6);
    let shell = rig.shell.clone();
    cx.update_window(rig.window, |_, window, cx| {
        shell.update(cx, |s, cx| {
            s.remark_on(About::Chat(a.id), &range, window, cx);
            s.remarks.input.update(cx, |i, cx| i.set_value("name this better", window, cx));
            s.keep_remark(window, cx);
        })
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    rig.settle(cx);

    let mut next = Rig::with_sessions_launched(cx, a.clone(), vec![], launch());
    assert_eq!(next.shell.read_with(cx, |s, cx| s.composer_text(cx)), "half a thought");
    next.shell.read_with(cx, |s, _| assert!(crate::shell::remarks::as_message(s.remarks.of(&About::Chat(a.id))).contains("src/login.rs:4-6")));

    next.click(cx, "composer");
    next.press(cx, "enter");
    assert!(next.asked().iter().any(|c| matches!(c, Cmd::Send { text, .. } if text == "half a thought")));
    cx.executor().advance_clock(Duration::from_secs(1));
    next.settle(cx);
    let last = Rig::with_sessions_launched(cx, a, vec![], launch());
    assert_eq!(last.shell.read_with(cx, |s, cx| s.composer_text(cx)), "", "sent means gone");
}

#[gpui_kit::test]
fn the_changes_refresh_when_the_agent_finishes_a_tool_but_only_while_the_panel_is_open(cx: &mut TestAppContext) {
    let working = session(1, "Fix login", RunState::Working, None);
    let mut rig = Rig::with_sessions(cx, working.clone(), vec![]);
    let edit = tool("t1", 2, "Edit", serde_json::json!({"file_path": "/work/api/src/login.rs"}), ToolStatus::Ok);
    rig.feed(cx, vec![UiEvent::Item { session: working.id, item: edit.clone() }]);
    assert!(rig.asked().is_empty(), "nobody is looking at the changes");
    rig.press(cx, "alt-cmd-i");
    rig.asked();
    rig.feed(cx, vec![UiEvent::Item { session: working.id, item: Item { seq: 3, ..edit } }]);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Git(id) if *id == working.id)), "the folder changed, so look again");
}

#[gpui_kit::test]
fn files_can_be_browsed_edited_and_saved_and_unsaved_edits_are_never_dropped(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.asked();
    rig.click(cx, "tab-files");
    assert!(matches!(rig.asked().as_slice(), [Cmd::List { path, .. }] if path.is_empty()));
    let dir = |name: &str, is_dir: bool| DirEntry { name: name.into(), is_dir, size: 10 };
    rig.feed(cx, vec![UiEvent::Dir { session: idle.id, path: String::new(), entries: vec![dir("src", true), dir("README.md", false)] }]);
    assert!(rig.exists(cx, eid("file-src")) && rig.exists(cx, eid("file-README.md")));

    rig.click(cx, eid("file-src"));
    assert!(matches!(rig.asked().as_slice(), [Cmd::List { path, .. }] if path == "src"), "a folder is listed the first time it is opened");
    rig.feed(cx, vec![UiEvent::Dir { session: idle.id, path: "src".into(), entries: vec![dir("main.rs", false)] }]);
    rig.click(cx, eid("file-src/main.rs"));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Read { path, .. }] if path == "src/main.rs"));
    let file = FileContent { path: "src/main.rs".into(), text: Some("fn main() {}\n".into()), binary: false, truncated: false, size: 13 };
    rig.feed(cx, vec![UiEvent::File { session: idle.id, file }]);
    assert!(rig.shell.read_with(cx, |s, _| s.ws.file.as_ref().is_some_and(|f| f.editor.is_some() && f.note.is_none())), "the file has an editor");
    assert!(
        rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "file.marks", req: Request::GitDiff { path, .. } } if path == "src/main.rs")),
        "and asks what changed in it, for the gutter"
    );
    assert!(rig.exists(cx, "file-editor"), "editor on screen");
    assert!(rig.exists(cx, "file-close"), "close on screen");
    assert!(rig.exists(cx, "file-save"), "save on screen");

    // type into the editor.
    let editor = rig.shell.read_with(cx, |s, _| s.ws.file.as_ref().unwrap().editor.clone().unwrap());
    cx.update_window(rig.window, |_, window, cx| editor.update(cx, |e, cx| e.focus(window, cx))).unwrap();
    rig.typed(cx, "// hi\n");
    assert!(rig.shell.read_with(cx, |s, _| s.ws.file.as_ref().unwrap().dirty), "typing makes it unsaved");

    // another file can't replace it while there are edits to lose.
    rig.click(cx, eid("file-README.md"));
    assert!(rig.asked().is_empty());
    assert!(rig.shell.read_with(cx, |s, _| s.ws.file.as_ref().unwrap().path == "src/main.rs"));

    rig.click(cx, "file-save");
    match rig.asked().as_slice() {
        [Cmd::Write { session, path, content }] => {
            assert_eq!((*session, path.as_str()), (idle.id, "src/main.rs"));
            assert!(content.contains("// hi") && content.contains("fn main() {}"), "{content:?}");
        }
        other => panic!("{other:?}"),
    }
    rig.feed(cx, vec![UiEvent::Saved { session: idle.id, path: "src/main.rs".into() }]);
    assert!(rig.shell.read_with(cx, |s, _| !s.ws.file.as_ref().unwrap().dirty));
    rig.asked();
    rig.click(cx, eid("file-README.md"));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Read { path, .. }] if path == "README.md"), "saved, so now it may be replaced");
}

#[gpui_kit::test]
fn a_file_opened_at_a_line_has_the_caret_there_and_closing_it_is_announced(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    // someone waits on it (`tesselctl open --wait`).
    rig.feed(cx, vec![UiEvent::Watched(true)]);
    rig.asked();
    let r = cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("files.open", &serde_json::json!({"path": "src/main.rs", "line": 3, "col": 5}), window, cx))).unwrap().unwrap();
    assert_eq!(r["opening"], "src/main.rs");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Read { path, .. } if path == "src/main.rs")));
    let file = FileContent { path: "src/main.rs".into(), text: Some("fn main() {\n    let a = 1;\n    let b = 2;\n}\n".into()), binary: false, truncated: false, size: 40 };
    rig.feed(cx, vec![UiEvent::File { session: idle.id, file }]);
    let editor = rig.shell.read_with(cx, |s, _| s.ws.file.as_ref().unwrap().editor.clone().unwrap());
    let at = cx.update_window(rig.window, |_, _, cx| editor.read(cx).cursor_position()).unwrap();
    assert_eq!((at.line, at.character), (2, 4), "line 3, column 5, counted from 1");

    rig.shell.update(cx, |s, cx| s.close_file(cx));
    let closed = rig.asked().into_iter().find_map(|c| match c {
        Cmd::UiPublish { kind, data } if kind == "file_closed" => Some(data),
        _ => None,
    });
    let closed = closed.expect("closing is announced");
    assert_eq!((closed["path"].as_str(), closed["saved"].as_bool(), closed["discarded"].as_bool()), (Some("src/main.rs"), Some(false), Some(false)));
}

#[gpui_kit::test]
fn each_session_keeps_its_own_open_file_and_edits(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-files");
    let file = FileContent { path: "a.txt".into(), text: Some("one".into()), binary: false, truncated: false, size: 3 };
    rig.feed(cx, vec![UiEvent::Dir { session: idle.id, path: String::new(), entries: vec![] }, UiEvent::File { session: idle.id, file }]);
    let editor = rig.shell.read_with(cx, |s, _| s.ws.file.as_ref().unwrap().editor.clone().unwrap());
    cx.update_window(rig.window, |_, window, cx| editor.update(cx, |e, cx| e.focus(window, cx))).unwrap();
    rig.typed(cx, "zero ");

    rig.click(cx, sid(2).0);
    rig.feed(cx, vec![snapshot(session(2, "Split the auth module", RunState::Idle, None), vec![])]);
    assert!(rig.shell.read_with(cx, |s, _| s.ws.file.is_none() && s.ws.tab == Tab::Files), "the other session has no file open, on the same tab");
    rig.click(cx, sid(1).0);
    rig.feed(cx, vec![snapshot(idle, vec![])]);
    let text = rig.shell.read_with(cx, |s, cx| s.ws.file.as_ref().map(|f| (f.dirty, f.editor.as_ref().unwrap().read(cx).value().to_string())));
    assert_eq!(text, Some((true, "zero one".to_owned())), "back where it was, edits and all");
}

#[gpui_kit::test]
fn checks_show_the_pull_request_and_refresh_on_request(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.asked();
    rig.click(cx, "tab-checks");
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Pr(id) if *id == idle.id)) && asked.iter().any(|c| matches!(c, Cmd::Git(_))));
    assert!(!rig.exists(cx, "pr-link"));

    let check = |name: &str, state: CheckState| Check { name: name.into(), state, url: Some("https://example.com/run".into()) };
    let pr = PrSummary {
        number: 12, title: "Fix the flaky login test".into(), url: "https://example.com/pr/12".into(), state: "OPEN".into(), draft: true,
        base: "main".into(), head: "tessel/fix-login".into(), checks: vec![check("build", CheckState::Passing), check("test", CheckState::Failing)],
    };
    rig.feed(cx, vec![UiEvent::Git { session: idle.id, summary: git(vec![]) }, UiEvent::Pr { session: idle.id, status: PrStatus { pr: Some(pr), note: None } }]);
    assert!(rig.exists(cx, "pr-link") && rig.exists(cx, "fix-check-test"));
    assert!(rig.exists(cx, ("check", 0usize)) && rig.exists(cx, ("check", 1usize)), "with one failing, its list is open");
    rig.click(cx, "checks-github");
    assert!(!rig.exists(cx, ("check", 1usize)), "and folds");
    rig.click(cx, "checks-refresh");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Pr(_))));

    // no pull request is said plainly, with the reason the daemon gave.
    rig.feed(cx, vec![UiEvent::Pr { session: idle.id, status: PrStatus { pr: None, note: Some("No pull request for this branch yet.".into()) } }]);
    assert!(!rig.exists(cx, "pr-link"));
}

#[gpui_kit::test]
fn plans_and_files_the_agent_made_collect_as_artifacts_and_open_from_there(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let items = vec![
        tool("p1", 1, "ExitPlanMode", serde_json::json!({"plan": "1. Read the test\n2. Fix it"}), ToolStatus::Ok),
        tool("w0", 2, "Write", serde_json::json!({"file_path": "/Users/x/.claude/plans/the-plan.md"}), ToolStatus::Ok),
        tool("w1", 3, "Write", serde_json::json!({"file_path": format!("{}/docs/notes.md", idle.cwd)}), ToolStatus::Ok),
        tool("w2", 4, "Write", serde_json::json!({"file_path": format!("{}/never.md", idle.cwd)}), ToolStatus::Failed),
    ];
    rig.feed(cx, vec![snapshot_of(idle.clone(), items, vec![])]);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-artifacts");
    assert!(rig.exists(cx, eid("artifact-docs/notes.md")), "a file it created, by its path in the session's folder");
    assert!(!rig.exists(cx, eid("artifact-never.md")), "a write that failed made nothing");
    assert!(!rig.exists(cx, eid("artifact-/Users/x/.claude/plans/the-plan.md")), "the agent's own copy of the plan is not a deliverable");
    rig.asked();
    rig.click(cx, eid("artifact-docs/notes.md"));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Read { path, .. } if path == "docs/notes.md")));
    assert!(rig.shell.read_with(cx, |s, _| s.ws.tab == Tab::Files), "and it opens in the editor");
}

#[gpui_kit::test]
fn a_linked_folder_can_be_removed_from_the_sessions_page(cx: &mut TestAppContext) {
    let mut linked = session(1, "Fix login", RunState::Idle, None);
    linked.linked_dirs = vec!["/work/shared".into()];
    linked.mcp = vec![McpServer { name: "docs".into(), status: "needs-auth".into(), scope: None }];
    let mut rig = Rig::with_sessions(cx, linked.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-info");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::RefreshMcp(id) if *id == linked.id)), "looking at the servers asks how they are now");
    assert!(rig.exists(cx, "link-folder"));
    rig.click(cx, "unlink-0");
    assert!(matches!(rig.asked().as_slice(), [Cmd::UnlinkDir { session, path }] if *session == linked.id && path == "/work/shared"));
}

// ---- the message box ----------------------------------------------------------

#[test]
fn an_api_error_is_said_in_plain_words() {
    use crate::shell::plain_error;
    assert_eq!(plain_error("API Error: 529 {\"type\":\"error\"}"), Some("Claude is overloaded"));
    assert_eq!(plain_error("API Error: Overloaded"), Some("Claude is overloaded"));
    assert_eq!(plain_error("API Error: 503 upstream"), Some("Claude isn't answering right now"));
    assert_eq!(plain_error("API Error: 400 prompt is too long"), Some("This chat is full"));
    assert_eq!(plain_error("Prompt is too long"), Some("This chat is full"));
    assert_eq!(plain_error("API Error: 400 prompt is too long for this tool"), None);
    assert_eq!(plain_error("the agent stopped before this turn finished"), None);
}

#[gpui_kit::test]
fn a_plan_is_approved_or_sent_back_with_what_you_typed(cx: &mut TestAppContext) {
    let mut plan = permission("plan-1");
    plan.tool = "ExitPlanMode".into();
    plan.plan = Some("1. Read the test\n2. Fix it".into());
    let blocked = session(1, "Fix login", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission));
    let mut rig = Rig::with_sessions(cx, blocked.clone(), vec![plan.clone()]);
    assert!(rig.exists(cx, "plan-approve-0") && !rig.exists(cx, "allow-0"), "a plan is not offered as allow or deny");
    rig.click(cx, "composer");
    rig.typed(cx, "skip step one");
    rig.click(cx, "plan-back-0");
    match rig.asked().as_slice() {
        [Cmd::Answer { request_id, decision: PermissionDecision::Deny { message }, .. }] => {
            assert_eq!((request_id.0.as_str(), message.as_str()), ("plan-1", "skip step one"));
        }
        other => panic!("{other:?}"),
    }

    let mut rig = Rig::with_sessions(cx, blocked.clone(), vec![plan.clone()]);
    rig.click(cx, "plan-approve-0");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Answer { decision: PermissionDecision::Allow { .. }, .. }]));

    plan.tool_item = Some(ItemId::from("p1"));
    let shown = Item { id: ItemId::from("p1"), parent: None, seq: 1, order: 1, created_ms: 0, body: ItemBody::Tool { tool: "ExitPlanMode".into(), input: serde_json::json!({"plan": "1. Read the test"}), status: ToolStatus::AwaitingPermission, output: None, started_ms: None, finished_ms: None } };
    rig.feed(cx, vec![UiEvent::Snapshot(Box::new(SessionSnapshot { summary: blocked, items: vec![shown], has_more: false, pending: vec![plan] }))]);
    rig.click(cx, "plan-approve-0");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Answer { decision: PermissionDecision::Allow { .. }, .. }]));
}

#[gpui_kit::test]
fn the_model_and_mode_are_chosen_from_the_message_box(cx: &mut TestAppContext) {
    let mut idle = session(1, "Fix login", RunState::Idle, None);
    idle.model = Some("claude-sonnet-5-5".into());
    idle.permission_mode = Some("default".into());
    let mut rig = Rig::new(cx);
    rig.feed(cx, vec![UiEvent::Connected]);
    assert!(matches!(rig.asked().as_slice(), [Cmd::Models]), "the models on offer are asked for, not assumed");
    let model = |value: &str, id: &str, name: &str| ModelInfo { value: value.into(), id: id.into(), name: name.into(), description: String::new(), ..ModelInfo::default() };
    let models = vec![model("default", "claude-opus-5-5", "Default (recommended)"), model("opus", "claude-opus-5-5", "Opus 5.5"), model("sonnet", "claude-sonnet-5-5", "Sonnet 5.5")];
    rig.feed(cx, vec![UiEvent::Models(models, vec![]), UiEvent::Sessions(vec![idle.clone()])]);
    rig.click(cx, idle.id.0);
    rig.feed(cx, vec![snapshot(idle.clone(), vec![])]);
    rig.asked();
    assert!(rig.exists(cx, "model-menu") && rig.exists(cx, "mode-menu"));
    let names = rig.shell.read_with(cx, |s, _| (s.model_name("claude-sonnet-5-5"), s.model_name("claude-opus-5-5"), s.model_name("something-new")));
    assert_eq!(names, ("Sonnet 5.5".to_owned(), "Opus 5.5".to_owned(), "something-new".to_owned()), "a session's model reads as the agent names it");

    rig.shell.update(cx, |s, cx| s.set_model("opus".into(), cx));
    rig.shell.update(cx, |s, cx| s.set_mode("plan".into(), cx));
    match rig.asked().as_slice() {
        [Cmd::SetModel { session, model }, Cmd::SetMode { mode, .. }] => assert_eq!((*session, model.as_str(), mode.as_str()), (idle.id, "opus", "plan")),
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn files_go_with_the_next_message_and_can_be_taken_off_again(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let dir = std::env::temp_dir().join(format!("tessel-ui-attach-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (shot, source) = (dir.join("shot.png"), dir.join("main.rs"));
    std::fs::write(&shot, [1u8, 2, 3]).unwrap();
    std::fs::write(&source, "fn main() {}").unwrap();

    let paths = vec![shot.clone(), source.clone()];
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.attach_paths(paths, window, cx))).unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, ("detach", 0usize)) && !rig.exists(cx, ("detach", 1usize)), "the image is attached; the source file is not");
    let typed = rig.shell.read_with(cx, |s, cx| s.composer_text(cx));
    assert!(typed.contains("main.rs"), "a file the agent can't be handed is named for it to read: {typed:?}");

    // something pasted joins it.
    let pasted = ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, vec![9, 9]));
    let took = cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.paste(&pasted, window, cx))).unwrap();
    let plain = ClipboardItem::new_string("just words".into());
    let left = cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.paste(&plain, window, cx))).unwrap();
    assert!(took && !left, "an image is taken; plain text is left for the message box to paste");
    rig.settle(cx);
    rig.click(cx, ("detach", 0usize));
    assert_eq!(rig.shell.read_with(cx, |s, _| s.attachments.iter().map(|a| a.name.clone()).collect::<Vec<_>>()), ["Pasted image 1.png"]);

    rig.click(cx, "send");
    match rig.asked().as_slice() {
        [Cmd::Send { attachments, text, .. }] => {
            assert_eq!((attachments.len(), attachments[0].media_type.as_str(), attachments[0].data.as_str()), (1, "image/png", "CQk="));
            assert!(text.contains("main.rs"));
        }
        other => panic!("{other:?}"),
    }
    assert!(rig.shell.read_with(cx, |s, _| s.attachments.is_empty()), "sent, so the next message starts clean");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn the_context_meter_appears_once_the_agent_has_said_how_full_it_is(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    assert!(!rig.exists(cx, "context"), "nothing is claimed before it is known");
    let known = SessionSummary { context_used: Some(118_204), context_window: Some(1_000_000), ..idle };
    rig.feed(cx, vec![UiEvent::Session(known)]);
    assert!(rig.exists(cx, "context"));
}

// ---- the transcript and the sidebar -----------------------------------------------

#[gpui_kit::test]
fn a_finished_thought_is_folded_and_opens_on_a_click(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let thought = Item {
        id: ItemId::from("th1"), parent: None, seq: 1, order: 1, created_ms: 0,
        body: ItemBody::Thinking { text: "First I will read the test. Then I will run it. Then I will see what fails.".into(), streaming: false },
    };
    rig.feed(cx, vec![snapshot_of(idle, vec![thought], vec![])]);
    assert!(rig.exists(cx, eid("thought-th1")), "the agent's reasoning is in the transcript");
    assert!(rig.shell.read_with(cx, |s, _| !s.thought_is_open(&ItemId::from("th1"))));
    rig.click(cx, eid("thought-th1"));
    assert!(rig.shell.read_with(cx, |s, _| s.thought_is_open(&ItemId::from("th1"))));
    rig.click(cx, eid("thought-th1"));
    assert!(rig.shell.read_with(cx, |s, _| !s.thought_is_open(&ItemId::from("th1"))), "and folds again");
}

#[gpui_kit::test]
fn what_a_command_printed_is_folded_even_when_it_failed_and_opens_on_a_click(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let run = Item {
        id: ItemId::from("t1"), parent: None, seq: 1, order: 1, created_ms: 0,
        body: ItemBody::Tool { tool: "Bash".into(), input: serde_json::json!({"command": "cat missing", "description": "Read the notes"}), status: ToolStatus::Failed, output: Some("Exit code 1\ncat: missing: No such file".into()), started_ms: None, finished_ms: None },
    };
    rig.feed(cx, vec![snapshot_of(idle, vec![run], vec![])]);
    assert!(rig.exists(cx, eid("tool-t1")));
    assert!(rig.shell.read_with(cx, |s, _| !s.tool_is_open(&ItemId::from("t1"))), "folded, failure or not");
    rig.click(cx, eid("tool-t1"));
    assert!(rig.shell.read_with(cx, |s, _| s.tool_is_open(&ItemId::from("t1"))));
    rig.click(cx, eid("tool-t1"));
    assert!(rig.shell.read_with(cx, |s, _| !s.tool_is_open(&ItemId::from("t1"))), "and folds again");
}

#[gpui_kit::test]
fn visual_mode_opens_a_terminal_and_the_browser_and_the_terminal_follows_the_agent(cx: &mut TestAppContext) {
    let dir = layout_dir("visual");
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    rig.asked();
    rig.chat_menu(cx, "visual");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::SetVisual { session, visual: true } if *session == a.id)));
    let modules = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.ui.panes().iter().filter_map(|p| p.module).collect::<Vec<_>>());
    let shown = modules(&rig, cx);
    assert!(shown.contains(&crate::ui::Module::Terminal) && shown.contains(&crate::ui::Module::Browser), "{shown:?}");

    // the daemon says it's on; then the agent runs a command, and the terminal pane shows it.
    rig.feed(cx, vec![UiEvent::Session(SessionSummary { visual: true, ..a.clone() })]);
    let ran = tessel_proto::term::TermInfo { agent: true, ..term_info(9, Some(a.id)) };
    rig.feed(cx, vec![UiEvent::TermUpdated(ran)]);
    let pane = rig.shell.read_with(cx, |s, _| s.ui.panes().into_iter().find(|p| p.module == Some(crate::ui::Module::Terminal)).map(|p| p.id.clone())).unwrap();
    assert_eq!(rig.shell.read_with(cx, |s, _| s.pane_term_for_test(&pane)), Some(9), "the agent's command, in the terminal pane");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn a_stuck_agent_says_so_above_the_message_box_with_a_way_to_stop_it(cx: &mut TestAppContext) {
    let a = SessionSummary { activity: Some("tessel browser".into()), ..session(1, "Fix login", RunState::Stalled, None) };
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    assert!(rig.exists(cx, "working"), "the line is there while it's stuck");
    rig.asked();
    rig.click(cx, "stop");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Interrupt(id) if *id == a.id)));
}

#[gpui_kit::test]
fn a_thought_being_written_is_folded_too_and_opens_on_a_click(cx: &mut TestAppContext) {
    let busy = session(1, "Fix login", RunState::Working, None);
    let mut rig = Rig::with_sessions(cx, busy.clone(), vec![]);
    let thought = Item {
        id: ItemId::from("th1"), parent: None, seq: 1, order: 1, created_ms: 0,
        body: ItemBody::Thinking { text: "First I will read the test.\n\nThen I will run it".into(), streaming: true },
    };
    rig.feed(cx, vec![snapshot_of(busy, vec![thought], vec![])]);
    assert!(rig.shell.read_with(cx, |s, _| !s.thought_is_open(&ItemId::from("th1"))), "folded while it's written");
    rig.click(cx, eid("thought-th1"));
    assert!(rig.shell.read_with(cx, |s, _| s.thought_is_open(&ItemId::from("th1"))), "and opens on a click, before it's done");
}

#[gpui_kit::test]
fn subagents_show_under_their_session_and_take_you_to_it(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let mut busy = session(1, "Refactor auth", RunState::Working, None);
    busy.tasks = vec![
        TaskSummary { id: "a".into(), description: "audit the login flow".into(), background: false, item: None },
        TaskSummary { id: "b".into(), description: "run the test suite".into(), background: true, item: None },
    ];
    rig.feed(cx, vec![UiEvent::Sessions(vec![busy.clone(), session(2, "Docs", RunState::Idle, None)])]);
    let (a, b) = (eid(format!("sub-{}-a", busy.id)), eid(format!("sub-{}-b", busy.id)));
    assert!(rig.exists(cx, a.clone()) && rig.exists(cx, b.clone()));
    rig.asked();
    rig.click(cx, a.clone());
    assert!(matches!(rig.asked().as_slice(), [Cmd::Open(Some(id))] if *id == busy.id));

    // when they finish their lines go, but not from under a pointer that is resting on the list.
    busy.tasks.clear();
    rig.feed(cx, vec![UiEvent::Session(busy)]);
    assert!(rig.exists(cx, a.clone()), "held in place while the pointer is here");
    cx.update_window(rig.window, |_, window, cx| window.hover("toolbar-sidebar", cx)).unwrap();
    rig.settle(cx);
    assert!(!rig.exists(cx, a) && !rig.exists(cx, b));
}

// ---- the layout file ---------------------------------------------------------

/// a layout whose sidebar starts shut: the default's panes, with a closed drawer.
const SIDEBAR_SHUT: &str = r#"{"root": {"type": "row", "w": "full", "h": "full", "align": "start", "children": [
    {"type": "drawer", "id": "sidebar", "open": false, "width": 264, "min": 220, "max": 380, "children": [
        {"type": "row", "drag": true, "h": 52}, {"type": "sessions"}]},
    {"type": "panes", "grow": true, "h": "full", "p": 8, "layout": {"split": "row", "children": [
        {"module": "conversation", "size": 3},
        {"id": "inspector", "module": "workspace", "size": 2, "open": false}]}}
]}}"#;

/// a folder of its own for a test's layout file.
fn layout_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("tessel-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[gpui_kit::test]
fn a_layout_decides_what_is_on_screen_and_drawers_work_wherever_they_are(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    assert!(rig.exists(cx, "pane-conversation-more"));

    // a layout whose sidebar starts shut: a drawer that was open stays open across it.
    rig.layout(cx, SIDEBAR_SHUT);
    assert!(rig.exists(cx, sid(2).0), "a drawer that was open stays open across a new layout");
    rig.press(cx, "alt-cmd-s");
    assert!(!rig.exists(cx, sid(2).0));
    rig.click(cx, "toolbar-sidebar");
    assert!(rig.exists(cx, sid(2).0));
    // the workspace pane is folded away, and its key opens it.
    assert!(!rig.exists(cx, "tab-changes"));
    rig.press(cx, "alt-cmd-i");
    assert!(rig.exists(cx, "tab-changes"));

    // a layout of my own: a stop button that exists only while the agent works.
    rig.layout(
        cx,
        r#"{"root": {"type": "column", "children": [
            {"type": "button", "id": "my-stop", "action": "stop", "icon": "square", "when": "busy"},
            {"type": "panel", "tabs": ["checks", "info"]},
            {"type": "transcript", "grow": true},
            {"type": "input"}
        ]}}"#,
    );
    assert!(!rig.exists(cx, "my-stop"));
    assert!(!rig.exists(cx, sid(2).0), "no sessions list in this layout");
    assert!(rig.exists(cx, "tab-checks") && rig.exists(cx, "tab-info") && !rig.exists(cx, "tab-changes"), "only the tabs asked for");
    let busy = session(1, "Fix login", RunState::Working, None);
    rig.feed(cx, vec![UiEvent::Session(busy)]);
    assert!(rig.exists(cx, "my-stop"));
    rig.asked();
    rig.click(cx, "my-stop");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Interrupt(id)] if *id == idle.id));
}

#[gpui_kit::test]
fn picking_a_layout_opens_and_shuts_the_sidebar_as_it_says(cx: &mut TestAppContext) {
    let dir = layout_dir("pick");
    let mut rig = Rig::launched(cx, Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(vec![session(1, "Fix login", RunState::Idle, None)])]);
    let shown = |rig: &Rig, cx: &TestAppContext| rig.shell.read_with(cx, |s, _| s.drawer("sidebar").is_some_and(|d| d.open));
    assert!(shown(&rig, cx));
    run_command(&mut rig, cx, "layout.use", serde_json::json!({"name": "focus"})).unwrap();
    assert!(!shown(&rig, cx), "focus hides the sidebar");
    run_command(&mut rig, cx, "layout.use", serde_json::json!({"name": "studio"})).unwrap();
    assert!(shown(&rig, cx), "studio brings it back");
}

#[gpui_kit::test]
fn the_layout_file_is_watched_and_a_broken_one_keeps_the_last_that_worked(cx: &mut TestAppContext) {
    let dir = layout_dir("watch");
    let file = dir.join("ui.json");
    std::fs::write(&file, SIDEBAR_SHUT).unwrap();
    let mut rig = Rig::launched(cx, Launch { ui: Some(file.clone()), ..Launch::default() });
    let sessions = vec![session(1, "Fix login", RunState::Idle, None), session(2, "Split the auth module", RunState::Idle, None)];
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(sessions)]);
    assert!(!rig.exists(cx, sid(2).0), "this layout starts with the sidebar shut");
    assert!(!rig.exists(cx, "ui-error"));

    // a mistake: said over the window, and the window carries on as it was.
    std::fs::write(&file, r#"{"root": {"type": "colum"}}"#).unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, "ui-error"));
    assert!(rig.exists(cx, "toolbar-overview") && !rig.exists(cx, sid(2).0), "the last layout that worked is still up");

    // fixed: the error goes, the new layout comes, and the sidebar is still as it was left.
    std::fs::write(&file, r#"{"theme": {"appearance": "dark"}}"#).unwrap();
    rig.settle(cx);
    assert!(!rig.exists(cx, "ui-error"));
    assert!(!rig.exists(cx, sid(2).0), "the sidebar keeps the state it had");
    assert!(rig.shell.read_with(cx, |s, _| s.palette.get().dark), "the theme came with it");
    rig.press(cx, "alt-cmd-s");
    assert!(rig.exists(cx, sid(2).0));

    // no file is the default layout, with nothing to complain about.
    std::fs::remove_file(&file).unwrap();
    rig.settle(cx);
    assert!(!rig.exists(cx, "ui-error") && rig.exists(cx, sid(2).0));
    assert!(!rig.shell.read_with(cx, |s, _| s.palette.get().dark), "and the default theme");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn settings_open_from_the_keyboard_and_write_what_you_pick_to_the_layout_file(cx: &mut TestAppContext) {
    let dir = layout_dir("settings");
    let file = dir.join("ui.json");
    std::fs::write(&file, r#"{"theme": {"font": "Inter"}}"#).unwrap();
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::launched(cx, Launch { ui: Some(file.clone()), ..Launch::default() });
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(vec![idle])]);

    rig.press(cx, "cmd-,");
    assert!(rig.exists(cx, "settings-page"));
    let read = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&file).unwrap()).unwrap();

    // hovering a theme tries it on without writing anything; clicking keeps it.
    rig.click(cx, "settings-tab-appearance");
    let before = read();
    cx.update_window(rig.window, |_, window, cx| window.hover("theme-dusk", cx)).unwrap();
    rig.settle(cx);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.theme_preview_for_test()), Some("dusk".to_owned()));
    assert_eq!(read(), before, "a preview writes nothing");
    rig.click(cx, "theme-orchard");
    assert_eq!(read()["theme"]["base"], "orchard");
    assert_eq!(read()["theme"]["font"], "Inter", "what wasn't touched stays");
    rig.feed(cx, vec![UiEvent::Call { call: 90, cmd: "theme.density".into(), args: serde_json::json!({"density": "compact"}) }]);
    assert_eq!(read()["theme"]["density"], "compact", "as a command, like every setting");
    rig.click(cx, "settings-tab-appearance");
    rig.click(cx, "appearance-dark");
    assert!(rig.shell.read_with(cx, |s, _| s.palette.get().dark), "applied at once, not on the next poll");

    rig.click(cx, "settings-tab-conversation");
    rig.click(cx, "messages-left");
    rig.click(cx, "tools-failed");
    assert_eq!(read()["transcript"], serde_json::json!({"user": "left", "tools": "failed"}));

    rig.click(cx, "settings-tab-appearance");
    rig.click(cx, "accent-teal");
    assert_eq!(read()["theme"]["light"]["accent"], "#1f9eb8");
    rig.click(cx, "accent-default");
    assert!(read()["theme"].get("light").is_none(), "picking the theme's own accent takes the override out");

    // a layout of the file's own is put back to the default, keeping the theme.
    std::fs::write(&file, format!(r#"{{"theme": {{"base": "orchard"}}, "root": {}}}"#, &SIDEBAR_SHUT[9..SIDEBAR_SHUT.len() - 1])).unwrap();
    rig.settle(cx);
    rig.click(cx, "settings-tab-customize");
    rig.click(cx, "settings-reset-layout");
    assert!(read().get("root").is_none() && read()["theme"]["base"] == "orchard");

    // starting over takes two presses, and deletes the file.
    rig.click(cx, "settings-reset");
    assert!(file.exists());
    rig.click(cx, "settings-reset");
    assert!(!file.exists());

    rig.press(cx, "escape");
    assert!(!rig.exists(cx, "settings-page"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn the_new_session_form_picks_in_place_or_a_worktree(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(vec![session(1, "Fix login", RunState::Idle, None)])]);
    rig.asked();
    rig.press(cx, "cmd-n");
    rig.click(cx, "worktree-toggle");
    rig.click(cx, "in-place");
    rig.click(cx, "new-prompt");
    rig.typed(cx, "tidy the readme");
    rig.click(cx, "create");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Create { worktree: false, prompt, cwd, .. }] if prompt == "tidy the readme" && cwd == "/work/api"), "the latest project, unasked");
}

#[gpui_kit::test]
fn the_model_and_mode_pickers_open_above_the_message_box_and_pick(cx: &mut TestAppContext) {
    use tessel_proto::FavoriteModel;
    let mut idle = session(1, "Fix login", RunState::Idle, None);
    idle.model = Some("claude-sonnet-5-5".into());
    idle.permission_mode = Some("default".into());
    let efforts: Vec<String> = ["low", "medium", "high", "xhigh", "max"].map(String::from).to_vec();
    let model = |value: &str, id: &str, name: &str, fast: bool| ModelInfo { value: value.into(), id: id.into(), name: name.into(), description: "x".into(), efforts: efforts.clone(), fast };
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.feed(
        cx,
        vec![
            UiEvent::Models(vec![model("opus", "claude-opus-5-5", "Opus 5.5", true), model("sonnet", "claude-sonnet-5-5", "Sonnet 5.5", false), model("claude-opus-4-7", "claude-opus-4-7", "Opus 4.7", false)], vec![]),
            UiEvent::DaemonSettings(tessel_proto::DaemonSettings { week_cap: None, notify: None, groups: Vec::new(), auto_merge: false, roles: Default::default(), autonomy: "agent".into(), bother: String::new(), watchdog: Default::default(), land: "main".into(), pr_format: String::new(), projects: None, parallel: None, no_comments: false, paused: false,
                agent_tools: true,
                models: vec![FavoriteModel { model: "opus".into(), effort: Some("max".into()), fast: true }, FavoriteModel { model: "sonnet".into(), effort: Some("low".into()), fast: false }],
                lean: true,
                lean_roles: Default::default(),
            }),
        ],
    );
    rig.click(cx, "model-menu");
    assert!(rig.exists(cx, "model-search"), "the picker opens with its search");
    let (menu, trigger) = cx.update_window(rig.window, |_, window, _| (window.find("model-list").bounds(), window.find("model-menu").bounds())).unwrap();
    assert!(menu.origin.y + menu.size.height <= trigger.origin.y + gpui_kit::px(1.), "it opens above the button: {menu:?} {trigger:?}");
    assert!(rig.exists(cx, "favorite-0") && rig.exists(cx, "favorite-1") && !rig.exists(cx, "favorite-2"), "the loadout, and only it");
    assert!(!rig.exists(cx, "model-claude-opus-4-7"), "the rest wait for a search");
    rig.asked();

    // a favourite brings its effort and its speed with it.
    rig.click(cx, "favorite-0");
    match rig.asked().as_slice() {
        [Cmd::SetModel { model, .. }, Cmd::SetEffort { effort, .. }, Cmd::SetFast { fast, .. }] => assert_eq!((model.as_str(), effort.as_deref(), *fast), ("opus", Some("max"), true)),
        other => panic!("{other:?}"),
    }
    assert!(!rig.exists(cx, "model-search"), "picking closes it");

    // a search finds every model.
    rig.click(cx, "model-menu");
    rig.typed(cx, "4.7");
    assert!(rig.exists(cx, "model-claude-opus-4-7") && !rig.exists(cx, "favorite-0"));
    rig.click(cx, "model-claude-opus-4-7");
    assert!(matches!(rig.asked().as_slice(), [Cmd::SetModel { model, .. }] if model == "claude-opus-4-7"));

    // the session's effort, from the picker's tray.
    rig.click(cx, "model-menu");
    rig.click(cx, "effort-high");
    assert!(matches!(rig.asked().as_slice(), [Cmd::SetEffort { effort: Some(e), .. }] if e == "high"));
    assert!(!rig.exists(cx, "model-fast"), "sonnet has no fast mode, so no switch");

    // the keys: a favourite by its place, the next effort up, fast on and off.
    rig.press(cx, "escape");
    rig.press(cx, "ctrl-cmd-2");
    assert!(matches!(rig.asked().as_slice(), [Cmd::SetModel { model, .. }, Cmd::SetEffort { effort: Some(e), .. }, Cmd::SetFast { fast: false, .. }] if model == "sonnet" && e == "low"));
    let mut medium = idle.clone();
    medium.effort = Some("medium".into());
    rig.feed(cx, vec![UiEvent::Sessions(vec![medium])]);
    rig.press(cx, "shift-cmd-e");
    assert!(matches!(rig.asked().as_slice(), [Cmd::SetEffort { effort: Some(e), .. }] if e == "high"), "medium goes up to high");
    let r = cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("model.fast", &serde_json::json!({}), window, cx))).unwrap();
    assert!(r.is_err(), "sonnet can't run fast: {r:?}");
    let r = cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("model.favorite", &serde_json::json!({"n": 3}), window, cx))).unwrap();
    assert!(r.is_err(), "there is no third favourite");

    rig.click(cx, "mode-menu");
    rig.click(cx, "mode-plan");
    assert!(matches!(rig.asked().as_slice(), [.., Cmd::SetMode { mode, .. }] if mode == "plan"));
}

#[gpui_kit::test]
fn the_models_page_keeps_the_loadout(cx: &mut TestAppContext) {
    use tessel_proto::FavoriteModel;
    let idle = session(1, "Fix login", RunState::Idle, None);
    let efforts: Vec<String> = ["low", "medium", "high"].map(String::from).to_vec();
    let model = |value: &str, name: &str, fast: bool| ModelInfo { value: value.into(), id: value.into(), name: name.into(), description: "x".into(), efforts: efforts.clone(), fast };
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.feed(
        cx,
        vec![
            UiEvent::Models(vec![model("opus", "Opus 5.5", true), model("haiku", "Haiku 5.5", false)], vec![]),
            UiEvent::DaemonSettings(tessel_proto::DaemonSettings { week_cap: None, notify: None, groups: Vec::new(), auto_merge: false, roles: Default::default(), autonomy: "agent".into(), bother: String::new(), watchdog: Default::default(), land: "main".into(), pr_format: String::new(), projects: None, parallel: None, no_comments: false, paused: false, agent_tools: true, models: vec![FavoriteModel { model: "opus".into(), effort: Some("high".into()), fast: false }], lean: true, lean_roles: Default::default() }),
        ],
    );
    rig.shell.update(cx, |s, cx| {
        s.settings_section = "models";
        s.open_settings(cx);
    });
    rig.settle(cx);
    rig.asked();
    rig.click(cx, "models-opus-low");
    let saved = |rig: &mut Rig| {
        rig.asked().into_iter().find_map(|c| match c {
            Cmd::SetSettings(v) => serde_json::from_value::<Vec<FavoriteModel>>(v["models"].clone()).ok(),
            _ => None,
        })
    };
    assert_eq!(saved(&mut rig).unwrap()[0].effort.as_deref(), Some("low"), "a favourite's effort is kept by the daemon");
    rig.click(cx, "models-opus-fast");
    assert!(saved(&mut rig).unwrap()[0].fast);
    rig.click(cx, "models-haiku-star");
    let favs = saved(&mut rig).unwrap();
    assert_eq!(favs.iter().map(|f| f.model.as_str()).collect::<Vec<_>>(), ["opus", "haiku"], "a star adds it at the end");
}

#[gpui_kit::test]
fn a_working_agent_says_so_above_the_message_box_and_an_idle_one_doesnt(cx: &mut TestAppContext) {
    let mut busy = session(1, "Fix login", RunState::Working, None);
    busy.activity = Some("running the tests".into());
    busy.activity_since_ms = Some(1);
    let mut rig = Rig::with_sessions(cx, busy.clone(), vec![]);
    assert!(rig.exists(cx, "working"), "the dot and what it's doing, where you're looking");
    let mut idle = busy;
    idle.run_state = RunState::Idle;
    rig.feed(cx, vec![UiEvent::Session(idle)]);
    assert!(!rig.exists(cx, "working"));
}

#[gpui_kit::test]
fn the_sidebars_session_list_counts_so_a_pane_cant_add_a_second(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    let r = cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("pane.show", &serde_json::json!({"module": "sessions"}), window, cx))).unwrap();
    assert!(r.is_err(), "the sidebar has the list already: {r:?}");
    rig.chat_menu(cx, "pane-conversation-show");
    assert!(rig.exists(cx, "pane-conversation-show-terminal") && !rig.exists(cx, "pane-conversation-show-sessions"), "and the menu doesn't offer it");
}

#[gpui_kit::test]
fn a_pane_takes_whatever_share_it_is_given(cx: &mut TestAppContext) {
    let dir = layout_dir("pane-size");
    let file = dir.join("ui.json");
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, idle, vec![], Launch { ui: Some(file.clone()), ..Launch::default() });
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    let new = exec(&mut rig, cx, "pane.split", serde_json::json!({"pane": "conversation", "dir": "right"})).unwrap();
    let new = new["pane"].as_str().unwrap().to_owned();
    exec(&mut rig, cx, "pane.size", serde_json::json!({"pane": "conversation", "size": 0.75})).unwrap();
    let read = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let f = read();
    let mut sizes = std::collections::HashMap::new();
    fn walk(v: &serde_json::Value, out: &mut std::collections::HashMap<String, f64>) {
        if let Some(id) = v.get("id").and_then(|i| i.as_str()).or_else(|| v.get("module").and_then(|m| m.as_str())) {
            out.insert(id.to_owned(), v.get("size").and_then(|s| s.as_f64()).unwrap_or(1.0));
        }
        for c in v.get("children").and_then(|c| c.as_array()).into_iter().flatten() {
            walk(c, out);
        }
        if let Some(l) = v.get("layout") {
            walk(l, out);
        }
    }
    walk(&f["root"], &mut sizes);
    let (a, b) = (sizes["conversation"], sizes[&new]);
    assert!((a / (a + b) - 0.75).abs() < 0.01, "three quarters of the room, the hidden inspector not counted: {sizes:?}");
    // a preset, and an axis there's no split along.
    assert!(exec(&mut rig, cx, "pane.size", serde_json::json!({"pane": "conversation", "size": "half"})).is_ok());
    assert!(exec(&mut rig, cx, "pane.size", serde_json::json!({"pane": "conversation", "size": 0.5, "dir": "height"})).is_err(), "nothing above or below it");
    assert!(exec(&mut rig, cx, "pane.size", serde_json::json!({"pane": "conversation", "size": 1.4})).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn a_pane_floats_in_a_corner_and_docks_back(cx: &mut TestAppContext) {
    let dir = layout_dir("pane-pip");
    let file = dir.join("ui.json");
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, idle, vec![], Launch { ui: Some(file.clone()), ..Launch::default() });
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    let new = exec(&mut rig, cx, "pane.split", serde_json::json!({"pane": "conversation", "dir": "right"})).unwrap();
    let new = new["pane"].as_str().unwrap().to_owned();
    exec(&mut rig, cx, "pane.show", serde_json::json!({"pane": new, "module": "terminal"})).unwrap();
    rig.settle(cx);
    let rect = |rig: &mut Rig, cx: &mut TestAppContext, id: &str| rig.shell.read_with(cx, |s, _| s.pane_rect(id)).unwrap();
    let split = rect(&mut rig, cx, "conversation");

    let r = exec(&mut rig, cx, "pane.pip", serde_json::json!({"pane": new, "corner": "tr"})).unwrap();
    assert_eq!(r["corner"], "tr");
    assert!(std::fs::read_to_string(&file).unwrap().contains(r#""pip": "tr""#), "kept in the layout file");
    rig.settle(cx);
    let (conv, float) = (rect(&mut rig, cx, "conversation"), rect(&mut rig, cx, &new));
    assert!(conv[2] > split[2], "the conversation takes the room the terminal left: {conv:?} vs {split:?}");
    assert!(float[2] < conv[2] && float[0] + float[2] > conv[0] + conv[2] - 40.0 && float[1] < conv[1] + 40.0, "small, in the top right: {float:?} over {conv:?}");
    assert!(exec(&mut rig, cx, "pane.pip", serde_json::json!({"pane": new, "corner": "middle"})).is_err());

    exec(&mut rig, cx, "pane.dock", serde_json::json!({"pane": new})).unwrap();
    rig.settle(cx);
    assert!(!std::fs::read_to_string(&file).unwrap().contains("\"pip\""));
    assert_eq!(rect(&mut rig, cx, "conversation")[2], split[2], "back where it was");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn a_new_session_gets_a_worktree_unless_its_folder_isnt_a_repository(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(vec![session(1, "Fix login", RunState::Idle, None)])]);
    rig.asked();
    rig.press(cx, "cmd-n");
    rig.click(cx, "new-prompt");
    rig.typed(cx, "tidy up");
    // the daemon says /work/api is a plain folder.
    rig.feed(cx, vec![UiEvent::Answer { tag: "folder.info", result: Ok(Response::FolderInfo { git_root: None }) }]);
    rig.click(cx, "create");
    let asked = rig.asked();
    let known = rig.shell.read_with(cx, |s, _| format!("{:?}", s.folder_git.borrow()));
    assert!(matches!(asked.as_slice(), [Cmd::Create { worktree: false, .. }]), "a plain folder works in place: {asked:?} {known}");
    // pressed again while it's being made: nothing more is asked.
    rig.click(cx, "creating");
    assert!(rig.asked().is_empty(), "one press, one session");
    rig.feed(cx, vec![UiEvent::Created]);
    // a repository: a workspace of its own, unasked.
    rig.shell.update(cx, |s, _| {
        s.folder_git.borrow_mut().insert("/work/api".into(), Some(true));
    });
    rig.press(cx, "cmd-n");
    rig.click(cx, "new-prompt");
    rig.typed(cx, "and again");
    rig.click(cx, "create");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Create { worktree: true, .. }]));
}

#[gpui_kit::test]
fn the_terminal_look_is_set_from_a_command_and_kept_in_the_file(cx: &mut TestAppContext) {
    let dir = layout_dir("terminal-look");
    let file = dir.join("ui.json");
    let mut rig = Rig::launched(cx, Launch { ui: Some(file.clone()), ..Launch::default() });
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("terminal.look", &args, window, cx))).unwrap();
    exec(&mut rig, cx, serde_json::json!({"size": 15, "colors": "ink"})).unwrap();
    let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!((f["theme"]["terminal"]["size"].as_f64(), f["theme"]["terminal"]["colors"].as_str()), (Some(15.0), Some("ink")));
    rig.settle(cx);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.ui.theme.term_colors.clone()).as_deref(), Some("ink"), "the window follows the file");
    exec(&mut rig, cx, serde_json::json!({"colors": "theme"})).unwrap();
    let f: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(f["theme"]["terminal"].get("colors").is_none(), "theme is the default, so it isn't written");
    assert!(exec(&mut rig, cx, serde_json::json!({"size": 3})).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn a_turn_ends_with_its_time_its_reply_and_the_files_it_changed(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let it = |id: &str, seq: u64, body: ItemBody| Item { id: ItemId::from(id), parent: None, seq, order: seq, created_ms: 0, body };
    let file = |p: &str, a: u32, r: u32| tessel_proto::TurnFile { path: p.into(), added: a, removed: r };
    let items = vec![
        it("u1", 1, ItemBody::User { text: "tidy the readme".into(), attachments: vec![] }),
        it("t1", 2, ItemBody::Text { text: "done, the readme is tidy".into(), streaming: false }),
        it("turn/3", 3, ItemBody::Turn {
            started_ms: 1_000,
            finished_ms: 45_000,
            duration_ms: Some(44_000),
            cost_usd: Some(0.3),
            model: Some("claude-opus-5-5".into()),
            fast: false,
            usage: Some(tessel_proto::TurnUsage { input: 12, output: 3780, cache_read: 4_159_013, cache_write: 4356 }),
            files: vec![file("README.md", 3, 3), file("docs/a.md", 1, 0), file("docs/b.md", 2, 1)],
        }),
    ];
    rig.feed(cx, vec![snapshot_of(idle, items, vec![])]);
    assert!(rig.exists(cx, "turn-turn/3-usage"), "the time, which opens what it took");
    assert!(rig.exists(cx, "turn-turn/3-file-0") && rig.exists(cx, "turn-turn/3-file-1"), "two files by name");
    assert!(rig.exists(cx, "turn-turn/3-file-more") && !rig.exists(cx, "turn-turn/3-file-2"), "and the rest as one");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.turn_text_for_test(2)), "done, the readme is tidy", "copy takes the reply");
}

#[gpui_kit::test]
fn a_workspaces_sessions_are_its_tabs_and_a_turn_forks_into_a_new_one(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    // a second tab in a's workspace.
    let b = SessionSummary { cwd: a.cwd.clone(), ..session(2, "Write tests", RunState::Working, None) };
    let mut elsewhere = session(3, "Other repo", RunState::Idle, None);
    elsewhere.cwd = "/work/web".into();
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.feed(cx, vec![UiEvent::Sessions(vec![a.clone(), b.clone(), elsewhere.clone()])]);
    let tab = |s: &SessionSummary| SharedString::from(format!("tab-{}", s.id));
    assert!(rig.exists(cx, tab(&a)) && rig.exists(cx, tab(&b)), "the same folder: tabs of one workspace");
    assert!(!rig.exists(cx, tab(&elsewhere)), "another folder is another workspace");
    rig.asked();
    rig.click(cx, tab(&b));
    assert!(matches!(rig.opened().as_slice(), [Cmd::Open(Some(id))] if *id == b.id));
    rig.feed(cx, vec![snapshot(b.clone(), vec![])]);

    // + is a new chat at once: the same folder, in place, no form.
    rig.click(cx, "tab-new");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Create { cwd, worktree: false, prompt, .. }] if *cwd == a.cwd && prompt.is_empty()));
    assert!(!rig.exists(cx, "create"), "no new-session form");

    // a turn's menu forks the conversation.
    let it = |id: &str, seq: u64, body: ItemBody| Item { id: ItemId::from(id), parent: None, seq, order: seq, created_ms: 0, body };
    let turn = ItemBody::Turn { started_ms: 0, finished_ms: 1, duration_ms: None, cost_usd: None, model: None, fast: false, usage: None, files: vec![] };
    rig.shell.update(cx, |s, cx| s.open(a.id, cx));
    rig.feed(cx, vec![snapshot_of(a.clone(), vec![it("u1", 1, ItemBody::User { text: "hi".into(), attachments: vec![] }), it("turn/2", 2, turn)], vec![])]);
    rig.asked();
    rig.click(cx, "turn-turn/2-more");
    rig.click(cx, "turn-fork-workspace");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Fork { session, workspace: true, .. }] if *session == a.id));
}

#[gpui_kit::test]
fn a_tab_closes_an_empty_chat_at_once_and_asks_before_losing_history(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut b = SessionSummary { cwd: a.cwd.clone(), ..session(2, "untitled", RunState::Idle, None) };
    b.cost_usd = 0.0;
    let c = SessionSummary { cwd: a.cwd.clone(), ..session(3, "Write tests", RunState::Idle, None) };
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.feed(cx, vec![UiEvent::Sessions(vec![a.clone(), b.clone(), c.clone()])]);
    rig.asked();
    let close = |s: &SessionSummary| SharedString::from(format!("tab-close-{}", s.id));

    // nothing in it: gone on the first click, and the tab it was on stays open.
    // a background tab's cross shows when you point at the tab.
    let tab_b = SharedString::from(format!("tab-{}", b.id));
    cx.update_window(rig.window, |_, window, cx| window.hover(tab_b, cx)).unwrap();
    rig.click(cx, close(&b));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Delete { session, .. }] if *session == b.id), "an empty chat goes at once");
    rig.feed(cx, vec![UiEvent::Removed(b.id)]);
    assert!(!rig.exists(cx, SharedString::from(format!("tab-{}", b.id))));

    // history: the first click only asks.
    rig.click(cx, close(&a));
    assert!(rig.asked().is_empty(), "one stray click doesn't lose a conversation");
    rig.click(cx, close(&a));
    assert!(matches!(rig.asked().as_slice(), [Cmd::Delete { session, .. }] if *session == a.id));

    // the open tab gone, the one beside it opens.
    rig.feed(cx, vec![UiEvent::Removed(a.id)]);
    assert!(matches!(rig.opened().as_slice(), [Cmd::Open(Some(id))] if *id == c.id), "its neighbour, not the new-session form");
}

#[gpui_kit::test]
fn the_changes_list_shows_all_uncommitted_this_session_s_or_the_last_turn_s(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let it = |id: &str, seq: u64, body: ItemBody| Item { id: ItemId::from(id), parent: None, seq, order: seq, created_ms: 0, body };
    let turn = |files: Vec<&str>| ItemBody::Turn {
        started_ms: 0, finished_ms: 1, duration_ms: None, cost_usd: None, model: None, fast: false, usage: None,
        files: files.into_iter().map(|p| tessel_proto::TurnFile { path: p.into(), added: 1, removed: 0 }).collect(),
    };
    rig.feed(cx, vec![snapshot_of(idle.clone(), vec![it("turn/1", 1, turn(vec!["a.rs"])), it("turn/2", 2, turn(vec!["b.rs"]))], vec![])]);
    rig.press(cx, "alt-cmd-i");
    let files = vec![change("a.rs", ChangeStatus::Modified, 1, 0), change("b.rs", ChangeStatus::Modified, 1, 0), change("c.rs", ChangeStatus::Modified, 1, 0)];
    rig.feed(cx, vec![UiEvent::Git { session: idle.id, summary: git(files) }]);
    let shown = |rig: &mut Rig, cx: &mut TestAppContext| ["a.rs", "b.rs", "c.rs"].map(|f| rig.exists(cx, eid(format!("change-{f}"))));
    assert_eq!(shown(&mut rig, cx), [true, true, true], "everything uncommitted");
    rig.click(cx, "changes-scope-session");
    assert_eq!(shown(&mut rig, cx), [true, true, false], "what this session's turns changed");
    rig.click(cx, "changes-scope-turn");
    assert_eq!(shown(&mut rig, cx), [false, true, false], "the last turn's");
    rig.click(cx, "changes-scope-all");
    rig.click(cx, "changes-search");
    rig.typed(cx, "c.r");
    assert_eq!(shown(&mut rig, cx), [false, false, true], "and narrowed by name");
}

#[gpui_kit::test]
fn every_shortcut_the_window_shows_is_bound(cx: &mut TestAppContext) {
    let _rig = Rig::new(cx);
    // "⇧ ⌘ D" as modifiers and a key, the way the keymap holds it.
    let parse = |caps: &str| {
        let mut m = (false, false, false, false, String::new());
        for k in caps.split_whitespace() {
            match k {
                "⌃" => m.0 = true,
                "⌥" => m.1 = true,
                "⇧" => m.2 = true,
                "⌘" => m.3 = true,
                "↩" => m.4 = "enter".into(),
                "←" => m.4 = "left".into(),
                "→" => m.4 = "right".into(),
                k => m.4 = k.to_lowercase(),
            }
        }
        m
    };
    let bound: Vec<(bool, bool, bool, bool, String)> = cx.update(|cx| {
        cx.key_bindings()
            .borrow()
            .bindings()
            .filter(|b| b.keystrokes().len() == 1)
            .map(|b| {
                let k = &b.keystrokes()[0];
                let m = k.modifiers();
                (m.control, m.alt, m.shift, m.platform, k.key().to_owned())
            })
            .collect()
    });
    for spec in crate::commands::COMMANDS {
        if let Some(caps) = spec.keys {
            assert!(bound.contains(&parse(caps)), "{} shows {caps} but nothing is bound to it", spec.id);
        }
    }
}

#[gpui_kit::test]
fn menus_float_on_the_raised_colour_not_the_librarys_black(cx: &mut TestAppContext) {
    let rig = Rig::new(cx);
    let raised = rig.shell.read_with(cx, |s, _| s.palette.get().raised);
    let popover = cx.update(|cx| gpui_kit::component::Theme::global(cx).colors.popover);
    assert_eq!(popover, raised);
}

#[gpui_kit::test]
fn a_long_settings_page_scrolls_to_its_end(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    let models: Vec<ModelInfo> = (0..14).map(|i| ModelInfo { value: format!("m{i}"), id: format!("m{i}"), name: format!("Model {i}"), description: "x".into(), ..ModelInfo::default() }).collect();
    rig.feed(cx, vec![UiEvent::Models(models, vec![])]);
    rig.shell.update(cx, |s, cx| {
        s.settings_section = "models";
        s.open_settings(cx);
    });
    rig.settle(cx);
    let bottoms = |rig: &mut Rig, cx: &mut TestAppContext| {
        cx.update_window(rig.window, |_, window, _| {
            let (body, last) = (window.find("settings-body").bounds(), window.find("models-row-claude-haiku-4-5").bounds());
            (body.origin.y + body.size.height, last.origin.y + last.size.height)
        })
        .unwrap()
    };
    let (body, last) = bottoms(&mut rig, cx);
    assert!(last > body, "fourteen models run past the page: {last:?} {body:?}");
    cx.update_window(rig.window, |_, window, cx| window.scroll("settings-body", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-5000.))), cx)).unwrap();
    rig.settle(cx);
    let (body, last) = bottoms(&mut rig, cx);
    assert!((last - body).abs() < gpui_kit::px(40.), "and scroll to the last one: {last:?} {body:?}");
}

#[gpui_kit::test]
fn slash_opens_the_agents_commands_and_return_takes_one(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    let cmd = |name: &str, description: &str| tessel_proto::SlashCommand { name: name.into(), description: description.into(), hint: String::new() };
    rig.feed(cx, vec![UiEvent::Models(vec![], vec![cmd("review", "Review a pull request"), cmd("compact", "Summarise the history")])]);
    rig.click(cx, "composer");
    rig.typed(cx, "/rev");
    assert!(rig.exists(cx, "mention-0") && !rig.exists(cx, "mention-1"), "only what matches");
    rig.asked();
    rig.press(cx, "enter");
    assert!(rig.asked().is_empty(), "return takes the command; it doesn't send");
    assert_eq!(rig.shell.read_with(cx, |s, cx| s.composer_text(cx)), "/review ");
    assert!(!rig.exists(cx, "mention-0"), "and the menu closes");
    rig.typed(cx, "42");
    rig.press(cx, "enter");
    let asked = rig.asked();
    assert!(matches!(asked.as_slice(), [Cmd::Send { text, .. }] if text == "/review 42"), "{asked:?}");
}

// ---- panes ----------------------------------------------------------------------

#[gpui_kit::test]
fn panes_split_take_a_module_and_close_and_the_file_keeps_what_you_did(cx: &mut TestAppContext) {
    let dir = layout_dir("panes");
    let file = dir.join("ui.json");
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, idle, vec![], Launch { ui: Some(file.clone()), ..Launch::default() });
    let read = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let hover = |rig: &mut Rig, cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(rig.window, |_, window, cx| window.hover(id, cx)).unwrap();
        rig.settle(cx);
    };

    // split the conversation: an empty pane appears beside it, offering modules.
    hover(&mut rig, cx, "pane-conversation-header");
    rig.click(cx, "pane-conversation-more");
    rig.click(cx, "pane-conversation-split-right");
    let layout = &read()["root"]["children"][1]["layout"];
    assert_eq!(layout["children"].as_array().unwrap().len(), 3, "a sibling in the same row: {layout}");
    assert!(rig.exists(cx, "add-changes"), "the empty pane offers modules");

    // fill it with the changes module.
    rig.click(cx, "add-changes");
    assert_eq!(read()["root"]["children"][1]["layout"]["children"][1]["module"], "changes");
    assert!(rig.shell.read_with(cx, |s, _| s.visible_tabs().contains(&crate::shell::Tab::Changes)), "and it is kept up to date");

    // and close it again. it kept the name the split gave it.
    hover(&mut rig, cx, "pane-pane-1-header");
    rig.click(cx, "pane-pane-1-more");
    rig.click(cx, "pane-pane-1-close");
    let layout = &read()["root"]["children"][1]["layout"];
    assert_eq!(layout["children"].as_array().unwrap().len(), 2, "{layout}");
    assert!(!rig.exists(cx, "pane-pane-1-header"), "gone once it has faded");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn a_layout_changed_from_outside_moves_the_panes_rather_than_jumping(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.press(cx, "alt-cmd-i");
    let width = |rig: &Rig, cx: &mut TestAppContext| cx.update_window(rig.window, |_, window, _| window.find("pane-conversation-header").bounds().size.width).unwrap();
    let before = width(&rig, cx);
    // an agent gives the conversation all the room.
    let shell = rig.shell.clone();
    cx.update_window(rig.window, |_, window, cx| {
        shell.update(cx, |s, cx| s.use_ui_text(r#"{"root": {"type": "panes", "drag": true, "inset": true, "h": "full", "w": "full", "layout": {"module": "conversation"}}}"#, window, cx))
    })
    .unwrap()
    .unwrap();
    // one frame in, it is on its way, not there.
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(16));
    rig.frame(cx);
    rig.frame(cx);
    let during = width(&rig, cx);
    rig.settle(cx);
    let after = width(&rig, cx);
    assert!(after > before, "it took the room: {before:?} -> {after:?}");
    assert!(during > before && during < after, "and moved through the space between: {before:?} {during:?} {after:?}");
}

#[test]
fn a_subagents_report_is_told_apart_from_what_a_person_wrote() {
    let wrapped = "<agent-message from=\"a17\">\n[Subagent hand-back] The text below is the final report. The report follows:\n  alive and wagging\n  second line\n</agent-message>";
    assert_eq!(crate::shell::handback_for_test(wrapped).as_deref(), Some("alive and wagging\nsecond line"));
    assert_eq!(crate::shell::handback_for_test("just a test"), None);
    assert_eq!(crate::shell::handback_for_test("what does <agent-message> mean?"), None);
    // as claude code sends it now: a line saying where it's from, first.
    let introduced = format!("Another Claude session sent a message:\n{wrapped}");
    assert_eq!(crate::shell::handback_for_test(&introduced).as_deref(), Some("alive and wagging\nsecond line"));
    // a background task ending, told the agent as if from the person.
    let note = "<task-notification>\n<task-id>af7e</task-id>\n<status>completed</status>\n<summary>Agent \"Verify competitor feature matrix\" finished</summary>\n<result>…</result>\n</task-notification>";
    assert_eq!(crate::shell::task_note_for_test(note), Some(("Agent \"Verify competitor feature matrix\" finished".into(), true)));
    assert_eq!(crate::shell::task_note_for_test("<task-notification><status>failed</status></task-notification>").map(|n| n.1), Some(false));
    assert_eq!(crate::shell::task_note_for_test("about <task-notification> tags"), None, "a person writing about one is a person");
    assert_eq!(crate::shell::handback_for_test("look at this:\nand this too:\n<agent-message from=\"x\">hi</agent-message>"), None, "more than a line before it is someone writing");
}

#[gpui_kit::test]
fn keys_split_and_maximize_the_pane_you_last_clicked_in(cx: &mut TestAppContext) {
    let dir = layout_dir("pane-keys");
    let file = dir.join("ui.json");
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, idle, vec![], Launch { ui: Some(file.clone()), ..Launch::default() });
    let read = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&file).unwrap()).unwrap();
    // nothing clicked yet: keys act on the conversation.
    rig.press(cx, "shift-cmd-d");
    let layout = &read()["root"]["children"][1]["layout"]["children"][0];
    assert_eq!(layout["split"], "column", "the conversation split downwards: {layout}");

    fn width(rig: &Rig, cx: &mut TestAppContext, id: &'static str) -> gpui_kit::Pixels {
        cx.update_window(rig.window, |_, window, _| window.find(id).bounds().size.width).unwrap()
    }
    rig.press(cx, "alt-cmd-i");
    // the split took the focus; clicking the conversation brings it back.
    rig.click(cx, "pane-conversation-header");
    // sizes are read once the springs have come to rest.
    let at_rest = |rig: &mut Rig, cx: &mut TestAppContext| {
        rig.settle(cx);
        width(rig, cx, "pane-conversation-header")
    };
    let before = at_rest(&mut rig, cx);
    rig.press(cx, "shift-cmd-enter");
    let maximized = at_rest(&mut rig, cx);
    assert!(maximized > before, "maximized: {before:?} -> {maximized:?}");
    rig.press(cx, "shift-cmd-enter");
    let restored = at_rest(&mut rig, cx);
    assert!((restored - before).abs() < gpui_kit::px(2.), "and back: {before:?} {restored:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn a_window_down_to_one_empty_pane_still_has_a_way_back(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(vec![session(1, "Fix login", RunState::Idle, None)])]);
    rig.layout(cx, r#"{"root": {"type": "row", "w": "full", "h": "full", "children": [
        {"type": "drawer", "id": "sidebar", "open": false, "children": [{"type": "sessions"}]},
        {"type": "panes", "grow": true, "h": "full", "p": 8, "layout": {}}
    ]}}"#);
    // a drawer that was open stays open across a new layout: shut it.
    rig.press(cx, "alt-cmd-s");
    assert!(!rig.exists(cx, sid(1).0), "the sidebar is shut");
    assert!(rig.exists(cx, "empty-reset-layout"), "the only pane offers the default layout back");
    rig.click(cx, "pane-pane-1-sidebar");
    assert!(rig.exists(cx, sid(1).0), "and its corner opens the sidebar");
}

// ---- scripting and the palette ----------------------------------------------------

#[gpui_kit::test]
fn a_script_drives_the_window_through_the_same_commands_and_is_answered(cx: &mut TestAppContext) {
    let dir = layout_dir("script");
    let file = dir.join("ui.json");
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, idle.clone(), vec![], Launch { ui: Some(file.clone()), ..Launch::default() });
    let answer = |rig: &mut Rig| {
        rig.asked().into_iter().find_map(|c| match c {
            Cmd::UiAnswer { call, result } => Some((call, result)),
            _ => None,
        })
    };

    rig.feed(cx, vec![UiEvent::Call { call: 1, cmd: "ui.ls".into(), args: serde_json::Value::Null }]);
    let (call, result) = answer(&mut rig).expect("answered");
    let ls = result.unwrap();
    assert_eq!(call, 1);
    assert_eq!(ls["session"]["goal"], "Fix login");
    assert!(ls["panes"].as_array().unwrap().iter().any(|p| p["module"] == "conversation" && p["focused"] == true));

    rig.feed(cx, vec![UiEvent::Call { call: 2, cmd: "pane.split".into(), args: serde_json::json!({"dir": "down"}) }]);
    let split = answer(&mut rig).unwrap().1.unwrap();
    let new = split["pane"].as_str().expect("names the new pane").to_owned();
    // "split, then show" fills the new pane rather than replacing the one you were in.
    rig.feed(cx, vec![UiEvent::Call { call: 20, cmd: "pane.show".into(), args: serde_json::json!({"module": "changes"}) }]);
    assert!(answer(&mut rig).unwrap().1.is_ok());
    rig.feed(cx, vec![UiEvent::Call { call: 21, cmd: "ui.ls".into(), args: serde_json::Value::Null }]);
    let ls = answer(&mut rig).unwrap().1.unwrap();
    let panes = ls["panes"].as_array().unwrap();
    assert!(panes.iter().any(|p| p["module"] == "conversation"), "the conversation is still there: {panes:?}");
    assert!(panes.iter().any(|p| p["id"] == new.as_str() && p["module"] == "changes" && p["focused"] == true), "{panes:?}");
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(layout["root"]["children"][1]["layout"]["children"][0]["split"], "column", "written like a click would");

    rig.feed(cx, vec![UiEvent::Call { call: 3, cmd: "pane.show".into(), args: serde_json::json!({"module": "nope"}) }]);
    let err = answer(&mut rig).unwrap().1.unwrap_err();
    assert!(err.contains("modules: conversation"), "{err}");
    rig.feed(cx, vec![UiEvent::Call { call: 4, cmd: "pane.splt".into(), args: serde_json::json!({}) }]);
    assert!(answer(&mut rig).unwrap().1.unwrap_err().contains("pane.split"), "suggests what was meant");

    // nobody listening: nothing is published. someone listening: every command says so.
    rig.feed(cx, vec![UiEvent::Call { call: 5, cmd: "theme.set".into(), args: serde_json::json!({"base": "orchard"}) }]);
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::UiPublish { .. })));
    rig.feed(cx, vec![UiEvent::Watched(true), UiEvent::Call { call: 6, cmd: "theme.size".into(), args: serde_json::json!({"size": "compact"}) }]);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::UiPublish { kind, .. } if kind == "command_run")));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn the_palette_finds_a_command_by_a_few_letters_and_runs_it(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.press(cx, "cmd-k");
    assert!(rig.exists(cx, "palette"));
    rig.typed(cx, "chats");
    assert!(rig.exists(cx, "palette-0"));
    // the session list: the top hit is the "All chats" command; arrows move, return runs.
    rig.press(cx, "enter");
    assert!(!rig.exists(cx, "palette"), "running closes it");
    assert!(rig.shell.read_with(cx, |s, _| s.overview_for_test()), "and All chats opened");
    rig.press(cx, "escape");

    // sessions are in it too.
    rig.press(cx, "cmd-k");
    rig.typed(cx, "split the auth");
    rig.press(cx, "enter");
    assert!(matches!(rig.opened().last(), Some(Cmd::Open(Some(id))) if *id == sid(2)));
}

// ---- surfaces ---------------------------------------------------------------------

fn surface_item(name: &str, order: u64, node: serde_json::Value, region: &str) -> Item {
    Item { id: ItemId::from(format!("surface/{name}").as_str()), parent: None, seq: order, order, created_ms: 0, body: ItemBody::Surface { surface: name.into(), node, region: region.into() } }
}

#[gpui_kit::test]
fn an_agents_surface_is_drawn_in_the_chat_and_what_you_pick_goes_back_to_it(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let node = serde_json::json!({"k": "card", "p": {"title": "Deploy"}, "c": [
        {"k": "choice", "id": "env", "p": {"options": ["staging", "production"], "value": "staging"}},
        {"k": "button", "id": "go", "p": {"label": "Promote", "variant": "primary"}}
    ]});
    rig.feed(cx, vec![snapshot_of(idle, vec![surface_item("deploy", 1, node, "inline")], vec![])]);
    assert!(rig.exists(cx, "surface-deploy-go"));

    rig.click(cx, "surface-deploy-env-1");
    rig.click(cx, "surface-deploy-go");
    let sent: Vec<(String, String, serde_json::Value)> = rig
        .asked()
        .into_iter()
        .filter_map(|c| match c {
            Cmd::SurfaceEvent { surface, element, act, value, session } if surface == "deploy" && session == sid(1) => Some((element, act, value)),
            _ => None,
        })
        .collect();
    assert_eq!(sent, vec![("env".into(), "change".into(), serde_json::json!("production")), ("go".into(), "click".into(), serde_json::Value::Null)]);
}

#[gpui_kit::test]
fn a_pane_surface_lives_in_the_surfaces_pane_while_one_is_open_and_in_the_chat_when_not(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    let node = serde_json::json!({"k": "button", "id": "go", "p": {"label": "Go"}});
    rig.feed(cx, vec![snapshot_of(idle, vec![surface_item("s", 1, node, "pane")], vec![])]);
    assert!(rig.exists(cx, "surface-s-go"), "no surfaces pane: drawn in the chat, never lost");

    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "row", "children": [
        {"module": "conversation"}, {"module": "surfaces"}
    ]}}}"#);
    let found = |rig: &mut Rig, cx: &mut TestAppContext| cx.update_window(rig.window, |_, window, _| window.find_all("surface-s-go").len()).unwrap();
    assert_eq!(found(&mut rig, cx), 1, "drawn once");
    assert!(cx.update_window(rig.window, |_, window, _| window.within("surfaces-pane").try_find("surface-s-go").is_some()).unwrap(), "and in the pane");
}

#[gpui_kit::test]
fn agents_can_be_kept_from_tessels_tools_from_settings(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.press(cx, "cmd-,");
    rig.click(cx, "settings-tab-agents");
    // an older daemon has no settings: the switch does nothing.
    rig.click(cx, "agent-tools");
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::SetSettings(_))));

    rig.feed(cx, vec![UiEvent::DaemonSettings(tessel_proto::DaemonSettings { week_cap: None, notify: None, groups: Vec::new(), auto_merge: false, roles: Default::default(), autonomy: "agent".into(), bother: String::new(), watchdog: Default::default(), land: "main".into(), pr_format: String::new(), projects: None, parallel: None, no_comments: false, paused: false, agent_tools: true, ..Default::default() })]);
    rig.click(cx, "agent-tools");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::SetSettings(p) if *p == serde_json::json!({"agent_tools": false}))));
}

// ---- terminals --------------------------------------------------------------------

fn term_info(id: u64, session: Option<SessionId>) -> tessel_proto::term::TermInfo {
    tessel_proto::term::TermInfo { id, title: String::new(), cwd: "/tmp".into(), cols: 80, rows: 24, session, command: vec![], exited: None, keep_open: true, agent: false }
}

#[gpui_kit::test]
fn a_terminal_pane_opens_a_shell_for_the_session_shows_it_and_sends_keys_as_the_program_wants_them(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "column", "children": [
        {"module": "conversation"}, {"id": "t", "module": "terminal"}
    ]}}}"#);
    // the pane asks the daemon for a shell in the session's folder.
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::TermOpen { pane, session: Some(s), .. } if pane == "t" && *s == sid(1))), "{asked:?}");

    rig.feed(cx, vec![UiEvent::TermOpened { pane: "t".into(), session: Some(sid(1)), info: term_info(7, Some(sid(1))) }]);
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::TermAttach(7))), "and attaches to it: {asked:?}");
    assert!(asked.iter().any(|c| matches!(c, Cmd::TermResize(7, ..))), "sized to its pane: {asked:?}");
    rig.feed(cx, vec![UiEvent::TermOutput(7, b"\x1b]0;my shell\x07$ ".to_vec()), UiEvent::TermUpdated(tessel_proto::term::TermInfo { title: "my shell".into(), ..term_info(7, Some(sid(1))) })]);
    assert!(rig.exists(cx, "terminal-7"));

    rig.click(cx, "terminal-7");
    rig.asked();
    rig.press(cx, "l");
    rig.press(cx, "ctrl-c");
    rig.press(cx, "up");
    let typed: Vec<u8> = rig.asked().into_iter().filter_map(|c| if let Cmd::TermInput(7, b) = c { Some(b) } else { None }).flatten().collect();
    assert_eq!(typed, b"l\x03\x1b[A");
    // ⌘ stays the window's: the palette still opens from a terminal.
    rig.press(cx, "cmd-k");
    assert!(rig.exists(cx, "palette"));
}

#[gpui_kit::test]
fn a_shell_already_running_for_the_session_is_shown_rather_than_starting_another(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.feed(cx, vec![UiEvent::Terms(vec![term_info(3, Some(sid(1))), term_info(4, Some(sid(2)))])]);
    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "column", "children": [
        {"module": "conversation"}, {"id": "t", "module": "terminal"}
    ]}}}"#);
    let asked = rig.asked();
    assert!(!asked.iter().any(|c| matches!(c, Cmd::TermOpen { .. })), "{asked:?}");
    assert!(asked.iter().any(|c| matches!(c, Cmd::TermAttach(3))), "its own session's, not another's: {asked:?}");
}

// ---- git ----------------------------------------------------------------------------

fn commit(sha: &str, parents: &[&str], subject: &str) -> tessel_proto::Commit {
    tessel_proto::Commit { sha: sha.into(), parents: parents.iter().map(|p| (*p).to_owned()).collect(), refs: vec![], author: "Seb".into(), time_ms: 0, subject: subject.into() }
}

#[gpui_kit::test]
fn the_git_pane_asks_for_history_and_the_work_tree_stages_and_shows_a_commit(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "row", "children": [
        {"module": "conversation"}, {"module": "git"}
    ]}}}"#);
    let asked = rig.asked();
    let ask = |asked: &[Cmd], want: fn(&Request) -> bool| asked.iter().any(|c| matches!(c, Cmd::Ask { req, .. } if want(req)));
    assert!(ask(&asked, |r| matches!(r, Request::GitWorkTree { .. })), "{asked:?}");
    assert!(ask(&asked, |r| matches!(r, Request::GitLog { skip: 0, .. })), "{asked:?}");

    let tree = tessel_proto::WorkTree {
        is_repo: true,
        staged: vec![],
        unstaged: vec![tessel_proto::FileChange { path: "src/a.rs".into(), status: ChangeStatus::Modified, added: 2, removed: 1, binary: false }],
        undo: None,
    };
    let log = tessel_proto::GitLog { commits: vec![commit("b2", &["a1"], "second"), commit("a1", &[], "first")], more: false };
    rig.feed(cx, vec![
        UiEvent::Answer { tag: "git.tree", result: Ok(Response::WorkTree { tree }) },
        UiEvent::Answer { tag: "git.log", result: Ok(Response::GitLog { log }) },
    ]);
    assert!(rig.exists(cx, "commit-b2") && rig.exists(cx, "commit-a1"));

    // the button shows under the pointer.
    cx.update_window(rig.window, |_, window, cx| window.hover("git-unstaged-src/a.rs", cx)).unwrap();
    rig.settle(cx);
    rig.click(cx, "git-unstaged-src/a.rs-act");
    assert!(ask(&rig.asked(), |r| matches!(r, Request::GitStage { paths, .. } if paths == &["src/a.rs".to_owned()])));
    // a file of the work tree opens its own diff; lines picked in it are staged alone.
    rig.click(cx, "git-unstaged-src/a.rs");
    assert!(ask(&rig.asked(), |r| matches!(r, Request::GitDiff { path, index: Some(false), .. } if path == "src/a.rs")));
    rig.shell.update(cx, |s, cx| s.git_pick_lines_for_test(3, 4, cx));
    assert!(ask(&rig.asked(), |r| matches!(r, Request::GitStageLines { path, start: 3, end: 4, unstage: false, old: false, .. } if path == "src/a.rs")));
    rig.click(cx, "commit-a1");
    assert!(ask(&rig.asked(), |r| matches!(r, Request::GitShow { sha, .. } if sha == "a1")));
    // nothing staged: committing says what's missing instead of asking.
    rig.click(cx, "git-commit");
    assert!(!ask(&rig.asked(), |r| matches!(r, Request::GitCommit { .. })));
}

#[gpui_kit::test]
fn an_image_is_shown_and_markdown_is_read_as_a_document(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle.clone(), vec![]);
    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "row", "children": [
        {"module": "conversation"}, {"module": "files"}
    ]}}}"#);
    rig.feed(cx, vec![UiEvent::Dir { session: idle.id, path: String::new(), entries: vec![DirEntry { name: "logo.png".into(), is_dir: false, size: 70 }, DirEntry { name: "README.md".into(), is_dir: false, size: 22 }] }]);
    rig.feed(cx, vec![UiEvent::File { session: idle.id, file: FileContent { path: "logo.png".into(), text: None, binary: true, truncated: false, size: 70 } }]);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "file.preview", .. })), "a picture is asked for");
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    rig.feed(cx, vec![UiEvent::Answer { tag: "file.preview", result: Ok(Response::Preview { mime: "image/png".into(), data: png.into(), note: None }) }]);
    assert!(rig.shell.read_with(cx, |s, _| s.ws.file.as_ref().is_some_and(|f| f.preview.is_some() && f.note.is_none())));

    rig.feed(cx, vec![UiEvent::File { session: idle.id, file: FileContent { path: "README.md".into(), text: Some("# Hello\n\n- [ ] a task\n".into()), binary: false, truncated: false, size: 22 } }]);
    let state = rig.shell.read_with(cx, |s, _| s.ws.file.as_ref().map(|f| (f.path.clone(), f.rendered, f.preview.is_some(), f.editor.is_some())));
    assert!(rig.exists(cx, "file-document"), "read as a document: {state:?}");
    // ticking a to-do changes the source and saves it.
    rig.asked();
    let at = "# Hello\n\n- [ ] a task\n".find("[ ]").unwrap();
    let shell = rig.shell.clone();
    cx.update_window(rig.window, |_, window, cx| shell.update(cx, |s, cx| s.toggle_task(at..at + 3, true, window, cx))).unwrap();
    rig.settle(cx);
    assert!(
        rig.asked().iter().any(|c| matches!(c, Cmd::Write { path, content, .. } if path == "README.md" && content.contains("- [x] a task"))),
        "saved, ticked"
    );
    rig.click(cx, "file-render");
    assert!(!rig.exists(cx, "file-document") && rig.exists(cx, "file-save"), "and edited as source");
}

#[gpui_kit::test]
fn a_terminal_takes_composed_text_and_gives_its_program_the_mouse_when_asked(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "column", "children": [
        {"module": "conversation"}, {"id": "t", "module": "terminal"}
    ]}}}"#);
    rig.feed(cx, vec![UiEvent::TermOpened { pane: "t".into(), session: Some(sid(1)), info: term_info(7, Some(sid(1))) }]);
    rig.click(cx, "terminal-7");
    rig.asked();
    let typed = |rig: &mut Rig| -> Vec<u8> { rig.asked().into_iter().filter_map(|c| if let Cmd::TermInput(7, b) = c { Some(b) } else { None }).flatten().collect() };

    // a dead key: the accent waits, the letter settles it.
    let ime = rig.shell.read_with(cx, |s, _| s.term_ime_for_test(7));
    cx.update_window(rig.window, |_, window, cx| ime.update(cx, |i, cx| i.replace_and_mark_text_in_range(None, "´", None, window, cx))).unwrap();
    rig.settle(cx);
    assert!(typed(&mut rig).is_empty(), "nothing is sent while composing");
    cx.update_window(rig.window, |_, window, cx| ime.update(cx, |i, cx| i.replace_text_in_range(None, "é", window, cx))).unwrap();
    rig.settle(cx);
    assert_eq!(typed(&mut rig), "é".as_bytes());

    // the program turns on mouse reporting: a click is its, not a selection.
    rig.feed(cx, vec![UiEvent::TermOutput(7, b"\x1b[?1000h\x1b[?1006h".to_vec())]);
    rig.click(cx, "terminal-7");
    let sent = typed(&mut rig);
    assert!(sent.starts_with(b"\x1b[<0;"), "{:?}", String::from_utf8_lossy(&sent));
}

#[gpui_kit::test]
fn the_palette_finds_a_file_by_a_bit_of_its_name_and_opens_it(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "row", "children": [
        {"module": "conversation"}, {"module": "files"}
    ]}}}"#);
    rig.asked();
    rig.press(cx, "cmd-k");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::FsIndex { .. }, .. })), "the files are asked for");
    let paths = vec!["Cargo.toml".to_owned(), "crates/app/src/main.rs".to_owned(), "crates/app/src/maintenance.rs".to_owned(), "docs/readme.md".to_owned()];
    rig.feed(cx, vec![UiEvent::Answer { tag: "palette.files", result: Ok(Response::Paths { paths, more: false }) }]);
    rig.typed(cx, "main.rs");
    rig.press(cx, "enter");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Read { path, .. } if path == "crates/app/src/main.rs")), "the best match opens");
}

#[gpui_kit::test]
fn the_palette_finds_what_was_said_and_goes_to_it(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    rig.press(cx, "cmd-k");
    rig.typed(cx, "webhook secret");
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    rig.settle(cx);
    let asked: Vec<Cmd> = rig.asked().into_iter().filter(|c| matches!(c, Cmd::Ask { req: Request::Find { .. }, .. })).collect();
    assert!(matches!(asked.as_slice(), [Cmd::Ask { req: Request::Find { text, .. }, .. }] if text == "webhook secret"), "asked once, when typing pauses: {asked:?}");
    let two = session(2, "Split the auth module", RunState::Idle, None);
    let said = tessel_proto::Said { session: two.id, item: ItemId::from("old-7"), at_ms: 1, by_you: true, part: "rotate the webhook secret".into() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "palette.said", result: Ok(Response::Found { messages: vec![said] }) }]);
    rig.press(cx, "enter");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Open(Some(id)) if *id == two.id)), "its chat opens");
    let text = |id: &str, order: u64| tessel_proto::Item { id: ItemId::from(id), parent: None, seq: order, order, created_ms: 1, body: ItemBody::User { text: format!("{id} says"), attachments: vec![] } };
    rig.feed(cx, vec![UiEvent::Snapshot(Box::new(SessionSnapshot { summary: two.clone(), items: (20..60).map(|i| text(&format!("new-{i}"), i)).collect(), has_more: true, pending: vec![] }))]);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "earlier", .. })), "it's further back than what's loaded");
    rig.feed(cx, vec![UiEvent::Answer { tag: "earlier", result: Ok(Response::Items { items: (0..20).map(|i| text(&format!("old-{i}"), i)).collect(), has_more: false }) }]);
    let (top, waiting) = rig.shell.read_with(cx, |s, cx| (s.scroller.read(cx).logical_scroll_top().item_ix, s.palette_ui.go_to.clone()));
    assert_eq!((top, waiting), (7, None), "the message is at the top");
}

#[gpui_kit::test]
fn opening_and_closing_a_row_s_menu_doesn_t_fold_or_open_what_s_under_it(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    let folded = |rig: &mut Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.model.collapsed.len());
    let project = rig.shell.read_with(cx, |s, _| crate::model::project_name(&s.model.sessions[0]));
    let more = format!("project-{project}-more");
    let before = folded(&mut rig, cx);
    for _ in 0..2 {
        let row = ElementId::from(SharedString::from(format!("project-{project}")));
        cx.update_window(rig.window, |_, window, cx| window.hover(row, cx)).unwrap();
        rig.settle(cx);
        rig.click(cx, ElementId::from(SharedString::from(more.clone())));
    }
    assert_eq!(folded(&mut rig, cx), before, "the project stays as it was");

    rig.asked();
    let sid2 = sid(2).to_string();
    cx.update_window(rig.window, |_, window, cx| window.hover(ElementId::from(sid(2).0), cx)).unwrap();
    rig.settle(cx);
    rig.click(cx, ElementId::from(SharedString::from(format!("session-{sid2}-more"))));
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::Open(_))), "opening a session's menu doesn't open the session");
}

#[gpui_kit::test]
fn all_sessions_always_has_a_way_back_and_says_when_there_are_none(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(vec![])]);
    rig.press(cx, "shift-cmd-\\");
    assert!(rig.exists(cx, "overview-empty"), "an empty overview says so");
    rig.press(cx, "escape");
    assert!(!rig.shell.read_with(cx, |s, _| s.overview_for_test()), "and escape leaves it");
}

#[gpui_kit::test]
fn two_conversation_panes_hold_two_chats_and_a_new_one_mirrors(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let b = session(2, "Split the auth module", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "row", "children": [
        {"module": "conversation"}, {"module": "conversation", "id": "right"}
    ]}}}"#);
    let view = |rig: &Rig, cx: &mut TestAppContext, pane: &str| rig.shell.read_with(cx, |s, _| s.views.get(pane).map(|v| v.session));
    let open = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.model.open.as_ref().map(|o| o.id));
    // a new conversation pane shows the chat you're in: the same chat, nothing new to follow.
    assert_eq!(view(&rig, cx, "right"), Some(a.id));
    assert!(rig.exists(cx, "reply-bar"));
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::Follow(_))), "a mirror is the chat already followed");

    // a chat opened on the left leaves the right one where it was.
    rig.shell.update(cx, |s, cx| s.open(b.id, cx));
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Follow(extra) if *extra == vec![a.id])), "the right pane's chat is followed: {asked:?}");
    assert!(asked.iter().any(|c| matches!(c, Cmd::Open(Some(id)) if *id == b.id)));
    rig.feed(cx, vec![snapshot(b.clone(), vec![])]);
    assert_eq!((open(&rig, cx), view(&rig, cx, "right")), (Some(b.id), Some(a.id)));

    // what arrives for the right pane's chat goes there.
    let reply = Item { id: ItemId::from("t2"), parent: None, seq: 2, order: 2, created_ms: 0, body: ItemBody::Text { text: "done".into(), streaming: false } };
    rig.feed(cx, vec![UiEvent::Item { session: a.id, item: reply }]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.model.others.get(&a.id).map(|o| o.len())), Some(2));

    // half a message for b, then a click in the right pane: typing moves there with its chat, no fetching.
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.composer.update(cx, |c, cx| c.set_value("half a thought", window, cx)))).unwrap();
    rig.click(cx, "reply-bar");
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Open(Some(id)) if *id == a.id)), "{asked:?}");
    assert!(asked.iter().any(|c| matches!(c, Cmd::Follow(extra) if *extra == vec![b.id])), "and the left pane's chat is followed now: {asked:?}");
    assert_eq!(open(&rig, cx), Some(a.id), "a is the focused chat, from what was on screen");
    assert_eq!(view(&rig, cx, "conversation"), Some(b.id), "the left pane keeps b");
    assert_eq!(rig.shell.read_with(cx, |s, cx| (s.drafts.get(&b.id).cloned(), s.composer.read(cx).value().to_string())), (Some("half a thought".into()), String::new()), "b's draft waits for b");
}

#[gpui_kit::test]
fn the_run_button_starts_the_dev_script_and_stops_it(cx: &mut TestAppContext) {
    let dir = layout_dir("run-button");
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    // nothing set up: the button asks an agent to set it up.
    rig.feed(cx, vec![UiEvent::Answer { tag: "scripts", result: Ok(Response::Scripts { scripts: tessel_proto::WorkspaceScripts::default(), port: 41000 }) }]);
    rig.chat_menu(cx, "menu-run");
    match rig.asked().as_slice() {
        [Cmd::Create { cwd, worktree: false, prompt, .. }] => assert!(*cwd == a.cwd && prompt.contains(".tessel/settings.toml") && prompt.contains("$TESSEL_PORT")),
        other => panic!("{other:?}"),
    }

    // a dev script: the button starts it, in a terminal pane of its own.
    let scripts = tessel_proto::WorkspaceScripts {
        actions: vec![tessel_proto::ScriptAction { id: "dev".into(), command: "npm run dev".into(), icon: None, default: true }],
        from: vec![".tessel/settings.toml".into()],
        ..Default::default()
    };
    rig.shell.update(cx, |s, _| {
        s.scripts.clear();
        s.scripts_tried.clear();
    });
    rig.settle(cx);
    rig.feed(cx, vec![UiEvent::Answer { tag: "scripts", result: Ok(Response::Scripts { scripts, port: 41000 }) }]);
    rig.click(cx, "run-default");
    let pane = match rig.asked().as_slice() {
        [Cmd::TermOpen { pane, session, command, .. }] => {
            assert_eq!((*session, command.as_slice()), (Some(a.id), &["npm run dev".to_owned()][..]));
            pane.clone()
        }
        other => panic!("{other:?}"),
    };
    assert!(rig.shell.read_with(cx, |s, _| s.ui.panes().iter().any(|p| p.id == pane && p.module == Some(crate::ui::Module::Terminal))), "a terminal pane to watch it in");

    // running: the same button stops it.
    let info = tessel_proto::term::TermInfo { id: 7, title: String::new(), cwd: a.cwd.clone(), cols: 100, rows: 30, session: Some(a.id), command: vec!["npm run dev".into()], exited: None, keep_open: true, agent: false };
    rig.feed(cx, vec![UiEvent::TermOpened { pane, session: Some(a.id), info }]);
    rig.click(cx, "run-default");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::TermClose(7))));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn scripts_can_be_written_by_hand_for_the_team_or_this_mac(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    let scripts = tessel_proto::WorkspaceScripts {
        setup: Some("pnpm install".into()),
        actions: vec![tessel_proto::ScriptAction { id: "dev".into(), command: "pnpm dev".into(), icon: None, default: true }],
        copy: vec![".env*".into()],
        ..Default::default()
    };
    rig.feed(cx, vec![UiEvent::Answer { tag: "scripts", result: Ok(Response::Scripts { scripts, port: 41000 }) }]);
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.settings", &serde_json::json!({"section": "scripts"}), window, cx))).unwrap().unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, "scripts-setup") && rig.exists(cx, "script-0-command"), "the page, filled in");
    rig.asked();
    rig.click(cx, "scripts-mode-alone");
    rig.click(cx, "scripts-save");
    match rig.asked().as_slice() {
        [Cmd::Ask { req: tessel_proto::Request::ScriptsSave { session, scripts, local: true }, .. }] => {
            assert_eq!(*session, a.id);
            assert_eq!((scripts.setup.as_deref(), scripts.concurrent), (Some("pnpm install"), false), "what the page says, one workspace at a time");
            assert_eq!(scripts.actions.iter().map(|a| (a.id.as_str(), a.command.as_str(), a.default)).collect::<Vec<_>>(), [("dev", "pnpm dev", true)]);
        }
        other => panic!("{other:?}"),
    }
    // the answer is what the workspace has now.
    let saved = tessel_proto::WorkspaceScripts { concurrent: false, ..Default::default() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "scripts", result: Ok(Response::Scripts { scripts: saved, port: 41000 }) }]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.open_scripts().map(|(s, _)| s.concurrent)), Some(false));
}

#[gpui_kit::test]
fn the_browser_pane_shows_the_chats_page_and_a_pick_goes_in_your_message(cx: &mut TestAppContext) {
    use tessel_proto::BrowserAct;
    let dir = layout_dir("browser-pane");
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    let browser = |c: &Cmd| match c {
        Cmd::Browser { session, act } if *session == a.id => Some(act.clone()),
        _ => None,
    };

    // the agent uses the browser: the layout is the person's, and stays.
    rig.feed(cx, vec![UiEvent::BrowserActivity { session: a.id, what: "clicked Sign in".into(), at: Some((40.0, 20.0)) }]);
    assert!(!rig.shell.read_with(cx, |s, _| s.browser_visible()), "no pane comes up uninvited");
    // watching it work (visual mode): a pane comes up, and the page is opened and watched.
    rig.feed(cx, vec![UiEvent::Session(SessionSummary { visual: true, ..a.clone() })]);
    rig.feed(cx, vec![UiEvent::BrowserActivity { session: a.id, what: "clicked Sign in".into(), at: Some((40.0, 20.0)) }]);
    assert!(rig.shell.read_with(cx, |s, _| s.browser_visible()), "the agent's browsing is shown");
    let acts: Vec<BrowserAct> = rig.asked().iter().filter_map(browser).collect();
    assert!(acts.contains(&BrowserAct::Open { url: None }) && acts.contains(&BrowserAct::Watch { on: true }), "{acts:?}");
    assert!(rig.exists(cx, "browser-page"));

    // frames draw; the toolbar steers.
    rig.feed(cx, vec![UiEvent::BrowserFrame { session: a.id, bgra: vec![255; 4 * 4 * 4], width: 4, height: 4 }]);
    rig.click(cx, "browser-reload");
    assert!(rig.asked().iter().filter_map(browser).any(|a| a == BrowserAct::Reload));
    rig.click(cx, "browser-pick");
    assert!(rig.asked().iter().filter_map(browser).any(|a| a == BrowserAct::Pick { on: true }));

    // what you point at goes with your next message as one attachment: its
    // picture, carrying what and where it is for the agent. the draft is untouched.
    let picked = tessel_proto::Picked {
        url: "http://localhost:41000/".into(), selector: "#signin".into(), html: "<button id=\"signin\" class=\"btn\">".into(), text: "Sign in".into(),
        width: 80.0, height: 30.0, image: "iVBORw0KGgo=".into(), tag: "button".into(), name: "Sign in".into(),
        source: "src/Login.tsx:42".into(), components: "Button > LoginForm".into(), ..Default::default()
    };
    rig.feed(cx, vec![UiEvent::BrowserPicked { session: a.id, picked }]);
    let (draft, attached) = rig.shell.read_with(cx, |s, cx| (s.composer.read(cx).value().to_string(), s.attachments.clone()));
    assert!(draft.trim().is_empty(), "nothing pasted into what you're writing: {draft}");
    assert_eq!(attached.len(), 1);
    let (chip, note) = (&attached[0], attached[0].element.clone().unwrap_or_default());
    assert_eq!((chip.name.as_str(), chip.media_type.as_str()), ("button \"Sign in\"", "image/png"));
    assert!(note.contains("selector: #signin") && note.contains("source: src/Login.tsx:42 (in Button > LoginForm)"), "{note}");

    // no browser to drive: a way to get one.
    rig.feed(cx, vec![UiEvent::BrowserEngine(tessel_proto::BrowserEngine::default())]);
    assert!(rig.exists(cx, "browser-install"));
    rig.click(cx, "browser-install-go");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "browser.install", .. })));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui_kit::test]
fn work_ships_by_pull_request_or_straight_into_main_and_conflicts_go_to_the_agent(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    let shipped = |rig: &mut Rig| {
        rig.asked().into_iter().find_map(|c| match c {
            Cmd::Ask { tag: "ship", req: tessel_proto::Request::Ship { session, step, .. } } => Some((session, step)),
            _ => None,
        })
    };
    rig.click(cx, "ship");
    rig.click(cx, "ship-main");
    assert_eq!(shipped(&mut rig), Some((a.id, tessel_proto::ShipStep::MergeIntoMain { squash: true, message: String::new(), push: false })), "one commit, named by the daemon for what it did");
    assert!(rig.exists(cx, "shipped"), "it says it's working on it");

    // a conflict: said, and one click hands it to the agent.
    rig.feed(cx, vec![UiEvent::Answer { tag: "ship", result: Err("Conflicts in src/login.rs. Nothing was changed.".into()) }]);
    rig.click(cx, "shipped-agent");
    match rig.asked().iter().find(|c| matches!(c, Cmd::Send { .. })) {
        Some(Cmd::Send { session, text, .. }) => assert!(*session == a.id && text.contains("src/login.rs") && text.contains("rebase")),
        other => panic!("{other:?}"),
    }

    // a pull request, from the palette's command too.
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("ship.pr", &serde_json::json!({"draft": true}), window, cx))).unwrap().unwrap();
    assert!(matches!(shipped(&mut rig), Some((_, tessel_proto::ShipStep::PullRequest { draft: true, title, .. })) if title.is_empty()), "the daemon names it from the work");
    rig.feed(cx, vec![UiEvent::Answer { tag: "ship", result: Ok(Response::Shipped { said: "Opened a pull request into main.".into(), url: Some("https://github.com/o/r/pull/7".into()) }) }]);
    assert!(rig.exists(cx, "shipped-open"), "with its link");
}

#[gpui_kit::test]
fn a_turns_changes_can_be_taken_back_and_that_undone(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    let it = |id: &str, seq: u64, body: ItemBody| Item { id: ItemId::from(id), parent: None, seq, order: seq, created_ms: 0, body };
    let turn = ItemBody::Turn { started_ms: 0, finished_ms: 1, duration_ms: None, cost_usd: None, model: None, fast: false, usage: None, files: vec![] };
    rig.feed(cx, vec![snapshot_of(a.clone(), vec![it("u1", 1, ItemBody::User { text: "hi".into(), attachments: vec![] }), it("turn/2", 2, turn)], vec![])]);
    rig.asked();
    rig.click(cx, "turn-turn/2-more");
    rig.click(cx, "turn-rewind");
    let rewind = |rig: &mut Rig| {
        rig.asked().into_iter().find_map(|c| match c {
            Cmd::Ask { tag: "rewind", req: tessel_proto::Request::Rewind { session, turn } } => Some((session, turn)),
            _ => None,
        })
    };
    assert_eq!(rewind(&mut rig), Some((a.id, Some(ItemId::from("turn/2")))));
    rig.feed(cx, vec![UiEvent::Answer { tag: "rewind", result: Ok(Response::Shipped { said: "The files are back as they were before that turn.".into(), url: None }) }]);
    rig.click(cx, "shipped-undo");
    assert_eq!(rewind(&mut rig), Some((a.id, None)), "and going back is undone");
}

#[gpui_kit::test]
fn a_usage_limit_shows_beside_the_message_box_once_its_close(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a, vec![]);
    assert!(!rig.exists(cx, "usage"), "nothing heard yet: nothing shown");
    let w = |name: &str, used: f64, status: &str| tessel_proto::UsageWindow { name: name.into(), used, resets_at: Some(1_800_000_000), status: status.into() };
    rig.feed(cx, vec![UiEvent::Usage(vec![w("five_hour", 0.42, "allowed"), w("seven_day", 0.79, "allowed_warning")], None)]);
    assert!(!rig.exists(cx, "usage"), "plenty left: the sidebar and the context ring have it");
    rig.feed(cx, vec![UiEvent::Usage(vec![w("five_hour", 0.42, "allowed"), w("seven_day", 0.8, "allowed_warning")], None)]);
    assert!(rig.exists(cx, "usage"));
    rig.feed(cx, vec![UiEvent::Usage(vec![w("five_hour", 0.42, "rejected"), w("seven_day", 0.3, "allowed")], None)]);
    assert!(rig.exists(cx, "usage"), "limited");
    let mut waits = session(1, "Fix login", RunState::Idle, None);
    waits.waiting = Some(tessel_proto::LimitWait { until_ms: 1_800_000_000_000, carries_on: true });
    rig.feed(cx, vec![UiEvent::Session(waits)]);
    assert!(rig.exists(cx, "limit-wait") && !rig.exists(cx, "usage"), "said once");
    assert_eq!(crate::shell::composer::usage_name("five_hour"), "5-hour limit");
    assert_eq!(crate::shell::composer::usage_name("seven_day_opus"), "Weekly Opus limit");
    assert_eq!(crate::shell::composer::usage_name("monthly_cap"), "Monthly cap");
}

#[gpui_kit::test]
fn a_new_session_can_start_with_a_picture_and_says_its_starting_until_it_has(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.feed(cx, vec![UiEvent::Connected, UiEvent::Sessions(vec![session(1, "Fix login", RunState::Idle, None)])]);
    rig.press(cx, "cmd-n");
    rig.click(cx, "new-prompt");
    rig.typed(cx, "make it look like this");
    let pasted = ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, vec![9, 9]));
    let took = cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.paste(&pasted, window, cx))).unwrap();
    rig.settle(cx);
    assert!(took && rig.exists(cx, ("detach", 0usize)), "the picture shows in the new session's box");
    rig.asked();
    rig.click(cx, "create");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Create { prompt, attachments, .. }] if prompt == "make it look like this" && attachments.len() == 1));
    let label = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.creating.is_some());
    assert!(label(&rig, cx), "it says it's being made");
    assert!(rig.exists(cx, ("detach", 0usize)), "and keeps what's in the box until it is");
    rig.feed(cx, vec![UiEvent::Created]);
    assert!(!label(&rig, cx) && rig.shell.read_with(cx, |s, _| s.attachments.is_empty()), "made: the box is emptied");
}

#[gpui_kit::test]
fn the_processes_pane_shows_what_agents_left_and_stops_it_when_sure(cx: &mut TestAppContext) {
    use tessel_proto::procs::{AgentProcess, ProcessKind};
    let a = session(1, "Fix login", RunState::Idle, None);
    let dir = layout_dir("procs");
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    rig.layout(cx, r#"{"root": {"type": "panes", "w": "full", "h": "full", "layout": {"split": "row", "children": [
        {"module": "conversation"}, {"module": "processes"}
    ]}}}"#);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::Processes, .. })), "a visible pane asks");
    let server = AgentProcess { pid: 4242, ppid: 1, session: Some(a.id), name: "node".into(), command: "node astro dev".into(), kind: ProcessKind::Command, age_secs: 3600, rss_bytes: 300 << 20, cpu: 1.0, ports: vec![41042], children: 2, left_behind: true };
    let watcher = AgentProcess { pid: 4343, name: "esbuild".into(), ports: vec![], ..server.clone() };
    let browser = AgentProcess { pid: 5151, name: "Google Chrome".into(), kind: ProcessKind::Browser, left_behind: false, children: 13, ports: vec![], ..server.clone() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "procs.list", result: Ok(Response::Processes { procs: vec![server.clone(), browser.clone()] }) }]);
    assert!(rig.exists(cx, "proc-4242") && rig.exists(cx, "proc-5151"));
    rig.asked();
    rig.click(cx, "proc-4242-stop");
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::ProcessStop { .. }, .. })), "a first click only asks");
    rig.click(cx, "proc-4242-stop");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::ProcessStop { pid: 4242, force: false }, .. })));
    // all that were left behind, at once: the browser its agent still uses stays.
    assert!(!rig.exists(cx, "procs-stop-left"), "one is stopped from its own row");
    rig.feed(cx, vec![UiEvent::Answer { tag: "procs.list", result: Ok(Response::Processes { procs: vec![server, watcher, browser] }) }]);
    rig.click(cx, "procs-stop-left");
    rig.click(cx, "procs-stop-left");
    let stops: Vec<i32> = rig.asked().iter().filter_map(|c| match c {
        Cmd::Ask { req: tessel_proto::Request::ProcessStop { pid, .. }, .. } => Some(*pid),
        _ => None,
    }).collect();
    assert_eq!(stops, [4242, 4343]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_subagent_asked_a_whole_script_is_one_line_in_the_sidebar() {
    assert_eq!(crate::shell::one_line("python3 -I - <<'EOF'\np='install/install.sh'\ns=open(p)"), "python3 -I - <<'EOF' …");
    assert_eq!(crate::shell::one_line("  start   the dev server "), "start the dev server");
}

#[gpui_kit::test]
fn a_dev_box_is_picked_and_added_from_settings(cx: &mut TestAppContext) {
    use tessel_remote::hosts::{Host, Hosts, Transport};
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Idle, None), vec![]);
    let home = rig.shell.read_with(cx, |s, _| s.hosts.home.clone());
    let mut list = Hosts::default();
    let mut devbox = Host::new("Dev box", "seb@devbox");
    devbox.address = Some("devbox:7731".into());
    devbox.fingerprint = Some("SHA256:abc".into());
    devbox.transport = Transport::Quic;
    list.add(devbox);
    list.save(&home).unwrap();
    rig.shell.update(cx, |s, cx| {
        s.hosts_reload();
        s.settings_section = "hosts";
        s.open_settings(cx);
    });
    rig.settle(cx);
    assert!(rig.exists(cx, "host-row-mac") && rig.exists(cx, "host-row-dev-box"), "this mac and the dev box are listed");
    rig.asked();
    rig.click(cx, "host-row-dev-box");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Host(Some(id))] if id == "dev-box"), "showing it connects to it");
    assert_eq!(Hosts::load(&home).current.as_deref(), Some("dev-box"), "and it's remembered");
    assert!(rig.shell.read_with(cx, |s, _| s.model.sessions.is_empty()), "this mac's chats aren't the dev box's");
    rig.feed(cx, vec![UiEvent::On { host: Some("dev-box".into()), via: "quic, 4 ms".into() }, UiEvent::Connected, UiEvent::Sessions(vec![session(9, "On the box", RunState::Idle, None)])]);
    assert!(rig.exists(cx, sid(9).0), "its own chats");
    rig.asked();
    rig.click(cx, "host-row-mac");
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Host(None))), "and back: {asked:?}");
    // adding one: the form, then setting it up.
    rig.shell.update(cx, |s, cx| s.add_host_open(cx));
    rig.settle(cx);
    assert!(rig.exists(cx, "host-form-ssh"), "the add form asks how ssh reaches it");
}

#[gpui_kit::test]
fn how_sandboxes_are_reached_is_set_in_settings(cx: &mut TestAppContext) {
    use tessel_remote::net::{Net, Relay, Via};
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Idle, None), vec![]);
    let home = rig.shell.read_with(cx, |s, _| s.hosts.home.clone());
    rig.shell.update(cx, |s, cx| {
        s.settings_section = "hosts";
        s.open_settings(cx);
    });
    rig.settle(cx);
    assert!(!rig.exists(cx, "net-via-auto"), "out of the way until asked for");
    rig.click(cx, "net-advanced");
    assert!(rig.exists(cx, "net-via-auto") && rig.exists(cx, "net-relay-n0"), "auto, by iroh's relays, unless asked otherwise");
    // what picking WebSockets does (the segments are below the fold in a test window).
    let ws = rig.shell.update(cx, |s, _| {
        s.hosts.net.via = Via::Ws;
        s.hosts.net.save(&s.hosts.home).map(|_| s.hosts.net.clone())
    });
    assert_eq!(Net::load(&home).via, Via::Ws, "{ws:?}");
    rig.shell.update(cx, |s, cx| {
        s.hosts_reload();
        cx.notify();
    });
    rig.settle(cx);
    assert!(!rig.exists(cx, "net-relay-n0"), "websockets have no relay to choose");
    assert!(Net { relay: Relay::None, lookup: false, ..Net::default() }.check().is_err());
}

#[gpui_kit::test]
fn a_chat_you_just_left_is_back_at_once_and_one_pointed_at_loads_ahead(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let b = session(2, "Split the auth module", RunState::Idle, None);
    let c = session(3, "Write the docs", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.feed(cx, vec![UiEvent::Sessions(vec![a.clone(), b.clone(), c.clone()])]);
    let open = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| (s.model.open.as_ref().map(|o| o.id), s.awaiting));

    rig.shell.update(cx, |s, cx| s.open(b.id, cx));
    let asked = rig.asked();
    // open comes first: told to follow only `a` before it, the daemon would drop `b` and send all of it again.
    let at = |want: &dyn Fn(&Cmd) -> bool| asked.iter().position(want);
    assert!(at(&|c| matches!(c, Cmd::Open(Some(id)) if *id == b.id)) < at(&|c| matches!(c, Cmd::Follow(extra) if extra.contains(&a.id))), "{asked:?}");
    rig.feed(cx, vec![snapshot(b.clone(), vec![])]);
    assert_eq!(open(&rig, cx), (Some(b.id), None));

    // back to `a`: it's still loaded, so it shows with nothing to wait for.
    rig.shell.update(cx, |s, cx| s.open(a.id, cx));
    assert_eq!(open(&rig, cx), (Some(a.id), None), "no wait for the daemon");
    rig.asked();

    // pointing at `c` for a moment follows it; its copy waits aside, and opening it is instant.
    rig.shell.update(cx, |s, _| {
        s.keep_warm(c.id);
        s.sync_follow();
    });
    assert!(rig.asked().iter().any(|cmd| matches!(cmd, Cmd::Follow(extra) if extra.contains(&c.id))));
    rig.feed(cx, vec![snapshot(c.clone(), vec![])]);
    assert_eq!(open(&rig, cx), (Some(a.id), None), "a chat loaded ahead doesn't take the pane");
    rig.shell.update(cx, |s, cx| s.open(c.id, cx));
    assert_eq!(open(&rig, cx), (Some(c.id), None));
}

#[gpui_kit::test]
fn a_long_lived_claude_token_can_be_pasted_for_a_box(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.setup_flow_bring("box".into(), window, cx))).unwrap();
    rig.settle(cx);
    let state = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.hosts.flow.as_ref().map(|f| (format!("{:?}", f.sign_in), f.carry.claude_token.clone())));

    rig.click(cx, "flow-paste-token");
    assert!(rig.exists(cx, "flow-token"), "a field for it");
    rig.typed(cx, "hello");
    rig.click(cx, "flow-token-go");
    let (said, token) = state(&rig, cx).unwrap();
    assert!(said.starts_with("Failed") && token.is_none(), "not a token: {said}");

    rig.click(cx, "flow-paste-token");
    let t = format!("sk-ant-oat01-{}", "x".repeat(40));
    rig.typed(cx, &t);
    rig.click(cx, "flow-token-go");
    assert_eq!(state(&rig, cx), Some(("Pasted".to_owned(), Some(t))));
}

#[gpui_kit::test]
fn a_new_host_asks_for_a_claude_sign_in_that_can_be_skipped(cx: &mut TestAppContext) {
    use crate::shell::setup_flow::{SignIn, Step};
    let mut rig = Rig::new(cx);
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.setup_flow_new(window, cx))).unwrap();
    rig.settle(cx);
    let state = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.hosts.flow.as_ref().map(|f| f.sign_in.clone()));
    rig.shell.update(cx, |s, cx| {
        if let Some(f) = s.hosts.flow.as_mut() {
            f.step = Step::Bring;
        }
        cx.notify();
    });
    rig.settle(cx);
    assert_eq!(state(&rig, cx), Some(SignIn::Needed), "a new host has no sign-in yet");
    rig.click(cx, "flow-skip-sign-in");
    assert_eq!(state(&rig, cx), Some(SignIn::Later));
    assert!(!rig.exists(cx, "flow-skip-sign-in") && rig.exists(cx, "flow-paste-token"), "it can still be done");
}

#[gpui_kit::test]
fn an_open_file_pops_out_into_a_pane_of_its_own_and_the_tree_keeps_its_height(cx: &mut TestAppContext) {
    let ui = layout_dir("pop-out").join("ui.json");
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, idle.clone(), vec![], Launch { ui: Some(ui), ..Launch::default() });
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    let files = exec(&mut rig, cx, "pane.split", serde_json::json!({"pane": "conversation", "dir": "right"})).unwrap();
    exec(&mut rig, cx, "pane.show", serde_json::json!({"pane": files["pane"], "module": "files"})).unwrap();
    rig.settle(cx);
    let dir = |name: &str, is_dir: bool| DirEntry { name: name.into(), is_dir, size: 10 };
    let file = FileContent { path: "a.rs".into(), text: Some("fn a() {}\n".into()), binary: false, truncated: false, size: 10 };
    rig.feed(cx, vec![UiEvent::Dir { session: idle.id, path: String::new(), entries: vec![dir("a.rs", false)] }]);
    rig.click(cx, eid("file-a.rs"));
    rig.feed(cx, vec![UiEvent::File { session: idle.id, file }]);
    assert!(rig.exists(cx, "files-split"), "the tree and the file, with a line to drag between them");
    assert!(rig.exists(cx, "file-pop-out"));

    rig.click(cx, "file-pop-out");
    rig.settle(cx);
    let modules: Vec<_> = rig.shell.read_with(cx, |s, _| s.ui.panes().iter().filter_map(|p| p.module).collect());
    assert!(modules.contains(&crate::ui::Module::Editor) && modules.contains(&crate::ui::Module::Files), "{modules:?}");
    assert!(rig.exists(cx, "file-editor"), "the file shows in its pane");
    assert!(!rig.exists(cx, "files-split") && !rig.exists(cx, "file-pop-out"), "and no longer under the tree");
}


#[test]
fn a_session_whose_subagents_still_run_shows_as_working() {
    let p = crate::theme::Palette::dark();
    let mut s = session(1, "Review the prs", RunState::Idle, Some(AttentionReason::Finished));
    assert!(matches!(crate::shell::state_mark(&s, &p), crate::shell::Mark::Check(_)));
    s.tasks = vec![tessel_proto::TaskSummary { id: "t1".into(), description: "Diff the tree".into(), background: false, item: None }];
    assert!(matches!(crate::shell::state_mark(&s, &p), crate::shell::Mark::Working(_)), "its subagents are still at it");
    s.tasks.clear();
    s.background_tasks = 1;
    assert!(matches!(crate::shell::state_mark(&s, &p), crate::shell::Mark::Working(_)), "and so is a command left running");
}

#[gpui_kit::test]
fn a_deleted_chat_waits_in_recently_deleted_to_be_brought_back_or_deleted_for_good(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    assert!(!rig.exists(cx, "nav-deleted"), "nothing deleted, nothing shown");
    let gone = |n: u128, goal: &str| tessel_proto::DeletedSession {
        id: sid(n), goal: goal.into(), cwd: format!("/work/api-{n}"), worktree: None, created_ms: 1, deleted_ms: 1, workspace_removed: false, kept_work: n == 2,
    };
    rig.feed(cx, vec![UiEvent::Answer { tag: "deleted.list", result: Ok(tessel_proto::Response::Deleted { sessions: vec![gone(2, "Old idea"), gone(3, "Scratch")] }) }]);
    assert!(rig.exists(cx, "nav-deleted"));
    rig.click(cx, "nav-deleted-open");
    assert!(rig.exists(cx, eid(format!("deleted-{}", sid(2)))));

    rig.asked();
    rig.click(cx, eid(format!("deleted-{}-purge", sid(3))));
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::SessionPurge { .. }, .. })), "one click isn't enough to lose it");
    rig.click(cx, eid(format!("deleted-{}-purge", sid(3))));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::SessionPurge { session }, .. } if *session == sid(3))));

    rig.click(cx, eid(format!("deleted-{}-restore", sid(2))));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::SessionRestore { session }, .. } if *session == sid(2))));
    let back = session(2, "Old idea", RunState::Idle, None);
    rig.feed(cx, vec![UiEvent::Answer { tag: "deleted.restore", result: Ok(tessel_proto::Response::Session { summary: back }) }]);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Open(Some(id)) if *id == sid(2))), "and it opens, back where it was");
    assert!(rig.exists(cx, sid(2).0));
}

fn archive_asks(rig: &mut Rig) -> Vec<(SessionId, bool)> {
    rig.asked().into_iter().filter_map(|c| if let Cmd::Ask { req: tessel_proto::Request::SessionArchive { session, on, .. }, .. } = c { Some((session, on)) } else { None }).collect()
}

#[gpui_kit::test]
fn an_archived_chat_leaves_the_list_and_can_be_found_opened_and_restored(cx: &mut TestAppContext) {
    let mut rig = notify_rig(cx, Some(Default::default()));
    let a = session(1, "Fix login", RunState::Idle, None);
    let b = SessionSummary { cwd: a.cwd.clone(), ..session(2, "Write tests", RunState::Idle, Some(AttentionReason::Finished)) };
    rig.feed(cx, vec![UiEvent::Sessions(vec![a.clone(), b.clone()])]);
    assert!(!rig.exists(cx, "nav-archived"), "nothing archived, nothing shown");
    rig.asked();
    let run = |rig: &Rig, cx: &mut TestAppContext, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("session.archive", &args, window, cx))).unwrap();
    run(&rig, cx, serde_json::json!({})).unwrap();
    assert_eq!(archive_asks(&mut rig), [(a.id, true)]);

    let put_by = |s: &SessionSummary, at| SessionSummary { archived_ms: Some(at), attention: None, ..s.clone() };
    rig.feed(cx, vec![UiEvent::Session(put_by(&a, 5))]);
    assert!(rig.opened().iter().any(|c| matches!(c, Cmd::Open(Some(id)) if *id == b.id)), "the tab beside it opens");
    let tab = eid(format!("tab-{}", a.id));
    assert!(rig.exists(cx, b.id.0) && rig.exists(cx, "nav-archived"));
    rig.shell.read_with(cx, |s, _| {
        assert_eq!((s.model.sessions.len(), s.model.archived.len()), (1, 1));
        assert!(s.palette_items().iter().any(|i| i.title == "Fix login"), "search still finds it");
    });

    rig.click(cx, "nav-archived-open");
    rig.click(cx, eid(format!("archived-{}", a.id)));
    assert!(rig.opened().iter().any(|c| matches!(c, Cmd::Open(Some(id)) if *id == a.id)), "it can be read without restoring it");
    rig.feed(cx, vec![UiEvent::Snapshot(Box::new(SessionSnapshot { summary: put_by(&a, 5), items: vec![], has_more: false, pending: vec![] }))]);
    assert!(rig.exists(cx, "archived-chat"));
    assert_eq!(rig.shell.read_with(cx, |s, _| s.composer_hint.get()), "Send a message to restore this chat");
    rig.click(cx, "archived-chat-restore");
    assert_eq!(archive_asks(&mut rig), [(a.id, false)]);
    rig.feed(cx, vec![UiEvent::Answer { tag: "archive.off", result: Ok(tessel_proto::Response::Session { summary: a.clone() }) }]);
    assert!(!rig.exists(cx, "nav-archived") && !rig.exists(cx, "archived-chat"));
    assert!(rig.exists(cx, tab), "back beside the others");
    rig.shell.read_with(cx, |s, _| assert_eq!((s.model.sessions.len(), s.model.archived.len()), (2, 0)));
}

#[gpui_kit::test]
fn a_chat_that_works_cannot_be_archived_and_neither_can_any_on_an_older_daemon(cx: &mut TestAppContext) {
    let mut rig = notify_rig(cx, Some(Default::default()));
    let run = |rig: &Rig, cx: &mut TestAppContext| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("session.archive", &serde_json::json!({}), window, cx))).unwrap();
    assert!(run(&rig, cx).unwrap_err().contains("still working"));
    let row = sid(1);
    cx.update_window(rig.window, |_, window, cx| window.hover(row.0, cx)).unwrap();
    rig.click(cx, eid(format!("session-{row}-more")));
    rig.click(cx, eid(format!("session-{row}-archive")));
    assert!(archive_asks(&mut rig).is_empty(), "dimmed, it does nothing");

    rig.feed(cx, vec![UiEvent::Session(session(1, "Fix login", RunState::Idle, None))]);
    rig.click(cx, eid(format!("session-{row}-archive")));
    assert_eq!(archive_asks(&mut rig), [(row, true)]);
    rig.feed(cx, vec![UiEvent::Answer { tag: "archive.on", result: Err("this chat still has a command running".into()) }]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.error.clone()).as_deref(), Some("Couldn't archive it: this chat still has a command running."));

    rig.feed(cx, vec![UiEvent::DaemonSettings(tessel_proto::DaemonSettings { notify: None, projects: None, ..Default::default() })]);
    assert!(run(&rig, cx).unwrap_err().contains("restart"));
}

#[gpui_kit::test]
fn typing_what_a_workflow_does_offers_it_and_its_form_runs_it(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let w = tessel_proto::Workflow {
        id: "study-guide".into(),
        name: "Study guide".into(),
        say: vec!["study guide".into()],
        inputs: vec![
            tessel_proto::Input { id: "course".into(), label: "Class".into(), kind: tessel_proto::InputKind::Select, optional: false, options: Some(tessel_proto::Options::Tool { server: "canvas".into(), tool: "list_courses".into(), args: serde_json::Value::Null, label: None, value: None, keep_secs: None }), placeholder: None, default: None },
            tessel_proto::Input { id: "exam".into(), label: "Exam".into(), kind: tessel_proto::InputKind::Select, optional: false, options: Some(tessel_proto::Options::Tool { server: "canvas".into(), tool: "list_assignments".into(), args: serde_json::json!({"course_id": "{{course}}"}), label: None, value: None, keep_secs: None }), placeholder: None, default: None },
            tessel_proto::Input { id: "focus".into(), label: "Focus".into(), kind: tessel_proto::InputKind::Text, optional: true, options: None, placeholder: None, default: None },
        ],
        steps: vec![tessel_proto::Step { id: "step1".into(), name: "Write it".into(), does: tessel_proto::StepDoes::Prompt("Write it".into()), fresh: false, doc: true, model: None, effort: None, repo: None, spec: None, by: None, with: Default::default(), enough: None }],
        ..Default::default()
    };
    rig.feed(cx, vec![UiEvent::Answer { tag: "workflows", result: Ok(tessel_proto::Response::Workflows { workflows: vec![w] }) }]);
    assert!(rig.exists(cx, "workflow-card-study-guide"), "it's offered on the new-session screen");
    assert!(!rig.exists(cx, "workflow-chip"));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.new_prompt.update(cx, |p, cx| p.set_value("create me a study guide", window, cx)))).unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, "workflow-chip"), "what you typed is a workflow");
    rig.asked();
    rig.click(cx, "workflow-chip");
    assert!(rig.exists(cx, "workflow-sheet"));
    let asked = rig.asked();
    assert!(matches!(asked.as_slice(), [Cmd::WorkflowOptions { input, .. }] if input == "course"), "only the class loads; the exam waits for it: {asked:?}");
    assert!(rig.exists(cx, "wf-loading-course"));

    let choice = |v: &str, l: &str| tessel_proto::Choice { value: v.into(), label: l.into(), note: None };
    rig.feed(cx, vec![UiEvent::Choices { workflow: "study-guide".into(), input: "course".into(), result: Ok(vec![choice("42", "Calc II"), choice("7", "Physics")]) }]);
    rig.click(cx, "wf-choice-course-0");
    let asked = rig.asked();
    assert!(matches!(asked.as_slice(), [Cmd::WorkflowOptions { input, picked, .. }] if input == "exam" && picked["course"].label == "Calc II"), "{asked:?}");
    rig.feed(cx, vec![UiEvent::Choices { workflow: "study-guide".into(), input: "exam".into(), result: Ok(vec![choice("9", "Midterm 2"), choice("12", "Final")]) }]);
    rig.click(cx, "workflow-run");
    assert!(rig.asked().is_empty(), "the exam is still needed");
    rig.click(cx, "wf-choice-exam-0");
    rig.click(cx, "workflow-run");
    let asked = rig.asked();
    assert!(
        matches!(asked.as_slice(), [Cmd::Ask { req: tessel_proto::Request::WorkflowRun { workflow, picked, .. }, .. }] if workflow == "study-guide" && picked["exam"].label == "Midterm 2" && picked["course"].value == serde_json::json!("42") && !picked.contains_key("focus")),
        "{asked:?}"
    );
    let run = session(9, "Study guide · Midterm 2", RunState::Working, None);
    rig.feed(cx, vec![UiEvent::Answer { tag: "workflow.run", result: Ok(tessel_proto::Response::Session { summary: run }) }]);
    assert!(!rig.exists(cx, "workflow-sheet"), "the form goes");
    assert!(rig.opened().iter().any(|c| matches!(c, Cmd::Open(Some(id)) if *id == sid(9))), "and the run opens");
}

#[gpui_kit::test]
fn a_workflow_starts_with_its_usual_answer_or_the_only_one(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let field = |id: &str, default: Option<&str>| tessel_proto::Input {
        id: id.into(),
        label: id.into(),
        kind: tessel_proto::InputKind::Select,
        optional: false,
        options: Some(tessel_proto::Options::List { choices: vec![] }),
        placeholder: None,
        default: default.map(Into::into),
    };
    let w = tessel_proto::Workflow { id: "ship".into(), name: "Ship".into(), inputs: vec![field("where", Some("staging")), field("tag", None), field("who", None)], ..Default::default() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "workflows", result: Ok(Response::Workflows { workflows: vec![w] }) }]);
    rig.click(cx, "workflow-card-ship");
    let choices = |input: &str, all: &[&str]| UiEvent::Choices {
        workflow: "ship".into(),
        input: input.into(),
        result: Ok(all.iter().map(|v| tessel_proto::Choice { value: (*v).into(), label: (*v).into(), note: None }).collect()),
    };
    rig.feed(cx, vec![choices("where", &["production", "staging"]), choices("tag", &["v2"]), choices("who", &["Ana", "Sam"])]);
    let picked = rig.shell.read_with(cx, |s, _| s.wf_form.as_ref().unwrap().picked.iter().map(|(k, v)| (k.clone(), v.label.clone())).collect::<Vec<_>>());
    assert_eq!(picked, [("tag".to_owned(), "v2".to_owned()), ("where".to_owned(), "staging".to_owned())], "nothing is guessed when there's a choice to make");
}

#[gpui_kit::test]
fn an_agents_question_is_a_form_answered_in_one_go(cx: &mut TestAppContext) {
    let a = session(1, "Plan the trip", RunState::Working, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    let form = serde_json::json!({"k": "form", "id": "form", "p": {"title": "Where to?", "submit": "Go", "fields": [
        {"id": "city", "label": "City", "type": "select", "options": ["Lisbon", "Kyoto"]},
        {"id": "extras", "label": "Extras", "type": "multiselect", "options": ["food", "art"], "optional": true},
        {"id": "note", "label": "Anything else", "type": "text", "optional": true}
    ]}});
    let item = Item { id: ItemId::from("surface/ask-1"), parent: None, seq: 2, order: 2, created_ms: 0, body: ItemBody::Surface { surface: "ask-1".into(), node: form, region: "inline".into() } };
    rig.feed(cx, vec![UiEvent::Item { session: a.id, item }]);
    rig.settle(cx);
    assert!(rig.exists(cx, "surface-ask-1-city-1"));
    assert!(rig.exists(cx, "surface-ask-1-note"), "a text field to type in");
    rig.asked();
    rig.click(cx, "surface-ask-1-submit");
    assert!(rig.asked().is_empty(), "the city is still needed");
    rig.click(cx, "surface-ask-1-city-1");
    rig.click(cx, "surface-ask-1-extras-0");
    rig.click(cx, "surface-ask-1-extras-1");
    rig.click(cx, "surface-ask-1-extras-0");
    rig.click(cx, "surface-ask-1-submit");
    let asked = rig.asked();
    assert!(
        matches!(asked.as_slice(), [Cmd::AskAnswer { surface, answers, .. }] if surface == "ask-1" && *answers == serde_json::json!({"city": "Kyoto", "extras": ["art"]})),
        "{asked:?}"
    );
}

#[gpui_kit::test]
fn a_runs_steps_show_above_its_chat_and_its_doc_opens_when_it_lands(cx: &mut TestAppContext) {
    use tessel_proto::{Run, RunStep, StepState};
    let ui = layout_dir("run-doc").join("ui.json");
    let mut a = session(1, "Study guide · Midterm", RunState::Working, None);
    a.cwd = "/runs/guide".into();
    let step = |name: &str, state: StepState| RunStep { name: name.into(), state, started_ms: Some(1), finished_ms: None, session: Some(sid(1)), cost_usd: 0.0 };
    a.run = Some(Run { workflow: "study-guide".into(), name: "Study guide".into(), icon: None, steps: vec![step("Gather", StepState::Done), step("Questions", StepState::Asking), step("Write", StepState::Waiting)], at: 1, doc: None, started_ms: 1, finished_ms: None, failed: None, head: Some(sid(1)), caller: None, chain: Vec::new() });
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(ui), ..Launch::default() });
    assert!(rig.exists(cx, "run-strip"));
    for n in 0..3 {
        assert!(rig.exists(cx, format!("run-step-{n}")), "step {n}");
    }
    assert!(!rig.exists(cx, "run-open-doc"));

    let mut done = a.clone();
    if let Some(r) = done.run.as_mut() {
        r.steps.iter_mut().for_each(|s| s.state = StepState::Done);
        r.at = 3;
        r.finished_ms = Some(9);
        r.doc = Some("/runs/guide/study-guide.md".into());
    }
    rig.asked();
    rig.feed(cx, vec![UiEvent::Session(done)]);
    rig.settle(cx);
    let shown: Vec<_> = rig.shell.read_with(cx, |s, _| s.ui.panes().iter().filter_map(|p| p.module).collect());
    assert!(shown.contains(&crate::ui::Module::Doc), "the doc comes up by itself: {shown:?}");
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Ask { tag: "doc.read", req: tessel_proto::Request::FsRead { path, .. } } if path == "study-guide.md")), "{asked:?}");
    let file = tessel_proto::FileContent { path: "study-guide.md".into(), text: Some("# Limits\n\nThe guide.".into()), binary: false, truncated: false, size: 20 };
    rig.feed(cx, vec![UiEvent::Answer { tag: "doc.read", result: Ok(tessel_proto::Response::File { file }) }]);
    assert!(rig.exists(cx, "file-document"), "rendered");
    assert!(rig.exists(cx, "doc-save"));
    assert!(rig.exists(cx, "run-open-doc"));
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-artifacts");
    assert!(rig.exists(cx, "artifact-study-guide.md"), "and it's among what the agent made");
}

#[gpui_kit::test]
fn a_chat_becomes_a_workflow_and_one_can_be_described(cx: &mut TestAppContext) {
    let a = session(1, "Study guide for calc", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.asked();
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("workflow.from_chat", &serde_json::json!({}), window, cx))).unwrap().unwrap();
    let asked = rig.asked();
    assert!(
        matches!(asked.as_slice(), [Cmd::Fork { session, workspace: false, send: Some(text), .. }] if *session == a.id && text.contains("tessel_workflow_save")),
        "the chat is carried on with the ask to make it a workflow: {asked:?}"
    );

    rig.feed(cx, vec![UiEvent::Answer { tag: "workflows", result: Ok(tessel_proto::Response::Workflows { workflows: vec![] }) }]);
    rig.shell.update(cx, |s, cx| s.show_new_session(cx));
    rig.settle(cx);
    rig.click(cx, "workflow-card-new");
    assert!(rig.exists(cx, "authoring-chip"));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.new_prompt.update(cx, |p, cx| p.set_value("weekly report from my commits", window, cx)))).unwrap();
    rig.asked();
    rig.click(cx, "create");
    let asked = rig.asked();
    assert!(
        matches!(asked.as_slice(), [Cmd::Create { prompt, worktree: false, .. }] if prompt.starts_with("Make me a tessel workflow") && prompt.contains("weekly report from my commits") && prompt.contains("A tessel workflow is a YAML file")),
        "{asked:?}"
    );
    assert!(!rig.exists(cx, "authoring-chip"), "once asked, it's an ordinary chat");
}

#[gpui_kit::test]
fn the_interface_is_set_in_allo_unless_you_choose_otherwise(cx: &mut TestAppContext) {
    let ui = layout_dir("font").join("ui.json");
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, idle, vec![], Launch { ui: Some(ui.clone()), ..Launch::default() });
    assert_eq!(crate::theme::ui_font(None), Some("Allo Rounded"));
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, font: &str| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("theme.font", &serde_json::json!({"font": font}), window, cx))).unwrap().unwrap();
    exec(&mut rig, cx, "system");
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&ui).unwrap()).unwrap();
    assert_eq!(saved["theme"]["font"], "system");
    assert_eq!(crate::theme::ui_font(Some("system")), None, "the Mac's own");
    exec(&mut rig, cx, "Allo Rounded");
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&ui).unwrap()).unwrap();
    assert!(saved["theme"].get("font").is_none(), "the default isn't written down");
}

#[test]
fn a_command_is_shown_without_the_cd_into_its_own_folder() {
    assert_eq!(crate::shell::without_cd("cd /home/u/ws/orchard && pnpm test"), "pnpm test");
    assert_eq!(crate::shell::without_cd("Running cd /tmp/x && git status"), "Running git status");
    assert_eq!(crate::shell::without_cd("cd my dir && ls"), "cd my dir && ls", "a cd it can't read is left alone");
    assert_eq!(crate::shell::without_cd("echo hi"), "echo hi");
}

#[gpui_kit::test]
fn the_agents_work_between_messages_folds_into_one_line(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    let tool = |id: &str, n: u64, cmd: &str| Item { id: ItemId::from(id), parent: None, seq: n, order: n, created_ms: 0, body: ItemBody::Tool { tool: "Bash".into(), input: serde_json::json!({"command": cmd}), status: ToolStatus::Ok, output: Some("ok".into()), started_ms: None, finished_ms: None } };
    let think = Item { id: ItemId::from("th"), parent: None, seq: 3, order: 3, created_ms: 0, body: ItemBody::Thinking { text: "hm".into(), streaming: false } };
    let text = Item { id: ItemId::from("tx"), parent: None, seq: 6, order: 6, created_ms: 0, body: ItemBody::Text { text: "done".into(), streaming: false } };
    let items = vec![tool("t1", 2, "cd /work/api-1 && ls"), think, tool("t2", 4, "pnpm test"), tool("t3", 5, "git status"), text];
    rig.feed(cx, vec![snapshot_of(a.clone(), items, vec![])]);
    rig.settle(cx);
    assert!(rig.exists(cx, "work-t1"), "one line for the run");
    assert!(!rig.exists(cx, "tool-t2"), "its steps folded away");
    rig.click(cx, "work-t1");
    rig.settle(cx);
    assert!(rig.exists(cx, "tool-t2"), "and there on a click");
}

fn long_turn(done: bool) -> Vec<Item> {
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("q{k}").as_str()), parent: None, seq: k, order: k, created_ms: k * 1000, body };
    let ran = |tool: &str, input: serde_json::Value| ItemBody::Tool { tool: tool.into(), input, status: ToolStatus::Ok, output: Some("one\ntwo".into()), started_ms: None, finished_ms: None };
    let says = |text: &str| ItemBody::Text { text: text.into(), streaming: false };
    let mut items = vec![
        item(1, ItemBody::User { text: "what can we block at the edge".into(), attachments: vec![] }),
        item(2, says("Looking at the config.")),
        item(3, ran("Read", serde_json::json!({"file_path": "/w/edge.cfg"}))),
        item(4, says("Nothing acts on it yet.")),
        item(5, ran("Edit", serde_json::json!({"file_path": "/w/edge.cfg", "old_string": "a", "new_string": "b"}))),
        item(6, ran("Bash", serde_json::json!({"command": "haproxy -c", "description": "check it parses"}))),
    ];
    if done {
        items.push(item(7, says("By address, with three lines.")));
        items.push(item(8, ItemBody::Turn { started_ms: 1000, finished_ms: 9000, duration_ms: Some(8000), cost_usd: None, model: None, fast: false, usage: None, files: vec![] }));
    }
    items
}

#[gpui_kit::test]
fn a_finished_turn_is_its_answer_and_one_line_for_the_rest(cx: &mut TestAppContext) {
    let a = session(1, "Edge", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.feed(cx, vec![snapshot_of(a.clone(), long_turn(false), vec![])]);
    rig.settle(cx);
    assert!(rig.exists(cx, "tool-q3") && rig.exists(cx, "work-q5") && !rig.exists(cx, "tool-q5"), "while it works, only steps in a row fold");
    rig.feed(cx, vec![snapshot_of(a, long_turn(true), vec![])]);
    rig.settle(cx);
    assert!(rig.exists(cx, "work-q2") && !rig.exists(cx, "tool-q3") && !rig.exists(cx, "work-q5"), "then all of it is one line");
    rig.click(cx, "work-q2");
    assert!(rig.exists(cx, "tool-q3") && rig.exists(cx, "tool-q5"));
    assert!(!rig.exists(cx, "call-body-q5"));
    rig.click(cx, "tool-q5");
    assert!(rig.exists(cx, "call-body-q5"), "a step opens to what it changed");
    rig.click(cx, "work-q2");
    assert!(!rig.exists(cx, "tool-q3"));
}

fn drag_over(rig: &mut Rig, cx: &mut TestAppContext, id: &'static str) -> String {
    use gpui_kit::InputEvent as _;
    let b = cx.update_window(rig.window, |_, window, _| window.find(id).bounds()).unwrap();
    let (from, to) = (gpui_kit::point(b.left() + gpui_kit::px(15.), b.top() + gpui_kit::px(18.)), gpui_kit::point(b.right() - gpui_kit::px(8.), b.top() + gpui_kit::px(18.)));
    let events = [
        gpui_kit::MouseDownEvent { button: gpui_kit::MouseButton::Left, position: from, modifiers: Default::default(), click_count: 1, first_mouse: false }.to_platform_input(),
        gpui_kit::MouseMoveEvent { position: to, pressed_button: Some(gpui_kit::MouseButton::Left), modifiers: Default::default() }.to_platform_input(),
        gpui_kit::MouseUpEvent { button: gpui_kit::MouseButton::Left, position: to, modifiers: Default::default(), click_count: 1 }.to_platform_input(),
    ];
    for event in events {
        cx.update_window(rig.window, |_, window, cx| window.dispatch_event(event, cx)).unwrap();
        rig.settle(cx);
    }
    cx.update_window(rig.window, |_, window, cx| gpui_kit::base::TextSelection::selected_text(window, cx)).unwrap()
}

#[gpui_kit::test]
fn what_you_said_can_be_selected(cx: &mut TestAppContext) {
    let a = session(1, "Edge", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.feed(cx, vec![snapshot_of(a, long_turn(true), vec![])]);
    rig.settle(cx);
    assert_eq!(drag_over(&mut rig, cx, "bubble-q1"), "what can we block at the edge");
}

#[gpui_kit::test]
fn a_full_chat_says_so_once_and_sums_up_to_go_on(cx: &mut TestAppContext) {
    let a = session(1, "Edge", RunState::Errored, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("f{k}").as_str()), parent: None, seq: k, order: k, created_ms: k * 1000, body };
    let said = |k: u64, text: &str| item(k, ItemBody::User { text: text.into(), attachments: vec![] });
    let full = |k: u64| [item(k, ItemBody::Text { text: "Prompt is too long".into(), streaming: false }), item(k + 1, ItemBody::Notice { level: tessel_proto::NoticeLevel::Error, text: "Prompt is too long".into() })];
    let items: Vec<Item> = [said(1, "what's taking so long?")].into_iter().chain(full(2)).collect();
    rig.feed(cx, vec![snapshot_of(a.clone(), items.clone(), vec![])]);
    rig.settle(cx);
    assert!(rig.exists(cx, "failed-sum-up") && !rig.exists(cx, "failed-retry") && !rig.exists(cx, "failed-edit"), "nothing that can only fail again");
    assert!(!rig.exists(cx, "copy-f2"), "said once");
    rig.asked();
    rig.click(cx, "failed-sum-up");
    let sent: Vec<(String, bool)> = rig.asked().iter().filter_map(|c| if let Cmd::Send { text, queue, .. } = c { Some((text.clone(), *queue)) } else { None }).collect();
    assert_eq!(sent, [("/compact".to_owned(), false), ("what's taking so long?".to_owned(), true)]);
    let again: Vec<Item> = items.into_iter().chain([said(4, "/compact")]).chain(full(5)).collect();
    rig.feed(cx, vec![snapshot_of(a, again, vec![])]);
    rig.settle(cx);
    assert!(!rig.exists(cx, "bubble-f4"), "summing up isn't something you said");
    rig.asked();
    rig.click(cx, "failed-sum-up");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Send { text, queue: true, .. } if text == "what's taking so long?")));
}

fn a_bit_copies(rig: &mut Rig, cx: &mut TestAppContext, id: &'static str, all: &str) {
    use gpui_kit::InputEvent as _;
    let b = cx.update_window(rig.window, |_, window, _| window.find(id).bounds()).unwrap();
    let at = |x: f32| gpui_kit::point(b.left() + gpui_kit::px(x), b.top() + gpui_kit::px(18.));
    let press = gpui_kit::MouseDownEvent { button: gpui_kit::MouseButton::Left, position: at(15.), modifiers: Default::default(), click_count: 1, first_mouse: false }.to_platform_input();
    cx.update_window(rig.window, |_, window, cx| window.dispatch_event(press, cx)).unwrap();
    rig.settle(cx);
    let mut said = Vec::new();
    for x in [60., 90., 120.] {
        let moved = gpui_kit::MouseMoveEvent { position: at(x), pressed_button: Some(gpui_kit::MouseButton::Left), modifiers: Default::default() }.to_platform_input();
        let now = cx.update_window(rig.window, |_, window, cx| {
            window.dispatch_event(moved, cx);
            gpui_kit::base::TextSelection::selected_text(window, cx)
        });
        said.push(now.unwrap());
        cx.run_until_parked();
        let shown = crate::shell::words::SHOWN.with(|s| s.borrow().clone());
        assert_eq!(shown, Some(0..said.last().unwrap().len()), "the highlight is where the mouse is, with nothing else to redraw it");
    }
    assert!(all.starts_with(&said[2]) && said[0].len() < said[1].len() && said[1].len() < said[2].len() && said[2].len() < all.len(), "{said:?}");
    let up = gpui_kit::MouseUpEvent { button: gpui_kit::MouseButton::Left, position: at(120.), modifiers: Default::default(), click_count: 1 }.to_platform_input();
    cx.update_window(rig.window, |_, window, cx| window.dispatch_event(up, cx)).unwrap();
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".into()));
    rig.press(cx, "cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some(said[2].trim()));
}

#[gpui_kit::test]
fn a_bit_of_what_you_said_follows_the_mouse_and_copies(cx: &mut TestAppContext) {
    let a = session(1, "Edge", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.feed(cx, vec![snapshot_of(a, long_turn(true), vec![])]);
    rig.shell.update(cx, |s, cx| {
        s.focus_composer_next = true;
        cx.notify();
    });
    rig.settle(cx);
    a_bit_copies(&mut rig, cx, "bubble-q1", "what can we block at the edge");
}

#[gpui_kit::test]
fn eschers_chat_is_a_chat_like_any_other(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let chat = session(7, "Edge", RunState::Idle, None);
    rig.feed(cx, vec![UiEvent::Session(chat.clone())]);
    escher_answers(&mut rig, cx, "foreman.chats", Some(chat.id), vec![chat.id]);
    rig.click(cx, "stage-escher");
    rig.feed(cx, vec![snapshot_of(chat.clone(), long_turn(true), vec![])]);
    rig.settle(cx);
    assert!(rig.exists(cx, "work-q2") && !rig.exists(cx, "tool-q3"));
    assert_eq!(drag_over(&mut rig, cx, "bubble-q1"), "what can we block at the edge");
    cx.update_window(rig.window, |_, window, cx| gpui_kit::Focusable::focus_handle(rig.shell.read(cx).talk_input.read(cx), cx).focus(window, cx)).unwrap();
    rig.settle(cx);
    a_bit_copies(&mut rig, cx, "bubble-q1", "what can we block at the edge");
    cx.update_window(rig.window, |_, window, cx| window.double_click("bubble-q1", cx)).unwrap();
    rig.settle(cx);
    let word = cx.update_window(rig.window, |_, window, cx| gpui_kit::base::TextSelection::selected_text(window, cx)).unwrap();
    assert!(!word.is_empty() && !word.contains(' '), "{word:?}");
    rig.press(cx, "cmd-c");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()), Some(word));
    rig.click(cx, "bubble-q1");
    rig.typed(cx, "and then");
    assert_eq!(rig.shell.read_with(cx, |s, cx| s.talk_input.read(cx).value().to_string()), "and then", "a plain click still puts you in the box");
    rig.click(cx, "work-q2");
    assert!(rig.exists(cx, "tool-q3"));
    say_to_escher(&mut rig, cx, "do it");
    assert!(rig.shell.read_with(cx, |s, cx| s.views["talk"].scroller.read(cx).is_following_tail()), "sending takes you to the end");
    let mut more = snapshot_of(chat, long_turn(true), vec![]);
    if let UiEvent::Snapshot(s) = &mut more {
        s.has_more = true;
    }
    rig.asked();
    rig.feed(cx, vec![more]);
    rig.settle(cx);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "earlier", .. })), "older messages come in when there's room for them");
}

#[test]
fn pictures_the_agent_points_at_are_pulled_out_of_its_words() {
    let (clean, found) = crate::shell::pictures_in("Here:\n\n![upload](/tmp/shots/07-upload.png)\n\nand ![web](https://x.test/a.png) and ![](shots/b.jpg)");
    assert_eq!(found, [("upload".to_owned(), "/tmp/shots/07-upload.png".to_owned()), (String::new(), "shots/b.jpg".to_owned())]);
    assert!(clean.contains("![web](https://x.test/a.png)"), "a web picture is left to the markdown: {clean}");
    assert!(!clean.contains("07-upload"));
    assert!(crate::shell::pictures_in("no pictures, just ![a bracket").1.is_empty());
}

#[gpui_kit::test]
fn the_software_factory_stays_out_of_the_way_until_it_is_on_and_a_failed_proof_holds_the_ship(cx: &mut TestAppContext) {
    use tessel_proto::proof::{Finding, Proof, Severity, Verdict};
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-checks");
    assert!(!rig.exists(cx, "proof-run") && !rig.exists(cx, "proof-chip"), "off, tessel is as it was");

    rig.layout(cx, r#"{"preset": "default", "factory": true}"#);
    if !rig.exists(cx, "tab-checks") {
        rig.press(cx, "alt-cmd-i");
    }
    rig.click(cx, "tab-checks");
    rig.asked();
    rig.click(cx, "proof-run");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "proof.run", req: tessel_proto::Request::ProofRun { session, .. } } if *session == a.id)));

    let finding = Finding { lens: "security".into(), rule: Some("no-token-logs".into()), file: Some("src/login.rs".into()), line: Some(3), severity: Severity::Block, title: "Token logged".into(), why: "the session token reaches the log".into(), confirmed: Some(true) };
    let refuted = Finding { title: "Imagined".into(), confirmed: Some(false), ..finding.clone() };
    let mut proved = a.clone();
    proved.proof = Some(Proof { verdict: Verdict::Failed, files: 2, findings: vec![finding, refuted], ..Default::default() });
    rig.feed(cx, vec![UiEvent::Session(proved)]);
    assert!(rig.exists(cx, "proof-chip"), "the verdict sits on the chat");
    assert!(rig.exists(cx, "fix-finding-0") && !rig.exists(cx, "fix-finding-1"), "only what held up is shown");
    rig.click(cx, "fix-send");
    match rig.asked().iter().find(|c| matches!(c, Cmd::Send { .. })) {
        Some(Cmd::Send { session, text, .. }) => assert!(*session == a.id && text.contains("Token logged") && text.contains("src/login.rs:3") && text.contains("tessel_prove") && !text.contains("Imagined")),
        other => panic!("{other:?}"),
    }

    rig.click(cx, "ship");
    rig.click(cx, "ship-push");
    rig.asked();
    rig.feed(cx, vec![UiEvent::Answer { tag: "ship", result: Err("proof failed: 1 blocking. fix them, prove it again, or ship anyway".into()) }]);
    rig.click(cx, "shipped-anyway");
    let forced = rig.asked().into_iter().find_map(|c| match c {
        Cmd::Ask { tag: "ship", req: tessel_proto::Request::Ship { step, force, .. } } => Some((step, force)),
        _ => None,
    });
    assert_eq!(forced, Some((tessel_proto::ShipStep::Push, true)), "the same step, past the proof");
}

#[gpui_kit::test]
fn house_rules_are_listed_set_up_and_taught_in_small_chats_of_their_own(cx: &mut TestAppContext) {
    use tessel_proto::proof::{Check, Finding, Knowledge, Proof, Rule, Rulebook, Severity, Verdict};
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a.clone(), vec![]);
    rig.layout(cx, r#"{"preset": "default", "factory": true}"#);
    rig.press(cx, "alt-cmd-i");
    rig.asked();
    rig.click(cx, "tab-checks");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "rules", .. })), "the rules are asked for with the checks");
    let builtin = Rule { id: "no-secrets".into(), title: "No secrets".into(), path: String::new(), paths: vec![], check: Check::Judge, severity: Severity::Block, body: String::new(), builtin: true, holdout: false };
    rig.feed(cx, vec![UiEvent::Answer { tag: "rules", result: Ok(Response::Rules { rulebook: Rulebook { rules: vec![builtin.clone()], ..Default::default() } }) }]);
    rig.click(cx, "rules-set-up");
    let created = |rig: &mut Rig| rig.asked().into_iter().find_map(|c| match c {
        Cmd::Create { cwd, worktree, prompt, model, .. } => Some((cwd, worktree, prompt, model)),
        _ => None,
    });
    let (cwd, worktree, prompt, model) = created(&mut rig).expect("a chat to set them up");
    assert_eq!((cwd.as_str(), worktree, model.as_deref()), ("/work/api", false, Some(tessel_proto::MEDIUM)), "in the main checkout, on a smaller model");
    assert!(prompt.contains("Set up house rules") && prompt.contains("House rules live in"));

    let own = Rule { id: "k8s".into(), title: "Kubernetes through the reconciler".into(), path: ".tessel/rules/k8s.md".into(), builtin: false, ..builtin };
    let knowledge = Knowledge { id: "tenants".into(), title: "Tenant isolation".into(), path: ".tessel/knowledge/tenants.md".into(), paths: vec![], body: String::new() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "rules", result: Ok(Response::Rules { rulebook: Rulebook { rules: vec![own], knowledge: vec![knowledge], problems: vec![".tessel/rules/bad.md: check \"dance\" isn't one".into()], ..Default::default() } }) }]);
    assert!(rig.exists(cx, "rule-k8s") && rig.exists(cx, "knowledge-tenants") && !rig.exists(cx, "rules-set-up"));

    let finding = Finding { lens: "correctness".into(), rule: None, file: Some("src/login.rs".into()), line: Some(9), severity: Severity::Warn, title: "Retries hammer the auth server".into(), why: "no backoff".into(), confirmed: Some(true) };
    let mut proved = a.clone();
    proved.proof = Some(Proof { verdict: Verdict::Concerns, findings: vec![finding], ..Default::default() });
    rig.feed(cx, vec![UiEvent::Session(proved)]);
    rig.click(cx, "fix-finding-0");
    rig.click(cx, "fix-rule-finding-0");
    let (_, worktree, prompt, _) = created(&mut rig).expect("a chat to make the rule");
    assert!(!worktree && prompt.contains("Retries hammer the auth server") && prompt.contains("src/login.rs:9"));

    rig.click(cx, "rules-teach");
    assert!(rig.exists(cx, "teaching-chip"));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.new_prompt.update(cx, |p, cx| p.set_value("every query is scoped to a tenant", window, cx)))).unwrap();
    rig.asked();
    rig.click(cx, "create");
    let (cwd, worktree, prompt, model) = created(&mut rig).expect("a chat to teach it");
    assert_eq!((cwd.as_str(), worktree, model.as_deref()), ("/work/api", false, Some(tessel_proto::MEDIUM)));
    assert!(prompt.contains("every query is scoped to a tenant") && prompt.contains("House rules live in"));
    assert!(!rig.exists(cx, "teaching-chip"));
}

#[gpui_kit::test]
fn what_the_checks_taught_is_listed_with_the_rules_and_can_be_removed(cx: &mut TestAppContext) {
    use tessel_proto::proof::Rulebook;
    use tessel_proto::task::Learned;
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a, vec![]);
    rig.layout(cx, r#"{"preset": "default", "factory": true}"#);
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("factory.show", &serde_json::json!({"view": "rules"}), window, cx))).unwrap().unwrap();
    rig.settle(cx);
    let asked = rig.asked();
    let repo = asked.iter().find_map(|c| match c {
        Cmd::Ask { tag: "board.lessons", req: Request::Learned { repo } } => repo.clone(),
        _ => None,
    });
    assert_eq!(repo.as_deref(), Some("/work/api"), "only what this project's agents hear");
    let l = |id: &str, here: bool| Learned { id: id.into(), at_ms: 1, goal: "g".into(), repo: "/work/api".into(), when: "writing scripts".into(), lesson: "Run it with bash 3.2".into(), steps: vec!["t1".into()], words: vec!["script".into()], here, seen: 2 };
    rig.feed(cx, vec![UiEvent::Answer { tag: "board.rules", result: Ok(Response::Rules { rulebook: Rulebook::default() }) }, UiEvent::Answer { tag: "board.lessons", result: Ok(Response::Learned { learned: vec![l("l1", false), l("l2", true)] }) }]);
    rig.click(cx, "rule-Lessons-1");
    rig.click(cx, "lesson-rm-l2");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "board.lesson.gone", req: Request::LearnedRemove { id } } if id == "l2")));
    rig.feed(cx, vec![UiEvent::Answer { tag: "board.lesson.gone", result: Ok(Response::Learned { learned: vec![] }) }]);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "board.lessons", .. })), "asked again, for this project");
    rig.feed(cx, vec![UiEvent::Answer { tag: "board.lessons", result: Ok(Response::Learned { learned: vec![l("l1", false)] }) }]);
    assert!(rig.exists(cx, "rule-Lessons-0") && !rig.exists(cx, "rule-Lessons-1"));
}

#[gpui_kit::test]
fn a_rule_is_added_once_it_has_words(cx: &mut TestAppContext) {
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Idle, None), vec![]);
    rig.layout(cx, r#"{"preset": "default", "factory": true}"#);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "rules"})).unwrap();
    let made = |rig: &mut Rig| rig.asked().iter().any(|c| matches!(c, Cmd::Create { prompt, .. } if prompt.contains("Money is never a float")));
    rig.click(cx, "board-teach-go");
    assert!(cx.update_window(rig.window, |_, window, cx| gpui_kit::Focusable::focus_handle(rig.shell.read(cx).board_teach.read(cx), cx).is_focused(window)).unwrap(), "with nothing typed it asks for the words");
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::Create { .. })));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.board_teach.update(cx, |i, cx| i.set_value("Money is never a float", window, cx)))).unwrap();
    rig.settle(cx);
    rig.click(cx, "board-teach-go");
    assert!(made(&mut rig));
    assert!(rig.shell.read_with(cx, |s, cx| s.board_teach.read(cx).value().is_empty()));
}

#[gpui_kit::test]
fn the_board_shows_tasks_by_what_they_need_and_its_buttons_drive_them(cx: &mut TestAppContext) {
    use tessel_proto::task::{Task, TaskAct, TaskState};
    let a = session(1, "Fix login", RunState::Idle, None);
    let dir = layout_dir("board");
    let file = dir.join("ui.json");
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(file.clone()), ..Launch::default() });
    assert!(rig.shell.read_with(cx, |s, _| s.shown_elsewhere(crate::ui::Module::Board, None)), "off, the board isn't offered");
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.factory", &serde_json::json!({"on": true}), window, cx))).unwrap().unwrap();
    rig.settle(cx);
    assert!(!rig.shell.read_with(cx, |s, _| s.shown_elsewhere(crate::ui::Module::Board, None)));
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    let ls = exec(&mut rig, cx, "ui.ls", serde_json::Value::Null).unwrap();
    let conv = ls["panes"].as_array().unwrap().iter().find(|p| p["module"] == "conversation").map(|p| p["id"].as_str().unwrap().to_owned()).expect("a conversation pane");
    let new = exec(&mut rig, cx, "pane.split", serde_json::json!({"pane": conv, "dir": "right"})).unwrap();
    let new = new["pane"].as_str().unwrap_or_else(|| panic!("{new:?}")).to_owned();
    exec(&mut rig, cx, "pane.show", serde_json::json!({"pane": new, "module": "board"})).unwrap();
    rig.settle(cx);
    let t = |id: &str, state: TaskState, deps: &[&str], session: Option<SessionId>| Task { about: None, tweaks: None, starts: None,
        id: id.into(), title: format!("Task {id}"), spec: String::new(), repo: "/work/api".into(), state, deps: deps.iter().map(|d| (*d).to_owned()).collect(),
        parent: None, session, notes: vec![], plan: false, attempts: 0, troubles: vec![], proof_cost_usd: 0.25, budget_usd: None, risk: None, landed: None, pr: None, issue: None, attachments: vec![], land: None, ask: None, summary: None, changes: vec![], review: None, cleared: false, shots: vec![], files: vec![], options: vec![], building: None, source: None, filed_by: None, link: None, failure: None, tokens: None, week_share: None, also: Vec::new(), outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None, created_ms: 1, updated_ms: 1,
    };
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![
        Task { changes: vec![tessel_proto::task::FileStat { path: "src/login.rs".into(), added: 3, removed: 1 }], ..t("t1", TaskState::Review, &[], Some(a.id)) },
        t("t2", TaskState::Draft, &[], None),
        t("t3", TaskState::Ready, &["t1"], None),
        t("t4", TaskState::Dropped, &[], None),
        Task { options: vec![tessel_proto::task::TaskOption { label: "Keep it".into(), ..Default::default() }, tessel_proto::task::TaskOption { label: "Drop the flag".into(), ..Default::default() }], ..t("t5", TaskState::Review, &[], None) },
    ] }) }]);
    assert!(rig.exists(cx, "now") && rig.exists(cx, "stage-task-t1") && rig.exists(cx, "stage-task-t5") && rig.exists(cx, "stage-task-t2") && !rig.exists(cx, "stage-task-t4"), "Now opens on what needs you, and a draft is to do; dropped ones aren't there");
    assert!(rig.exists(cx, "task-land-t1") && rig.exists(cx, "task-choose-t5-0"), "and each can be answered from there");
    rig.click(cx, "stage-now");
    rig.click(cx, "now-all");
    assert!(rig.exists(cx, "board-row-t2") && rig.exists(cx, "board-row-t3"), "every task is under Runs");
    rig.click(cx, "board-row-t1");
    let acted = |rig: &mut Rig| rig.asked().into_iter().find_map(|c| match c {
        Cmd::Ask { tag: "task", req: tessel_proto::Request::TaskAct { id, act } } => Some((id, act)),
        _ => None,
    });
    rig.asked();
    rig.click(cx, "task-land-t1");
    assert_eq!(acted(&mut rig), Some(("t1".into(), TaskAct::Land)));
    rig.click(cx, "task-change-t1");
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.task_change.update(cx, |i, cx| i.set_value("keep the old shortcut", window, cx)))).unwrap();
    rig.click(cx, "task-change-send");
    assert_eq!(acted(&mut rig), Some(("t1".into(), TaskAct::Change { text: "keep the old shortcut".into() })));
    rig.click(cx, "stage-now");
    rig.click(cx, "now-all");
    rig.click(cx, "board-row-t1");
    rig.click(cx, "task-change-t1");
    assert!(rig.exists(cx, "task-change") && rig.exists(cx, "task-change-rule"), "asking for a change opens where you write it");
    rig.click(cx, "task-change-send");
    assert!(rig.exists(cx, "task-change-rule") && acted(&mut rig).is_none(), "sending nothing keeps the form open");
    assert!(cx.update_window(rig.window, |_, window, cx| gpui_kit::Focusable::focus_handle(rig.shell.read(cx).task_change.read(cx), cx).is_focused(window)).unwrap(), "and waits for the words");
    rig.click(cx, "task-change-cancel");
    assert!(!rig.exists(cx, "task-change"));
    rig.click(cx, "stage-now");
    rig.click(cx, "now-all");
    rig.click(cx, "board-row-t1");
    rig.click(cx, "task-drop-t1");
    assert!(rig.exists(cx, "task-change") && !rig.exists(cx, "task-change-rule"), "dropping asks why");
    assert_eq!(acted(&mut rig), None, "and drops nothing yet");
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.task_change.update(cx, |i, cx| i.set_value("we don't need it", window, cx)))).unwrap();
    rig.click(cx, "task-change-send");
    assert_eq!(acted(&mut rig), Some(("t1".into(), TaskAct::Drop { why: "we don't need it".into() })));
    rig.click(cx, "stage-now");
    rig.click(cx, "now-all");
    rig.click(cx, "board-row-t2");
    rig.click(cx, "task-ready-t2");
    assert_eq!(acted(&mut rig), Some(("t2".into(), TaskAct::Ready)));
    rig.click(cx, "stage-now");
    rig.click(cx, "task-choose-t5-1");
    assert_eq!(acted(&mut rig), Some(("t5".into(), TaskAct::Choose { index: 1 })), "an option is an answer, from Now itself");
    rig.shell.update(cx, |s, cx| s.open_project("/work/api", crate::shell::project::Tab::Issues, cx));
    rig.settle(cx);
    assert!(rig.exists(cx, "project-page"), "issues live on the project's page");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "issues", req: tessel_proto::Request::IssueList { repo } } if repo == "/work/api")), "opening Issues asks for the project's open ones");
    let issue = |n: u64, title: &str| tessel_proto::task::IssueInfo { number: n, title: title.into(), url: format!("https://github.com/o/api/issues/{n}"), labels: vec![] };
    rig.feed(cx, vec![UiEvent::Answer { tag: "issues", result: Ok(Response::IssueList { issues: vec![issue(7, "Login button is cut off"), issue(9, "Export to CSV")] }) }]);
    rig.click(cx, "board-issue-1");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "task", req: tessel_proto::Request::TaskFromIssue { issue, ready: true, .. } } if issue.ends_with("/issues/9"))), "picking one starts it");

    rig.feed(cx, vec![UiEvent::Task(t("t1", TaskState::Landed, &[], Some(a.id)))]);
    assert!(rig.shell.read_with(cx, |s, _| s.tasks.iter().any(|x| x.id == "t1" && x.state == TaskState::Landed)), "live updates land in place");

    exec(&mut rig, cx, "pane.show", serde_json::json!({"pane": new, "module": "conversation"})).unwrap();
    rig.settle(cx);
    assert!(!rig.exists(cx, "stage-rail"));
    assert!(rig.exists(cx, "view-factory"), "with the factory on, the sidebar offers its view");
    rig.click(cx, "view-factory");
    assert!(rig.shell.read_with(cx, |s, _| s.factory_view), "the switch turns the factory view on");
    assert!(rig.exists(cx, "stage") && rig.exists(cx, "stage-rail"), "the factory takes the panes, its work in the sidebar");
    rig.click(cx, "view-chats");
    assert!(!rig.exists(cx, "stage"), "and the chats come back");
}

#[gpui_kit::test]
fn the_app_opens_on_home_when_the_factory_is_on(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("tessel-home-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str, on: bool| {
        let path = dir.join(name);
        std::fs::write(&path, format!(r#"{{"preset": "default", "factory": {on}}}"#)).unwrap();
        path
    };
    let mut on = Rig::launched(cx, Launch { ui: Some(file("on.json", true)), ..Launch::default() });
    assert!(on.exists(cx, "now"), "home, with what needs you");
    let mut off = Rig::launched(cx, Launch { ui: Some(file("off.json", false)), ..Launch::default() });
    assert!(!off.exists(cx, "now"), "chats, when there's no factory");
    let one = Rig::launched(cx, Launch { ui: Some(file("one.json", true)), open: Some("1".into()), ..Launch::default() });
    assert!(!one.shell.read_with(cx, |s, _| s.factory_view), "a chat asked for by name opens itself");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn escher_is_one_agent_for_every_project(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    rig.asked();
    rig.click(cx, "stage-escher");
    assert!(rig.exists(cx, "talk") && rig.exists(cx, "escher-hello"), "the sidebar opens the chat, with ways to begin");
    rig.click(cx, "escher-start-1");
    rig.click(cx, "talk-send");
    let said = |rig: &mut Rig| rig.asked().into_iter().find_map(|c| match c {
        Cmd::Ask { req: tessel_proto::Request::Foreman { repo, text, .. }, .. } => Some((repo, text)),
        _ => None,
    });
    assert_eq!(said(&mut rig), Some((String::new(), "Build a new app".to_owned())), "no project is needed");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "gb05"})).unwrap();
    rig.shell.update(cx, |s, _| s.ask_foreman("why is this slow?".into()));
    let (repo, text) = said(&mut rig).unwrap();
    assert_eq!(repo, "");
    assert!(text.contains("The project selected on screen: lantern (") && text.contains("The task selected on screen: gb05 ("), "{text}");
    assert_eq!(crate::shell::escher::plain(&text), "why is this slow?", "what goes along isn't shown");
}

fn say_to_escher(rig: &mut Rig, cx: &mut TestAppContext, text: &str) -> tessel_proto::Request {
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.talk_input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx)))).unwrap();
    rig.asked();
    rig.click(cx, "talk-send");
    rig.asked().into_iter().find_map(|c| if let Cmd::Ask { tag: "foreman", req } = c { Some(req) } else { None }).expect("it's sent")
}

fn escher_answers(rig: &mut Rig, cx: &mut TestAppContext, tag: &'static str, session: Option<SessionId>, chats: Vec<SessionId>) {
    rig.feed(cx, vec![UiEvent::Answer { tag, result: Ok(Response::Foreman { session, chats }) }]);
}

#[gpui_kit::test]
fn escher_has_as_many_chats_as_you_start(cx: &mut TestAppContext) {
    use tessel_proto::Request;
    let mut rig = watching(cx, "busy");
    let (old, new) = (session(7, "Weekly plan", RunState::Idle, None), session(8, "Notes on the search", RunState::Idle, None));
    let (a, b) = (old.id, new.id);
    rig.feed(cx, vec![UiEvent::Session(old)]);
    escher_answers(&mut rig, cx, "foreman.chats", Some(a), vec![a]);
    assert!(rig.exists(cx, format!("escher-chat-{a}")), "its chats are under it");
    rig.click(cx, "stage-escher");
    let Request::Foreman { session, fresh, .. } = say_to_escher(&mut rig, cx, "and tomorrow?") else { panic!() };
    assert_eq!((session, fresh), (Some(a), false), "a chat goes on where it was");
    rig.click(cx, "stage-escher-new");
    assert!(rig.exists(cx, "escher-hello"));
    escher_answers(&mut rig, cx, "foreman.chats", Some(a), vec![a]);
    assert!(rig.exists(cx, "escher-hello"), "a list that arrives doesn't take the new chat away");
    let Request::Foreman { session, fresh, .. } = say_to_escher(&mut rig, cx, "look at the search") else { panic!() };
    assert_eq!((session, fresh), (None, true));
    assert!(!rig.exists(cx, "escher-hello") && rig.exists(cx, "talk-doing"), "what you said shows at once");
    rig.feed(cx, vec![UiEvent::Session(new)]);
    escher_answers(&mut rig, cx, "foreman", Some(b), vec![b, a]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.foreman), Some(b));
    rig.click(cx, format!("escher-chat-{a}"));
    assert_eq!(rig.shell.read_with(cx, |s, _| (s.foreman, s.run_chats().filter(|x| x.id == a || x.id == b).count())), (Some(a), 0), "and none of them is work on a board");
}

#[gpui_kit::test]
fn what_you_archive_can_be_taken_back(cx: &mut TestAppContext) {
    use tessel_proto::task::{TaskAct, TaskState};
    let mut rig = watching(cx, "busy");
    let settings = tessel_proto::DaemonSettings { notify: Some(Default::default()), ..rig.shell.read_with(cx, |s, _| s.daemon_settings.clone()).unwrap_or_default() };
    rig.feed(cx, vec![UiEvent::DaemonSettings(settings)]);
    let (a, b) = (session(71, "Plan the week", RunState::Idle, None), session(72, "Notes on PR 80", RunState::Idle, None));
    rig.feed(cx, vec![UiEvent::Session(a.clone()), UiEvent::Session(b.clone())]);
    rig.shell.update(cx, |s, cx| {
        s.talk.chats = vec![a.id, b.id];
        s.talk_open(Some(a.id), cx);
    });
    rig.settle(cx);
    rig.asked();
    rig.click(cx, "talk-archive");
    assert_eq!(archive_asks(&mut rig), [(a.id, true)]);
    assert!(rig.exists(cx, "undo-bar"));
    rig.feed(cx, vec![UiEvent::Session(SessionSummary { archived_ms: Some(5), ..a.clone() })]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.foreman), Some(b.id));
    rig.asked();
    rig.click(cx, "undo-archive");
    assert_eq!(archive_asks(&mut rig), [(a.id, false)]);
    assert!(!rig.exists(cx, "undo-bar"));
    rig.feed(cx, vec![UiEvent::Answer { tag: "archive.back", result: Ok(tessel_proto::Response::Session { summary: a.clone() }) }]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.foreman), Some(a.id), "you're back in it");

    let done = rig.shell.read_with(cx, |s, _| s.tasks.iter().find(|t| t.id == "gb05").unwrap().clone());
    let done = tessel_proto::task::Task { state: TaskState::Landed, landed: Some("abcdef1234".into()), pr: None, parent: None, cleared: false, ..done };
    rig.feed(cx, vec![UiEvent::Task(done)]);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "gb05"})).unwrap();
    let acts = |rig: &mut Rig| -> Vec<TaskAct> { rig.asked().into_iter().filter_map(|c| if let Cmd::Ask { tag: "task", req: tessel_proto::Request::TaskAct { act, .. } } = c { Some(act) } else { None }).collect() };
    acts(&mut rig);
    rig.click(cx, "task-clear-gb05");
    assert!(matches!(acts(&mut rig).as_slice(), [TaskAct::Clear]));
    rig.click(cx, "undo-archive");
    assert!(matches!(acts(&mut rig).as_slice(), [TaskAct::Restore]));

    rig.click(cx, "task-clear-gb05");
    rig.shell.update(cx, |s, cx| {
        s.window_active = true;
        (0..8).for_each(|_| s.notice_tick());
        cx.notify();
    });
    assert!(!rig.exists(cx, "undo-bar"), "it leaves by itself");
}

#[gpui_kit::test]
fn slack_threads_are_chats_under_escher(cx: &mut TestAppContext) {
    use tessel_proto::Request;
    use tessel_proto::item::{Item, ItemBody};
    use tessel_proto::slack::{ASKED, THREAD};
    let mut rig = watching(cx, "busy");
    let from = |thread: bool| Some(tessel_proto::Origin { kind: "slack".into(), label: "#ops".into(), link: Some("https://x.slack.com/archives/C0/p1".into()), thread });
    let own = session(7, "Weekly plan", RunState::Idle, None);
    let mut asked = session(8, "Slack: plz investigate", RunState::Idle, None);
    asked.origin = from(true);
    let mut built = session(9, "Reserve the hostname", RunState::Idle, None);
    built.origin = from(false);
    let (a, b, builder) = (own.id, asked.id, built.id);
    rig.feed(cx, vec![UiEvent::Session(own), UiEvent::Session(asked.clone()), UiEvent::Session(built)]);
    escher_answers(&mut rig, cx, "foreman.chats", None, vec![a]);
    assert!(rig.exists(cx, format!("escher-chat-{a}")) && rig.exists(cx, format!("escher-chat-{b}")));
    assert!(!rig.exists(cx, format!("escher-chat-{builder}")), "what builds work asked for there isn't the thread");
    rig.click(cx, "stage-escher");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.foreman), Some(a), "Escher opens on a chat of your own");
    rig.click(cx, format!("escher-chat-{b}"));
    let ask = format!("lfd{ASKED}plz investigate\n\n{THREAD}\n\n---\n{}---\n", "ana: it fails again\n".repeat(9));
    let items = vec![Item { id: ItemId::from("k1"), parent: None, seq: 1, order: 1, created_ms: 1, body: ItemBody::User { text: ask, attachments: vec![] } }];
    rig.feed(cx, vec![UiEvent::Snapshot(Box::new(SessionSnapshot { summary: asked, items, has_more: false, pending: vec![] }))]);
    rig.settle(cx);
    assert!(rig.exists(cx, "talk-slack") && rig.exists(cx, "talk-from"));
    assert_eq!(rig.shell.read_with(cx, |s, _| s.talk_hint()), "Reply in #ops", "what you write goes there");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.talk_title()), "Plz investigate");
    rig.click(cx, "talk-quoted-k1-before");
    assert!(rig.shell.read_with(cx, |s, _| s.talk.open.contains("k1-before")), "a long thread opens up");
    let Request::Foreman { session, fresh, .. } = say_to_escher(&mut rig, cx, "say it shorter") else { panic!() };
    assert_eq!((session, fresh), (Some(b), false), "what you write goes on in that thread's chat");
    assert_eq!(rig.shell.read_with(cx, |s, _| (s.own_chat(), s.run_chats().filter(|x| x.id == b).count())), (None, 0));
}

#[gpui_kit::test]
fn what_escher_asks_shows_in_its_chat_and_on_home(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let mut chat = session(7, "A UI library", RunState::NeedsInput, Some(AttentionReason::NeedsInput));
    chat.activity = Some("asked you a question".into());
    let id = chat.id;
    rig.feed(cx, vec![UiEvent::Session(chat.clone())]);
    escher_answers(&mut rig, cx, "foreman.chats", Some(id), vec![id]);
    rig.click(cx, "stage-now");
    assert!(rig.exists(cx, format!("now-open-{id}")), "Home says it waits on you");
    rig.click(cx, format!("now-answer-{id}"));
    assert!(rig.exists(cx, "talk"), "and answering opens Escher's own page");
    let form = serde_json::json!({"k": "form", "id": "form", "p": {"title": "UI library", "fields": [
        {"id": "ships", "label": "What it ships", "type": "select", "options": ["Svelte", "React"]},
        {"id": "note", "label": "Anything else", "type": "text", "optional": true}
    ]}});
    let asked = |node: serde_json::Value| Item { id: ItemId::from("surface/ask-1"), parent: None, seq: 2, order: 2, created_ms: 0, body: ItemBody::Surface { surface: "ask-1".into(), node, region: "inline".into() } };
    let leave: tessel_proto::PermissionRequest = serde_json::from_value(serde_json::json!({"request_id": "r1", "tool": "Bash", "input": {"command": "git push"}, "is_question": false})).unwrap();
    rig.feed(cx, vec![UiEvent::Snapshot(Box::new(SessionSnapshot { summary: chat, items: vec![asked(form)], has_more: false, pending: vec![leave] }))]);
    rig.settle(cx);
    assert!(rig.exists(cx, "surface-ask-1-note") && !rig.exists(cx, "talk-doing"), "the question is there, and nothing says it's working");
    rig.click(cx, "surface-ask-1-ships-0");
    rig.asked();
    rig.click(cx, "surface-ask-1-submit");
    let sent = rig.asked();
    assert!(matches!(sent.as_slice(), [Cmd::AskAnswer { session, surface, answers }] if *session == id && surface == "ask-1" && *answers == serde_json::json!({"ships": "Svelte"})), "{sent:?}");
    rig.click(cx, "allow-0");
    let sent = rig.asked();
    assert!(sent.iter().any(|c| matches!(c, Cmd::Answer { session, .. } if *session == id)), "leave to run something is given to this chat: {sent:?}");
}

#[gpui_kit::test]
fn requests_hold_still_and_can_be_pressed_at_any_height(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let mut chat = session(7, "Orphaned staging deployment", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission));
    chat.activity = Some("wants to: scale it to zero".into());
    let id = chat.id;
    rig.feed(cx, vec![UiEvent::Session(chat.clone())]);
    escher_answers(&mut rig, cx, "foreman.chats", Some(id), vec![id]);
    rig.click(cx, "stage-escher");
    rig.click(cx, format!("escher-chat-{id}"));
    let run = |id: &str, command: String| PermissionRequest { input: serde_json::json!({"command": command, "description": "Scale it to zero"}), ..permission(id) };
    let pending = vec![run("p1", "kubectl get deploy phantom -o wide && kubectl scale deployment/phantom --replicas=0 && sleep 8; kubectl get deploy,rs,pods".into()), run("p2", format!("python3 -c '\n{}'", "    print(i[\"kind\"], i[\"metadata\"][\"namespace\"], i[\"metadata\"][\"name\"])\n".repeat(24)))];
    let said = |n: u64| Item { id: ItemId::from(format!("t{n}").as_str()), parent: None, seq: n, order: n, created_ms: n, body: ItemBody::Text { text: "It's still running and pointed at the production database.\n\n".repeat(6), streaming: false } };
    rig.feed(cx, vec![UiEvent::Snapshot(Box::new(SessionSnapshot { summary: chat, items: (1..12).map(said).collect(), has_more: false, pending }))]);
    for (w, h) in [(1440., 900.), (1100., 640.), (900., 560.)] {
        cx.simulate_window_resize(rig.window, gpui_kit::size(gpui_kit::px(w), gpui_kit::px(h)));
        rig.settle(cx);
        let [input, first] = cx.update_window(rig.window, |_, window, _| ["talk-input", "allow-0"].map(|e| f32::from(window.find(e).bounds().bottom()))).unwrap();
        assert!(input < h && first < input, "{w}x{h}: Allow ends at {first}, the box at {input}");
    }
    cx.update_window(rig.window, |_, window, cx| window.scroll("asks", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-5000.))), cx)).unwrap();
    rig.settle(cx);
    rig.asked();
    rig.click(cx, "allow-1");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Answer { request_id, .. } if request_id.0 == "p2")), "the last one is in reach");

    cx.simulate_window_resize(rig.window, gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(1000.)));
    crate::glass::force_liquid(true);
    rig.shell.update(cx, |_, cx| cx.notify());
    rig.settle(cx);
    let glass = crate::glass::floats_shown();
    let draw = |rig: &Rig, cx: &mut TestAppContext| cx.update_window(rig.window, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    draw(&rig, cx);
    rig.shell.read_with(cx, |s, _| s.tick.clone()).update(cx, |_, cx| cx.notify());
    draw(&rig, cx);
    let again = crate::glass::floats_shown();
    crate::glass::force_liquid(false);
    assert!(glass >= 2, "both requests are glass: {glass}");
    assert_eq!(again, glass, "a frame that only moves something else keeps them");
}

#[gpui_kit::test]
fn a_message_that_did_not_arrive_comes_back(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    rig.click(cx, "stage-escher-new");
    say_to_escher(&mut rig, cx, "build me a kiosk");
    rig.feed(cx, vec![UiEvent::Answer { tag: "foreman", result: Err("no room".into()) }]);
    assert_eq!(rig.shell.read_with(cx, |s, cx| s.talk_input.read(cx).value().to_string()), "build me a kiosk");
}

#[gpui_kit::test]
fn asking_from_home_opens_the_new_chat(cx: &mut TestAppContext) {
    use tessel_proto::Request;
    let mut rig = watching(cx, "busy");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "now"})).unwrap();
    let Request::Foreman { fresh, .. } = say_to_escher(&mut rig, cx, "what needs me?") else { panic!() };
    assert!(fresh && rig.exists(cx, "talk") && !rig.exists(cx, "now"));
}

#[gpui_kit::test]
fn work_escher_starts_is_a_card_that_opens_it(cx: &mut TestAppContext) {
    use tessel_proto::ItemId;
    use tessel_proto::item::{Item, ItemBody, ToolStatus};
    let mut rig = watching(cx, "busy");
    let chat = session(7, "Search", RunState::Idle, None);
    let id = chat.id;
    rig.feed(cx, vec![UiEvent::Session(chat.clone())]);
    escher_answers(&mut rig, cx, "foreman.chats", Some(id), vec![id]);
    rig.click(cx, "stage-escher");
    let item = |k: u64, body: ItemBody| Item { id: ItemId::from(format!("e{k}").as_str()), parent: None, seq: k, order: k, created_ms: k * 1000, body };
    let step = |title: &str| ItemBody::Tool { tool: "mcp__tessel__tessel_task".into(), input: serde_json::json!({"op": "add", "title": title}), status: ToolStatus::Ok, output: None, started_ms: None, finished_ms: None };
    let items = vec![
        item(1, ItemBody::User { text: "hello".into(), attachments: vec![] }),
        item(2, ItemBody::Text { text: "Hi.".into(), streaming: false }),
        item(3, ItemBody::User { text: "search every pod".into(), attachments: vec![] }),
        item(4, step("Search across every pod")),
        item(5, ItemBody::Text { text: "Started.".into(), streaming: false }),
    ];
    rig.feed(cx, vec![UiEvent::Snapshot(Box::new(tessel_proto::SessionSnapshot { summary: chat, items, has_more: false, pending: vec![] }))]);
    assert!(!rig.exists(cx, "talk-task-gb05"));
    rig.shell.update(cx, |s, cx| {
        for t in s.tasks.iter_mut().filter(|t| t.id == "gb05" || t.id == "gb06") {
            t.filed_by = Some(id);
            t.created_ms = if t.id == "gb05" { 4100 } else { 500 };
        }
        cx.notify();
    });
    rig.settle(cx);
    assert!(rig.exists(cx, "talk-task-gb05") && !rig.exists(cx, "talk-task-gb06"), "work from before what's shown has no card here");
    rig.click(cx, "talk-task-gb05");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.stage_pick.clone()).as_deref(), Some("gb05"));
}

#[gpui_kit::test]
fn what_agents_say_is_beside_the_board_when_there_is_room(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    widen(&mut rig, cx, 1500.);
    assert!(rig.exists(cx, "conversation") && rig.exists(cx, "said-0") && rig.exists(cx, "goal-board"));
    assert!(!rig.exists(cx, "task-part-activity"), "it isn't behind a tab as well");
    assert!(rig.exists(cx, "answering") && rig.exists(cx, "task-change") && !rig.exists(cx, "talk-input"), "one box, and it answers what waits on you");
    assert!(rig.exists(cx, "task-decide-gb08") && !rig.exists(cx, "task-change-gb08"), "its card has the other ways to answer");
    rig.click(cx, "task-change-cancel");
    assert!(rig.exists(cx, "talk-input") && !rig.exists(cx, "task-change") && rig.exists(cx, "task-change-gb08"), "putting it aside talks to the main agent");
    rig.click(cx, "task-change-gb08");
    assert!(rig.exists(cx, "goal-page") && rig.exists(cx, "answering"), "and its card brings it back without leaving");
    rig.click(cx, "task-change-cancel");
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.talk_input.update(cx, |i, cx| i.set_value("why is this slow?", window, cx)))).unwrap();
    rig.asked();
    rig.click(cx, "talk-send");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::Foreman { text, .. }, .. } if text.starts_with("why is this slow?"))));
    assert!(rig.exists(cx, "conversation") && rig.exists(cx, "goal-board"), "you stay on the page you asked from");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "lantern"})).unwrap();
    assert!(!rig.exists(cx, "conversation") && rig.exists(cx, "goal-board"), "a project's board has the whole width");
}

#[gpui_kit::test]
fn computers_stay_at_the_bottom_of_home_projects_and_goals(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    assert!(rig.exists(cx, "dock") && rig.exists(cx, "computer-gb05") && rig.exists(cx, "computer-gb08"), "what waits is there too, asleep");
    for view in ["now", "lantern"] {
        run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": view})).unwrap();
        assert!(rig.exists(cx, "computer-gb05") && rig.exists(cx, "computer-gb07"), "{view}");
        assert!(!rig.exists(cx, "computer-gb08"), "what needs you is said once there: {view}");
    }
    looks(&mut rig);
    rig.click(cx, "computers-head");
    assert!(rig.exists(cx, "dock") && !rig.exists(cx, "computer-gb05"), "it folds to one line");
    std::thread::sleep(Duration::from_millis(2600));
    rig.settle(cx);
    assert_eq!(looks(&mut rig), vec![], "and nothing is watched while it's folded");
    rig.click(cx, "computers-head");
    rig.click(cx, "computer-gb05");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.stage_pick.clone()).as_deref(), Some("gb05"), "a computer opens its task");
    assert!(!rig.exists(cx, "dock"), "whose page has the screen itself");
}

fn tall(rig: &mut Rig, cx: &mut TestAppContext, id: &'static str) -> f32 {
    cx.update_window(rig.window, |_, window, _| f32::from(window.find(id).bounds().size.height)).unwrap()
}

#[gpui_kit::test]
fn computers_past_the_edge_scroll_into_view(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    cx.simulate_window_resize(rig.window, gpui_kit::size(gpui_kit::px(760.), gpui_kit::px(700.)));
    rig.settle(cx);
    let right = |rig: &mut Rig, cx: &mut TestAppContext, id: &'static str| cx.update_window(rig.window, |_, window, _| f32::from(window.find(id).bounds().right())).unwrap();
    let edge = right(&mut rig, cx, "computers-scroll");
    assert!(right(&mut rig, cx, "computer-gb08") > edge, "the last one starts past the edge");
    cx.update_window(rig.window, |_, window, cx| window.scroll("computers-scroll", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(-5000.), gpui_kit::px(0.))), cx)).unwrap();
    rig.settle(cx);
    let end = right(&mut rig, cx, "computers");
    let ids: Vec<&'static str> = (1..=20).map(|n| &*format!("computer-gb{n:02}").leak()).collect();
    let mut last = 0f32;
    for id in ids {
        if rig.exists(cx, id) {
            last = last.max(right(&mut rig, cx, id));
        }
    }
    assert!(end < edge && end > edge - 60. && (last - end).abs() < 2., "and it stops at the last one: {last}, {end} of {edge}");
}

#[gpui_kit::test]
fn computers_keep_one_height_and_one_that_finished_stays_a_moment(cx: &mut TestAppContext) {
    use tessel_proto::task::TaskState;
    let mut rig = watching(cx, "busy");
    let before = tall(&mut rig, cx, "dock");
    answer_goal(&mut rig, cx);
    for id in ["computer-gb05", "computer-gb06", "computer-gb07", "computer-gb08"] {
        assert_eq!(tall(&mut rig, cx, id), tall(&mut rig, cx, "computer-gb05"), "{id}");
    }
    assert_eq!(tall(&mut rig, cx, "dock"), before, "whatever comes on screen");

    rig.shell.update(cx, |s, _| s.seats_tick());
    let mut done = rig.shell.read_with(cx, |s, _| s.tasks.iter().find(|t| t.id == "gb06").unwrap().clone());
    done.state = TaskState::Landed;
    rig.feed(cx, vec![UiEvent::Task(done)]);
    rig.shell.update(cx, |s, cx| {
        s.seats_tick();
        cx.notify();
    });
    rig.settle(cx);
    assert!(rig.exists(cx, "computer-gb06"), "it doesn't vanish the second it's done");
    rig.shell.update(cx, |s, cx| {
        s.left.forget();
        cx.notify();
    });
    rig.settle(cx);
    assert!(!rig.exists(cx, "computer-gb06"));
}

#[gpui_kit::test]
fn a_card_glides_to_its_next_column(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    let off = |rig: &Rig, cx: &TestAppContext, id: &str| rig.shell.read_with(cx, |s, _| s.glides.off_by(id));
    assert_eq!(off(&rig, cx, "gb05"), 0., "nothing moves when the page opens");
    let mut t = rig.shell.read_with(cx, |s, _| s.tasks.iter().find(|t| t.id == "gb05").unwrap().clone());
    t.state = tessel_proto::task::TaskState::Proving;
    rig.events.send(UiEvent::Task(t.clone())).unwrap();
    cx.run_until_parked();
    rig.frame(cx);
    assert!(off(&rig, cx, "gb05") < -50., "it starts where it was, a column to the left: {}", off(&rig, cx, "gb05"));
    rig.settle(cx);
    assert_eq!(off(&rig, cx, "gb05"), 0., "and comes to rest in the next");
    rig.shell.update(cx, |s, cx| {
        s.stage_pick_now(Some("now".into()));
        cx.notify();
    });
    rig.settle(cx);
    t.state = tessel_proto::task::TaskState::Landed;
    rig.feed(cx, vec![UiEvent::Task(t)]);
    rig.shell.update(cx, |s, cx| {
        s.stage_pick_now(Some("goal-busy".into()));
        cx.notify();
    });
    rig.frame(cx);
    assert!(off(&rig, cx, "gb05") < -50., "and shows what moved while you were away");
}

#[gpui_kit::test]
fn a_connection_is_added_signed_in_to_limited_and_removed(cx: &mut TestAppContext) {
    use crate::back::Came;
    use tessel_proto::Request;
    use tessel_proto::connection::{Connection, Does, Mode, SignIn, Status, Tool, Use};
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Idle, None), vec![]);
    rig.shell.update(cx, |s, cx| s.open_settings(cx));
    rig.asked();
    rig.click(cx, "settings-tab-connections");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "connections", req: Request::Connections })));
    let tool = |name: &str, does: Does| Tool { name: name.into(), does, ..Default::default() };
    let linear = Connection { id: "linear".into(), name: "Linear".into(), sign_in: SignIn::Browser, status: Status::SignIn, ..Default::default() };
    let stripe = Connection { id: "stripe".into(), name: "Stripe".into(), sign_in: SignIn::Key, status: Status::SignIn, key_from: Some("https://example.com/keys".into()), ..Default::default() };
    let answer = |on: Vec<Connection>, shelf: Vec<Connection>, uses: Vec<Use>, added: Option<&str>| UiEvent::Answer { tag: "connections", result: Ok(Response::Connections { connections: on, shelf, uses, added: added.map(Into::into) }) };
    rig.feed(cx, vec![answer(vec![], vec![linear.clone(), stripe.clone()], vec![], None)]);
    assert!(rig.exists(cx, "shelf-linear") && !rig.exists(cx, "connections-on"));

    rig.click(cx, "connection-add-linear");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::ConnectionAdd { id }, .. } if id == "linear")));
    rig.click(cx, "connection-add-stripe");
    assert!(rig.asked().is_empty(), "one at a time");
    rig.feed(cx, vec![answer(vec![linear.clone()], vec![stripe.clone()], vec![], Some("linear"))]);
    let asked = rig.asked();
    let back = asked.iter().find_map(|c| if let Cmd::Ask { req: Request::ConnectionSignIn { id, back }, .. } = c { Some((id.clone(), back.clone())) } else { None }).expect("adding one that signs in goes straight to signing in");
    assert!(back.0 == "linear" && back.1.starts_with("http://127.0.0.1:") && back.1.ends_with("/back"));
    rig.feed(cx, vec![UiEvent::Answer { tag: "connections", result: Ok(Response::ConnectionUrl { url: "http://evil.example/sign-in".into() }) }]);
    assert!(rig.shell.read_with(cx, |s, _| s.error.as_deref().is_some_and(|e| e.contains("safe address")) && s.connection_page.away.is_none()));
    rig.click(cx, "connection-sign-in-linear");
    assert!(rig.exists(cx, "connection-stop-linear"));
    rig.click(cx, "connection-stop-linear");
    assert!(rig.exists(cx, "connection-sign-in-linear"), "waiting for the browser can be stopped");
    rig.asked();
    rig.shell.update(cx, |s, cx| s.connection_back("linear", Some(Came::Code { code: "c1".into(), state: "s1".into() }), cx));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::ConnectionSignedIn { id, code, state }, .. } if id == "linear" && code == "c1" && state == "s1")));

    let ready = Connection { status: Status::On, tools: vec![tool("list_issues", Does::Read), tool("create_issue", Does::Write), tool("delete_issue", Does::Destroy)], events: vec![tessel_proto::connection::Happening { id: "assigned".into(), name: "An issue is assigned to you".into(), ..Default::default() }], ..linear.clone() };
    let used = Use { at_ms: 1, connection: "linear".into(), tool: "create_issue".into(), does: Does::Write, session: None, by: "Engineer".into(), failed: None };
    rig.feed(cx, vec![answer(vec![ready.clone()], vec![stripe.clone()], vec![used], None)]);
    assert!(rig.exists(cx, "connection-tools") && rig.exists(cx, "connection-lately") && !rig.exists(cx, "connection-sign-in-linear"));
    let on = |event: &str| tessel_proto::Trigger::Event { event: event.into() };
    assert_eq!(rig.shell.read_with(cx, |s, _| s.starts(&on("linear/assigned"))), "When an issue is assigned to you");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.starts(&on("mail/new-reply"))), "On new reply in Mail", "one it doesn't know still reads");
    rig.click(cx, "connection-mode-ask");
    assert!(rig.asked().is_empty(), "it's that already");
    rig.click(cx, "connection-mode-read");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::ConnectionMode { id, mode: Mode::Read }, .. } if id == "linear")));
    rig.click(cx, "connection-rm-linear");
    assert!(rig.asked().is_empty(), "removing takes a second click");
    rig.click(cx, "connection-rm-linear");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::ConnectionRemove { id }, .. } if id == "linear")));

    let cut_off = Connection { teams: vec!["engineering".into()], ..linear.clone() };
    rig.feed(cx, vec![answer(vec![cut_off], vec![], vec![], None)]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.connection_page.waiting().len()), 1, "a team waits on it");
    rig.feed(cx, vec![answer(vec![linear.clone()], vec![], vec![], None)]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.connection_page.waiting().len()), 0, "nothing depends on it, so it isn't on Now");

    let desk = tessel_proto::team::Team { id: "desk".into(), name: "Desk".into(), access: Some(tessel_proto::team::Access { servers: [("linear".to_owned(), vec!["list_issues".to_owned()])].into(), ..Default::default() }), ..Default::default() };
    let teams = |here: Vec<tessel_proto::team::Team>| UiEvent::Answer { tag: "teams", result: Ok(Response::Teams { teams: here, shelf: vec![], added: None, drafts: vec![] }) };
    rig.feed(cx, vec![teams(vec![desk.clone()]), answer(vec![], vec![linear.clone(), stripe.clone()], vec![], None)]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.connections_waiting().iter().map(|c| c.id.clone()).collect::<Vec<_>>()), ["linear"], "a team uses it and it was never connected");
    assert!(rig.shell.read_with(cx, |s, _| s.reach_of(&desk).iter().any(|(_, said)| said == "List issues in Linear")));
    let lacking = tessel_proto::team::Team { lacks: vec!["linear isn't added yet: add it in Connections".into(), "Linear has no event called gone".into()], ..desk.clone() };
    assert_eq!(rig.shell.read_with(cx, |s, _| s.still_lacks(&lacking)), ["Linear has no event called gone"], "its row says the first one");
    let on_event = tessel_proto::team::Team { access: None, workflows: vec![tessel_proto::Workflow { on: vec![on("linear/assigned")], ..Default::default() }], ..desk.clone() };
    assert_eq!(rig.shell.read_with(cx, |s, _| s.unconnected(&on_event).len()), 1, "starting on it counts as using it");
    rig.asked();
    rig.feed(cx, vec![UiEvent::Connections]);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::Teams, .. })), "what teams lack is read again");
    rig.shell.update(cx, |s, cx| s.connection_get("linear", cx));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::ConnectionAdd { id }, .. } if id == "linear")));
    let off = Connection { status: Status::Off, server: "npx linear".into(), problems: vec!["its file changed: look it over, and turn it on again".into()], ..linear.clone() };
    rig.feed(cx, vec![answer(vec![off], vec![], vec![], None)]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.connections_waiting().len()), 1);
    rig.asked();
    rig.click(cx, "connection-on");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::ConnectionMode { id, mode: Mode::Ask }, .. } if id == "linear")));
    rig.feed(cx, vec![teams(vec![])]);

    rig.feed(cx, vec![answer(vec![stripe.clone()], vec![linear], vec![], Some("stripe"))]);
    assert!(rig.asked().is_empty(), "a key is typed, so no browser opens");
    rig.click(cx, "connection-key");
    rig.typed(cx, "sk_test_1");
    rig.click(cx, "connection-key-save");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::ConnectionKey { id, key }, .. } if id == "stripe" && key == "sk_test_1")));
    rig.feed(cx, vec![UiEvent::Answer { tag: "connections", result: Err("Stripe didn't take that key".into()) }]);
    assert!(!rig.shell.read_with(cx, |s, cx| s.connection_page.key.read(cx).value().is_empty()), "what was typed is still there to fix");

    rig.click(cx, "connection-new");
    rig.typed(cx, "Notes");
    rig.click(cx, "connection-server");
    rig.typed(cx, "https://notes.example.com/mcp");
    rig.click(cx, "connection-form-add");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::ConnectionNew { name, server }, .. } if name == "Notes" && server == "https://notes.example.com/mcp")));
}

#[gpui_kit::test]
fn designs_are_looked_at_added_chosen_and_removed(cx: &mut TestAppContext) {
    use tessel_proto::Request;
    use tessel_proto::design::{Design, DesignUse, Pattern, Token};
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Idle, None), vec![]);
    rig.layout(cx, r#"{"preset": "default", "factory": true}"#);
    rig.shell.update(cx, |s, cx| s.open_settings(cx));
    let groups = vec![tessel_proto::Group { name: "shop".into(), repos: vec!["/code/shop".into()], links: Vec::new() }];
    rig.feed(cx, vec![UiEvent::DaemonSettings(tessel_proto::DaemonSettings { groups, ..Default::default() })]);
    rig.asked();
    rig.click(cx, "settings-tab-design");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "designs", req: Request::Designs })));
    let list = Pattern { id: "list-row".into(), name: "List row".into(), when: "One of many things".into(), holds: vec!["One line".into()], free: vec!["Its icon".into()], never: vec!["Two buttons".into()], ..Default::default() };
    let slate = Design { slug: "slate".into(), name: "Slate".into(), builtin: true, colors: vec![Token { name: "primary".into(), value: "#5E6AD2".into() }], patterns: vec![list], ..Default::default() };
    let harbor = Design { slug: "harbor".into(), name: "Harbor".into(), from: "https://github.com/acme/harbor".into(), ..Default::default() };
    let answer = |designs: Vec<Design>, added: Option<&str>| UiEvent::Answer { tag: "designs", result: Ok(Response::Designs { designs, default: Some("slate".into()), used: vec![DesignUse { repo: "/code/shop".into(), name: "Slate".into() }], added: added.map(Into::into) }) };
    rig.feed(cx, vec![answer(vec![slate.clone()], None)]);
    assert!(rig.exists(cx, "design-slate") && rig.exists(cx, "design-shown") && rig.exists(cx, "design-use-/code/shop"));
    assert!(!rig.exists(cx, "design-rm-slate"), "tessel's own stay");
    rig.click(cx, "pattern-list-row");
    assert!(rig.exists(cx, "pattern-open"));
    rig.click(cx, "pattern-list-row");
    assert!(!rig.exists(cx, "pattern-open"));

    rig.click(cx, "design-new");
    rig.typed(cx, "github.com/acme/harbor");
    rig.click(cx, "design-add");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "designs", req: Request::DesignAdd { from } } if from == "github.com/acme/harbor")));
    rig.click(cx, "design-add");
    assert!(rig.asked().is_empty(), "once is enough while it's fetched");
    rig.feed(cx, vec![UiEvent::Answer { tag: "designs", result: Err("there's no DESIGN.md there".into()) }]);
    assert!(rig.exists(cx, "design-form"), "what was typed is still there to fix");
    rig.feed(cx, vec![answer(vec![slate.clone(), harbor], Some("harbor"))]);
    assert!(!rig.exists(cx, "design-form"));
    assert!(rig.shell.read_with(cx, |s, cx| s.design_page.from.read(cx).value().is_empty()));
    assert!(rig.exists(cx, "design-rm-harbor"), "the new one is shown");

    rig.click(cx, "design-default");
    rig.click(cx, "design-default-harbor");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::DesignDefault { slug: Some(s) }, .. } if s == "harbor")));
    rig.click(cx, "design-default");
    rig.click(cx, "design-default-none");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::DesignDefault { slug: None }, .. })));
    rig.click(cx, "design-of-/code/shop");
    rig.click(cx, "design-of-/code/shop-harbor");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::DesignUse { repo, slug }, .. } if repo == "/code/shop" && slug == "harbor")));
    rig.click(cx, "design-rm-harbor");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::DesignRemove { slug }, .. } if slug == "harbor")));
    rig.feed(cx, vec![answer(vec![slate], None)]);
    assert!(rig.exists(cx, "design-shown") && !rig.exists(cx, "design-rm-harbor"));
}

#[gpui_kit::test]
fn keys_are_listed_added_with_a_hidden_secret_and_removed(cx: &mut TestAppContext) {
    use tessel_proto::keys::{KeyInfo, KeyUse};
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a, vec![]);
    rig.layout(cx, r#"{"preset": "default", "factory": true}"#);
    rig.shell.update(cx, |s, cx| s.open_settings(cx));
    rig.settle(cx);
    rig.asked();
    rig.click(cx, "settings-tab-keys");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "keys", req: tessel_proto::Request::Keys })));
    let gh = KeyInfo { name: "github".into(), hosts: vec!["api.github.com".into()], env: Some("GH_TOKEN".into()), stored: true, uses: 3, ..Default::default() };
    let used = KeyUse { at_ms: 1, session: None, key: Some("github".into()), host: "api.github.com".into(), method: "GET".into(), path: "/user".into(), allowed: true };
    rig.feed(cx, vec![UiEvent::Answer { tag: "keys", result: Ok(Response::Keys { keys: vec![gh], uses: vec![used], certificate: String::new() }) }]);
    assert!(rig.exists(cx, "keyrow-github"));
    assert!(!rig.exists(cx, "key-form"), "the form waits behind Add");
    rig.click(cx, "key-new");
    let set = |rig: &mut Rig, cx: &mut TestAppContext, f: fn(&Shell) -> Entity<gpui_kit::component::input::InputState>, v: &str| {
        let v = v.to_owned();
        cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| f(s).update(cx, |i, cx| i.set_value(v, window, cx)))).unwrap();
    };
    set(&mut rig, cx, |s| s.key_inputs.name.clone(), "stripe");
    set(&mut rig, cx, |s| s.key_inputs.host.clone(), "api.stripe.com");
    set(&mut rig, cx, |s| s.key_inputs.env.clone(), "STRIPE_KEY");
    set(&mut rig, cx, |s| s.key_inputs.secret.clone(), "sk_live_x");
    rig.click(cx, "key-add");
    let added = rig.asked().into_iter().find_map(|c| match c {
        Cmd::Ask { tag: "keys", req: tessel_proto::Request::KeySet { key, value } } => Some((key, value)),
        _ => None,
    });
    let (key, value) = added.expect("asked to add it");
    assert_eq!((key.name.as_str(), key.hosts.as_slice(), key.env.as_deref(), value.as_deref()), ("stripe", &["api.stripe.com".to_owned()][..], Some("STRIPE_KEY"), Some("sk_live_x")));
    assert!(rig.shell.read_with(cx, |s, cx| s.key_inputs.secret.read(cx).value().is_empty()), "the secret doesn't linger in the form");
    assert!(!rig.exists(cx, "key-form"), "and the form closes");
    let missing = KeyInfo { name: "stripe".into(), hosts: vec!["api.stripe.com".into()], header: "x-api-key".into(), format: "{key}".into(), ..Default::default() };
    let gh = KeyInfo { name: "github".into(), hosts: vec!["api.github.com".into()], stored: true, ..Default::default() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "keys", result: Ok(Response::Keys { keys: vec![gh, missing], uses: vec![], certificate: String::new() }) }]);
    assert!(!rig.exists(cx, "key-fill-github"), "only a key without its secret asks for it");
    rig.click(cx, "key-fill-stripe");
    rig.typed(cx, "sk_live_y");
    rig.click(cx, "key-fill-save");
    let filled = rig.asked().into_iter().find_map(|c| match c {
        Cmd::Ask { tag: "keys", req: tessel_proto::Request::KeySet { key, value } } => Some((key.name, key.header, value)),
        _ => None,
    });
    assert_eq!(filled, Some(("stripe".to_owned(), "x-api-key".to_owned(), Some("sk_live_y".to_owned()))), "how it's sent is kept");
    assert!(!rig.exists(cx, "key-secret-form"));
    rig.click(cx, "key-rm-github");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "keys", req: tessel_proto::Request::KeyRemove { name } } if name == "github")));
}

#[gpui_kit::test]
fn a_calendar_is_connected_with_a_link_that_never_lingers_and_shows_on_now(cx: &mut TestAppContext) {
    use tessel_proto::calendar::{Calendar, CalendarEvent};
    use tessel_proto::keys::KeyInfo;
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Idle, None), vec![]);
    rig.layout(cx, r#"{"preset": "default", "factory": true}"#);
    rig.shell.update(cx, |s, cx| s.open_settings(cx));
    rig.settle(cx);
    rig.click(cx, "settings-tab-you");
    rig.feed(cx, vec![UiEvent::Answer { tag: "profile", result: Ok(Response::Profile { profile: Default::default(), found: vec![] }) }]);
    let keys = |keys: Vec<KeyInfo>| UiEvent::Answer { tag: "keys", result: Ok(Response::Keys { keys, uses: vec![], certificate: String::new() }) };
    rig.feed(cx, vec![keys(vec![])]);
    rig.click(cx, "calendar-new");
    let set = |rig: &mut Rig, cx: &mut TestAppContext, v: &str| {
        let v = v.to_owned();
        cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.calendar_inputs.link.clone().update(cx, |i, cx| i.set_value(v, window, cx)))).unwrap();
    };
    let sent = |rig: &mut Rig| rig.asked().into_iter().find_map(|c| match c {
        Cmd::Ask { tag: "keys", req: tessel_proto::Request::KeySet { key, value } } => Some((key, value)),
        _ => None,
    });
    set(&mut rig, cx, "http://calendar.example.com/me.ics");
    rig.click(cx, "calendar-connect");
    assert!(sent(&mut rig).is_none(), "only https and webcal links are sent");
    assert!(rig.exists(cx, "calendar-form"), "and the form stays to fix it");
    set(&mut rig, cx, "webcal://calendar.example.com/me.ics");
    rig.click(cx, "calendar-connect");
    let (key, value) = sent(&mut rig).expect("asked to keep it");
    assert_eq!((key.name.as_str(), key.hosts.as_slice(), value.as_deref()), ("calendar", &["calendar.example.com".to_owned()][..], Some("webcal://calendar.example.com/me.ics")));
    assert!(rig.shell.read_with(cx, |s, cx| s.calendar_inputs.link.read(cx).value().is_empty()));
    assert!(!rig.exists(cx, "calendar-form"));
    rig.feed(cx, vec![keys(vec![KeyInfo { stored: true, ..key }]), UiEvent::Calendar(Calendar { connected: true, error: Some("Couldn't reach calendar.example.com".into()), ..Default::default() })]);
    assert!(rig.exists(cx, "calendar-row") && rig.exists(cx, "calendar-error"));
    assert!(!rig.exists(cx, "keyrow-calendar"), "it has its own card");

    let now = crate::shell::now_ms();
    let on = CalendarEvent { title: "Design review".into(), start_ms: now - 60_000, end_ms: now + 60_000, ..Default::default() };
    rig.feed(cx, vec![UiEvent::Calendar(Calendar { connected: true, events: vec![on], error: None })]);
    assert!(!rig.exists(cx, "calendar-error"));
    assert!(rig.shell.read_with(cx, |s, _| s.today_el().is_some()));
    rig.feed(cx, vec![UiEvent::Calendar(Calendar::default())]);
    assert!(rig.shell.read_with(cx, |s, _| s.today_el().is_none()), "nothing without a calendar");
}

#[gpui_kit::test]
fn surfaces_bind_to_live_work(cx: &mut TestAppContext) {
    use serde_json::json;
    use tessel_proto::task::{Task, TaskState};
    let mut a = session(1, "Fix login", RunState::Working, None);
    a.cost_usd = 1.5;
    a.updated_ms = crate::shell::now_ms();
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch::default());
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.factory", &json!({"on": true}), window, cx))).unwrap().unwrap();
    let t = |id: &str, state: TaskState| Task { about: None, tweaks: None, starts: None, id: id.into(), title: format!("Task {id}"), spec: String::new(), repo: "/work/api".into(), state, deps: vec![], parent: None, session: None, notes: vec![], plan: false, attempts: 0, troubles: vec![], proof_cost_usd: 0.25, budget_usd: None, risk: None, landed: None, pr: None, issue: None, attachments: vec![], land: None, ask: None, summary: None, changes: vec![], review: None, cleared: false, shots: vec![], files: vec![], options: vec![], building: None, source: None, filed_by: None, link: None, failure: None, tokens: None, week_share: None, also: Vec::new(), outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None, created_ms: 1, updated_ms: 1 };
    rig.feed(cx, vec![
        UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![t("t1", TaskState::Review), t("t2", TaskState::Landed), t("t3", TaskState::Running)] }) },
        UiEvent::Answer { tag: "metrics", result: Ok(Response::Metrics { metrics: tessel_proto::views::Metrics { landed: 4, review: 1, escaped: 1, cost_per_landed: 0.42, spend: vec![(crate::shell::now_ms() - 60_000, 1.5), (crate::shell::now_ms() - 40 * 86_400_000, 900.0)], ..Default::default() } }) },
    ]);
    let bound = |rig: &mut Rig, kind: &str, bind: &str| rig.shell.read_with(cx, |s, _| s.bound_props(kind, json!({"bind": bind, "label": "x"})));
    assert_eq!(bound(&mut rig, "table", "tasks.review")["rows"], json!([["Task t1", "review", "$0.25"]]));
    assert_eq!(bound(&mut rig, "metric", "tasks.running")["value"], json!(1), "running covers everything being worked on");
    assert_eq!(bound(&mut rig, "metric", "factory.cost_per_landed")["value"], "$0.42");
    let escaped = bound(&mut rig, "metric", "factory.escaped");
    assert_eq!((escaped["value"].clone(), escaped["tone"].clone()), (json!(1), json!("error")), "a revert is flagged");
    assert_eq!(bound(&mut rig, "bars", "cost.daily")["items"].as_array().unwrap().last().unwrap()["value"], 1.5, "today's spend lands on today, and a chat's old spending doesn't");
    assert_eq!(bound(&mut rig, "metric", "chats")["value"], 1);
    assert_eq!(bound(&mut rig, "metric", "nothing")["value"], serde_json::Value::Null, "an unknown source leaves the props alone");

}

#[gpui_kit::test]
fn only_pictures_on_screen_are_asked_for(cx: &mut TestAppContext) {
    use serde_json::json;
    use tessel_proto::task::{Task, TaskState};
    let mut rig = watching(cx, "busy");
    rig.asked();
    let named = |i: usize| format!("/home/vercel-sandbox/.tessel/shots/t{i}/home-1440.png");
    let tasks: Vec<Task> = (0..300)
        .map(|i| serde_json::from_value(json!({"id": format!("t{i}"), "title": format!("Task {i}"), "spec": "", "repo": "/work/api", "state": TaskState::Review, "created_ms": 1, "updated_ms": 1, "shots": [named(i)]})).unwrap())
        .collect();
    let wanted = |rig: &mut Rig| rig.asked().into_iter().filter_map(|c| if let Cmd::Ask { req: Request::Shot { path }, .. } = c { Some(path) } else { None }).collect::<Vec<_>>();
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks }) }]);
    assert!(wanted(&mut rig).len() <= 1, "a long list of tasks doesn't load every picture they ever took");
    rig.shell.update(cx, |s, cx| s.open_task("t7".into(), cx));
    rig.settle(cx);
    assert_eq!(wanted(&mut rig), [named(7)], "the open task's picture is asked for, once");
    rig.feed(cx, vec![UiEvent::Connected]);
    assert_eq!(wanted(&mut rig), [named(7)], "and again after the connection comes back without it");
}

#[gpui_kit::test]
fn a_picture_opens_big_and_what_is_marked_on_it_becomes_a_change(cx: &mut TestAppContext) {
    use serde_json::json;
    use tessel_proto::task::{Task, TaskAct, TaskState};
    let mut rig = watching(cx, "busy");
    let shot = |n: &str, w: u32| format!("/home/vercel-sandbox/.tessel/shots/t1/{n}@{w}.png");
    let task: Task = serde_json::from_value(json!({"id": "t1", "title": "A port list", "spec": "", "repo": "/work/api", "state": TaskState::Review, "created_ms": 1, "updated_ms": 1, "shots": [shot("list", 1100), shot("list", 1440), shot("detail", 1100), shot("detail", 1440)]})).unwrap();
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![task.clone()] }) }]);
    rig.shell.update(cx, |s, cx| s.open_task("t1".into(), cx));
    rig.settle(cx);
    assert!(rig.exists(cx, "stage-strip") && rig.exists(cx, "stage-size-1") && rig.exists(cx, "stage-shot"));
    rig.click(cx, "stage-shot");
    assert!(rig.exists(cx, "viewer") && !rig.exists(cx, "viewer-writing"));
    rig.press(cx, "right");
    assert!(rig.exists(cx, "viewer-size-3"), "the arrow goes to the next screen at the same size");
    rig.click(cx, "viewer-picture");
    assert!(rig.exists(cx, "viewer-writing"));
    rig.typed(cx, "Bigger rows");
    rig.press(cx, "enter");
    assert!(rig.exists(cx, "viewer-note-1") && rig.exists(cx, "viewer-pin-1") && !rig.exists(cx, "viewer-writing"));
    rig.click(cx, "viewer-picture");
    rig.press(cx, "escape");
    assert!(rig.exists(cx, "viewer") && !rig.exists(cx, "viewer-writing"), "escape leaves the note first");
    rig.press(cx, "escape");
    assert!(!rig.exists(cx, "viewer"));
    rig.click(cx, "stage-comment");
    assert!(rig.exists(cx, "viewer-note-1"), "a note waits until it's sent");
    rig.asked();
    let sent = |rig: &mut Rig| rig.asked().into_iter().find_map(|c| if let Cmd::Ask { req: Request::TaskAct { id, act: TaskAct::Change { text } }, .. } = c { Some((id, text)) } else { None });
    rig.click(cx, "viewer-send");
    let (id, text) = sent(&mut rig).unwrap();
    assert!(id == "t1" && text.starts_with("Bigger rows (on “Detail”, 1440 wide, ") && text.contains("detail@1440.png"), "{text}");
    assert!(!rig.exists(cx, "viewer"));
    rig.feed(cx, vec![UiEvent::Answer { tag: "task", result: Err("it can't be changed now".into()) }]);
    rig.click(cx, "stage-comment");
    assert!(rig.exists(cx, "viewer-note-1"), "a change that wasn't taken isn't lost");
    rig.press(cx, "escape");
    let merged = Task { state: TaskState::Landed, landed: Some("1a2b3c4".into()), ..task.clone() };
    let goal = Task { id: "g1".into(), plan: true, ..task.clone() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![goal, Task { parent: Some("g1".into()), ..merged.clone() }] }) }]);
    rig.shell.update(cx, |s, cx| s.open_task("t1".into(), cx));
    rig.settle(cx);
    rig.click(cx, "stage-comment");
    rig.asked();
    rig.click(cx, "viewer-send");
    assert_eq!(sent(&mut rig).unwrap().0, "g1", "a finished step's pictures change the goal it belongs to");
    rig.feed(cx, vec![UiEvent::Answer { tag: "task", result: Err("not now".into()) }]);
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![merged] }) }]);
    rig.shell.update(cx, |s, cx| s.open_task("t1".into(), cx));
    rig.settle(cx);
    rig.click(cx, "stage-comment");
    rig.asked();
    rig.click(cx, "viewer-send");
    let told = rig.asked().into_iter().find_map(|c| if let Cmd::Ask { req: Request::Foreman { text, .. }, .. } = c { Some(text) } else { None }).unwrap();
    assert!(told.starts_with("“A port list” (t1) is finished, and I want this changed:\n\nBigger rows"), "merged work can't be changed, so the main agent takes it: {told}");
}

fn png(w: u32, h: u32) -> String {
    use base64::Engine as _;
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(w, h).write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

#[gpui_kit::test]
fn pictures_turn_zoom_pan_and_fill_the_window_and_a_mark_lands_where_it_was_clicked(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, Pixels, Point, point, px};
    use serde_json::json;
    use tessel_proto::task::{Task, TaskState};
    let mut rig = watching(cx, "busy");
    let shot = |n: &str| format!("/home/vercel-sandbox/.tessel/shots/t1/{n}@1440.png");
    let names = ["list", "detail", "empty"].map(shot);
    let task: Task = serde_json::from_value(json!({"id": "t1", "title": "A port list", "spec": "", "repo": "/work/api", "state": TaskState::Review, "created_ms": 1, "updated_ms": 1, "shots": names})).unwrap();
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![task.clone()] }) }]);
    rig.shell.update(cx, |s, cx| s.open_task("t1".into(), cx));
    rig.settle(cx);
    rig.feed(cx, names.iter().map(|n| UiEvent::Answer { tag: "shot", result: Ok(Response::Shot { path: n.clone(), png: png(1440, 900) }) }).collect());
    let at = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.stage_shot.unwrap_or(0));
    rig.press(cx, "right");
    assert_eq!(at(&rig, cx), 1, "the arrow keys turn them as soon as the task is open");
    rig.click(cx, "stage-next");
    assert_eq!(at(&rig, cx), 2);
    rig.press(cx, "right");
    assert_eq!(at(&rig, cx), 0);
    rig.click(cx, "stage-before");
    assert!(at(&rig, cx) == 2 && !rig.exists(cx, "viewer"), "turning doesn't open it");

    rig.click(cx, "stage-shot");
    let bounds = |rig: &mut Rig, cx: &mut TestAppContext, id: &'static str| cx.update_window(rig.window, |_, window, _| window.find(id).bounds()).unwrap();
    let hit = |rig: &mut Rig, cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>, count: usize| {
        cx.update_window(rig.window, |_, window, cx| {
            let left = gpui_kit::MouseButton::Left;
            window.dispatch_event(gpui_kit::MouseMoveEvent { position: from, pressed_button: None, modifiers: Default::default() }.to_platform_input(), cx);
            window.dispatch_event(gpui_kit::MouseDownEvent { button: left, position: from, modifiers: Default::default(), click_count: count, first_mouse: false }.to_platform_input(), cx);
            if from != to {
                window.dispatch_event(gpui_kit::MouseMoveEvent { position: to, pressed_button: Some(left), modifiers: Default::default() }.to_platform_input(), cx);
            }
            window.dispatch_event(gpui_kit::MouseUpEvent { button: left, position: to, modifiers: Default::default(), click_count: count }.to_platform_input(), cx);
        })
        .unwrap();
        rig.settle(cx);
    };
    let fitted = bounds(&mut rig, cx, "viewer-picture");
    rig.press(cx, "cmd-=");
    let closer = bounds(&mut rig, cx, "viewer-picture");
    assert!(closer.size.width > fitted.size.width, "{fitted:?} {closer:?}");
    rig.press(cx, "cmd-0");
    assert_eq!(bounds(&mut rig, cx, "viewer-picture"), fitted);

    let room = bounds(&mut rig, cx, "viewer-room");
    let spot = fitted.origin + point(fitted.size.width * 0.4, fitted.size.height * 0.5);
    hit(&mut rig, cx, spot, spot, 1);
    hit(&mut rig, cx, spot, spot, 2);
    let big = bounds(&mut rig, cx, "viewer-picture");
    assert_eq!(big.size.width, px(1440.), "twice shows it at its own size");
    assert!(!rig.exists(cx, "viewer-writing"), "and leaves no note behind");
    let under = |b: gpui_kit::Bounds<Pixels>, p: Point<Pixels>| ((p.x - b.origin.x) / b.size.width, (p.y - b.origin.y) / b.size.height);
    let (x, y) = under(big, spot);
    assert!((x - 0.4).abs() < 0.02 && (y - 0.5).abs() < 0.1, "what was clicked stays put: {x} {y}");

    let middle = room.center();
    hit(&mut rig, cx, middle, middle + point(px(-60.), px(0.)), 1);
    let panned = bounds(&mut rig, cx, "viewer-picture");
    assert!(panned.origin.x < big.origin.x && !rig.exists(cx, "viewer-writing"), "dragging moves it and marks nothing");
    let (x, y) = under(panned, middle);
    hit(&mut rig, cx, middle, middle, 1);
    rig.typed(cx, "Bigger rows");
    rig.press(cx, "enter");
    let pin = bounds(&mut rig, cx, "viewer-pin-1").center();
    assert!((f32::from(pin.x - middle.x)).abs() < 1.5 && (f32::from(pin.y - middle.y)).abs() < 1.5, "{pin:?} {middle:?}");
    rig.press(cx, "cmd-0");
    let whole = bounds(&mut rig, cx, "viewer-picture");
    let (px_, py) = under(whole, bounds(&mut rig, cx, "viewer-pin-1").center());
    assert!((px_ - x).abs() < 0.01 && (py - y).abs() < 0.01, "the same place at another size");

    rig.click(cx, "viewer-fill");
    let full = bounds(&mut rig, cx, "viewer-picture");
    assert!(full.size.width > fitted.size.width && !rig.exists(cx, "viewer-send") && rig.exists(cx, "viewer-close"));
    let spot = full.origin + point(full.size.width * 0.2, full.size.height * 0.2);
    hit(&mut rig, cx, spot, spot, 1);
    assert!(rig.exists(cx, "viewer-writing") && rig.exists(cx, "viewer-send"), "a click there marks it, beside its note");
    rig.press(cx, "escape");
    rig.press(cx, "cmd-shift-enter");
    assert!(!rig.exists(cx, "viewer-send"));
    rig.press(cx, "escape");
    assert!(rig.exists(cx, "viewer-send"), "escape makes it small again first");
    rig.press(cx, "escape");
    assert!(!rig.exists(cx, "viewer"));
    rig.press(cx, "left");
    assert_eq!(at(&rig, cx), 1, "and the page has the keys again");
}

#[gpui_kit::test]
fn big_tasks_are_planned_from_the_board_and_a_review_can_become_a_rule(cx: &mut TestAppContext) {
    use tessel_proto::task::{Task, TaskAct, TaskState};
    let a = session(1, "Fix login", RunState::Idle, None);
    let dir = layout_dir("plan");
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.factory", &serde_json::json!({"on": true}), window, cx))).unwrap().unwrap();
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    let ls = exec(&mut rig, cx, "ui.ls", serde_json::Value::Null).unwrap();
    let conv = ls["panes"].as_array().unwrap().iter().find(|p| p["module"] == "conversation").map(|p| p["id"].as_str().unwrap().to_owned()).unwrap();
    let new = exec(&mut rig, cx, "pane.split", serde_json::json!({"pane": conv, "dir": "right"})).unwrap()["pane"].as_str().unwrap().to_owned();
    exec(&mut rig, cx, "pane.show", serde_json::json!({"pane": new, "module": "board"})).unwrap();
    rig.settle(cx);
    let t = |id: &str, state: TaskState, parent: Option<&str>| Task { about: None, tweaks: None, starts: None,
        id: id.into(), title: format!("Task {id}"), spec: String::new(), repo: "/work/api".into(), state, deps: vec![], parent: parent.map(str::to_owned), session: Some(a.id),
        notes: vec![], plan: parent.is_none() && state == TaskState::Planned, attempts: 0, troubles: vec![], proof_cost_usd: 0.0, budget_usd: None, risk: None, landed: None, pr: None, issue: None, attachments: vec![], land: None, ask: None, summary: None, changes: vec![], review: None, cleared: false, shots: vec![], files: vec![], options: vec![], building: None, source: None, filed_by: None, link: None, failure: None, tokens: None, week_share: None, also: Vec::new(), outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None, created_ms: 1, updated_ms: 1,
    };
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![
        t("big", TaskState::Planned, None), t("k1", TaskState::Landed, Some("big")), t("k2", TaskState::Running, Some("big")),
        t("draft", TaskState::Draft, None), t("rev", TaskState::Review, None),
    ] }) }]);
    assert!(rig.exists(cx, "stage-task-draft"), "a draft is to do on every page");
    assert!(rig.exists(cx, "stage-task-big") && !rig.exists(cx, "stage-task-k2"), "Now shows a plan as one line with how far it got, not every step");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.tasks.iter().filter(|x| x.parent.as_deref() == Some("big")).count()), 2);
    rig.asked();
    rig.click(cx, "stage-now");
    rig.click(cx, "now-all");
    assert!(rig.exists(cx, "board-row-big") && rig.exists(cx, "board-row-k2") && !rig.exists(cx, "board-row-k1"), "Runs has the steps still going; the landed one is under Done");
    rig.click(cx, "board-row-draft");
    rig.click(cx, "task-plan-draft");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "task", req: tessel_proto::Request::TaskAct { id, act: TaskAct::Plan } } if id == "draft")));
    rig.click(cx, "stage-now");
    rig.click(cx, "now-all");
    rig.click(cx, "board-row-rev");
    assert!(rig.exists(cx, "task-details-rev"));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.task_change.update(cx, |i, cx| i.set_value("never log tokens", window, cx)))).unwrap();
    rig.click(cx, "task-change-rule");
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Ask { tag: "task", req: tessel_proto::Request::TaskAct { id, act: TaskAct::Change { text } } } if id == "rev" && text == "never log tokens")), "the change goes to the agent");
    assert!(asked.iter().any(|c| matches!(c, Cmd::Create { cwd, prompt, worktree: false, .. } if cwd == "/work/api" && prompt.contains("never log tokens") && prompt.contains("House rules live in"))), "and may become a house rule: {asked:?}");
}

#[gpui_kit::test]
fn the_factory_pauses_and_resumes_from_the_board(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let dir = std::env::temp_dir().join(format!("tessel-pause-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut rig = Rig::with_sessions_launched(cx, a, vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    let settings = |paused: bool| tessel_proto::DaemonSettings { week_cap: None, notify: None, groups: Vec::new(), auto_merge: false, roles: Default::default(), autonomy: "agent".into(), bother: String::new(), watchdog: Default::default(), land: "main".into(), pr_format: String::new(), projects: None, parallel: None, no_comments: false, paused, agent_tools: true, models: vec![], lean: true, lean_roles: Default::default() };
    rig.feed(cx, vec![UiEvent::DaemonSettings(settings(false)), UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![] }) }]);
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    exec(&mut rig, cx, "app.factory", serde_json::json!({"on": true})).unwrap();
    rig.settle(cx);
    let ls = exec(&mut rig, cx, "ui.ls", serde_json::Value::Null).unwrap();
    let conv = ls["panes"].as_array().unwrap().iter().find(|p| p["module"] == "conversation").map(|p| p["id"].as_str().unwrap().to_owned()).unwrap();
    let new = exec(&mut rig, cx, "pane.split", serde_json::json!({"pane": conv, "dir": "right"})).unwrap();
    exec(&mut rig, cx, "pane.show", serde_json::json!({"pane": new["pane"], "module": "board"})).unwrap();
    rig.settle(cx);
    rig.click(cx, "stage-now");
    rig.asked();
    rig.click(cx, "board-pause");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::SetSettings(v) if v["paused"] == serde_json::json!(true))), "Pause asks the daemon to pause");
    rig.feed(cx, vec![UiEvent::DaemonSettings(settings(true))]);
    assert!(rig.shell.read_with(cx, |s, _| s.factory_paused()), "and the bar says so");
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: crate::shots::goal::family("busy") }) }]);
    rig.shell.read_with(cx, |s, _| {
        let of = |id: &str| s.tasks.iter().find(|t| t.id == id).unwrap();
        assert_eq!((s.mark_of(of("gb05")).name(), s.doing(of("gb05")).as_str()), ("Paused", "Paused while working"));
        assert_eq!(s.doing(of("gb07")), "Paused while checking");
        assert_eq!(s.mark_of(of("gb08")).name(), "Needs you", "a question still waits");
    });
    rig.click(cx, "now-resume");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::SetSettings(v) if v["paused"] == serde_json::json!(false))));
}

#[gpui_kit::test]
fn the_factory_board_lists_the_work_and_its_actions_run_from_the_palette(cx: &mut TestAppContext) {
    use tessel_proto::task::{Task, TaskAct, TaskState};
    let a = session(1, "Fix login", RunState::Idle, None);
    let dir = layout_dir("factory-board");
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    exec(&mut rig, cx, "app.factory", serde_json::json!({"on": true})).unwrap();
    let t = |id: &str, state: TaskState| Task { about: None, tweaks: None, starts: None,
        id: id.into(), title: format!("Task {id}"), spec: String::new(), repo: "/work/api".into(), state, deps: vec![], parent: None, session: Some(a.id),
        notes: vec![], plan: false, attempts: 0, troubles: vec![], proof_cost_usd: 0.0, budget_usd: None, risk: None, landed: None, pr: None, issue: None, attachments: vec![], land: None, ask: (state == TaskState::Review).then(|| "Which way?".to_owned()), summary: None, changes: vec![tessel_proto::task::FileStat { path: "src/a.rs".into(), added: 3, removed: 1 }], review: None, cleared: false, shots: vec![], files: vec![], options: vec![], building: None, source: None, filed_by: None, link: None, failure: None, tokens: None, week_share: None, also: Vec::new(), outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None, created_ms: 1, updated_ms: 1,
    };
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![t("rev1", TaskState::Review), t("run1", TaskState::Running), t("que1", TaskState::Ready)] }) }]);
    exec(&mut rig, cx, "factory.show", serde_json::json!({"view": "all"})).unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, "board-list") && rig.exists(cx, "board-row-rev1") && rig.exists(cx, "board-row-que1"), "every task in one table");
    assert!(!rig.exists(cx, "board-need-rev1"), "what waits on you isn't repeated above the table");
    exec(&mut rig, cx, "factory.show", serde_json::json!({"view": "now"})).unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, "stage-task-rev1") && rig.exists(cx, "computer-run1") && rig.exists(cx, "stage-task-que1"), "Now has what waits on you, what's running and what's next");
    exec(&mut rig, cx, "factory.show", serde_json::json!({"view": "all"})).unwrap();
    rig.settle(cx);
    rig.click(cx, "board-row-run1");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.stage_pick.clone()).as_deref(), Some("run1"), "a row opens its task");
    assert!(rig.exists(cx, "task-details-run1"));
    rig.asked();
    exec(&mut rig, cx, "task.act", serde_json::json!({"act": "land", "task": "rev"})).unwrap();
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::TaskAct { id, act: TaskAct::Land }, .. } if id == "rev1")), "a prefix names the task");
    exec(&mut rig, cx, "task.act", serde_json::json!({"act": "decide", "task": "all"})).unwrap();
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::TaskAct { id, act: TaskAct::Decide }, .. } if id == "rev1")));
    exec(&mut rig, cx, "task.change", serde_json::json!({"text": "smaller"})).unwrap();
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::TaskAct { id, act: TaskAct::Change { text } }, .. } if id == "run1" && text == "smaller")), "the task showing, when none is named");
    assert!(exec(&mut rig, cx, "task.act", serde_json::json!({"act": "fly"})).is_err());
    let titles = rig.shell.read_with(cx, |s, _| s.palette_items().into_iter().map(|i| i.title.to_string()).collect::<Vec<_>>());
    assert!(titles.iter().any(|t| t == "Factory: Talk to Escher") && titles.iter().any(|t| t == "Drop this task") && titles.iter().any(|t| t == "Task: Task que1"), "{titles:?}");
    exec(&mut rig, cx, "factory.show", serde_json::json!({"view": "talk"})).unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, "talk"));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.talk_input.update(cx, |i, cx| i.set_value("what's stuck? @que1", window, cx)))).unwrap();
    rig.asked();
    rig.click(cx, "talk-send");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::Foreman { text, .. }, .. } if text.starts_with("what's stuck?") && text.contains("que1 (Task que1"))), "a task named with @ goes along");
    std::fs::remove_dir_all(&dir).unwrap();
}


#[gpui_kit::test]
fn the_pull_request_format_shows_tessel_s_until_you_write_your_own(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a, vec![]);
    let set = |format: &str| UiEvent::DaemonSettings(tessel_proto::DaemonSettings { pr_format: format.into(), ..Default::default() });
    let shown = |rig: &Rig, cx: &TestAppContext| rig.shell.read_with(cx, |s, cx| s.profile_inputs.pr_format.read(cx).value().to_string());
    rig.feed(cx, vec![set("")]);
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.settings", &serde_json::json!({"section": "factory"}), window, cx))).unwrap().unwrap();
    rig.settle(cx);
    assert_eq!(shown(&rig, cx), tessel_proto::PR_FORMAT);
    assert!(!rig.exists(cx, "pr-format-save") && !rig.exists(cx, "pr-format-reset"));
    rig.feed(cx, vec![set("## Why\n{summary}")]);
    assert_eq!(shown(&rig, cx), "## Why\n{summary}", "changed by escher, it shows here");
    assert!(!rig.exists(cx, "pr-format-save") && rig.exists(cx, "pr-format-reset"));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.profile_inputs.pr_format.update(cx, |i, cx| i.set_value("## Mine\n{summary}", window, cx)))).unwrap();
    rig.feed(cx, vec![set("## Theirs\n{summary}")]);
    assert_eq!(shown(&rig, cx), "## Mine\n{summary}", "what you're typing is never replaced");
    rig.asked();
    let down = |rig: &mut Rig, cx: &mut TestAppContext, by: f32| {
        cx.update_window(rig.window, |_, window, cx| window.scroll("settings-body", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(by))), cx)).unwrap();
        rig.settle(cx);
    };
    down(&mut rig, cx, -2000.);
    rig.click(cx, "pr-format-save");
    assert!(rig.asked().iter().any(|c| format!("{c:?}").contains("## Mine")));
    rig.click(cx, "pr-format-reset");
    assert_eq!(shown(&rig, cx), tessel_proto::PR_FORMAT);
}

#[gpui_kit::test]
fn the_you_page_saves_docs_and_tools_for_every_agent(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a, vec![]);
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.settings", &serde_json::json!({"section": "you"}), window, cx))).unwrap().unwrap();
    rig.settle(cx);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "profile", req: tessel_proto::Request::Profile })), "opening the page reads the profile");
    let profile: tessel_proto::profile::Profile = serde_json::from_value(serde_json::json!({"about": "I run Orchard.", "links": [{"name": "Orchard docs", "url": "https://docs.orchard.dev"}], "mcp": []})).unwrap();
    rig.feed(cx, vec![UiEvent::Answer { tag: "profile", result: Ok(Response::Profile { profile, found: vec![] }) }]);
    assert!(rig.exists(cx, "profile-link-orchard-docs"));
    assert_eq!(rig.shell.read_with(cx, |s, cx| s.profile_inputs.about.read(cx).value().to_string()), "I run Orchard.", "what's saved is what's shown");
    let newer: tessel_proto::profile::Profile = serde_json::from_value(serde_json::json!({"about": "I run Orchard and kubeops.", "links": [{"name": "Orchard docs", "url": "https://docs.orchard.dev"}]})).unwrap();
    let newest: tessel_proto::profile::Profile = serde_json::from_value(serde_json::json!({"about": "I run Orchard, kubeops and tessel.", "links": [{"name": "Orchard docs", "url": "https://docs.orchard.dev"}]})).unwrap();
    rig.shell.update(cx, |s, cx| {
        s.profile_answer(Ok(Response::Profile { profile: newer, found: vec![] }), cx);
        s.profile_answer(Ok(Response::Profile { profile: newest, found: vec![] }), cx);
    });
    rig.settle(cx);
    assert_eq!(rig.shell.read_with(cx, |s, cx| s.profile_inputs.about.read(cx).value().to_string()), "I run Orchard, kubeops and tessel.", "two answers before a frame: the last one shows");
    assert!(!rig.exists(cx, "profile-about-save"), "and nothing reads as unsaved");
    rig.click(cx, "settings-tab-agents");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "profile", req: tessel_proto::Request::Profile })), "the agents page reads it too");
    rig.click(cx, "settings-tab-you");
    rig.asked();
    rig.click(cx, "profile-link-orchard-docs-rm");
    match rig.asked().as_slice() {
        [Cmd::Ask { req: tessel_proto::Request::ProfileSet { profile }, .. }] => assert!(profile.links.is_empty()),
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn you_pick_which_slack_account_the_main_agent_answers(cx: &mut TestAppContext) {
    let a = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, a, vec![]);
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.settings", &serde_json::json!({"section": "agents"}), window, cx))).unwrap().unwrap();
    rig.settle(cx);
    let shown = |rig: &mut Rig, cx: &mut TestAppContext, p: serde_json::Value| {
        let profile = serde_json::from_value(p).unwrap();
        rig.feed(cx, vec![UiEvent::Answer { tag: "profile", result: Ok(Response::Profile { profile, found: vec![] }) }]);
        rig.asked();
    };
    let saved = |rig: &mut Rig| match rig.asked().as_slice() {
        [Cmd::Ask { req: tessel_proto::Request::ProfileSet { profile }, .. }] => (profile.slack_me.clone(), profile.slack_askers.clone()),
        other => panic!("{other:?}"),
    };
    shown(&mut rig, cx, serde_json::json!({}));
    assert!(!rig.exists(cx, "slack-me-nobody"), "with nobody in Slack there's nothing to pick");
    shown(&mut rig, cx, serde_json::json!({"slack_askers": ["U0SEB000", "U0ANA000"]}));
    rig.click(cx, "slack-me-U0SEB000");
    assert_eq!(saved(&mut rig).0, "U0SEB000");
    shown(&mut rig, cx, serde_json::json!({"slack_askers": ["U0SEB000", "U0ANA000"], "slack_me": "U0SEB000"}));
    rig.click(cx, "slack-me-nobody");
    assert_eq!(saved(&mut rig).0, "");
    rig.click(cx, "asker-slack-U0SEB000-rm");
    assert_eq!(saved(&mut rig), (String::new(), vec!["U0ANA000".to_owned()]), "someone removed isn't you any more");
}

#[gpui_kit::test]
fn later_hides_what_needs_you_until_its_time_and_wake_brings_it_back(cx: &mut TestAppContext) {
    use tessel_proto::task::{Snoozed, Task, TaskAct, TaskState};
    let a = session(1, "Fix login", RunState::Idle, None);
    let dir = layout_dir("factory-later");
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    exec(&mut rig, cx, "app.factory", serde_json::json!({"on": true})).unwrap();
    let t = |id: &str, snoozed: Option<Snoozed>| Task { about: None, tweaks: None, starts: None,
        id: id.into(), title: format!("Task {id}"), spec: String::new(), repo: "/work/api".into(), state: TaskState::Review, deps: vec![], parent: None, session: None,
        notes: vec![], plan: false, attempts: 0, troubles: vec![], proof_cost_usd: 0.0, budget_usd: None, risk: None, landed: None, pr: None, issue: None, attachments: vec![], land: None, ask: Some("Which way?".into()), summary: None, changes: vec![], review: None, cleared: false, shots: vec![], files: vec![], options: vec![], building: None, source: None, filed_by: None, link: None, failure: None, tokens: None, week_share: None, also: Vec::new(), outcome: None, snoozed, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None, created_ms: 1, updated_ms: 1,
    };
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![t("rev1", None), t("rev2", None)] }) }]);
    exec(&mut rig, cx, "factory.show", serde_json::json!({"view": "now"})).unwrap();
    rig.settle(cx);
    rig.asked();
    let snoozes = |rig: &mut Rig| rig.asked().into_iter().filter_map(|c| match c {
        Cmd::Ask { req: tessel_proto::Request::TaskAct { id, act: TaskAct::Snooze { until_ms } }, .. } => Some((id, until_ms)),
        _ => None,
    }).collect::<Vec<_>>();

    rig.click(cx, "later-rev1");
    assert!(rig.exists(cx, "later-rev1-0") && !rig.exists(cx, "later-rev2-0"), "Later offers its times on that one only");
    rig.click(cx, "later-rev1-0");
    let now = crate::shell::now_ms();
    match snoozes(&mut rig).as_slice() {
        [(id, Some(until))] => assert!(id == "rev1" && (now + 3_500_000..now + 3_700_000).contains(until), "an hour from now: {until}"),
        other => panic!("{other:?}"),
    }

    let held = Snoozed { until_ms: now + 3_600_000, on: String::new() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![t("rev1", Some(held)), t("rev2", None)] }) }]);
    assert!(!rig.exists(cx, "stage-task-rev1") && rig.exists(cx, "stage-task-rev2"), "a snoozed ask leaves Needs you");
    assert!(rig.exists(cx, "now-snoozed") && !rig.exists(cx, "now-wake-rev1"), "it is counted, not shown");
    rig.click(cx, "now-snoozed");
    rig.click(cx, "now-wake-rev1");
    assert_eq!(snoozes(&mut rig), [("rev1".to_owned(), None)], "Wake brings it back now");

    let gone = Snoozed { until_ms: now.saturating_sub(1), on: String::new() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![t("rev1", Some(gone)), t("rev2", None)] }) }]);
    assert!(rig.exists(cx, "stage-task-rev1"), "a snooze that has run out is back on its own");
}

#[gpui_kit::test]
fn a_working_rows_ring_in_runs_turns_with_the_display_not_with_the_list(cx: &mut TestAppContext) {
    use tessel_proto::task::{Task, TaskState};
    let a = session(1, "Fix login", RunState::Idle, None);
    let dir = layout_dir("factory-rings");
    let mut rig = Rig::with_sessions_launched(cx, a.clone(), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    let exec = |rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value| cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    exec(&mut rig, cx, "app.factory", serde_json::json!({"on": true})).unwrap();
    let t = |id: &str, state: TaskState| Task { about: None, tweaks: None, starts: None,
        id: id.into(), title: format!("Task {id}"), spec: String::new(), repo: "/work/api".into(), state, deps: vec![], parent: None, session: None,
        notes: vec![], plan: false, attempts: 0, troubles: vec![], proof_cost_usd: 0.0, budget_usd: None, risk: None, landed: None, pr: None, issue: None, attachments: vec![], land: None, ask: None, summary: None, changes: vec![], review: None, cleared: false, shots: vec![], files: vec![], options: vec![], building: None, source: None, filed_by: None, link: None, failure: None, tokens: None, week_share: None, also: Vec::new(), outcome: None, snoozed: None, branch: None, resume: None, early: None, live: None, stands: None, accept: Vec::new(), walk: false, tried: Vec::new(), found: Vec::new(), due_ms: None, onto: None, finish: None, worker: None, created_ms: 1, updated_ms: 1,
    };
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![t("run1", TaskState::Running), t("run2", TaskState::Proving), t("que1", TaskState::Ready)] }) }]);
    exec(&mut rig, cx, "factory.show", serde_json::json!({"view": "all"})).unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, "board-row-run1"));
    assert_eq!(crate::shell::rings_held("stage"), 1, "a row being worked on has a ring, drawn by the overlay that repaints every frame; one being checked has a still mark");
}

#[gpui_kit::test]
fn what_went_wrong_in_a_chat_names_it(cx: &mut TestAppContext) {
    let mut rig = Rig::with_sessions(cx, session(1, "Fix the bug", RunState::Idle, None), vec![]);
    let named = |rig: &mut Rig, cx: &mut TestAppContext| rig.shell.update(cx, |s, _| s.notice_chat());
    rig.feed(cx, vec![UiEvent::Error { said: "No such branch.".into(), about: Some(sid(1)) }]);
    assert_eq!(named(&mut rig, cx).as_deref(), Some("Fix the bug"));
    rig.feed(cx, vec![UiEvent::Error { said: "Not signed in.".into(), about: None }]);
    assert_eq!(named(&mut rig, cx), None, "one that isn't about a chat names none");
}

#[gpui_kit::test]
fn what_went_wrong_shows_wherever_you_are_and_can_be_closed(cx: &mut TestAppContext) {
    let mut rig = Rig::with_sessions(cx, session(1, "Fix the bug", RunState::Idle, None), vec![]);
    for (cmd, args) in [("app.factory", serde_json::json!({"on": true})), ("app.view", serde_json::json!({"view": "factory"}))] {
        cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap().unwrap();
        rig.settle(cx);
    }
    rig.shell.update(cx, |s, _| s.error = None);
    rig.settle(cx);
    assert!(!rig.exists(cx, "notice"));
    rig.shell.update(cx, |s, cx| s.allow_pending(cx));
    rig.settle(cx);
    assert!(rig.exists(cx, "notice"), "said over the factory, not only in a chat");
    rig.click(cx, "notice-close");
    rig.settle(cx);
    assert!(!rig.exists(cx, "notice"));
}

fn watching(cx: &mut TestAppContext, scene: &str) -> Rig {
    let dir = layout_dir(&format!("goal-{scene}-{}", uuid::Uuid::new_v4()));
    let mut rig = Rig::with_sessions_launched(cx, session(1, "Fix login", RunState::Idle, None), vec![], Launch { ui: Some(dir.join("ui.json")), ..Launch::default() });
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.factory", &serde_json::json!({"on": true}), window, cx))).unwrap().unwrap();
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.view", &serde_json::json!({"view": "factory"}), window, cx))).unwrap().unwrap();
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: crate::shots::goal::family(scene) }) }]);
    looks(&mut rig);
    rig.shell.update(cx, |s, cx| {
        s.stage_pick_now(Some(crate::shots::goal::id(scene)));
        cx.notify();
    });
    rig.settle(cx);
    rig
}

fn widen(rig: &mut Rig, cx: &mut TestAppContext, w: f32) {
    cx.simulate_window_resize(rig.window, gpui_kit::size(gpui_kit::px(w), gpui_kit::px(1000.)));
    rig.settle(cx);
}

fn run_command(rig: &mut Rig, cx: &mut TestAppContext, cmd: &str, args: serde_json::Value) -> Result<(), String> {
    let done = cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec(cmd, &args, window, cx))).unwrap();
    rig.settle(cx);
    done.map(|_| ()).map_err(|e| e.to_string())
}

fn looks(rig: &mut Rig) -> Vec<(String, bool)> {
    rig.asked().into_iter().filter_map(|c| match c {
        Cmd::Ask { tag: "goal.look", req: tessel_proto::Request::TaskLook { id, frame } } => Some((id, frame)),
        _ => None,
    }).collect()
}

fn answer_goal(rig: &mut Rig, cx: &mut TestAppContext) {
    let answers: Vec<UiEvent> = rig.asked().into_iter().filter_map(|c| match c {
        Cmd::Ask { tag, req } => crate::shots::goal::answer(&req).map(|r| UiEvent::Answer { tag, result: Ok(r) }),
        _ => None,
    }).collect();
    rig.feed(cx, answers);
}

#[gpui_kit::test]
fn a_goal_s_machines_are_looked_at_only_while_its_page_is_shown(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let mut first: Vec<String> = looks(&mut rig).into_iter().map(|(id, _)| id).collect();
    first.sort();
    assert_eq!(first, ["gb05", "gb06", "gb07"], "each machine at work is asked once, and only once until it answers");
    rig.settle(cx);
    assert_eq!(looks(&mut rig), vec![]);
    let look = |id: &str, frame: bool| UiEvent::Answer { tag: "goal.look", result: Ok(crate::shots::goal::answer(&tessel_proto::Request::TaskLook { id: id.into(), frame }).unwrap()) };
    rig.feed(cx, vec![look("gb05", false), look("gb06", false)]);
    let again = looks(&mut rig);
    assert!(again.contains(&("gb05".into(), false)) && again.contains(&("gb06".into(), false)), "a tile shows words, so no picture is made for it: {again:?}");
    rig.feed(cx, vec![look("gb05", false)]);
    looks(&mut rig);
    rig.shell.update(cx, |s, cx| {
        s.stage_pick_now(Some("gb05".into()));
        cx.notify();
    });
    rig.settle(cx);
    rig.feed(cx, vec![look("gb05", false)]);
    assert!(looks(&mut rig).contains(&("gb05".into(), true)), "its own page asks for the picture right away");
    rig.feed(cx, vec![look("gb05", true)]);
    assert!(looks(&mut rig).contains(&("gb05".into(), true)), "and keeps asking while there is one");
    rig.shell.update(cx, |s, cx| {
        s.stage_pick_now(Some("gb08".into()));
        cx.notify();
    });
    rig.settle(cx);
    looks(&mut rig);
    rig.settle(cx);
    assert_eq!(looks(&mut rig), vec![], "nothing is asked from another page");
    cx.update_window(rig.window, |_, window, cx| {
        rig.shell.update(cx, |s, cx| {
            s.stage_pick_now(Some("goal-busy".into()));
            s.exec("app.view", &serde_json::json!({"view": "chats"}), window, cx)
        })
    }).unwrap().unwrap();
    std::thread::sleep(Duration::from_millis(2600));
    rig.settle(cx);
    assert_eq!(looks(&mut rig), vec![], "nor with the goal picked but the chats on screen");
}

#[gpui_kit::test]
fn a_goal_s_card_opens_its_task_and_its_task_leads_back(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    widen(&mut rig, cx, 1000.);
    assert!(rig.exists(cx, "goal-page") && rig.exists(cx, "goal-board") && rig.exists(cx, "computer-gb05") && !rig.exists(cx, "goal-item-search"));
    assert!(rig.exists(cx, "goal-asked"), "what was asked for stays in the overview");
    rig.click(cx, "task-part-brief");
    assert!(!rig.exists(cx, "goal-asked") && rig.exists(cx, "goal-item-search") && !rig.exists(cx, "goal-board"), "one part at a time");
    rig.click(cx, "task-part-activity");
    assert!(rig.exists(cx, "said-0") && !rig.exists(cx, "goal-item-search"));
    rig.click(cx, "task-part-overview");
    assert!(!rig.exists(cx, "goal-card-gb11"), "a dropped task is not work that is done");
    rig.click(cx, "goal-card-gb08");
    assert!(!rig.exists(cx, "goal-page"));
    assert_eq!(rig.shell.read_with(cx, |s, _| s.stage_pick.clone()).as_deref(), Some("gb08"));
    rig.click(cx, "task-goal-gb08");
    assert!(rig.exists(cx, "goal-page"));
}

#[gpui_kit::test]
fn a_project_keeps_its_board_issues_and_rules_together(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let repo = rig.shell.read_with(cx, |s, _| s.tasks[0].repo.clone());
    rig.click(cx, "stage-project-lantern");
    assert!(rig.exists(cx, "goal-board") && rig.exists(cx, "project-goals"));
    rig.asked();
    rig.click(cx, "project-tab-issues");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "issues", req: tessel_proto::Request::IssueList { repo: r } } if *r == repo)));
    assert!(!rig.exists(cx, "goal-board"));
    rig.click(cx, "project-checkup-go");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "checkup", req: tessel_proto::Request::Checkup { repo: r } } if *r == repo)));
    rig.click(cx, "project-tab-rules");
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Ask { tag: "board.rules", req: tessel_proto::Request::RulesFor { repo: r } } if *r == repo)));
    assert!(asked.iter().any(|c| matches!(c, Cmd::Ask { tag: "board.lessons", req: tessel_proto::Request::Learned { repo: Some(r) } } if *r == repo)));
    rig.click(cx, "stage-project-lantern");
    assert!(rig.exists(cx, "goal-board"), "the sidebar opens the board");
}

#[gpui_kit::test]
fn done_work_is_archived_one_by_one_or_all_at_once(cx: &mut TestAppContext) {
    use tessel_proto::task::{Task, TaskAct, TaskState};
    let mut rig = watching(cx, "busy");
    let now = crate::shell::now_ms();
    let (done, old): (Vec<Task>, Task) = rig.shell.read_with(cx, |s, _| {
        let base = s.tasks.iter().find(|t| t.id == "gb05").unwrap().clone();
        let made = |id: &str, days: u64| Task { id: id.into(), title: id.into(), parent: None, state: TaskState::Landed, pr: None, landed: Some("abcdef1234".into()), session: None, worker: None, cleared: false, updated_ms: now - days * 86_400_000, ..base.clone() };
        (vec![made("d1", 0), made("d2", 2)], made("d3", 4))
    });
    let mut over = done[0].clone();
    (over.id, over.parent, over.plan) = ("over".into(), None, true);
    let step = Task { id: "step".into(), parent: Some("over".into()), ..done[0].clone() };
    rig.feed(cx, done.iter().cloned().chain([old, over, step]).map(UiEvent::Task).collect());
    rig.click(cx, "stage-project-lantern");
    rig.shell.update(cx, |s, cx| {
        s.stage_open.insert("goal-lane-done".into());
        cx.notify();
    });
    rig.settle(cx);
    assert!(rig.exists(cx, "goal-card-d1") && rig.exists(cx, "goal-card-d2") && !rig.exists(cx, "goal-card-d3"), "finished work stays for three days");
    assert!(rig.exists(cx, "project-goal-over") && !rig.exists(cx, "goal-card-step"), "a finished goal speaks for its steps");
    let cleared = |rig: &mut Rig| -> std::collections::BTreeSet<String> {
        rig.asked().into_iter().filter_map(|c| match c {
            Cmd::Ask { tag: "task", req: tessel_proto::Request::TaskAct { id, act: TaskAct::Clear } } => Some(id),
            _ => None,
        }).collect()
    };
    rig.asked();
    rig.click(cx, "goal-card-d1-away");
    assert_eq!(cleared(&mut rig).into_iter().collect::<Vec<_>>(), ["d1"]);
    assert!(rig.exists(cx, "project-page"), "archiving a card doesn't open it");
    rig.click(cx, "lane-archive-all");
    let all = cleared(&mut rig);
    assert!(all.contains("d1") && all.contains("d2"));
    let unfinished = rig.shell.read_with(cx, |s, _| s.tasks.iter().any(|t| all.contains(&t.id) && !t.state.finished()));
    assert!(!unfinished, "only finished work goes");
    let gone: Vec<Task> = done.into_iter().map(|t| Task { cleared: true, ..t }).collect();
    rig.feed(cx, gone.into_iter().map(UiEvent::Task).collect());
    assert!(!rig.exists(cx, "goal-card-d1") && !rig.exists(cx, "goal-card-d2"));
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "d1"})).unwrap();
    rig.asked();
    rig.click(cx, "task-restore-d1");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "task", req: tessel_proto::Request::TaskAct { id, act: TaskAct::Restore } } if id == "d1")));
}

#[gpui_kit::test]
fn a_goal_goes_back_to_its_project(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let pick = |rig: &Rig, cx: &TestAppContext| rig.shell.read_with(cx, |s, _| s.stage_pick.clone()).unwrap_or_default();
    rig.click(cx, "stage-project-lantern");
    assert!(rig.exists(cx, "project-page") && rig.exists(cx, "goal-board") && rig.exists(cx, "goal-card-gb05"));
    assert!(!rig.exists(cx, "agent-gb05"), "a card is said once");
    rig.click(cx, "project-goal-goal-busy");
    assert!(rig.exists(cx, "goal-page"));
    rig.click(cx, "work-back");
    assert!(rig.exists(cx, "project-page"), "{}", pick(&rig, cx));
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "lantern"})).unwrap();
    assert!(rig.exists(cx, "project-page"));
    rig.shell.read_with(cx, |s, _| {
        let sum = s.repo_tally(&s.tasks[0].repo);
        assert_eq!((sum.working, sum.checking, sum.asking), (2, 1, 1), "as many as its columns hold");
        assert_eq!((sum.working, sum.checking), (2, 1));
    });
    rig.click(cx, "work-new");
    assert!(rig.exists(cx, "talk") && rig.exists(cx, "escher-hello") && rig.exists(cx, "talk-about-clear"), "work starts in a new chat that knows the project");
}

#[gpui_kit::test]
fn a_running_task_is_steered_from_its_page(cx: &mut TestAppContext) {
    use tessel_proto::task::TaskAct;
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "gb06"})).unwrap();
    answer_goal(&mut rig, cx);
    rig.settle(cx);
    assert!(rig.exists(cx, "big-screen") && rig.exists(cx, "latest-steps") && rig.exists(cx, "task-changed"), "what it's doing, what it did, what it changed");
    rig.click(cx, "task-part-request");
    assert!(!rig.exists(cx, "big-screen"));
    rig.click(cx, "task-part-overview");
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.task_change.update(cx, |i, cx| i.set_value("name it after the deployment", window, cx)))).unwrap();
    rig.asked();
    rig.click(cx, "task-change-send");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::TaskAct { id, act: TaskAct::Change { text } }, .. } if id == "gb06" && text == "name it after the deployment")));
    assert!(rig.exists(cx, "task-change"), "and there's room for the next one");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "gb07"})).unwrap();
    assert!(rig.exists(cx, "task-stages") && !rig.exists(cx, "task-change"), "while it's checked there's nobody to tell");
    rig.click(cx, "task-drop-gb07");
    assert!(rig.exists(cx, "task-change") && rig.exists(cx, "task-change-cancel"));
}

#[gpui_kit::test]
fn a_tasks_app_opens_from_its_page_and_its_link_can_be_copied(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "gb06"})).unwrap();
    rig.asked();
    rig.click(cx, "task-app-copy-gb06");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "app.link", req: Request::AppLink { task: Some(id), close: false, .. } } if id == "gb06")));
    assert!(!rig.exists(cx, "task-app-open-gb06"), "asked once, not twice");
    let link = Response::AppLink { url: Some("https://sb-x.vercel.run/?tessel=k".into()), task: None, port: 41000, running: true, apps: vec![] };
    rig.feed(cx, vec![UiEvent::Answer { tag: "app.link", result: Ok(link) }]);
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("https://sb-x.vercel.run/?tessel=k"));
    rig.click(cx, "task-app-open-gb06");
    rig.feed(cx, vec![UiEvent::Answer { tag: "app.link", result: Err("no dev server is running there".into()) }]);
    assert!(rig.exists(cx, "task-app-open-gb06"));
    assert_eq!(rig.shell.read_with(cx, |s, _| s.error.clone()).as_deref(), Some("no dev server is running there"));
}

#[gpui_kit::test]
fn finished_work_with_a_screen_opens_to_be_changed_once_its_app_answers(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "gb06"})).unwrap();
    cx.update_window(rig.window, |_, _, cx| rig.shell.update(cx, |s, cx| {
        let t = s.tasks.iter_mut().find(|t| t.id == "gb06").unwrap();
        (t.state, t.shots) = (tessel_proto::task::TaskState::Landed, vec!["/tmp/a.png".into()]);
        cx.notify();
    })).unwrap();
    rig.settle(cx);
    assert!(!rig.exists(cx, "task-app-copy-gb06"), "there's nothing running to share");
    rig.asked();
    rig.click(cx, "task-app-open-gb06");
    let asked = |rig: &mut Rig, of: &str| rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "app.link", req: Request::AppLink { task: Some(id), edits: true, .. } } if id == of));
    assert!(asked(&mut rig, "gb06"));
    let coming = Response::AppLink { url: None, task: Some("made1".into()), port: 0, running: false, apps: vec![] };
    rig.feed(cx, vec![UiEvent::Answer { tag: "app.link", result: Ok(coming) }]);
    assert!(!rig.exists(cx, "task-app-open-gb06") && !asked(&mut rig, "made1"), "it's on its way");
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    cx.run_until_parked();
    assert!(asked(&mut rig, "made1"), "and it looks again by itself");
}

#[gpui_kit::test]
fn what_was_built_downloads_from_the_page_of_the_work_it_came_from(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "gb06"})).unwrap();
    rig.settle(cx);
    assert!(!rig.exists(cx, "task-file-0"));
    cx.update_window(rig.window, |_, _, cx| rig.shell.update(cx, |s, cx| {
        let mut built = s.tasks.iter().find(|t| t.id == "gb06").unwrap().clone();
        (built.id, built.tweaks, built.spec) = ("built1".into(), Some("gb06".into()), tessel_proto::task::BUILDS.into());
        built.files = vec![tessel_proto::task::TaskFile { name: "app-1.0-mac.zip".into(), path: "/x".into(), size: 5_000_000, at_ms: 1 }];
        s.tasks.push(built);
        cx.notify();
    })).unwrap();
    rig.settle(cx);
    rig.asked();
    rig.click(cx, "task-file-0");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "built.file", req: Request::Download { task, fresh: false, .. } } if task == "built1")));
    rig.feed(cx, vec![UiEvent::Answer { tag: "built.file", result: Ok(Response::Downloads { files: vec![], task: None }) }]);
    assert!(rig.shell.read_with(cx, |s, _| s.error.clone()).is_some_and(|e| e.starts_with("app-1.0-mac.zip is gone")));
}

#[gpui_kit::test]
fn a_question_can_be_answered_as_soon_as_its_task_opens(cx: &mut TestAppContext) {
    use tessel_proto::task::TaskAct;
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    let open = |rig: &mut Rig, cx: &mut TestAppContext, id: &str| {
        run_command(rig, cx, "factory.show", serde_json::json!({"view": "all"})).unwrap();
        cx.update_window(rig.window, |_, _, cx| rig.shell.update(cx, |s, cx| { s.stage_pick_now(Some(id.to_owned())); cx.notify(); })).unwrap();
        rig.settle(cx);
    };
    let says = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, cx| s.task_change.read(cx).value().to_string());
    open(&mut rig, cx, "gb08");
    assert!(rig.exists(cx, "task-change") && rig.exists(cx, "task-change-send") && !rig.exists(cx, "task-change-gb08"), "the answer goes right under the question");
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.task_change.update(cx, |i, cx| i.set_value("one hour", window, cx)))).unwrap();
    open(&mut rig, cx, "gb05");
    assert!(rig.exists(cx, "task-change") && rig.exists(cx, "task-stages") && rig.exists(cx, "right-now"), "a running task can be steered");
    assert_eq!(says(&rig, cx), "", "what was typed for one task never goes to another");
    open(&mut rig, cx, "gb08");
    assert_eq!(says(&rig, cx), "one hour", "and it is still there on the way back");
    rig.asked();
    rig.click(cx, "task-change-send");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::TaskAct { id, act: TaskAct::Change { text } }, .. } if id == "gb08" && text == "one hour")));
    assert_eq!(says(&rig, cx), "");
}

#[gpui_kit::test]
fn a_goal_s_only_question_is_answered_at_the_top_and_said_once(cx: &mut TestAppContext) {
    use tessel_proto::task::TaskAct;
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    assert!(rig.exists(cx, "task-change") && rig.exists(cx, "goal-card-gb08") && !rig.exists(cx, "task-change-gb08") && !rig.exists(cx, "task-drop-gb08"));
    assert!(!rig.exists(cx, "task-land-gb08"), "merging is on the page of the task it merges");
    rig.asked();
    rig.click(cx, "task-decide-gb08");
    assert!(rig.exists(cx, "goal-page"), "answering stays on the page");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::TaskAct { id, act: TaskAct::Decide, .. }, .. } if id == "gb08")));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.task_change.update(cx, |i, cx| i.set_value("one hour", window, cx)))).unwrap();
    rig.click(cx, "task-change-send");
    assert!(rig.exists(cx, "goal-page"));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::TaskAct { id, act: TaskAct::Change { text }, .. }, .. } if id == "gb08" && text == "one hour")), "the answer goes to the task that asked");
    rig.click(cx, "goal-change");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.changing_task.clone()).as_deref(), Some("goal-busy"));
    rig.click(cx, "task-change-cancel");
    let mut all = crate::shots::goal::family("busy");
    if let Some(t) = all.iter_mut().find(|t| t.id == "gb07") {
        t.state = tessel_proto::task::TaskState::Review;
        t.ask = Some("Should the gap show how long it was?".into());
    }
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: all }) }]);
    assert!(!rig.exists(cx, "task-change") && rig.exists(cx, "task-change-gb08") && rig.exists(cx, "task-change-gb07"), "with several, each is answered from its card");
}

#[gpui_kit::test]
fn a_task_that_fails_its_checks_lists_them(cx: &mut TestAppContext) {
    use tessel_proto::proof::{Proof, Verified};
    let mut rig = watching(cx, "busy");
    answer_goal(&mut rig, cx);
    let mut all = crate::shots::goal::family("busy");
    if let Some(t) = all.iter_mut().find(|t| t.id == "gb08") {
        t.session = Some(sid(1));
        t.failure = Some(tessel_proto::task::FailureClass::VerifyFailed);
        t.ask = Some("It still fails its checks after 2 tries: `cargo test -q` fails".into());
    }
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: all }) }]);
    rig.click(cx, "goal-card-gb08");
    assert!(rig.exists(cx, "task-checks-failed"), "the check it names is listed even before its results are here");
    let ran = |command: &str, ok: bool| Verified { command: command.into(), ok, output: String::new(), ms: 1, rule: None };
    let mut chat = session(1, "Fix login", RunState::Idle, None);
    chat.proof = Some(Proof { verify: vec![ran("cargo fmt --check", true), ran("cargo test -q", false)], ..Proof::default() });
    rig.feed(cx, vec![UiEvent::Session(chat.clone())]);
    assert!(rig.exists(cx, "task-checks-failed") && !rig.exists(cx, "task-checks"), "all of them in one list");
    chat.proof = Some(Proof { verify: vec![ran("cargo fmt --check", true)], ..Proof::default() });
    rig.feed(cx, vec![UiEvent::Session(chat.clone())]);
    assert!(!rig.exists(cx, "task-checks-failed") && rig.exists(cx, "task-checks") && !rig.exists(cx, "task-checks-skipped"));
    let idle = Verified { output: format!("{}nothing in this change reaches it", tessel_proto::proof::NOT_REACHED), ..ran("pnpm test:e2e", true) };
    chat.proof = Some(Proof { verify: vec![ran("cargo fmt --check", true), idle], ..Proof::default() });
    rig.feed(cx, vec![UiEvent::Session(chat)]);
    assert!(rig.exists(cx, "task-checks-skipped"), "a suite that didn't run isn't shown as passed");
}

#[gpui_kit::test]
fn a_goal_that_asks_is_answered_on_its_page(cx: &mut TestAppContext) {
    use tessel_proto::task::TaskAct;
    let mut rig = watching(cx, "needs");
    answer_goal(&mut rig, cx);
    assert!(rig.exists(cx, "goal-page") && rig.exists(cx, "task-change") && !rig.exists(cx, "task-change-goal-needs"));
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.task_change.update(cx, |i, cx| i.set_value("it is in the vault", window, cx)))).unwrap();
    rig.asked();
    rig.click(cx, "task-change-send");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { req: Request::TaskAct { id, act: TaskAct::Change { text }, .. }, .. } if id == "goal-needs" && text == "it is in the vault")));
}

#[gpui_kit::test]
fn a_new_goal_leaves_out_what_it_has_none_of(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "new");
    answer_goal(&mut rig, cx);
    assert!(rig.exists(cx, "goal-page") && rig.exists(cx, "goal-asked"));
    assert!(rig.exists(cx, "computer-goal-new"), "its planner's computer is there from the start");
    assert!(!rig.exists(cx, "goal-board") && !rig.exists(cx, "goal-item-sign-in"));
}

#[test]
fn a_command_is_shown_as_typed_and_prose_starts_with_a_capital() {
    use crate::shell::sentence;
    assert_eq!(sentence("kubectl rollout restart deploy/api -n shop"), "kubectl rollout restart deploy/api -n shop");
    assert_eq!(sentence("./scripts/dev.sh"), "./scripts/dev.sh");
    assert_eq!(sentence("make -j4 test"), "make -j4 test");
    assert_eq!(sentence("running cargo test -q"), "Running cargo test -q");
    assert_eq!(sentence("find the slow query"), "Find the slow query");
}

#[gpui_kit::test]
fn a_new_chat_starts_from_the_pull_request_picked_for_it(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let mut api = session(1, "Fix login", RunState::Idle, None);
    api.cwd = "/work/api".into();
    api.worktree = None;
    rig.feed(cx, vec![UiEvent::Sessions(vec![api])]);
    crate::bridge::STARTS_FROM.store(true, std::sync::atomic::Ordering::Relaxed);
    rig.shell.update(cx, |s, _| {
        s.folder_git.borrow_mut().insert("/work/api".into(), Some(true));
    });
    rig.press(cx, "cmd-n");
    rig.asked();
    rig.click(cx, "start-from");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Ask { tag: "starts", req: Request::StartList { repo } }] if repo == "/work/api"));
    let pull = |number, title: &str, at: Option<&str>| tessel_proto::PullInfo { number, title: title.into(), branch: "coupons".into(), checked_out: at.map(Into::into), ..Default::default() };
    let starts = tessel_proto::Starts { prs: vec![pull(42, "Coupons", None), pull(43, "Stock", Some("/work/stock"))], ..Default::default() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "starts", result: Ok(Response::StartList { starts }) }]);
    rig.click(cx, "start-pulls");
    rig.click(cx, "start-pr-43");
    assert!(rig.shell.update(cx, |s, _| s.starting_from().is_none()), "one open elsewhere can't be picked");
    rig.click(cx, "start-pr-42");
    rig.click(cx, "new-prompt");
    rig.typed(cx, "finish it");
    rig.click(cx, "create");
    match rig.asked().as_slice() {
        [Cmd::Create { worktree: true, from: Some(from), .. }] => assert_eq!((from.pr.as_deref(), from.branch.as_deref(), from.issue.as_deref()), (Some("42"), None, None)),
        other => panic!("{other:?}"),
    }
    rig.feed(cx, vec![UiEvent::Error { said: "the branch is gone".into(), about: None }]);
    assert!(rig.shell.update(cx, |s, _| s.starting_from().is_some()), "a failure keeps the choice");
    rig.click(cx, "create");
    rig.asked();
    rig.feed(cx, vec![UiEvent::Created]);
    assert!(rig.shell.update(cx, |s, _| s.starting_from().is_none()), "the next chat starts fresh");
}

#[gpui_kit::test]
fn what_a_pull_request_needs_goes_to_its_chat_without_what_was_unticked(cx: &mut TestAppContext) {
    let mut rig = Rig::with_sessions(cx, session(1, "Coupons", RunState::Idle, None), vec![]);
    crate::bridge::STARTS_FROM.store(true, std::sync::atomic::Ordering::Relaxed);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-checks");
    rig.shell.update(cx, |s, _| s.ask_to_fix(sid(1)));
    let pr = PrSummary { number: 42, title: "Coupons".into(), url: "https://example.com/pr/42".into(), state: "OPEN".into(), draft: false, base: "main".into(), head: "coupons".into(), checks: ["unit", "lint"].map(|name| tessel_proto::Check { name: name.into(), state: CheckState::Failing, url: None }).to_vec() };
    rig.feed(cx, vec![UiEvent::Git { session: sid(1), summary: git(vec![]) }, UiEvent::Pr { session: sid(1), status: PrStatus { pr: Some(pr), note: None } }]);
    let check = |id: &str| tessel_proto::FailedCheck { id: id.into(), name: id.into(), log: "boom".into(), ..Default::default() };
    let feedback = tessel_proto::PrFeedback { base: "main".into(), conflicts: true, checks: vec![check("unit"), check("lint")], ..Default::default() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "pr.feedback", result: Ok(Response::PrFeedback { feedback }) }]);
    rig.asked();
    rig.click(cx, "fix-tick-lint");
    rig.click(cx, "fix-send");
    rig.click(cx, "fix-send");
    match rig.asked().as_slice() {
        [Cmd::Ask { tag: "pr.send", req: Request::PrFeedbackSend { session, ids, queue: false, .. } }] => {
            assert_eq!(*session, sid(1));
            assert_eq!(ids, &["conflict", "unit"]);
        }
        other => panic!("one press, one message: {other:?}"),
    }
}

#[gpui_kit::test]
fn every_failing_check_is_something_to_fix_and_the_chat_is_not_done(cx: &mut TestAppContext) {
    let mut chat = session(1, "Coupons", RunState::Idle, Some(AttentionReason::Finished));
    let p = crate::theme::Palette::dark();
    assert!(matches!(crate::shell::state_mark(&chat, &p), crate::shell::Mark::Check(_)));
    chat.pr = Some(tessel_proto::PrWatch { url: "https://example.com/pr/42".into(), number: 42, standing: tessel_proto::PrStanding::Failed, failed: vec!["lint".into()], merge: false });
    assert_eq!(crate::model::wants(&chat), Some(crate::model::Want::Blocked));
    let mut read = chat.clone();
    read.attention = None;
    let mut merged = chat.clone();
    if let Some(w) = merged.pr.as_mut() {
        w.standing = tessel_proto::PrStanding::Merged;
    }
    let mut rig = Rig::with_sessions(cx, chat.clone(), vec![]);
    rig.shell.read_with(cx, |s, _| {
        assert_eq!(s.fix_count(chat.id), 1);
        assert!([&chat, &read].iter().all(|c| matches!(s.chat_state(c, &p), crate::shell::Mark::Diamond(_))), "read or not, it waits on you");
        assert_eq!(s.chats_needing(), 1);
    });
    rig.feed(cx, vec![UiEvent::Session(merged.clone())]);
    assert!(rig.shell.read_with(cx, |s, _| matches!(s.chat_state(&merged, &p), crate::shell::Mark::Check(_))), "merged, nothing is left");
    rig.feed(cx, vec![UiEvent::Session(chat)]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.fix_count(sid(1))), 1);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-checks");
    let checks = ["lint", "unit"].map(|name| tessel_proto::Check { name: name.into(), state: tessel_proto::CheckState::Failing, url: None }).to_vec();
    let pr = PrSummary { number: 42, title: "Coupons".into(), url: "https://example.com/pr/42".into(), state: "OPEN".into(), draft: false, base: "main".into(), head: "coupons".into(), checks };
    rig.feed(cx, vec![UiEvent::Git { session: sid(1), summary: git(vec![]) }, UiEvent::Pr { session: sid(1), status: PrStatus { pr: Some(pr), note: None } }]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.fix_count(sid(1))), 2);
    assert!(rig.exists(cx, ("check", 0usize)) && rig.exists(cx, ("check", 1usize)), "github's list has them too");
    let stale = tessel_proto::PrFeedback { base: "main".into(), checks: ["unit", "docs"].map(|n| tessel_proto::FailedCheck { id: n.into(), name: n.into(), ..Default::default() }).to_vec(), ..Default::default() };
    rig.shell.update(cx, |s, _| s.to_fix.found = Some(stale));
    assert_eq!(rig.shell.read_with(cx, |s, _| s.fix_count(sid(1))), 2, "both counts come from the pull request's own checks");
    rig.shell.update(cx, |s, _| s.to_fix.found = None);
    rig.asked();
    rig.feed(cx, vec![UiEvent::Session(read)]);
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::Pr(_))));
    let mut more = merged.clone();
    if let Some(w) = more.pr.as_mut() {
        w.standing = tessel_proto::PrStanding::Failed;
        w.failed.push("unit".into());
    }
    rig.feed(cx, vec![UiEvent::Session(more)]);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Pr(id) if *id == sid(1))), "the checks are read again when the daemon sees them change");
    rig.click(cx, "fix-send");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Send { text, .. }] if text.contains("- lint") && text.contains("- unit")));
}

#[gpui_kit::test]
fn the_pull_request_and_the_proof_make_one_list_sent_with_one_press(cx: &mut TestAppContext) {
    use tessel_proto::proof::{Finding, Proof, Severity, Verdict};
    let finding = |title: &str, severity| Finding { lens: "bugs".into(), rule: None, file: Some("src/a.rs".into()), line: Some(3), severity, title: title.into(), why: "because".into(), confirmed: None };
    let mut chat = session(1, "Coupons", RunState::Idle, None);
    chat.proof = Some(Proof { verdict: Verdict::Failed, started_ms: 7, findings: vec![finding("Leaks a token", Severity::Block), finding("Rounds up", Severity::Warn), finding("Rename it", Severity::Note)], ..Default::default() });
    let mut rig = Rig::with_sessions(cx, chat.clone(), vec![]);
    crate::bridge::STARTS_FROM.store(true, std::sync::atomic::Ordering::Relaxed);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-checks");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.fix_count(sid(1))), 2, "a suggestion isn't something to fix");
    rig.shell.update(cx, |s, _| s.ask_to_fix(sid(1)));
    let feedback = tessel_proto::PrFeedback { base: "main".into(), conflicts: true, ..Default::default() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "pr.feedback", result: Ok(Response::PrFeedback { feedback }) }]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.fix_count(sid(1))), 3);
    rig.asked();
    rig.click(cx, "fix-tick-finding-1");
    rig.click(cx, "fix-send");
    match rig.asked().as_slice() {
        [Cmd::Ask { tag: "pr.send", req: Request::PrFeedbackSend { ids, text, .. } }] => {
            assert_eq!(ids, &["conflict"]);
            assert!(text.contains("Leaks a token") && !text.contains("Rounds up") && !text.contains("Rename it"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    rig.feed(cx, vec![UiEvent::Answer { tag: "pr.send", result: Ok(Response::Ack) }]);
    rig.click(cx, "fix-send");
    assert!(rig.asked().is_empty(), "sent once, nothing is left ticked");
    if let Some(p) = chat.proof.as_mut() {
        p.started_ms = 9;
    }
    rig.feed(cx, vec![UiEvent::Session(chat)]);
    rig.click(cx, "fix-send");
    assert!(matches!(rig.asked().as_slice(), [Cmd::Send { text, .. }] if text.contains("Leaks a token") && text.contains("Rounds up")), "a new proof starts ticked again, and needs no pull request");
}

#[gpui_kit::test]
fn a_failed_pull_request_is_one_press_from_being_fixed(cx: &mut TestAppContext) {
    let watch = |standing| tessel_proto::PrWatch { url: "https://example.com/pr/42".into(), number: 42, standing, failed: vec!["unit".into()], merge: false };
    let mut chat = session(1, "Coupons", RunState::Idle, Some(AttentionReason::Blocked));
    chat.pr = Some(watch(tessel_proto::PrStanding::Failed));
    let mut rig = Rig::with_sessions(cx, chat.clone(), vec![]);
    rig.asked();
    rig.click(cx, "pr-fix");
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Ask { tag: "pr.fix", req: Request::PrFeedbackSend { session, ids, queue: true, .. } } if *session == sid(1) && ids.is_empty())), "{asked:?}");
    rig.feed(cx, vec![UiEvent::Answer { tag: "pr.fix", result: Err("gh is not signed in".into()) }]);
    assert_eq!(rig.shell.update(cx, |s, _| s.error.clone()).as_deref(), Some("gh is not signed in"));
    chat.pr = Some(watch(tessel_proto::PrStanding::Passed));
    chat.attention = None;
    rig.feed(cx, vec![UiEvent::Sessions(vec![chat])]);
    assert!(!rig.exists(cx, "pr-fix"), "nothing to fix once the checks pass");
}

#[gpui_kit::test]
fn searching_files_finds_text_and_opens_it_at_its_line(cx: &mut TestAppContext) {
    let mut rig = Rig::with_sessions(cx, session(1, "Coupons", RunState::Idle, None), vec![]);
    rig.press(cx, "alt-cmd-i");
    rig.click(cx, "tab-files");
    rig.feed(cx, vec![UiEvent::Dir { session: sid(1), path: String::new(), entries: vec![] }]);
    rig.asked();
    rig.click(cx, "files-search");
    rig.typed(cx, "coupon");
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    rig.settle(cx);
    let asked = rig.asked();
    let searches: Vec<_> = asked.iter().filter(|c| matches!(c, Cmd::Ask { tag: "files.find", .. })).collect();
    assert!(matches!(searches.as_slice(), [Cmd::Ask { req: Request::FsSearch { text, .. }, .. }] if text == "coupon"), "typed once, asked once: {asked:?}");
    let found = |text: &str| UiEvent::Answer { tag: "files.find", result: Ok(Response::InFiles { text: text.into(), more: false, files: vec![tessel_proto::FoundFile { path: "src/a.rs".into(), lines: vec![tessel_proto::FoundLine { line: 7, text: "coupon()".into() }] }] }) };
    rig.feed(cx, vec![found("coup")]);
    assert!(!rig.exists(cx, "found-src/a.rs"), "an answer to an older question is dropped");
    rig.feed(cx, vec![found("coupon")]);
    rig.click(cx, "found-src/a.rs-7");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Read { path, .. } if path == "src/a.rs")));
    assert!(rig.shell.update(cx, |s, _| s.file_caret.as_ref().is_some_and(|c| c.2 == 7)));
    rig.click(cx, "files-search-clear");
    assert!(!rig.exists(cx, "found-src/a.rs"));
}

fn notify_rig(cx: &mut TestAppContext, notify: Option<tessel_proto::Notify>) -> Rig {
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Working, None), vec![]);
    rig.feed(cx, vec![UiEvent::DaemonSettings(tessel_proto::DaemonSettings { notify, projects: None, ..Default::default() })]);
    rig.asked();
    rig
}

fn sent_settings(rig: &mut Rig) -> Vec<serde_json::Value> {
    rig.asked().into_iter().filter_map(|c| if let Cmd::SetSettings(v) = c { Some(v) } else { None }).collect()
}

#[gpui_kit::test]
fn a_mac_notification_comes_only_for_what_you_chose(cx: &mut TestAppContext) {
    use tessel_proto::{Notify, QuietHours};
    let mut rig = notify_rig(cx, Some(Notify { finished: false, sound: true, ..Default::default() }));
    rig.feed(cx, vec![UiEvent::Session(session(2, "Split the auth module", RunState::Idle, Some(AttentionReason::Finished)))]);
    assert!(rig.shell.read_with(cx, |s, _| s.told.is_empty()), "finished is off");
    rig.feed(cx, vec![UiEvent::Session(session(2, "Split the auth module", RunState::NeedsPermission, Some(AttentionReason::NeedsPermission)))]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.told.clone()), [("Split the auth module".to_owned(), "Needs your permission".to_owned(), true)]);

    let shown = cx.shown_system_notifications();
    assert_eq!((shown.len(), shown[0].title.as_ref(), shown[0].body.as_ref()), (1, "Split the auth module", "Needs your permission"));
    rig.asked();
    cx.simulate_system_notification_response(gpui_kit::SystemNotificationResponse { tag: shown[0].tag.clone(), action_id: None });
    rig.settle(cx);
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Open(Some(s)) if *s == sid(2))), "clicking it opens its chat");

    let night = Notify { quiet: QuietHours { on: true, from_min: 22 * 60, to_min: 8 * 60 }, ..Default::default() };
    rig.shell.update(cx, |s, cx| {
        s.told.clear();
        s.notify = Some(night);
        s.tell_person(sid(1), "Fix login", AttentionReason::Errored, None, 23 * 60, cx);
        assert!(s.told.is_empty(), "quiet at 23:00");
        s.tell_person(sid(1), "Fix login", AttentionReason::Errored, None, 9 * 60, cx);
        assert_eq!(s.told.len(), 1, "not at 9:00");
    });
}

#[gpui_kit::test]
fn the_notifications_page_changes_one_thing_at_a_time_and_hides_what_would_do_nothing(cx: &mut TestAppContext) {
    use tessel_proto::{Notify, QuietHours};
    let mut rig = notify_rig(cx, Some(Notify::default()));
    rig.shell.update(cx, |s, cx| {
        s.settings_section = "notifications";
        s.open_settings(cx);
    });
    rig.settle(cx);
    rig.click(cx, "notify-finished");
    rig.click(cx, "notify-sound");
    rig.click(cx, "quiet-on");
    assert_eq!(sent_settings(&mut rig), [serde_json::json!({"notify": {"finished": false}}), serde_json::json!({"notify": {"sound": true}}), serde_json::json!({"notify": {"quiet": {"on": true}}})]);
    assert!(!rig.exists(cx, "quiet-from-row"), "no times to pick while quiet hours are off");

    let settings = |notify: Notify| UiEvent::DaemonSettings(tessel_proto::DaemonSettings { notify: Some(notify), projects: None, ..Default::default() });
    rig.feed(cx, vec![settings(Notify { quiet: QuietHours { on: true, ..Default::default() }, changed_ms: 2, ..Default::default() })]);
    rig.click(cx, "quiet-from-open");
    rig.click(cx, "quiet-from-1380");
    assert_eq!(sent_settings(&mut rig), [serde_json::json!({"notify": {"quiet": {"from_min": 1380}}})]);

    rig.feed(cx, vec![settings(Notify { permission: false, question: false, finished: false, error: false, blocked: false, quiet: QuietHours { on: true, ..Default::default() }, changed_ms: 3, ..Default::default() })]);
    assert!(!rig.exists(cx, "notify-sound-card") && !rig.exists(cx, "notify-quiet"), "with nothing to notify about, neither shows");
}

#[gpui_kit::test]
fn your_notifications_go_with_you_to_another_host(cx: &mut TestAppContext) {
    use tessel_proto::Notify;
    let mine = Notify { finished: false, changed_ms: 50, ..Default::default() };
    let mut rig = notify_rig(cx, Some(mine.clone()));
    let settings = |notify: Option<Notify>| UiEvent::DaemonSettings(tessel_proto::DaemonSettings { notify, projects: None, ..Default::default() });
    rig.feed(cx, vec![settings(Some(Notify::default()))]);
    assert_eq!(sent_settings(&mut rig), [serde_json::json!({"notify": mine})], "a host that never heard gets yours");
    rig.feed(cx, vec![settings(None)]);
    assert!(sent_settings(&mut rig).is_empty(), "one too old for it isn't asked");
    let newer = Notify { sound: true, changed_ms: 90, ..Default::default() };
    rig.feed(cx, vec![settings(Some(newer.clone()))]);
    assert!(sent_settings(&mut rig).is_empty());
    assert_eq!(rig.shell.read_with(cx, |s, _| s.notify.clone()), Some(newer), "the newest choice wins");
}

fn shortcuts_rig(cx: &mut TestAppContext, name: &str, file: &str) -> (Rig, std::path::PathBuf) {
    let path = layout_dir(name).join("ui.json");
    std::fs::write(&path, file).unwrap();
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions_launched(cx, idle, vec![], Launch { ui: Some(path.clone()), ..Default::default() });
    rig.asked();
    (rig, path)
}

fn shortcuts_open(rig: &mut Rig, cx: &mut TestAppContext) {
    rig.shell.update(cx, |s, cx| {
        s.settings_section = "shortcuts";
        s.open_settings(cx);
    });
    rig.settle(cx);
}

fn keys_in(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(path).unwrap()).unwrap()["keys"].clone()
}

fn sidebar_there(rig: &mut Rig, cx: &mut TestAppContext) -> bool {
    rig.exists(cx, sid(2).0)
}

#[gpui_kit::test]
fn a_shortcut_is_changed_by_pressing_it_and_put_back(cx: &mut TestAppContext) {
    let (mut rig, path) = shortcuts_rig(cx, "keys-change", r#"{"theme": {"base": "orchard"}}"#);
    shortcuts_open(&mut rig, cx);
    assert!(!rig.exists(cx, eid("shortcut-reset-app.sidebar")), "nothing to put back yet");

    rig.click(cx, eid("shortcut-app.sidebar"));
    cx.update_window(rig.window, |_, window, cx| (0..3).for_each(|_| window.press("ctrl-cmd-b", cx))).unwrap();
    rig.settle(cx);
    assert_eq!(keys_in(&path), serde_json::json!({"app.sidebar": "ctrl-cmd-b"}));
    assert!(sidebar_there(&mut rig, cx), "a key still held down doesn't run what it was just given to");
    rig.press(cx, "escape");
    assert!(!rig.exists(cx, "settings-page"));

    rig.press(cx, "alt-cmd-s");
    assert!(sidebar_there(&mut rig, cx), "the old keys do nothing now");
    rig.press(cx, "ctrl-cmd-b");
    assert!(!sidebar_there(&mut rig, cx), "the new ones do");
    rig.press(cx, "ctrl-cmd-b");

    let shown = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| s.keys_for("app.sidebar").map(|k| k.to_string()));
    assert_eq!(shown(&rig, cx).as_deref(), Some("⌃ ⌘ B"));
    shortcuts_open(&mut rig, cx);
    rig.click(cx, eid("shortcut-reset-app.sidebar"));
    assert_eq!(shown(&rig, cx).as_deref(), Some("⌥ ⌘ S"));
    assert_eq!(keys_in(&path), serde_json::Value::Null, "only what differs is written");
    rig.press(cx, "escape");
    rig.press(cx, "alt-cmd-s");
    assert!(!sidebar_there(&mut rig, cx));
}

#[gpui_kit::test]
fn a_shortcut_is_found_by_its_name_and_by_its_group_only_when_no_name_fits(cx: &mut TestAppContext) {
    let (mut rig, path) = shortcuts_rig(cx, "keys-search", "{}");
    shortcuts_open(&mut rig, cx);
    let look = |rig: &mut Rig, cx: &mut TestAppContext, text: &'static str| {
        cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.shortcut_search.update(cx, |i, cx| i.set_value(text, window, cx)))).unwrap();
        rig.settle(cx);
    };
    look(&mut rig, cx, "chat");
    assert!(rig.exists(cx, "shortcut-row-session.new") && !rig.exists(cx, "shortcut-row-session.stop"), "stopping the agent isn't called chat");
    look(&mut rig, cx, "workspace");
    assert!(rig.exists(cx, "shortcuts-work"));
    rig.click(cx, "shortcut-search-clear");
    assert!(rig.exists(cx, "shortcut-row-session.stop") && !rig.exists(cx, "shortcut-search-clear"));
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[gpui_kit::test]
fn a_clash_is_refused_and_the_shortcuts_dont_fire_meanwhile(cx: &mut TestAppContext) {
    let (mut rig, path) = shortcuts_rig(cx, "keys-clash", "{}");
    shortcuts_open(&mut rig, cx);
    rig.click(cx, eid("shortcut-app.overview"));
    for keys in ["alt-cmd-s", "cmd-c", "n", "ctrl-d"] {
        rig.press(cx, keys);
    }
    assert!(sidebar_there(&mut rig, cx), "recording swallows the keys");
    assert_eq!(keys_in(&path), serde_json::Value::Null);
    rig.press(cx, "escape");
    assert!(rig.exists(cx, "settings-page"), "escape stops recording, not settings");
    rig.press(cx, "alt-cmd-s");
    assert!(!sidebar_there(&mut rig, cx), "and then the keys work again");
    rig.press(cx, "escape");
    assert!(!rig.exists(cx, "settings-page"));
}

#[gpui_kit::test]
fn closing_settings_while_recording_gives_the_keys_back(cx: &mut TestAppContext) {
    let (mut rig, _) = shortcuts_rig(cx, "keys-close", "{}");
    shortcuts_open(&mut rig, cx);
    rig.click(cx, eid("shortcut-app.overview"));
    rig.click(cx, "settings-close");
    rig.press(cx, "alt-cmd-s");
    assert!(!sidebar_there(&mut rig, cx));
}

#[gpui_kit::test]
fn a_command_with_no_shortcut_can_be_given_one(cx: &mut TestAppContext) {
    let (mut rig, _) = shortcuts_rig(cx, "keys-new", r#"{"keys": {"session.archive:off": "cmd-e"}}"#);
    rig.press(cx, "cmd-e");
    let asked = rig.asked();
    assert!(asked.iter().any(|c| matches!(c, Cmd::Ask { req: tessel_proto::Request::SessionArchive { on: false, .. }, .. })), "{asked:?}");
}

#[gpui_kit::test]
fn text_editing_keys_survive_a_change(cx: &mut TestAppContext) {
    let (mut rig, _) = shortcuts_rig(cx, "keys-text", "{}");
    let count = |cx: &mut TestAppContext| cx.update(|cx| cx.key_bindings().borrow().bindings().len());
    let before = count(cx);
    let set = |rig: &mut Rig, cx: &mut TestAppContext, args: serde_json::Value| {
        let shell = rig.shell.clone();
        cx.update_window(rig.window, |_, window, cx| shell.update(cx, |s, cx| s.exec("keys.set", &args, window, cx))).unwrap()
    };
    set(&mut rig, cx, serde_json::json!({"command": "session.new", "keys": "shift-cmd-n"})).unwrap();
    assert_eq!(count(cx), before, "one replaced, none lost or doubled");
    let no = set(&mut rig, cx, serde_json::json!({"command": "session.next", "keys": "shift-cmd-n"})).unwrap_err();
    assert_eq!(no, "⇧ ⌘ N is used by New chat");
    set(&mut rig, cx, serde_json::json!({"command": "session.next", "keys": "cmd-n"})).unwrap();
    let no = set(&mut rig, cx, serde_json::json!({"command": "session.new"})).unwrap_err();
    assert_eq!(no, "⌘ N is used by Next chat that needs you");
}

#[gpui_kit::test]
fn every_editing_key_of_the_text_fields_is_kept_from_shortcuts(cx: &mut TestAppContext) {
    let _rig = Rig::new(cx);
    let editing: Vec<String> = cx.update(|cx| {
        cx.key_bindings()
            .borrow()
            .bindings()
            .filter(|b| !b.action().name().starts_with("tessel::") && b.keystrokes().len() == 1)
            .filter(|b| b.predicate().is_some_and(|p| p.to_string() == "Input"))
            .map(|b| crate::shortcuts::written(b.keystrokes()[0].inner()))
            .filter(|k| k.contains("cmd-") || k.contains("ctrl-"))
            .collect()
    });
    assert!(editing.len() > 15, "{editing:?}");
    let shortcuts = crate::shortcuts::Shortcuts::default();
    let at = crate::shortcuts::find("session.archive").unwrap();
    for keys in editing {
        assert!(shortcuts.refusal(at, &keys).is_some(), "{keys} edits text");
    }
}

fn with_teams(cx: &mut TestAppContext, scene: &str) -> Rig {
    let mut rig = watching(cx, "busy");
    rig.feed(cx, vec![UiEvent::Sessions(crate::shots::teams::sessions(scene)), UiEvent::Answer { tag: "teams", result: Ok(crate::shots::teams::answer(scene)) }]);
    rig.asked();
    rig
}

fn team_asks(rig: &mut Rig) -> Vec<Request> {
    rig.asked()
        .into_iter()
        .filter_map(|c| match c {
            Cmd::Ask { tag: "teams" | "crew.say" | "crew.save", req } => Some(req),
            _ => None,
        })
        .collect()
}

fn picked(rig: &Rig, cx: &TestAppContext) -> String {
    rig.shell.read_with(cx, |s, _| s.stage_pick.clone()).unwrap_or_default()
}

fn type_for_team(rig: &mut Rig, cx: &mut TestAppContext, text: &str) {
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.talk_input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx)))).unwrap();
    rig.settle(cx);
}

#[gpui_kit::test]
fn a_ready_made_team_is_added_and_its_room_opens(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams-few");
    rig.click(cx, "stage-teams");
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::Teams]), "opening the page looks again");
    assert!(!rig.exists(cx, "team-engineering") && rig.exists(cx, "shelf-gdpr") && !rig.exists(cx, "shelf-search"), "the teams you have are in the sidebar, not here again");
    rig.click(cx, "team-add-gdpr");
    rig.click(cx, "team-add-gdpr");
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::TeamAdd { id }] if id == "gdpr"), "a second click while it's being added does nothing");
    let Response::Teams { teams, shelf, .. } = crate::shots::teams::answer("teams") else { panic!() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "teams", result: Ok(Response::Teams { teams, shelf, added: Some("gdpr".into()), drafts: vec![] }) }]);
    assert_eq!(picked(&rig, cx), "crew:gdpr");
    assert!(rig.exists(cx, "room-gdpr") && rig.exists(cx, "stage-team-gdpr"));
}

#[gpui_kit::test]
fn a_long_shelf_can_be_searched_and_filtered(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams-many");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "teams"})).unwrap();
    assert!(rig.exists(cx, "shelf-kind-Money") && rig.exists(cx, "shelf-inbox"));
    rig.click(cx, "shelf-kind-Money");
    assert!(rig.exists(cx, "shelf-invoices") && !rig.exists(cx, "shelf-inbox"));
    rig.click(cx, "shelf-kind-all");
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.teams_page.search.update(cx, |i, cx| i.set_value("alert", window, cx)))).unwrap();
    rig.settle(cx);
    assert!(rig.exists(cx, "shelf-incidents") && !rig.exists(cx, "shelf-invoices"));
}

#[gpui_kit::test]
fn a_team_that_wont_add_says_why(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams-few");
    rig.click(cx, "stage-teams");
    rig.click(cx, "team-add-gdpr");
    rig.feed(cx, vec![UiEvent::Answer { tag: "teams", result: Err("the disk is full".into()) }]);
    assert!(rig.exists(cx, "teams-wrong") && rig.exists(cx, "shelf-gdpr"), "what's here stays here");
    team_asks(&mut rig);
    rig.click(cx, "team-add-gdpr");
    assert_eq!(team_asks(&mut rig).len(), 1, "and it can be tried again");
}

#[gpui_kit::test]
fn work_for_a_team_starts_in_a_chat_that_names_it(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    rig.click(cx, "stage-team-general");
    rig.click(cx, "work-new");
    assert!(rig.exists(cx, "talk") && rig.exists(cx, "talk-about-clear"));
    type_for_team(&mut rig, cx, "find us a queue");
    rig.asked();
    rig.click(cx, "talk-send");
    let sent = rig.asked().into_iter().find_map(|c| match c {
        Cmd::Ask { tag: "foreman", req: Request::Foreman { text, .. } } => Some(text),
        _ => None,
    });
    let sent = sent.unwrap();
    assert!(sent.starts_with("find us a queue\n\nThe team selected on screen: ") && sent.ends_with(" (general)"), "{sent}");
    assert_eq!(crate::shell::escher::plain(&sent), "find us a queue");
}

#[gpui_kit::test]
fn a_team_escher_proposes_is_yours_to_set_up(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams-proposed");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "now"})).unwrap();
    assert!(rig.exists(cx, "now-draft-invoices"), "it waits on Now");
    rig.click(cx, "now-draft-see-invoices");
    assert!(rig.exists(cx, "draft-invoices"));
    team_asks(&mut rig);
    rig.click(cx, "draft-yes-invoices");
    rig.click(cx, "draft-no-invoices");
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::TeamDecide { id, yes: true }] if id == "invoices"), "one answer, once");
    rig.feed(cx, vec![UiEvent::Answer { tag: "teams", result: Err("the proposal changed since you looked".into()) }]);
    rig.click(cx, "draft-no-invoices");
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::TeamDecide { id, yes: false }] if id == "invoices"));
    let Response::Teams { teams, .. } = crate::shots::teams::answer("teams") else { panic!() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "teams", result: Ok(Response::Teams { teams, shelf: vec![], added: None, drafts: vec![] }) }]);
    assert!(!rig.exists(cx, "draft-invoices"));
}

#[gpui_kit::test]
fn a_teams_workflow_runs_from_its_room_and_you_stay_there(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    rig.click(cx, "stage-team-general");
    rig.click(cx, "team-run-general/look-into");
    assert!(rig.exists(cx, "workflow-sheet"));
    rig.asked();
    rig.click(cx, "workflow-run");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "workflow.run", req: Request::WorkflowRun { workflow, .. } } if workflow == "general/look-into")));
    let summary = crate::shots::teams::sessions("teams").remove(0);
    rig.feed(cx, vec![UiEvent::Answer { tag: "workflow.run", result: Ok(Response::Session { summary }) }]);
    assert!(!rig.exists(cx, "workflow-sheet") && rig.exists(cx, "room-general"));
}

#[gpui_kit::test]
fn a_needs_you_row_has_the_same_action_on_every_page(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    let wants: Vec<String> = rig.shell.read_with(cx, |s, _| s.tasks.iter().filter(|t| s.wants_you(t) && !s.is_goal(t)).map(|t| t.id.clone()).collect());
    assert!(!wants.is_empty());
    let acts = |rig: &mut Rig, cx: &mut TestAppContext| -> Vec<(String, &'static str)> {
        let all = ["task-change", "task-land", "row-choose", "row-pr"];
        wants.iter().flat_map(|id| all.iter().map(move |a| (id.clone(), *a))).filter(|(id, a)| rig.exists(cx, SharedString::from(format!("{a}-{id}")))).collect()
    };
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "now"})).unwrap();
    let now = acts(&mut rig, cx);
    assert_eq!(now.len(), wants.len());
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "all"})).unwrap();
    assert_eq!(acts(&mut rig, cx), now);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "engineering"})).unwrap();
    assert!(wants.iter().all(|id| rig.exists(cx, SharedString::from(format!("goal-card-{id}")))), "a room has them all on its board");
    rig.click(cx, SharedString::from(format!("goal-card-{}", wants[0])));
    assert!(rig.exists(cx, "task-change"), "and its row opens the task");
}

#[gpui_kit::test]
fn a_teams_question_is_answered_in_its_room(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    let s = crate::shots::sid(78);
    rig.click(cx, "stage-team-gdpr");
    assert!(rig.exists(cx, SharedString::from(format!("work-chat-{s}"))));
    rig.asked();
    assert!(!rig.exists(cx, SharedString::from(format!("work-allow-{s}"))), "a reply isn't sent before it could be read");
    assert!(rig.exists(cx, SharedString::from(format!("work-read-{s}"))));
    let mut runs = crate::shots::teams::sessions("teams").into_iter().find(|x| x.id == s).unwrap();
    runs.activity = Some("wants to: running rm -rf build".into());
    rig.feed(cx, vec![UiEvent::Session(runs)]);
    rig.click(cx, SharedString::from(format!("work-allow-{s}")));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Answer { session, decision: PermissionDecision::Allow { .. }, .. } if *session == s)));
    rig.click(cx, SharedString::from(format!("work-deny-{s}")));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Answer { session, decision: PermissionDecision::Deny { .. }, .. } if *session == s)));
}

#[gpui_kit::test]
fn a_quiet_team_says_when_it_works_next(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    rig.click(cx, "stage-team-deadlines");
    assert!(rig.exists(cx, "room-next") && !rig.exists(cx, "goal-board"), "a line and what it did, not five empty columns");
    assert!(rig.exists(cx, SharedString::from(format!("work-chat-{}", crate::shots::sid(75)))));
    rig.click(cx, "stage-team-engineering");
    assert!(!rig.exists(cx, "room-next") && rig.exists(cx, "goal-board"));
}

#[gpui_kit::test]
fn answering_from_a_board_opens_where_you_write(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    widen(&mut rig, cx, 1600.);
    let (id, repo) = rig.shell.read_with(cx, |s, _| s.tasks.iter().find(|t| t.state == tessel_proto::task::TaskState::Review && t.options.is_empty() && !s.is_goal(t)).map(|t| (t.id.clone(), t.repo.clone())).unwrap());
    for board in ["crew:engineering".to_owned(), format!("team:{repo}")] {
        rig.shell.update(cx, |s, cx| {
            s.changing_task = None;
            s.stage_pick_now(Some(board.clone()));
            cx.notify();
        });
        rig.settle(cx);
        rig.click(cx, SharedString::from(format!("task-change-{id}")));
        assert_eq!(picked(&rig, cx), id, "from {board}");
        assert!(rig.exists(cx, "task-change"), "from {board}");
    }
}

#[gpui_kit::test]
fn a_room_changes_what_its_team_has(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    rig.click(cx, "stage-team-engineering");
    rig.click(cx, "room-about");
    assert!(!rig.exists(cx, "computers"), "About is about the team, not what it's doing");
    team_asks(&mut rig);
    rig.click(cx, "team-forget-0");
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::TeamRemember { id, text, forget: true }] if id == "engineering" && text.starts_with("Migrations")));
    rig.click(cx, "team-project-out-0");
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::TeamSave { id, yaml }] if id == "engineering" && yaml.contains("projects: [\"lantern\"]")));
    rig.click(cx, "team-calls-general");
    assert_eq!(picked(&rig, cx), "crew:general");
    team_asks(&mut rig);
    rig.click(cx, "team-more");
    rig.click(cx, "team-remove");
    assert!(team_asks(&mut rig).is_empty(), "it asks first");
    rig.click(cx, "team-keep");
    assert!(!rig.exists(cx, "team-remove-yes"));
    rig.click(cx, "team-more");
    rig.click(cx, "team-remove");
    rig.click(cx, "team-remove-yes");
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::TeamRemove { id }] if id == "general"));
    let Response::Teams { mut teams, .. } = crate::shots::teams::answer("teams") else { panic!() };
    teams.retain(|t| t.id != "general");
    rig.feed(cx, vec![UiEvent::Answer { tag: "teams", result: Ok(Response::Teams { teams, shelf: vec![], added: None, drafts: vec![] }) }]);
    assert_eq!(picked(&rig, cx), "now", "the room of a team that's gone closes");
}

#[gpui_kit::test]
fn a_broken_team_says_whats_wrong_instead_of_taking_work(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams-broken");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "partners"})).unwrap();
    assert!(rig.exists(cx, "team-problems") && rig.exists(cx, "team-edit") && !rig.exists(cx, "talk-send"));
    rig.click(cx, "room-about");
    assert!(rig.exists(cx, "team-form-open"), "the workflow is what's wrong, so who is in it can still be changed");
    assert!(rig.exists(cx, "team-calls-none"), "who it can call is what's missing");
    let said = rig.shell.read_with(cx, |s, _| s.crew("partners").unwrap().problems.iter().map(|x| s.problem_text(x)).collect::<Vec<_>>());
    assert_eq!(said[1], "Welcome a partner calls \"Write something\" from General, but this team can't call it");
    assert!(rig.shell.read_with(cx, |s, _| s.crew_file(s.crew("partners").unwrap()).ends_with("teams/partners/TEAM.yaml")), "who is in it and who it calls are in the team's own file");
    rig.click(cx, "room-board");
    team_asks(&mut rig);
    rig.click(cx, "team-reload");
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::Teams]));
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "now"})).unwrap();
    assert!(rig.exists(cx, "now-team-partners") && rig.exists(cx, "now-team-edit-partners"), "Now has it too, with the way to fix it");
    rig.click(cx, "now-team-partners");
    assert!(rig.exists(cx, "team-problems"));
}

#[gpui_kit::test]
fn every_old_place_opens_its_new_one(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    let show = |rig: &mut Rig, cx: &mut TestAppContext, view: &str| run_command(rig, cx, "factory.show", serde_json::json!({"view": view})).unwrap();
    for (view, place) in [("now", "now"), ("map", "now"), ("all", "runs-filter-done"), ("talk", "talk"), ("teams", "teams"), ("issues", "project-page"), ("rules", "project-page")] {
        show(&mut rig, cx, view);
        assert!(rig.exists(cx, place), "{view} opens {place}");
    }
    assert!(!rig.exists(cx, "stage-project-general"), "a team's own folder isn't a project");
    show(&mut rig, cx, "engineering");
    show(&mut rig, cx, "new");
    assert!(rig.exists(cx, "talk") && rig.exists(cx, "talk-about-clear"), "new work starts in a chat about what's open");
    assert_eq!(rig.shell.read_with(cx, |s, _| s.talk.about.clone()).as_deref(), Some("crew:engineering"));
    assert!(!rig.exists(cx, "stage-map"));
}

#[gpui_kit::test]
fn projects_past_the_first_few_open_in_place(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let tasks: Vec<tessel_proto::task::Task> = (0..10).map(|n| serde_json::from_value(serde_json::json!({"id": format!("t{n}"), "title": "x", "repo": format!("/w/p{n}"), "state": "draft", "created_ms": 1, "updated_ms": 1})).unwrap()).collect();
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(tessel_proto::Response::Tasks { tasks }) }]);
    assert!(rig.exists(cx, "stage-project-p0") && !rig.exists(cx, "stage-project-p9"));
    let at = rig.shell.read_with(cx, |s, _| s.stage_pick.clone());
    rig.click(cx, "stage-projects-more");
    assert!(rig.exists(cx, "stage-project-p9"));
    assert_eq!(rig.shell.read_with(cx, |s, _| s.stage_pick.clone()), at, "the page stays");
    rig.click(cx, "stage-project-p9");
    rig.click(cx, "stage-projects-more");
    assert!(rig.exists(cx, "stage-project-p9") && !rig.exists(cx, "stage-project-p8"), "the one that's open keeps its row");
}

#[gpui_kit::test]
fn a_project_added_in_the_factory_starts_a_chat_about_it(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    rig.click(cx, "stage-projects");
    assert!(rig.exists(cx, "project-add-open") && rig.exists(cx, "project-add-github") && rig.exists(cx, "project-add-create"));
    rig.feed(cx, vec![UiEvent::Answer { tag: "project.make", result: Ok(Response::ProjectMade { dir: "/w/ledger".into(), prompt: "Set up Next.js".into() }) }]);
    assert!(rig.exists(cx, "talk") && rig.exists(cx, "talk-about-clear"));
    rig.shell.read_with(cx, |s, cx| {
        assert_eq!(s.talk.about.as_deref(), Some("team:/w/ledger"));
        assert_eq!(s.talk_input.read(cx).value().as_ref(), "Set up Next.js", "what it still needs is ready to send");
    });
}

#[gpui_kit::test]
fn a_team_counts_what_hangs_under_it_once(cx: &mut TestAppContext) {
    use crate::shell::frame::{Mark, Thing};
    use crate::shell::agents::Tally;
    let mut rig = with_teams(cx, "teams");
    let mut sessions = crate::shots::teams::sessions("teams");
    sessions.extend(crate::shots::sessions(None));
    let mut part = sessions.iter().find(|s| s.id == crate::shots::sid(70)).unwrap().clone();
    (part.id, part.parent, part.run, part.goal) = (crate::shots::sid(170), Some(crate::shots::sid(70)), None, "Check".into());
    sessions.push(part);
    rig.feed(cx, vec![UiEvent::Sessions(sessions.clone())]);
    let add = |a: Tally, b: Tally| Tally { working: a.working + b.working, checking: a.checking + b.checking, asking: a.asking + b.asking };
    let check = |rig: &Rig, cx: &TestAppContext| {
        rig.shell.read_with(cx, |s, _| {
            let mut all = Tally::default();
            for t in s.crews() {
                let state = s.crew_state(t);
                let own = Tally::of(state.jobs.iter().filter(|j| matches!(j.does, crate::shell::teams::Doing::Run(_))).map(|j| j.mark));
                let under = s.crew_repos(t).iter().fold(own, |sum, r| add(sum, s.repo_tally(r)));
                let broken = Tally { asking: usize::from(!t.problems.is_empty()), ..Tally::default() };
                assert_eq!(state.tally, add(under, broken), "{}", t.name);
                let listed = Tally::of(state.jobs.iter().map(|j| j.mark));
                assert_eq!(state.tally, add(listed, broken), "the room of {} lists what it counts", t.name);
                all = add(all, state.tally);
            }
            let free = s.board_projects().into_iter().filter(|r| !s.crews().iter().any(|t| s.crew_repos(t).contains(r))).fold(all, |sum, r| add(sum, s.repo_tally(&r)));
            let loose = s.tally(|x| matches!(x, Thing::Chat(c) if s.crew_of_chat(c).is_none()));
            assert_eq!(s.tally(|_| true), add(free, loose), "the whole is its teams, the projects without one and your own chats");
            (s.crew_state(s.crew("engineering").unwrap()).tally, s.crew_state(s.crew("general").unwrap()).tally)
        })
    };
    let (engineering, general) = check(&rig, cx);
    assert!(engineering.asking > 0 && engineering.working > 0 && engineering.checking > 0);
    assert_eq!(general.working, 1, "a run and the step it is on are one thing");
    let last = sessions.len() - 1;
    sessions[last].asking = Some("p9".into());
    rig.feed(cx, vec![UiEvent::Sessions(sessions)]);
    let (_, general) = check(&rig, cx);
    assert_eq!((general.working, general.asking), (0, 1), "a run whose step asks needs you, once");
    rig.shell.read_with(cx, |s, _| assert_eq!(s.run_chats().filter(|x| s.chat_mark(x) == Mark::Needs && s.chat_title(x).starts_with("Which of three")).count(), 1));
}

#[gpui_kit::test]
fn a_run_that_ended_early_on_purpose_is_finished(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    let mut sessions = crate::shots::teams::sessions("teams");
    let state = |rig: &Rig, cx: &TestAppContext| rig.shell.read_with(cx, |s, _| { let c = s.crew_state(s.crew("general").unwrap()); (c.tally.busy(), c.jobs.iter().filter(|j| j.mark == crate::shell::frame::Mark::Done).count()) });
    let before = state(&rig, cx);
    let run = sessions[0].run.as_mut().unwrap();
    run.steps[1].state = tessel_proto::StepState::Done;
    run.steps[2].state = tessel_proto::StepState::Skipped;
    run.at = run.steps.len();
    run.finished_ms = Some(crate::shell::now_ms());
    sessions[0].run_state = RunState::Idle;
    rig.feed(cx, vec![UiEvent::Sessions(sessions)]);
    assert_eq!(state(&rig, cx), (before.0 - 1, before.1 + 1));
}

fn fill_team(rig: &mut Rig, cx: &mut TestAppContext, name: &str, members: &[(&str, &str)]) {
    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.fill_team_form(name, "Nothing is late", members, window, cx))).unwrap();
    rig.settle(cx);
}

#[gpui_kit::test]
fn a_team_of_your_own_is_made_and_its_room_opens(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    rig.click(cx, "stage-teams");
    assert!(rig.exists(cx, "team-form") && !rig.exists(cx, "teams"), "with no ready-made team left, it's a new one straight away");
    team_asks(&mut rig);
    rig.click(cx, "team-form-save");
    assert!(team_asks(&mut rig).is_empty(), "a team needs a name first");
    fill_team(&mut rig, cx, "GDPR", &[("Finder", "Finds"), ("finder", "Also finds")]);
    rig.click(cx, "team-form-save");
    assert!(team_asks(&mut rig).is_empty(), "two members can't share a name");
    fill_team(&mut rig, cx, "GDPR", &[("Finder", "Finds"), ("", "")]);
    rig.click(cx, "member-add");
    rig.click(cx, "team-reach-folder");
    rig.click(cx, "team-private");
    rig.click(cx, "team-form-save");
    rig.click(cx, "team-form-save");
    let asked = team_asks(&mut rig);
    let [Request::TeamSave { id, yaml }] = asked.as_slice() else { panic!("{asked:?}") };
    assert_eq!(id, "gdpr-2", "the team that's here keeps its place");
    assert!(yaml.contains("name: \"GDPR\"") && yaml.contains("goal: \"Nothing is late\"") && yaml.contains("access: {\"private\":true}") && yaml.matches("- name").count() == 1, "{yaml}");
    rig.feed(cx, vec![UiEvent::Answer { tag: "crew.save", result: Err("the disk is full".into()) }]);
    assert!(rig.exists(cx, "team-form"), "what you wrote stays when it can't be saved");
    rig.click(cx, "team-form-save");
    assert_eq!(team_asks(&mut rig).len(), 1);
    let Response::Teams { mut teams, .. } = crate::shots::teams::answer("teams") else { panic!() };
    teams.push(tessel_proto::team::Team { id: "gdpr-2".into(), name: "GDPR".into(), ..Default::default() });
    rig.feed(cx, vec![UiEvent::Answer { tag: "crew.save", result: Ok(Response::Teams { teams, shelf: vec![], added: None, drafts: vec![] }) }]);
    assert!(!rig.exists(cx, "team-form") && rig.exists(cx, "room-gdpr-2") && rig.exists(cx, "work-new"));
}

#[gpui_kit::test]
fn equally_old_work_keeps_its_place_on_every_page(cx: &mut TestAppContext) {
    use tessel_proto::task::TaskState;
    let ids = ["a", "b", "c", "d"];
    let at = crate::shell::now_ms() - 120_000;
    let t = |id: &str, state: TaskState| -> tessel_proto::task::Task {
        let made = if id == "c" { 2 } else { 1 };
        serde_json::from_value(serde_json::json!({"id": id, "title": id, "repo": "/w/shop", "state": state, "created_ms": made, "updated_ms": at})).unwrap()
    };
    let mut rig = watching(cx, "busy");
    rig.shell.update(cx, |s, _| s.stage_pick = None);
    let mut seen: Vec<Vec<String>> = Vec::new();
    for turn in 0..ids.len() {
        let mut tasks: Vec<_> = ids.iter().map(|id| t(id, if *id == "d" { TaskState::Draft } else { TaskState::Ready })).collect();
        tasks.rotate_left(turn);
        rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(tessel_proto::Response::Tasks { tasks }) }]);
        let runs: Vec<String> = rig.shell.read_with(cx, |s, cx| s.runs_rows(cx).into_iter().filter_map(|l| if let crate::shell::stage::Listed::Task(id) = l { Some(id) } else { None }).collect());
        let mut now: Vec<(gpui_kit::Pixels, String)> = ids.iter().map(|id| (cx.update_window(rig.window, |_, window, _| window.find(ElementId::Name(format!("stage-task-{id}").into())).bounds().origin.y).unwrap(), (*id).to_owned())).collect();
        now.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        seen.push(runs);
        seen.push(now.into_iter().map(|(_, id)| id).collect());
        rig.shell.update(cx, |s, cx| {
            s.stage_pick = Some("team:/w/shop".into());
            cx.notify();
        });
        rig.settle(cx);
        let mut board: Vec<(gpui_kit::Pixels, String)> = ids.iter().map(|id| (cx.update_window(rig.window, |_, window, _| window.find(ElementId::Name(format!("goal-card-{id}").into())).bounds().origin.y).unwrap(), (*id).to_owned())).collect();
        board.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        seen.push(board.into_iter().map(|(_, id)| id).collect());
        rig.shell.update(cx, |s, cx| {
            s.stage_pick = None;
            cx.notify();
        });
        rig.settle(cx);
    }
    assert!(seen.iter().all(|s| s == &["c", "a", "b", "d"]), "the newest made first, then by id, drafts last: {seen:?}");
}

#[gpui_kit::test]
fn a_tasks_chat_has_the_state_of_the_task(cx: &mut TestAppContext) {
    use crate::shell::Mark;
    use crate::shell::frame::Mark as Kind;
    use tessel_proto::task::TaskState;
    let p = crate::theme::Palette::dark();
    let done = session(1, "Retry failed webhooks", RunState::Idle, Some(AttentionReason::Finished));
    let mut rig = Rig::with_sessions(cx, done.clone(), vec![]);
    let said = |rig: &mut Rig, cx: &mut TestAppContext, state: TaskState, chat: &SessionSummary| {
        let t: tessel_proto::task::Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Retry failed webhooks", "repo": "/w/shop", "state": state, "session": chat.id, "created_ms": 1, "updated_ms": 2})).unwrap();
        rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(tessel_proto::Response::Tasks { tasks: vec![t] }) }]);
        rig.shell.read_with(cx, |s, _| {
            let mark = s.chat_state(chat, &p);
            if let Mark::Task(kind) = mark {
                assert_eq!(kind, s.mark_of(&s.tasks[0]), "one function for both");
            }
            (mark, s.with_fixes(chat, "Done".into()))
        })
    };
    assert_eq!(said(&mut rig, cx, TaskState::Checking, &done), (Mark::Task(Kind::Checking), "Checking".into()));
    assert_eq!(said(&mut rig, cx, TaskState::Review, &done), (Mark::Task(Kind::Needs), "Needs you".into()));
    let mut asks = done.clone();
    asks.asking = Some("p1".into());
    asks.attention = None;
    assert!(matches!(said(&mut rig, cx, TaskState::Checking, &asks).0, Mark::Diamond(_)), "its own question comes first");
    let busy = session(1, "Retry failed webhooks", RunState::Working, None);
    assert!(matches!(said(&mut rig, cx, TaskState::Landed, &busy).0, Mark::Working(_)), "you went on in it after the task was done");
    assert!(matches!(said(&mut rig, cx, TaskState::Review, &busy).0, Mark::Working(_)), "it works on your answer");
    let mut held = done.clone();
    held.attention = None;
    held.waiting = Some(tessel_proto::LimitWait { until_ms: u64::MAX, carries_on: true });
    assert!(matches!(said(&mut rig, cx, TaskState::Running, &held).0, Mark::Dot(_)), "a limit stopped it, so nothing turns");
    let broke = session(1, "Retry failed webhooks", RunState::Errored, Some(AttentionReason::Errored));
    assert!(matches!(said(&mut rig, cx, TaskState::Review, &broke).0, Mark::Cross(_)), "a chat that failed says so first");
    let stuck = session(1, "Retry failed webhooks", RunState::Stalled, None);
    rig.feed(cx, vec![UiEvent::Sessions(vec![stuck.clone()])]);
    assert!(matches!(said(&mut rig, cx, TaskState::Review, &stuck).0, Mark::Diamond(_)), "and so does a stuck one");
    assert!(!rig.exists(cx, "task-asks"), "with one thing to do at a time");
}

#[gpui_kit::test]
fn a_tasks_question_is_in_its_chat_and_opens_the_task(cx: &mut TestAppContext) {
    let chat = session(1, "Coupons", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, chat.clone(), vec![]);
    let t: tessel_proto::task::Task = serde_json::from_value(serde_json::json!({"id": "t1", "title": "Coupons", "repo": "/w/shop", "state": "review", "session": chat.id, "ask": "Should a coupon apply on top of a sale price?", "created_ms": 1, "updated_ms": 2})).unwrap();
    assert!(!rig.exists(cx, "task-asks"));
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(tessel_proto::Response::Tasks { tasks: vec![t] }) }]);
    assert!(rig.exists(cx, "task-asks"));
    rig.click(cx, "task-asks-go");
    assert!(rig.shell.read_with(cx, |s, _| s.stage_pick.as_deref() == Some("t1")), "answered where every task is");
}

#[gpui_kit::test]
fn a_full_disk_offers_to_find_space(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "now"})).unwrap();
    assert!(!rig.exists(cx, "now-disk-find"));
    let machine = tessel_proto::views::Machine { disk_free: 400_000_000, disk_total: 494_000_000_000, ..Default::default() };
    rig.feed(cx, vec![UiEvent::Answer { tag: "metrics", result: Ok(Response::Metrics { metrics: tessel_proto::views::Metrics { machine: Some(machine), ..Default::default() } }) }]);
    rig.asked();
    let typed = |rig: &Rig, cx: &TestAppContext| rig.shell.read_with(cx, |s, cx| s.talk_input.read(cx).value().to_string());
    rig.click(cx, "now-disk-find");
    let ask = typed(&rig, cx);
    assert!(ask.starts_with("Find what's using the disk on ") && ask.ends_with("Delete nothing without asking."), "{ask}");
    assert!(cx.update_window(rig.window, |_, window, cx| gpui_kit::Focusable::focus_handle(rig.shell.read(cx).talk_input.read(cx), cx).is_focused(window)).unwrap(), "it waits for you to send it");
    assert!(!rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "foreman", .. })), "and sends nothing by itself");
    rig.click(cx, "now-disk-find");
    assert_eq!(typed(&rig, cx), ask, "once is enough");
    rig.click(cx, "talk-send");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "foreman", req: Request::Foreman { text, .. } } if *text == ask)));
}

#[gpui_kit::test]
fn runs_with_the_same_name_are_told_apart_by_their_day(cx: &mut TestAppContext) {
    const DAY: u64 = 86_400_000;
    let rig = with_teams(cx, "teams");
    let base = rig.shell.read_with(cx, |s, _| s.model.sessions.iter().find(|x| x.run.as_ref().is_some_and(|r| r.workflow == "deadlines/morning")).cloned()).unwrap();
    let noon = 1_766_404_800_000;
    let run = |n: u128, goal: &str, at: u64| {
        let mut s = SessionSummary { id: SessionId(uuid::Uuid::from_u128(n)), goal: goal.into(), ..base.clone() };
        s.run.as_mut().unwrap().started_ms = at;
        s
    };
    let all = vec![run(901, "Go through the list", noon), run(902, "Go through the list", noon - DAY), run(903, "Go through the list", noon - DAY - 60_000), run(904, "Only the taxes", noon), run(905, "", noon - 3 * DAY)];
    let titles = rig.shell.update(cx, |s, _| {
        s.model.sessions = all;
        s.model.sessions.iter().map(|x| s.chat_title(x)).collect::<Vec<_>>()
    });
    let day = |at: u64, time: bool| {
        use chrono::TimeZone as _;
        chrono::Local.timestamp_millis_opt(at as i64).unwrap().format(if time { "%-d %b %H:%M" } else { "%-d %b" }).to_string()
    };
    assert_eq!(titles[0], format!("Go through the list, {}", day(noon, false)));
    assert_eq!(titles[1], format!("Go through the list, {}", day(noon - DAY, true)), "two on one day have their time too");
    assert_ne!(titles[1], titles[2]);
    assert_eq!(titles[3], "Only the taxes");
    assert_eq!(titles[4], format!("Go through the list, {}", day(noon - 3 * DAY, false)));
}

#[gpui_kit::test]
fn about_says_what_a_team_is_for(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "deadlines"})).unwrap();
    assert!(!rig.exists(cx, "room-purpose"));
    rig.click(cx, "room-about");
    assert!(rig.exists(cx, "room-purpose"));
    rig.feed(cx, vec![UiEvent::Answer { tag: "teams", result: Ok(Response::Teams { teams: vec![tessel_proto::team::Team { id: "bare".into(), name: "Bare".into(), ..Default::default() }], shelf: vec![], added: None, drafts: vec![] }) }]);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "bare"})).unwrap();
    rig.click(cx, "room-about");
    assert!(rig.exists(cx, "room-bare") && !rig.exists(cx, "room-purpose"), "a team that never said has no empty heading");
}

#[gpui_kit::test]
fn a_secret_that_is_asked_for_goes_into_keys(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "needs");
    rig.asked();
    rig.click(cx, "task-add-key");
    assert!(rig.exists(cx, "settings-tab-keys") && rig.shell.read_with(cx, |s, _| s.settings_section == "keys"));
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "keys", req: tessel_proto::Request::Keys })), "it asks which there are");
    rig.feed(cx, vec![UiEvent::Answer { tag: "keys", result: Ok(Response::Keys { keys: vec![], uses: vec![], certificate: String::new() }) }]);
    assert!(rig.exists(cx, "key-add") && rig.exists(cx, "key-secret"), "and the form to add one is open");
    let mut rig = watching(cx, "busy");
    assert!(rig.exists(cx, "task-change") && !rig.exists(cx, "task-add-key"), "a plain question has only its answer");
}

#[gpui_kit::test]
fn a_task_started_when_its_agent_did(cx: &mut TestAppContext) {
    use crate::shell::now_ms;
    let mut rig = watching(cx, "busy");
    let how = |rig: &Rig, cx: &TestAppContext, id: &str| rig.shell.read_with(cx, |s, _| s.how_long(s.tasks.iter().find(|t| t.id == id).unwrap(), None));
    assert_eq!(how(&rig, cx, "gb05").0, "Added", "nobody said when it began");
    answer_goal(&mut rig, cx);
    let began = rig.shell.read_with(cx, |s, _| s.began(s.tasks.iter().find(|t| t.id == "gb05").unwrap())).unwrap();
    assert_eq!((now_ms() - began) / 60_000, 118);
    assert_eq!(how(&rig, cx, "gb05"), ("Started", format!("{} ago", crate::shell::stage::age(began, now_ms()))));
    assert_eq!(how(&rig, cx, "gb09").0, "Added", "it still waits for two others");
}

#[gpui_kit::test]
fn a_task_is_dropped_from_the_bar_until_it_is_over(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    for (id, may) in [("gb08", true), ("gb05", true), ("gb09", true), ("gb01", false), ("gb11", false)] {
        rig.shell.update(cx, |s, cx| {
            s.stage_pick_now(Some(id.into()));
            cx.notify();
        });
        rig.settle(cx);
        assert_eq!(rig.exists(cx, SharedString::from(format!("task-drop-{id}"))), may, "{id}");
    }
}

#[gpui_kit::test]
fn where_a_task_came_from_is_one_link(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let mut all = crate::shots::tasks(false);
    let both = all.iter_mut().find(|t| t.id == "t7a8b").unwrap();
    both.source = Some("https://notes.example.com/a/b".into());
    let mut odd = both.clone();
    (odd.id, odd.issue) = ("odd".into(), None);
    all.push(odd);
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: all }) }]);
    let has = |rig: &mut Rig, cx: &mut TestAppContext, id: &str| {
        rig.shell.update(cx, |s, cx| {
            s.stage_pick_now(Some(id.into()));
            cx.notify();
        });
        rig.settle(cx);
        ["from", "source", "issue"].map(|k| rig.exists(cx, SharedString::from(format!("task-{k}-{id}"))))
    };
    assert_eq!(has(&mut rig, cx, "t9c0d"), [true, false, false], "from an issue");
    assert_eq!(has(&mut rig, cx, "t7a8b"), [false, true, true], "the note it came from, and its issue");
    assert_eq!(has(&mut rig, cx, "odd"), [false, true, false], "a page nobody knows is still a link");
    assert_eq!(has(&mut rig, cx, "t1a2b"), [false, false, false], "nobody said");
}

#[gpui_kit::test]
fn a_draft_is_as_old_as_the_day_it_was_added(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let mut draft = crate::shots::tasks(false).into_iter().find(|t| t.state == tessel_proto::task::TaskState::Draft).unwrap();
    draft.updated_ms = crate::shell::now_ms();
    let added = draft.created_ms;
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: vec![draft.clone()] }) }]);
    assert_eq!(rig.shell.read_with(cx, |s, _| s.goal_since(&draft)), added);
}

#[gpui_kit::test]
fn a_goal_is_changed_and_dropped_from_the_bar_in_every_state(cx: &mut TestAppContext) {
    for scene in ["busy", "needs", "new"] {
        let mut rig = watching(cx, scene);
        let id = crate::shots::goal::id(scene);
        rig.shell.update(cx, |s, cx| {
            s.stage_pick = Some(id.clone());
            cx.notify();
        });
        rig.settle(cx);
        assert!(rig.exists(cx, "goal-change") && rig.exists(cx, "goal-drop"), "{scene}");
        assert!(!rig.exists(cx, SharedString::from(format!("task-change-{id}"))), "{scene}: one name for one thing");
    }
}

#[test]
fn a_count_of_no_failures_is_not_a_failure() {
    use crate::shell::task_page::tells_failure;
    assert!(["1 fail", "error[E0308]: mismatched types", "test quotes ... FAILED", "test result: FAILED. 3 passed; 1 failed", "thread main panicked at x"].iter().all(|l| tells_failure(l)));
    assert!(!["132 pass", "0 fail", "test result: ok. 3 passed; 0 failed", "finished with no errors"].iter().any(|l| tells_failure(l)));
}

#[gpui_kit::test]
fn work_that_waits_on_you_belongs_to_a_member(cx: &mut TestAppContext) {
    use crate::shell::frame::Mark;
    let mut rig = with_teams(cx, "teams");
    rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks: crate::shots::tasks(false) }) }]);
    rig.shell.read_with(cx, |s, _| {
        let state = s.crew_state(s.crew("engineering").unwrap());
        let mine: Vec<_> = state.jobs.iter().filter(|j| j.mark == Mark::Needs).collect();
        assert!(!mine.is_empty() && mine.iter().all(|j| j.who.as_deref() == Some("Engineer")), "whoever built it is the one who waits");
    });
}

#[gpui_kit::test]
fn home_and_all_tasks_put_the_longest_wait_first(cx: &mut TestAppContext) {
    use crate::shell::frame::Mark;
    use crate::shell::stage::Listed;
    let mut rig = watching(cx, "busy");
    let mut tasks = crate::shots::tasks(false);
    let now = crate::shell::now_ms();
    for (t, ago) in tasks.iter_mut().zip([3u64, 9, 4, 5, 6, 7, 12, 8, 2, 1]) {
        t.updated_ms = now - ago * 60_000;
    }
    rig.feed(cx, vec![UiEvent::Sessions(crate::shots::sessions(None)), UiEvent::Answer { tag: "tasks", result: Ok(Response::Tasks { tasks }) }]);
    run_command(&mut rig, cx, "factory.show", serde_json::json!({"view": "now"})).unwrap();
    let mut band = Mark::Rest;
    let needs: Vec<String> = rig.shell.read_with(cx, |s, cx| s.runs_rows(cx)).into_iter().filter_map(|l| match l {
        Listed::Band(m, _) => {
            band = m;
            None
        }
        Listed::Task(id) => (band == Mark::Needs).then(|| format!("stage-task-{id}")),
    }).collect();
    assert_eq!(needs.first().map(String::as_str), Some("stage-task-tc8a5"), "twelve minutes is the longest wait");
    let mut top = |id: &str| cx.update_window(rig.window, |_, window, _| window.find(ElementId::Name(id.to_owned().into())).bounds().origin.y).unwrap();
    let shown: Vec<_> = needs.iter().map(|id| top(id)).collect();
    assert!(shown.windows(2).all(|w| w[0] < w[1]), "Home has the order of All tasks: {needs:?} {shown:?}");
    assert!(top(&format!("now-open-{}", crate::shots::sid(7))) < top("stage-task-t1a2b"), "a chat that waited longer comes before a task");
}

#[gpui_kit::test]
fn the_palette_merges_in_the_pages_words(cx: &mut TestAppContext) {
    let mut rig = watching(cx, "busy");
    let word = |rig: &mut Rig, cx: &mut TestAppContext, more: serde_json::Value| {
        let mut v = serde_json::json!({"id": "t1", "title": "Coupons", "repo": "/w/shop", "state": "review", "created_ms": 1, "updated_ms": 2, "changes": [{"path": "a.rs", "added": 1, "removed": 0}]});
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        rig.feed(cx, vec![UiEvent::Answer { tag: "tasks", result: Ok(tessel_proto::Response::Tasks { tasks: vec![serde_json::from_value(v).unwrap()] }) }]);
        rig.shell.read_with(cx, |s, _| s.land_word(&s.tasks[0]))
    };
    assert_eq!(word(&mut rig, cx, serde_json::json!({})), Some("Merge"));
    assert_eq!(word(&mut rig, cx, serde_json::json!({"ask": "Should it stack?"})), Some("Merge anyway"));
    assert_eq!(word(&mut rig, cx, serde_json::json!({"ask": "Needs a token."})), None);
    assert_eq!(word(&mut rig, cx, serde_json::json!({"changes": []})), None);
}

#[gpui_kit::test]
fn editing_a_team_keeps_what_the_form_doesnt_show(cx: &mut TestAppContext) {
    let mut rig = with_teams(cx, "teams");
    rig.click(cx, "stage-team-gdpr");
    team_asks(&mut rig);
    rig.click(cx, "room-about");
    rig.click(cx, "team-form-open");
    rig.click(cx, "team-form-save");
    let Response::Teams { teams, .. } = crate::shots::teams::answer("teams") else { panic!() };
    let was = teams.iter().find(|t| t.id == "gdpr").unwrap();
    assert!(matches!(team_asks(&mut rig).as_slice(), [Request::TeamSave { id, yaml }] if id == "gdpr" && *yaml == crate::shell::teams::as_yaml(was)), "saving without a change writes the same team");
    rig.feed(cx, vec![UiEvent::Answer { tag: "crew.save", result: Ok(crate::shots::teams::answer("teams")) }]);
    assert!(!rig.exists(cx, "team-form") && rig.exists(cx, "room-gdpr"));
    rig.click(cx, "room-about");
    rig.click(cx, "team-form-open");
    rig.click(cx, "member-out-0");
    rig.click(cx, "team-form-save");
    assert!(team_asks(&mut rig).is_empty(), "a workflow still needs the Reader");
    rig.click(cx, "team-form-cancel");
    assert!(!rig.exists(cx, "team-form"));
}

#[gpui_kit::test]
fn the_weeks_bar_opens_where_the_week_went(cx: &mut TestAppContext) {
    let idle = session(1, "Fix login", RunState::Idle, None);
    let mut rig = Rig::with_sessions(cx, idle, vec![]);
    let week = tessel_proto::UsageWindow { name: "seven_day".into(), used: 0.4, resets_at: Some(4_000_000_000), status: "allowed".into() };
    rig.feed(cx, vec![UiEvent::Usage(vec![week], None)]);
    rig.click(cx, "usage-line");
    assert!(rig.asked().iter().any(|c| matches!(c, Cmd::Ask { tag: "usage.spent", req: tessel_proto::Request::UsageSpent })));
    assert!(!rig.exists(cx, "usage-projects"), "nothing is known yet");

    let tokens = |output| tessel_proto::TurnUsage { output, ..Default::default() };
    let spent = |project: String, output| tessel_proto::Spent { day: "2026-12-22".into(), project, model: "claude-opus-5-6".into(), tokens: tokens(output) };
    let all = (0..9).map(|i| spent(format!("/code/p{i}"), 100 - i)).collect();
    rig.feed(cx, vec![UiEvent::Answer { tag: "usage.spent", result: Ok(tessel_proto::Response::UsageSpent { spent: all, today: "2026-12-23".into() }) }]);
    assert!(rig.exists(cx, "usage-projects-6"), "six projects and the rest");
    assert!(!rig.exists(cx, "usage-projects-7"));
    assert!(rig.exists(cx, "usage-models-0"));

    rig.feed(cx, vec![UiEvent::Answer { tag: "usage.spent", result: Err("no such request".into()) }]);
    assert!(rig.exists(cx, "usage-projects-6"), "one that fails takes nothing away");
}

#[gpui_kit::test]
fn done_closes_the_flow_once_a_host_is_ready(cx: &mut TestAppContext) {
    let mut rig = Rig::with_sessions(cx, session(1, "Fix login", RunState::Idle, None), vec![]);
    cx.update_window(rig.window, |_, window, cx| {
        rig.shell.update(cx, |s, cx| {
            s.setup_flow_new(window, cx);
            crate::shots::set_up_box(s, "ready");
        });
    })
    .unwrap();
    rig.settle(cx);
    rig.click(cx, "flow-next");
    assert!(rig.shell.read_with(cx, |s, _| s.hosts.flow.is_none()));
}

#[test]
fn a_request_reads_as_a_sentence_and_only_a_command_as_code() {
    let mut s = session(1, "Coupons", RunState::NeedsPermission, None);
    assert_eq!(crate::shell::request(&s), None, "nothing is asked");
    s.asking = Some(tessel_proto::RequestId::from("p1"));
    for (said, reads, code) in [
        ("wants to: delete the build folder", "Delete the build folder", false),
        ("wants to: running rm -rf build", "rm -rf build", true),
        ("wants to: git push --force", "git push --force", true),
        ("wants to: reading .env", "Read .env", false),
        ("wants to: searching the web for tax rates", "Search the web for tax rates", false),
    ] {
        s.activity = Some(said.into());
        assert_eq!(crate::shell::request(&s), Some((reads.to_owned(), code)));
    }
    s.activity = None;
    assert_eq!(crate::shell::request(&s), Some(("Needs your OK to go on".to_owned(), false)));
}

#[test]
fn a_nearly_full_disk_is_told_by_its_size() {
    let m = |free: u64, total: u64| tessel_proto::views::Machine { disk_free: free, disk_total: total, ..Default::default() };
    assert!(m(400_000_000, 32_000_000_000).tight() && !m(2_000_000_000, 32_000_000_000).tight());
    assert!(m(2_900_000_000, 494_000_000_000).tight() && !m(20_000_000_000, 494_000_000_000).tight(), "a big disk isn't full at a twentieth");
    assert!(!m(0, 0).tight(), "a machine that can't say has space");
}

fn drop_files(rig: &mut Rig, cx: &mut TestAppContext, on: &'static str, paths: Vec<std::path::PathBuf>) {
    use gpui_kit::{ExternalPaths, FileDropEvent, InputEvent as _};
    let position = cx.update_window(rig.window, |_, window, _| window.find(on).bounds().center()).unwrap();
    for event in [FileDropEvent::Entered { position, paths: ExternalPaths(paths.into()) }, FileDropEvent::Pending { position }, FileDropEvent::Submit { position }, FileDropEvent::Exited] {
        cx.update_window(rig.window, |_, window, cx| window.dispatch_event(event.to_platform_input(), cx)).unwrap();
        rig.settle(cx);
    }
}

#[gpui_kit::test]
fn a_dropped_screenshot_goes_in_the_box_on_screen(cx: &mut TestAppContext) {
    use crate::drops::Dropped;
    let shot = std::env::temp_dir().join(format!("tessel-ui-drop-{}.png", std::process::id()));
    std::fs::write(&shot, [1u8, 2, 3]).unwrap();
    let mut rig = watching(cx, "busy");
    let names = |rig: &Rig, cx: &mut TestAppContext| rig.shell.read_with(cx, |s, _| (s.board_attachments.len(), s.attachments.len()));
    let from_macos = |rig: &mut Rig, cx: &mut TestAppContext, what: Dropped| {
        cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.dropped(what, window, cx))).unwrap();
        rig.settle(cx);
    };

    from_macos(&mut rig, cx, Dropped::Files(vec![shot.clone()]));
    assert_eq!(names(&rig, cx), (1, 0), "on Home it's for Escher");
    assert!(rig.exists(cx, "board-att-0"));

    rig.click(cx, "stage-escher");
    drop_files(&mut rig, cx, "talk-input", vec![shot.clone()]);
    assert_eq!(names(&rig, cx), (2, 0), "a file by its path, on the box");
    drop_files(&mut rig, cx, "stage", vec![shot.clone()]);
    assert_eq!(names(&rig, cx), (3, 0), "or anywhere on the page");

    rig.shell.update(cx, |s, cx| {
        s.stage_pick_now(Some("all".into()));
        cx.notify();
    });
    rig.settle(cx);
    from_macos(&mut rig, cx, Dropped::Files(vec![shot.clone()]));
    assert!(rig.exists(cx, "talk-input"), "a page with no box opens Escher's");
    assert_eq!(names(&rig, cx), (4, 0));

    from_macos(&mut rig, cx, Dropped::Failed);
    assert!(rig.exists(cx, "notice"), "a file that never comes is said");

    cx.update_window(rig.window, |_, window, cx| rig.shell.update(cx, |s, cx| s.exec("app.view", &serde_json::json!({"view": "chats"}), window, cx))).unwrap().unwrap();
    rig.settle(cx);
    from_macos(&mut rig, cx, Dropped::Files(vec![shot.clone()]));
    assert_eq!(names(&rig, cx), (4, 1), "in a chat it's for that chat");
    std::fs::remove_file(shot).unwrap();
}
