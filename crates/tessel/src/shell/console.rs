use super::*;
use tessel_proto::Request;
use tessel_proto::task::{Task, TaskAct, TaskState};

const BG: u32 = 0x000000;
const RULE: u32 = 0x262626;
const ZEBRA: u32 = 0x0b0b0b;
const AMBER: u32 = 0xf0a030;
const WHITE: u32 = 0xf2f2f2;
const GREY: u32 = 0x8a8a8a;
const DIM: u32 = 0x5a5a5a;
const GREEN: u32 = 0x3ddc3d;
const RED: u32 = 0xff4545;
const YELLOW: u32 = 0xffd400;
const CYAN: u32 = 0x4fc3ff;
const BAR_RED: u32 = 0xb4002d;
const BAR_ORANGE: u32 = 0xe08000;
const BAR_BLUE: u32 = 0x1d3d8f;
const ROW: f32 = 19.;
const TEXT: f32 = 12.;

fn c(hex: u32) -> Hsla {
    gpui_kit::rgb(hex).into()
}

fn short_age(ms: u64, now: u64) -> String {
    let s = now.saturating_sub(ms) / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

fn clock(ms: u64) -> String {
    use chrono::TimeZone as _;
    chrono::Local.timestamp_millis_opt(ms as i64).single().map(|d| d.format("%H:%M:%S").to_string()).unwrap_or_default()
}

fn short_id(id: &str) -> String {
    id.chars().take(6).collect()
}

fn pr_open(t: &Task) -> bool {
    t.state == TaskState::Landed && t.landed.is_none() && t.pr.is_some()
}

fn draft_pr(t: &Task) -> bool {
    pr_open(t) && draft_reason(t).is_some()
}

fn draft_reason(t: &Task) -> Option<String> {
    for n in t.notes.iter().rev() {
        if n.by == "you" || n.text.starts_with("its pull request is ready") || n.text.starts_with("Pushed the fix") {
            return None;
        }
        if let Some(why) = n.text.strip_prefix("shipping it as a draft pull request with what's still open: ") {
            return Some(why.to_owned());
        }
    }
    None
}

fn stuck(t: &Task) -> bool {
    (t.state == TaskState::Review && t.failure.is_some() && t.options.is_empty()) || blocked(t)
}

fn blocked(t: &Task) -> bool {
    t.outcome.as_ref().is_some_and(|o| o.confirmed && o.kind == "blocked") && !t.state.finished()
}

fn outcome_label(t: &Task) -> Option<(&'static str, u32)> {
    let o = t.outcome.as_ref().filter(|o| o.confirmed)?;
    Some(match o.kind.as_str() {
        "blocked" => ("BLOCKED", RED),
        "cant_reproduce" => ("NO REPRO", YELLOW),
        "already_done" => ("ALREADY DONE", GREEN),
        "no_root_cause" => ("NO ROOT CAUSE", RED),
        _ => ("PARTIAL", YELLOW),
    })
}

fn state_word(t: &Task) -> (&'static str, u32) {
    if let Some(l) = outcome_label(t) {
        return l;
    }
    match t.state {
        TaskState::Review if stuck(t) => ("STUCK", YELLOW),
        TaskState::Landed if draft_pr(t) => ("DRAFT PR", YELLOW),
        TaskState::Landed if pr_open(t) => ("PR READY", CYAN),
        TaskState::Running if t.building.is_some() => ("OPTIONS", CYAN),
        TaskState::Running | TaskState::Planned => ("WORKING", CYAN),
        TaskState::Proving => ("PROVING", YELLOW),
        TaskState::Landing => ("LANDING", YELLOW),
        TaskState::Checking => ("CI", YELLOW),
        TaskState::Review => ("NEEDS YOU", RED),
        TaskState::Ready => ("QUEUED", GREY),
        TaskState::Draft => ("DRAFT", DIM),
        TaskState::Landed => ("LANDED", GREEN),
        TaskState::Dropped => ("DROPPED", DIM),
        _ => ("?", DIM),
    }
}

fn phase(t: &Task) -> &'static str {
    match t.state {
        TaskState::Running if t.building.is_some() => "Building options",
        TaskState::Running | TaskState::Planned => "Working",
        TaskState::Proving => "Proving its work",
        TaskState::Landing => "Landing",
        TaskState::Checking => "Waiting on CI",
        TaskState::Review if stuck(t) => "Stuck",
        TaskState::Landed if draft_pr(t) => "Draft PR",
        TaskState::Landed if pr_open(t) => "PR ready",
        TaskState::Review => "Needs you",
        TaskState::Ready => "Queued",
        TaskState::Draft => "Draft",
        TaskState::Landed => "Landed",
        TaskState::Dropped => "Dropped",
        _ => "",
    }
}

fn step_row(s: &super::live::Step, last: bool, verb_w: f32) -> Div {
    let verb = if s.verb.is_empty() { "Said".to_owned() } else { s.verb.clone() };
    h_flex()
        .min_h(px(ROW - 2.))
        .flex_shrink_0()
        .gap(px(8.))
        .items_center()
        .child(div().w(px(verb_w)).flex_shrink_0().truncate().text_color(c(if last { GREEN } else { GREY })).child(verb))
        .child(div().flex_1().min_w_0().truncate().text_color(c(if s.failed { RED } else if last { WHITE } else { AMBER })).child(s.what.clone()))
        .when(s.running, |d| d.child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(c(GREEN))))
}

fn bar_el(title: String, right: AnyElement, color: u32, ink: u32) -> Div {
    h_flex()
        .flex_shrink_0()
        .h(px(ROW + 1.))
        .px(px(6.))
        .gap(px(10.))
        .items_center()
        .bg(c(color))
        .text_color(c(ink))
        .font_weight(FontWeight::BOLD)
        .child(div().flex_1().min_w_0().truncate().child(title))
        .child(div().flex_shrink_0().child(right))
}

fn meter(used: f64, color: u32) -> Div {
    div().w(px(120.)).h(px(8.)).flex_shrink_0().bg(c(0x222222)).child(div().h_full().w(relative(used.clamp(0.0, 1.0) as f32)).bg(c(color)))
}

const PICKS: [&str; 6] = ["new ", "teach ", "bother ", "dest ", "slack ", "claude token "];

fn chip(id: String, text: &str, on: bool) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .px(px(6.))
        .h(px(ROW))
        .flex()
        .items_center()
        .cursor_pointer()
        .when(on, |d| d.bg(c(AMBER)).text_color(c(BG)).font_weight(FontWeight::BOLD))
        .when(!on, |d| d.text_color(c(CYAN)).hover(|d| d.bg(c(0x1f1f1f))))
        .child(text.to_owned())
}

fn land_name(land: &str) -> String {
    match land {
        "pr" | "pull-request" => "a pull request".into(),
        "main" => "a commit on main".into(),
        "keep" => "its own branch".into(),
        b => b.strip_prefix("branch:").map_or_else(|| b.to_owned(), |b| format!("a commit on {b}")),
    }
}

fn bytes(n: u64) -> String {
    match n {
        0..1_000_000_000 => format!("{}M", n / 1_000_000),
        _ => format!("{:.0}G", n as f64 / 1e9),
    }
}

const COMMANDS: [(&str, &str, &str); 27] = [
    ("new ", "new [+main repo] [+other repos] <what to do>", "start a task"),
    ("add ", "add <what to do>", "save a draft"),
    ("land ", "land @id", "land it"),
    ("drop ", "drop @id", "drop it"),
    ("start ", "start @id", "start a draft"),
    ("t ", "t @id <what to change>", "tell its agent"),
    ("decide ", "decide @id|all", "let the tie-breaker settle what waits on you"),
    ("pr ", "pr @id <link>", "its work is in this pull request"),
    ("block ", "block @id <what it's waiting on>", "mark it manually blocked"),
    ("mark ", "mark @id done|norepro|partial <why>", "mark what came of it"),
    ("open ", "open @id", "open its chat"),
    ("clear done", "clear done", "take landed work off the board"),
    ("slack ", "slack <channel> [since mon] [note]", "read a channel into drafts"),
    ("checkup", "checkup", "look for things to fix"),
    ("issues", "issues", "github issues"),
    ("solve ", "solve <number>", "work on an issue"),
    ("rules", "rules", "house rules"),
    ("teach ", "teach <how we do things>", "add a rule"),
    ("project ", "project <name>|all|add <name> <repos…>|link <a> <b>", "projects: groups of repos"),
    ("host ", "host <name>|mac", "which machine"),
    ("bother ", "bother anything|critical|ui|never|rule <text>", "when it stops to ask you"),
    ("dest ", "dest pr|main|branch <name>|keep", "where finished work goes"),
    ("merge ", "merge auto|off", "pull requests merge themselves once green"),
    ("claude token ", "claude token <setup token> [as <name>]|off", "which claude account agents here use"),
    ("pause", "pause", "stop starting work"),
    ("resume", "resume", "start work again"),
    ("help", "help", "every command"),
];

fn bar(title: String, right: String, color: u32, ink: u32) -> Div {
    h_flex()
        .flex_shrink_0()
        .h(px(ROW + 1.))
        .px(px(6.))
        .gap(px(10.))
        .items_center()
        .bg(c(color))
        .text_color(c(ink))
        .font_weight(FontWeight::BOLD)
        .child(div().flex_1().min_w_0().truncate().child(title))
        .child(div().flex_shrink_0().child(right))
}

fn panel() -> Div {
    v_flex().min_w_0().min_h_0().overflow_hidden().bg(c(BG))
}

fn cell(text: impl Into<SharedString>, color: u32, w: Option<f32>) -> Div {
    let d = div().px(px(6.)).truncate().text_color(c(color)).child(text.into());
    match w {
        Some(w) => d.w(px(w)).flex_shrink_0(),
        None => d.flex_1().min_w_0(),
    }
}

fn label(text: &str) -> Div {
    div().pt(px(8.)).text_color(c(GREY)).child(text.to_owned())
}

fn line(text: impl Into<SharedString>, color: u32) -> Div {
    div().text_color(c(color)).child(text.into())
}

fn key(id: String, text: String, color: u32) -> Stateful<Div> {
    div().id(SharedString::from(id)).text_color(c(color)).cursor_pointer().hover(|d| d.underline()).child(text)
}

fn short_tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn task_link(t: &Task) -> Option<(String, String)> {
    match (&t.pr, &t.link, &t.landed) {
        (Some(pr), _, _) => Some((pr.rsplit('/').next().filter(|n| n.chars().all(|c| c.is_ascii_digit())).map_or_else(|| "PR".to_owned(), |n| format!("PR #{n}")), pr.clone())),
        (None, Some(url), Some(l)) => Some((l.chars().take(7).collect(), url.clone())),
        _ => None,
    }
}

pub(crate) const MODES: [(&str, &str); 4] = [("anything", "me"), ("critical", "agent"), ("ui", "ui"), ("never", "full")];

impl Shell {
    fn task_tokens(&self, t: &Task) -> Option<u64> {
        if let Some(u) = &t.tokens {
            let n = u.input + u.output + u.cache_write;
            if n > 0 {
                return Some(n);
            }
        }
        let s = t.session?;
        let items = if let Some(o) = self.model.open.as_ref().filter(|o| o.id == s) { o.items() } else { self.model.others.get(&s)?.items() };
        let total: u64 = items
            .iter()
            .filter_map(|it| match &it.body {
                tessel_proto::item::ItemBody::Turn { usage: Some(u), .. } => Some(u.input + u.output + u.cache_write),
                _ => None,
            })
            .sum();
        (total > 0).then_some(total)
    }

    pub(crate) fn console_fills(&self) -> bool {
        self.factory_view && self.factory_on()
    }

    pub(crate) fn console_toggle_full(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.console_full = !self.console_full;
        if self.console_full != window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    pub(crate) fn console_tasks(&self) -> Vec<&Task> {
        let rank = |s: TaskState| match s {
            TaskState::Review => 0,
            TaskState::Running | TaskState::Planned => 1,
            TaskState::Proving | TaskState::Landing | TaskState::Checking => 2,
            TaskState::Ready => 3,
            TaskState::Draft => 4,
            TaskState::Landed => 5,
            TaskState::Dropped => 6,
            _ => 7,
        };
        let now = super::now_ms();
        let mut v: Vec<&Task> = self
            .tasks
            .iter()
            .filter(|t| !t.cleared && self.in_board(&t.repo))
            .filter(|t| t.state != TaskState::Dropped || now.saturating_sub(t.updated_ms) < 86_400_000)
            .collect();
        v.sort_by_key(|t| (rank(t.state), std::cmp::Reverse(t.updated_ms)));
        v
    }

    fn console_selected(&self) -> Option<&Task> {
        let id = self.stage_pick.as_deref()?;
        self.tasks.iter().find(|t| t.id == id)
    }

    fn console_agent_session(&self, key: &str) -> Option<SessionId> {
        if key == "factory" { self.foreman } else { self.tasks.iter().find(|t| t.id == key).and_then(|t| t.session) }
    }

    pub(crate) fn console(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = super::now_ms();
        if let Some(t) = self.console_selected()
            && self.stage_diff_for.as_deref() != Some(t.id.as_str())
        {
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = me.update(cx, |this, cx| {
                    this.want_stage_diff();
                    cx.notify();
                });
            });
        }
        let tasks = self.console_tasks();
        let left: AnyElement = match self.console_agent.as_deref() {
            Some(k) if self.console_agent_session(k).is_some() => self.console_agent_view(k, cx),
            _ => {
                let mut l = v_flex().size_full().gap(px(2.)).child(div().flex_1().min_h_0().child(self.console_board(&tasks, now, cx)));
                if let Some(strip) = self.console_agents(&tasks, now, cx) {
                    l = l.child(strip);
                }
                l.into_any_element()
            }
        };
        v_flex()
            .id("console")
            .key_context("Console")
            .track_focus(&self.console_focus)
            .on_action(cx.listener(|this, _: &crate::ConsoleTalk, window, cx| {
                if this.talk_input.focus_handle(cx).is_focused(window) {
                    window.blur(cx);
                }
                if this.stage_pick.as_deref() == Some("talk") {
                    this.stage_pick = None;
                } else {
                    this.stage_pick = Some("talk".into());
                    this.talk_focus = true;
                }
                cx.notify();
            }))
            .size_full()
            .min_w_0()
            .bg(c(BG))
            .p(px(2.))
            .gap(px(2.))
            .font_family(theme::mono())
            .text_size(px(TEXT))
            .line_height(px(ROW - 3.))
            .text_color(c(AMBER))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.console_key(ev, window, cx)))
            .child(self.console_command(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(2.))
                    .child(div().flex_1().min_w_0().h_full().child(left))
                    .child(div().w(relative(0.42)).flex_shrink_0().h_full().child(self.console_detail(now, cx))),
            )
            .child(self.console_status_line(cx))
            .test_support()
            .into_any_element()
    }

    fn console_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.key == "f" && k.modifiers.platform && k.modifiers.control {
            self.console_toggle_full(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.console_palette {
            return;
        }
        let typing = self.talk_input.focus_handle(cx).is_focused(window);
        if k.key == "escape" {
            if typing {
                window.blur(cx);
            } else if self.console_agent.is_some() {
                self.console_agent = None;
            } else if self.stage_pick.is_some() {
                self.stage_pick = None;
            } else if self.console_full {
                self.console_toggle_full(window, cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if typing {
            return;
        }
        let plain = !k.modifiers.platform && !k.modifiers.control && !k.modifiers.alt;
        if k.key == "tab" && plain {
            if self.stage_pick.as_deref() == Some("talk") {
                self.stage_pick = None;
            } else {
                self.stage_pick = Some("talk".into());
                self.talk_focus = true;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if (k.key == "up" || k.key == "down" || (plain && (k.key == "j" || k.key == "k"))) && !k.modifiers.platform {
            let ids: Vec<String> = self.console_tasks().iter().map(|t| t.id.clone()).collect();
            if ids.is_empty() {
                return;
            }
            let at = self.console_selected().and_then(|t| ids.iter().position(|i| *i == t.id));
            let down = k.key == "down" || k.key == "j";
            let next = match (at, down) {
                (None, true) => 0,
                (None, false) => ids.len() - 1,
                (Some(i), true) => (i + 1).min(ids.len() - 1),
                (Some(i), false) => i.saturating_sub(1),
            };
            self.stage_pick = Some(ids[next].clone());
            self.console_diff = false;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if !plain {
            return;
        }
        if k.key == "?" || (k.key == "/" && k.modifiers.shift) {
            self.stage_pick = Some("help".into());
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Some(t) = self.console_selected().cloned() {
            let short = short_id(&t.id);
            let fill = match k.key.as_str() {
                "l" => Some(format!("land @{short}")),
                "d" => Some(format!("drop @{short}")),
                "s" => Some(format!("start @{short}")),
                "b" => Some(format!("decide @{short}")),
                "x" => Some(format!("clear @{short}")),
                "m" => Some(format!("block @{short} ")),
                "c" if draft_pr(&t) => Some(format!("t @{short} finish what's still open in this pull request")),
                "t" => Some(format!("t @{short} ")),
                _ => None,
            };
            if let Some(fill) = fill {
                self.console_prompt(fill, window, cx);
                cx.stop_propagation();
                return;
            }
            match k.key.as_str() {
                "g" => {
                    self.console_agent = Some(t.id.clone());
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "o" => {
                    if let Some(s) = t.session {
                        self.factory_view = false;
                        self.switch_open(s, false, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "p" => {
                    if let Some((_, url)) = task_link(&t) {
                        cx.open_url(&url);
                    }
                    cx.stop_propagation();
                    return;
                }
                "f" => {
                    self.console_diff = !self.console_diff;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        if k.key == "enter" {
            self.console_prompt(String::new(), window, cx);
            cx.stop_propagation();
            return;
        }
        let ch = k.key_char.clone().unwrap_or_default();
        if ch.chars().count() == 1 && ch.chars().all(|c| c.is_alphanumeric() || "@+#:".contains(c)) {
            self.console_prompt(ch, window, cx);
            cx.stop_propagation();
        }
    }

    pub(crate) fn console_prompt(&mut self, prefill: String, window: &mut Window, cx: &mut Context<Self>) {
        self.console_input.update(cx, |s, cx| s.set_value(prefill, window, cx));
        self.console_palette = true;
        self.console_palette_focus = true;
        cx.notify();
    }

    fn console_close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.console_palette = false;
        window.blur(cx);
        cx.notify();
    }

    fn console_hints(&self, typed: &str) -> Vec<(String, String, String)> {
        let last = typed.rsplit(char::is_whitespace).next().unwrap_or("");
        if let Some(want) = last.strip_prefix('@') {
            let want = want.to_lowercase();
            let head = &typed[..typed.len() - last.len()];
            return self
                .console_tasks()
                .into_iter()
                .filter(|t| want.is_empty() || t.id.to_lowercase().starts_with(&want) || t.title.to_lowercase().contains(&want))
                .take(8)
                .map(|t| (format!("{head}@{} ", short_id(&t.id)), format!("@{}  {}", short_id(&t.id), t.title), state_word(t).0.to_owned()))
                .collect();
        }
        if typed.contains(char::is_whitespace) {
            return Vec::new();
        }
        let w = typed.to_lowercase();
        if w.is_empty() {
            return COMMANDS.iter().filter(|(v, _, _)| PICKS.contains(v) || *v == "help").map(|(v, usage, what)| ((*v).to_owned(), (*usage).to_owned(), (*what).to_owned())).collect();
        }
        COMMANDS.iter().filter(|(v, _, _)| v.starts_with(&w)).take(8).map(|(v, usage, what)| ((*v).to_owned(), (*usage).to_owned(), (*what).to_owned())).collect()
    }

    pub(crate) fn console_palette_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if std::mem::take(&mut self.console_palette_focus) {
            self.console_input.update(cx, |s, cx| s.focus(window, cx));
        }
        let typed = self.console_input.read(cx).value().to_string();
        let hints = self.console_hints(&typed);
        let mut list = v_flex();
        for (i, (insert, usage, what)) in hints.into_iter().enumerate() {
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("console-hint-{i}")))
                    .h(px(ROW + 2.))
                    .px(px(10.))
                    .gap(px(12.))
                    .items_center()
                    .cursor_pointer()
                    .hover(|d| d.bg(c(0x2a2a2a)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.console_prompt(insert.clone(), window, cx);
                    }))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(WHITE)).child(usage))
                    .child(div().flex_shrink_0().text_color(c(GREY)).child(what)),
            );
        }
        let talk = self.foreman.map(|s| self.steps(s, 6)).unwrap_or_default();
        let mut agent = v_flex().px(px(10.)).pb(px(6.));
        if !talk.is_empty() {
            let last = talk.len() - 1;
            agent = agent.child(div().pt(px(6.)).pb(px(2.)).text_color(c(GREY)).child("FACTORY AGENT"));
            for (i, s) in talk.iter().enumerate() {
                agent = agent.child(step_row(s, i == last, 56.));
            }
        }
        div()
            .id("console-palette-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(if self.console_full { 40. } else { 60. }))
            .bg(gpui::hsla(0., 0., 0., 0.45))
            .on_click(cx.listener(|this, _, window, cx| this.console_close_palette(window, cx)))
            .child(
                v_flex()
                    .id("console-palette")
                    .w(px(720.))
                    .max_h(px(480.))
                    .overflow_hidden()
                    .bg(c(0x0e0e0e))
                    .border_1()
                    .border_color(c(AMBER))
                    .font_family(theme::mono())
                    .text_size(px(TEXT))
                    .line_height(px(ROW - 3.))
                    .text_color(c(AMBER))
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            this.console_close_palette(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .test_support()
                    .child(
                        h_flex()
                            .h(px(36.))
                            .px(px(10.))
                            .gap(px(8.))
                            .items_center()
                            .border_b_1()
                            .border_color(c(RULE))
                            .child(div().text_color(c(YELLOW)).font_weight(FontWeight::BOLD).child("›"))
                            .child(div().flex_1().min_w_0().text_color(c(0xffbf3f)).child(Input::new(&self.console_input).id("console-input").appearance(false))),
                    )
                    .child(list)
                    .children(self.console_said.clone().filter(|(_, s)| !s.is_empty()).map(|(ok, said)| div().px(px(10.)).py(px(4.)).text_color(c(if ok { GREEN } else { RED })).child(said)))
                    .child(agent),
            )
            .into_any_element()
    }

    fn console_command(&self, cx: &mut Context<Self>) -> AnyElement {
        let full = self.console_full;
        let button = |id: &'static str, text: String| {
            div()
                .id(id)
                .px(px(8.))
                .h(px(20.))
                .flex()
                .items_center()
                .border_1()
                .border_color(c(0x444444))
                .text_color(c(WHITE))
                .cursor_pointer()
                .hover(|d| d.bg(c(0x2a2a2a)))
                .child(text)
        };
        h_flex()
            .id("console-bar")
            .h(px(if full { 30. } else { 52. }))
            .flex_shrink_0()
            .pl(px(if full { 8. } else { 84. }))
            .on_double_click(|_, window, _| window.titlebar_double_click())
            .on_mouse_move(self.moves_window(cx))
            .pr(px(6.))
            .gap(px(10.))
            .items_center()
            .bg(c(0x1a1a1a))
            .child(div().px(px(6.)).bg(c(YELLOW)).text_color(c(BG)).font_weight(FontWeight::BOLD).child(self.console_code()))
            .child(
                h_flex()
                    .id("console-ask")
                    .flex_1()
                    .min_w_0()
                    .h(px(22.))
                    .px(px(8.))
                    .gap(px(10.))
                    .items_center()
                    .bg(c(BG))
                    .border_1()
                    .border_color(c(0x444444))
                    .hover(|d| d.border_color(c(AMBER)))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| this.console_prompt(String::new(), window, cx)))
                    .test_support()
                    .child(div().text_color(c(YELLOW)).font_weight(FontWeight::BOLD).child("⌘K"))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(DIM)).child("Type a command or talk to the factory: any key starts here, ? for keys")),
            )
            .children(self.console_said.clone().filter(|(_, s)| !s.is_empty() && !self.console_palette).map(|(ok, said)| div().max_w(px(360.)).truncate().text_color(c(if ok { GREEN } else { RED })).child(said)))
            .child(div().text_color(c(GREY)).child(chrono::Local::now().format("%H:%M").to_string()))
            .child(
                button("console-chats", "CHATS".into())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let _ = this.exec("app.view", &serde_json::json!({"view": "chats"}), window, cx);
                    }))
                    .test_support(),
            )
            .child(button("console-full", if full { "EXIT ⌃⌘F".into() } else { "FULL ⌃⌘F".into() }).on_click(cx.listener(|this, _, window, cx| this.console_toggle_full(window, cx))).test_support())
            .into_any_element()
    }

    fn console_code(&self) -> &'static str {
        match self.stage_pick.as_deref() {
            Some("talk") => "TLK",
            Some("help") => "HLP",
            Some("rules") => "RUL",
            Some("issues") => "ISS",
            Some("new") => "NEW",
            _ if self.console_agent.is_some() => "LOG",
            _ if self.console_selected().is_some() => "TSK",
            _ => "STS",
        }
    }

    fn console_status_line(&self, cx: &mut Context<Self>) -> AnyElement {
        let d = self.daemon_settings.as_ref();
        let paused = self.factory_paused();
        let host = self.hosts.list.current().map_or_else(|| "this mac".to_owned(), |h| h.name.clone());
        let who = self.account.as_ref().map(|a| if a.email.is_empty() { a.plan.clone() } else { a.email.clone() }).unwrap_or_else(|| "not signed in".into());
        let mode = d.map_or_else(|| "agent".to_owned(), |d| d.autonomy.clone());
        let mode = MODES.iter().find(|(_, v)| *v == mode).map_or("own rule", |(w, _)| w).to_owned();
        let land = d.map_or_else(|| "pr".to_owned(), |d| d.land.clone());
        let merge = if d.is_some_and(|d| d.auto_merge) { "auto" } else { "you" };
        let now = super::now_ms();
        let pct = |name: &str| self.usage.iter().find(|w| w.name == name).map(|w| if w.resets_at.is_some_and(|r| (r as u64) * 1000 <= now) { 0 } else { (w.used * 100.0).round() as u32 });
        let tone = |v: Option<u32>| match v {
            Some(v) if v >= 90 => RED,
            Some(v) if v >= 70 => YELLOW,
            _ => GREEN,
        };
        let tasks = self.console_tasks();
        let n = |f: &dyn Fn(&Task) -> bool| tasks.iter().filter(|t| f(t)).count();
        let need = n(&|t| t.state == TaskState::Review && !stuck(t));
        let agents = n(&|t| super::live::busy(t.state));
        let queued = n(&|t| t.state == TaskState::Ready);
        let item = |id: &'static str, text: String, color: u32, fill: &'static str| key(id.into(), text, color).on_click(cx.listener(move |this, _, window, cx| this.console_prompt(fill.into(), window, cx)));
        h_flex()
            .h(px(ROW + 2.))
            .flex_shrink_0()
            .px(px(6.))
            .gap(px(14.))
            .items_center()
            .bg(c(0x1a1a1a))
            .child(div().text_color(c(if paused { RED } else { GREEN })).child(if paused { "● PAUSED" } else { "● RUNNING" }))
            .child(item("console-st-host", host, WHITE, "host "))
            .child(item("console-st-project", self.board_label(), WHITE, "project "))
            .child(div().max_w(px(220.)).truncate().text_color(c(GREY)).child(who))
            .child(item("console-st-asks", format!("asks {mode}"), GREY, "bother "))
            .child(item("console-st-lands", format!("lands {land}"), GREY, "dest "))
            .child(item("console-st-merge", format!("merge {merge}"), GREY, "merge "))
            .child(div().flex_1())
            .child(div().text_color(c(if need > 0 { RED } else { GREY })).child(format!("NEED {need}")))
            .child(div().text_color(c(CYAN)).child(format!("AGENTS {agents}")))
            .child(div().text_color(c(GREY)).child(format!("QUEUE {queued}")))
            .child(div().text_color(c(tone(pct("five_hour")))).child(format!("5H {}", pct("five_hour").map_or("—".into(), |v| format!("{v}%")))))
            .child(div().text_color(c(tone(pct("seven_day")))).child(format!("WK {}", pct("seven_day").map_or("—".into(), |v| format!("{v}%")))))
            .into_any_element()
    }

    fn console_board(&self, tasks: &[&Task], now: u64, cx: &mut Context<Self>) -> AnyElement {
        let count = |f: &dyn Fn(&Task) -> bool| tasks.iter().filter(|t| f(t)).count();
        let summary = [
            (count(&|t| t.state == TaskState::Review && !stuck(t)), "NEED YOU"),
            (count(&|t| stuck(t)), "STUCK"),
            (count(&|t| matches!(t.state, TaskState::Running | TaskState::Planned)), "WORKING"),
            (count(&|t| matches!(t.state, TaskState::Proving | TaskState::Landing | TaskState::Checking)), "CHECKING"),
            (count(&|t| t.state == TaskState::Ready), "QUEUED"),
            (count(&|t| t.state == TaskState::Draft), "DRAFTS"),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, w)| format!("{n} {w}"))
        .collect::<Vec<_>>()
        .join("  ");
        let selected = self.console_selected().map(|t| t.id.clone());
        let head = h_flex()
            .h(px(ROW))
            .flex_shrink_0()
            .border_b_1()
            .border_color(c(RULE))
            .child(cell("#", GREY, Some(34.)))
            .child(cell("ID", GREY, Some(64.)))
            .child(cell("TASK", GREY, None))
            .child(cell("STATE", GREY, Some(110.)))
            .child(cell("AGE", GREY, Some(44.)))
            .child(cell("NOW", GREY, None))
            .child(cell("TOKENS", GREY, Some(70.)))
            .child(cell("WK%", GREY, Some(56.)))
            .child(cell("DIFF", GREY, Some(100.)))
            .child(cell("LINK", GREY, Some(96.)));
        let mut rows = v_flex().id("console-board-rows").flex_1().min_h_0().overflow_y_scroll();
        for (i, t) in tasks.iter().enumerate() {
            let (word, tone) = state_word(t);
            let now_text = match t.state {
                TaskState::Review => String::new(),
                TaskState::Landed | TaskState::Dropped => self.outcome(t),
                TaskState::Ready if !t.deps.is_empty() => format!("after {}", t.deps.iter().map(|d| short_id(d)).collect::<Vec<_>>().join(", ")),
                TaskState::Draft => String::new(),
                _ => self.stage_doing(t),
            };
            let tokens = self.task_tokens(t);
            let (added, removed) = t.changes.iter().fold((0u32, 0u32), |(a, r), f| (a + f.added, r + f.removed));
            let on = selected.as_deref() == Some(t.id.as_str());
            let id = t.id.clone();
            let needs = (t.state == TaskState::Review).then(|| t.ask.clone().unwrap_or_else(|| self.outcome(t)));
            let row = h_flex()
                    .id(SharedString::from(format!("console-row-{}", t.id)))
                    .h(px(ROW))
                    .flex_shrink_0()
                    .items_center()
                    .when(i % 2 == 1 && !on, |d| d.bg(c(ZEBRA)))
                    .when(on, |d| d.bg(c(0x3a2a00)))
                    .hover(|d| d.bg(c(0x1a1a1a)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_pick = if this.stage_pick.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) };
                        this.console_diff = false;
                        cx.notify();
                    }))
                    .test_support()
                    .child(cell(format!("{}", i + 1), DIM, Some(34.)))
                    .child(cell(short_id(&t.id), WHITE, Some(64.)))
                    .child(cell(if t.also.is_empty() { t.title.clone() } else { format!("{} +{}", t.title, t.also.iter().map(|a| super::projects::folder_name(&a.repo)).collect::<Vec<_>>().join(" +")) }, WHITE, None))
                    .child(cell(word, tone, Some(110.)))
                    .child(cell(short_age(t.created_ms, now), AMBER, Some(44.)))
                    .child(cell(now_text, GREY, None))
                    .child(cell(tokens.map_or("—".into(), short_tokens), AMBER, Some(70.)))
                    .child(cell(t.week_share.filter(|w| *w > 0.0).map_or("—".into(), |w| format!("{:.2}", w * 100.0)), AMBER, Some(56.)))
                    .child(
                        h_flex()
                            .w(px(100.))
                            .flex_shrink_0()
                            .px(px(6.))
                            .gap(px(6.))
                            .when(added + removed > 0, |d| d.child(div().text_color(c(GREEN)).child(format!("+{added}"))).child(div().text_color(c(RED)).child(format!("−{removed}"))))
                            .when(added + removed == 0, |d| d.child(div().text_color(c(DIM)).child("—"))),
                    )
                    .child(match task_link(t) {
                        Some((text, url)) => key(format!("console-link-{}", t.id), text, CYAN)
                            .w(px(96.))
                            .flex_shrink_0()
                            .px(px(6.))
                            .truncate()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                cx.open_url(&url);
                            })
                            .into_any_element(),
                        None => cell("", DIM, Some(96.)).into_any_element(),
                    });
            rows = rows.child(match needs {
                Some(n) => v_flex()
                    .flex_shrink_0()
                    .child(row)
                    .child(h_flex().h(px(ROW)).flex_shrink_0().pl(px(104.)).pr(px(6.)).gap(px(8.)).when(on, |d| d.bg(c(0x3a2a00))).child(div().flex_shrink_0().text_color(c(if stuck(t) { YELLOW } else { RED })).child("→")).child(div().flex_1().min_w_0().truncate().text_color(c(WHITE)).child(n)))
                    .into_any_element(),
                None => row.into_any_element(),
            });
        }
        if tasks.is_empty() {
            rows = rows.child(div().p(px(8.)).text_color(c(GREY)).child("No tasks. Type:  new <what to do>   slack <channel>   help"));
        }
        panel().size_full().child(bar("BRD  BOARD".into(), summary, BAR_RED, WHITE)).child(head).child(rows).into_any_element()
    }

    fn console_home(&self, now: u64, cx: &mut Context<Self>) -> AnyElement {
        let tasks = self.console_tasks();
        let count = |f: &dyn Fn(&Task) -> bool| tasks.iter().filter(|t| f(t)).count();
        let need: Vec<&Task> = tasks.iter().copied().filter(|t| t.state == TaskState::Review && !stuck(t)).collect();
        let stuck_ones: Vec<&Task> = tasks.iter().copied().filter(|t| stuck(t)).collect();
        let mut body = v_flex().id("console-home").flex_1().min_h_0().overflow_y_scroll().px(px(8.)).pb(px(6.)).gap(px(2.));
        body = body.child(label(&format!("NEEDS YOU  {}", need.len())));
        if need.is_empty() {
            body = body.child(line("Nothing right now.", GREEN));
        }
        for t in &need {
            let id = t.id.clone();
            body = body.child(
                v_flex()
                    .id(SharedString::from(format!("console-need-{}", t.id)))
                    .py(px(2.))
                    .cursor_pointer()
                    .hover(|d| d.bg(c(0x1a1a1a)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_pick = Some(id.clone());
                        cx.notify();
                    }))
                    .child(h_flex().gap(px(8.)).child(div().flex_shrink_0().text_color(c(RED)).child(short_id(&t.id))).child(div().flex_1().min_w_0().truncate().text_color(c(WHITE)).child(t.title.clone())))
                    .child(div().pl(px(52.)).text_color(c(GREY)).child(t.ask.clone().unwrap_or_else(|| self.outcome(t)))),
            );
        }
        if !stuck_ones.is_empty() {
            body = body.child(label(&format!("STUCK OR BLOCKED  {}", stuck_ones.len())));
            for t in &stuck_ones {
                let id = t.id.clone();
                body = body.child(
                    v_flex()
                        .id(SharedString::from(format!("console-stuck-{}", t.id)))
                        .py(px(2.))
                        .cursor_pointer()
                        .hover(|d| d.bg(c(0x1a1a1a)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stage_pick = Some(id.clone());
                            cx.notify();
                        }))
                        .child(h_flex().gap(px(8.)).child(div().flex_shrink_0().text_color(c(YELLOW)).child(short_id(&t.id))).child(div().flex_1().min_w_0().truncate().text_color(c(WHITE)).child(t.title.clone())))
                        .child(div().pl(px(52.)).text_color(c(GREY)).child(t.ask.clone().unwrap_or_else(|| self.outcome(t)))),
                );
            }
        }
        let paused = self.factory_paused();
        let working = count(&|t| matches!(t.state, TaskState::Running | TaskState::Planned));
        let checking = count(&|t| matches!(t.state, TaskState::Proving | TaskState::Landing | TaskState::Checking));
        let queued = count(&|t| t.state == TaskState::Ready);
        let drafts = count(&|t| t.state == TaskState::Draft);
        body = body.child(label("FACTORY")).child(line(format!("{working} working · {checking} checking · {queued} queued · {drafts} drafts"), WHITE));
        if paused {
            body = body.child(line("Paused: nothing new starts until you type resume.", RED));
        }
        let (autonomy, land) = self.daemon_settings.as_ref().map_or_else(|| ("agent".to_owned(), "pr".to_owned()), |d| (d.autonomy.clone(), d.land.clone()));
        let mut asks = h_flex().gap(px(4.)).flex_wrap();
        for (word, value) in MODES {
            let on = autonomy == value;
            asks = asks.child(chip(format!("console-asks-{word}"), word, on).on_click(cx.listener(move |this, _, window, cx| {
                let _ = this.exec("daemon.set", &serde_json::json!({"autonomy": value}), window, cx);
                cx.notify();
            })));
        }
        asks = asks.child(chip("console-asks-rule".into(), "own rule…", autonomy == "custom").on_click(cx.listener(|this, _, window, cx| this.console_prompt("bother rule ".into(), window, cx))));
        body = body.child(label("STOPS TO ASK YOU")).child(asks);
        if autonomy == "custom"
            && let Some(rule) = self.daemon_settings.as_ref().map(|d| d.bother.clone()).filter(|b| !b.is_empty())
        {
            body = body.child(line(rule, GREY));
        }
        let mut lands = h_flex().gap(px(4.)).flex_wrap();
        for (value, word) in [("pr", "pull request"), ("main", "commit to main"), ("keep", "keep the branch")] {
            lands = lands.child(chip(format!("console-lands-{value}"), word, land == value).on_click(cx.listener(move |this, _, window, cx| {
                let _ = this.exec("daemon.set", &serde_json::json!({"land": value}), window, cx);
                this.board_land = None;
                cx.notify();
            })));
        }
        let branch = land.strip_prefix("branch:").map(str::to_owned);
        lands = lands.child(chip("console-lands-branch".into(), &branch.as_ref().map_or_else(|| "commit to a branch…".to_owned(), |b| format!("commit to {b}")), branch.is_some()).on_click(cx.listener(|this, _, window, cx| this.console_prompt("dest branch ".into(), window, cx))));
        body = body.child(label("FINISHED WORK BECOMES")).child(lands);
        let auto = self.daemon_settings.as_ref().is_some_and(|d| d.auto_merge);
        let mut merges = h_flex().gap(px(4.));
        for (on, word) in [(true, "auto-merge when green"), (false, "wait for you")] {
            merges = merges.child(chip(format!("console-merge-{on}"), word, auto == on).on_click(cx.listener(move |this, _, window, cx| {
                let _ = this.exec("daemon.set", &serde_json::json!({"auto_merge": on}), window, cx);
                cx.notify();
            })));
        }
        body = body.child(label("PULL REQUESTS")).child(merges);
        let rules = match &self.board_rules {
            Some((_, Some(Ok(book)))) => format!("{} rules · {} knowledge", book.rules.len(), book.knowledge.len()),
            _ => String::new(),
        };
        body = body.child(label("HOUSE RULES")).child(
            h_flex()
                .gap(px(14.))
                .when(!rules.is_empty(), |d| d.child(line(rules, WHITE)))
                .child(key("console-teach".into(), "[TEACH]".into(), CYAN).on_click(cx.listener(|this, _, window, cx| this.console_prompt("teach ".into(), window, cx))))
                .child(key("console-see-rules".into(), "[SEE THEM]".into(), CYAN).on_click(cx.listener(|this, _, _, cx| {
                    this.stage_pick = Some("rules".into());
                    this.ask_rules();
                    cx.notify();
                }))),
        );
        body = body.child(label("ACCOUNT")).child(match &self.account {
            Some(a) => {
                let who = if a.email.is_empty() { a.plan.clone() } else { a.email.clone() };
                let plan = if a.email.is_empty() { String::new() } else { a.plan.clone() };
                let rest: Vec<&str> = [plan.as_str(), a.org.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
                h_flex().gap(px(10.)).child(div().text_color(c(WHITE)).child(who)).child(div().flex_1().min_w_0().truncate().text_color(c(GREY)).child(rest.join(" · ")))
            }
            None => h_flex().child(line("Not signed in. claude token <token>, or claude auth login in a terminal.", RED)),
        });
        body = body.child(label("LIMITS"));
        for (name, word) in [("five_hour", "5 hours"), ("seven_day", "Week")] {
            let Some(w) = self.usage.iter().find(|w| w.name == name) else { continue };
            let over = w.resets_at.is_some_and(|r| (r as u64) * 1000 <= now);
            let used = if over { 0.0 } else { w.used };
            let tone = if used >= 0.9 { RED } else if used >= 0.7 { YELLOW } else { GREEN };
            let resets = w.resets_at.filter(|_| !over).map(|r| format!("resets in {}", short_age(now, (r as u64) * 1000))).unwrap_or_default();
            body = body.child(
                h_flex()
                    .gap(px(10.))
                    .items_center()
                    .child(div().w(px(64.)).flex_shrink_0().text_color(c(GREY)).child(word))
                    .child(meter(used, tone))
                    .child(div().w(px(44.)).flex_shrink_0().text_color(c(tone)).child(format!("{:.0}%", used * 100.0)))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(DIM)).child(resets)),
            );
        }
        if let Some(m) = &self.metrics {
            let tokens = m.tokens_today.input + m.tokens_today.output + m.tokens_today.cache_write;
            let week = m.week_today.map_or_else(String::new, |w| format!(", {:.1}% of the week", w * 100.0));
            body = body.child(line(format!("Today: {} tokens of factory work{week}", short_tokens(tokens)), WHITE));
        }
        let day = 86_400_000u64;
        let today_start = {
            use chrono::TimeZone as _;
            chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).and_then(|d| chrono::Local.from_local_datetime(&d).single()).map_or(now.saturating_sub(day), |d| d.timestamp_millis() as u64)
        };
        let landed_today: Vec<&Task> = tasks.iter().copied().filter(|t| t.state == TaskState::Landed && t.updated_ms >= today_start).collect();
        let known: Vec<u64> = landed_today.iter().filter_map(|t| self.task_tokens(t)).collect();
        let per = (!known.is_empty()).then(|| known.iter().sum::<u64>() / known.len() as u64);
        let recent: Vec<&Task> = tasks.iter().copied().filter(|t| now.saturating_sub(t.updated_ms) < day && matches!(t.state, TaskState::Landed | TaskState::Dropped)).collect();
        let success = (!recent.is_empty()).then(|| recent.iter().filter(|t| t.state == TaskState::Landed).count() * 100 / recent.len());
        body = body.child(label("SHIPPED")).child(line(
            format!(
                "{} landed today{}{}",
                landed_today.len(),
                per.map_or_else(String::new, |p| format!(" · {} tokens each", short_tokens(p))),
                success.map_or_else(String::new, |s| format!(" · {s}% of finished work landed in 24h")),
            ),
            WHITE,
        ));
        body = body.child(label("MACHINES"));
        let here = self.hosts.on.clone();
        let mut machines: Vec<(Option<String>, String, String)> = vec![(None, "This Mac".into(), "mac".into())];
        for h in &self.hosts.list.hosts {
            let kind = match &h.vercel {
                Some(v) => format!("vercel sandbox · {} vCPU", v.vcpus),
                None => "ssh".into(),
            };
            machines.push((Some(h.id.clone()), h.name.clone(), kind));
        }
        for (id, name, kind) in machines {
            let on = id == here;
            let stats = if on {
                self.metrics.as_ref().and_then(|m| m.machine.as_ref()).map_or_else(
                    || "connected".to_owned(),
                    |m| {
                        let low = m.disk_total > 0 && m.disk_free * 10 < m.disk_total;
                        format!("{} agents · load {:.1}/{} · {} free{}", m.agents, m.load, m.cpus, bytes(m.disk_free), if low { " · LOW DISK" } else { "" })
                    },
                )
            } else {
                String::new()
            };
            let low = on && self.metrics.as_ref().and_then(|m| m.machine.as_ref()).is_some_and(|m| m.disk_total > 0 && m.disk_free * 10 < m.disk_total);
            let target = id.clone().unwrap_or_else(|| "mac".into());
            body = body.child(
                h_flex()
                    .gap(px(8.))
                    .child(div().w(px(10.)).flex_shrink_0().text_color(c(GREEN)).child(if on { "●" } else { "" }))
                    .child(div().w(px(130.)).flex_shrink_0().truncate().text_color(c(if on { WHITE } else { GREY })).child(name))
                    .child(div().w(px(170.)).flex_shrink_0().truncate().text_color(c(DIM)).child(kind))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(if low { RED } else { AMBER })).child(stats))
                    .when(!on, |d| {
                        d.child(key(format!("console-use-{target}"), "[USE]".into(), CYAN).on_click(cx.listener(move |this, _, window, cx| {
                            let _ = this.exec("host.use", &serde_json::json!({"host": target}), window, cx);
                        })))
                    }),
            );
        }
        body = body.child(label("RECENT")).child(self.console_recent(now, 10));
        panel().size_full().child(bar("STS  STATUS".into(), if paused { "PAUSED".into() } else { "RUNNING".into() }, BAR_ORANGE, 0x000000)).child(body).into_any_element()
    }

    fn console_agents(&self, tasks: &[&Task], now: u64, cx: &mut Context<Self>) -> Option<AnyElement> {
        let live: Vec<&Task> = tasks.iter().copied().filter(|t| super::live::busy(t.state) && t.session.is_some()).collect();
        let foreman = self.foreman.filter(|s| self.items_of(*s).is_some_and(|i| !i.is_empty()));
        if live.is_empty() && foreman.is_none() {
            return None;
        }
        let mut row = h_flex().id("console-agents").flex_1().min_h_0().gap(px(2.)).overflow_x_scroll();
        if let Some(s) = foreman {
            row = row.child(self.console_card("factory".into(), "Factory agent".into(), String::new(), String::new(), s, cx));
        }
        for t in &live {
            row = row.child(self.console_card(t.id.clone(), format!("{}  {}", short_id(&t.id), phase(t)), t.title.clone(), short_age(t.updated_ms.min(now), now), t.session.unwrap_or_default(), cx));
        }
        let n = live.len() + usize::from(foreman.is_some());
        Some(panel().h(px(190.)).flex_shrink_0().child(bar(format!("AGT  AGENTS {n} · g opens one"), String::new(), BAR_BLUE, WHITE)).child(row).into_any_element())
    }

    fn console_card(&self, key_id: String, head: String, title: String, age: String, session: SessionId, cx: &mut Context<Self>) -> AnyElement {
        let steps = self.steps(session, 7);
        let last = steps.len().saturating_sub(1);
        let mut col = v_flex().flex_1().min_h_0().justify_end().px(px(6.)).pb(px(4.));
        for (i, s) in steps.iter().enumerate() {
            col = col.child(step_row(s, i == last, 52.));
        }
        if steps.is_empty() {
            col = col.child(line("Starting…", DIM));
        }
        let on = self.console_agent.as_deref() == Some(key_id.as_str());
        let k = key_id.clone();
        v_flex()
            .id(SharedString::from(format!("console-card-{key_id}")))
            .flex_1()
            .min_w(px(280.))
            .h_full()
            .bg(c(ZEBRA))
            .border_1()
            .border_color(c(if on { AMBER } else { RULE }))
            .hover(|d| d.border_color(c(AMBER)))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                if k != "factory" {
                    this.stage_pick = Some(k.clone());
                }
                this.console_agent = Some(k.clone());
                cx.notify();
            }))
            .test_support()
            .child(
                h_flex()
                    .h(px(ROW + 2.))
                    .flex_shrink_0()
                    .px(px(6.))
                    .gap(px(8.))
                    .items_center()
                    .child(div().flex_shrink_0().text_color(c(WHITE)).font_weight(FontWeight::BOLD).child(head))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(AMBER)).child(title))
                    .child(div().flex_shrink_0().text_color(c(DIM)).child(age)),
            )
            .child(col)
            .into_any_element()
    }

    fn console_agent_view(&self, key_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let session = self.console_agent_session(key_id);
        let task = self.tasks.iter().find(|t| t.id == key_id);
        let title = task.map_or_else(|| "LOG  FACTORY AGENT".to_owned(), |t| format!("LOG  {}  {}  {}", short_id(&t.id), phase(t).to_uppercase(), t.title));
        let steps = session.map(|s| self.steps_all(s, 400)).unwrap_or_default();
        let newest = steps.len().saturating_sub(1);
        let mut log = v_flex().id("console-agent-log").flex_1().min_w_0().h_full().overflow_y_scroll().px(px(8.)).py(px(4.));
        for (i, s) in steps.iter().enumerate().rev() {
            log = log.child(step_row(s, i == newest, 72.));
        }
        let close = key("console-agent-close".into(), "[ESC] CLOSE".into(), WHITE).on_click(cx.listener(|this, _, _, cx| {
            this.console_agent = None;
            cx.notify();
        }));
        let mut side = v_flex().id("console-agent-side").w(px(320.)).flex_shrink_0().h_full().overflow_y_scroll().border_l_1().border_color(c(RULE)).px(px(8.)).pb(px(6.));
        if let Some(t) = task {
            if let Some(s) = session {
                side = side.child(h_flex().gap(px(14.)).pt(px(6.)).child(key(format!("console-agent-chat-{}", t.id), "[OPEN CHAT]".into(), CYAN).on_click(cx.listener(move |this, _, _, cx| {
                    this.factory_view = false;
                    this.switch_open(s, false, cx);
                    cx.notify();
                }))));
            }
            if let Some((text, url)) = task_link(t) {
                side = side.child(key(format!("console-agent-link-{}", t.id), format!("[{text}]"), CYAN).on_click(move |_, _, cx| cx.open_url(&url)));
            }
            if let Some(n) = self.task_tokens(t) {
                side = side.child(line(format!("{} tokens", short_tokens(n)), AMBER));
            }
            side = side.child(label(&format!("CHANGED FILES  {}", t.changes.len())));
            if t.changes.is_empty() {
                side = side.child(line("None yet.", DIM));
            }
            for f in t.changes.iter().take(40) {
                side = side.child(h_flex().gap(px(8.)).child(div().flex_1().min_w_0().truncate().text_color(c(WHITE)).child(f.path.clone())).child(div().text_color(c(GREEN)).child(format!("+{}", f.added))).child(div().text_color(c(RED)).child(format!("−{}", f.removed))));
            }
            let shots = self.console_shots(t);
            if !shots.is_empty() {
                side = side.child(label(&format!("SCREENSHOTS  {}", shots.len())));
                for (n, path) in shots.iter().enumerate() {
                    side = side.child(self.console_shot(format!("console-agent-shot-{n}"), path, 150.));
                }
            }
        }
        panel()
            .size_full()
            .child(bar_el(title, close.into_any_element(), BAR_BLUE, WHITE))
            .child(h_flex().flex_1().min_h_0().child(log).when(task.is_some(), |d| d.child(side)))
            .into_any_element()
    }

    fn console_shots(&self, t: &Task) -> Vec<String> {
        let mut out: Vec<String> = self.console_proof(t).map(|p| p.shots).unwrap_or_default();
        for s in &t.shots {
            if !out.contains(s) {
                out.push(s.clone());
            }
        }
        out
    }

    fn console_proof(&self, t: &Task) -> Option<tessel_proto::proof::Proof> {
        t.session.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).and_then(|s| s.proof.clone())
    }

    fn console_shot(&self, id: String, path: &str, h: f32) -> Stateful<Div> {
        let open = path.to_owned();
        div()
            .id(SharedString::from(id))
            .w_full()
            .h(px(h))
            .mb(px(6.))
            .bg(c(ZEBRA))
            .overflow_hidden()
            .cursor_pointer()
            .on_click(move |_, _, cx| cx.open_with_system(std::path::Path::new(&open)))
            .children(self.shot_src(path).map(|s| img(s).size_full().object_fit(ObjectFit::Contain)))
    }

    fn console_detail(&self, now: u64, cx: &mut Context<Self>) -> AnyElement {
        match self.stage_pick.as_deref() {
            Some("new") => return self.console_new(cx),
            Some("issues") => return self.console_issues(cx),
            Some("rules") => return self.console_rules(),
            Some("help") => return self.console_help(),
            Some("talk") => return self.console_talk(cx),
            _ => {}
        }
        match self.console_selected() {
            Some(t) => self.console_task(t, now, cx),
            None => self.console_home(now, cx),
        }
    }

    fn console_task(&self, t: &Task, now: u64, cx: &mut Context<Self>) -> AnyElement {
        use tessel_proto::proof::{Severity, Verdict};
        use tessel_proto::task::TaskEventKind;
        let (word, tone) = state_word(t);
        let id = t.id.clone();
        let short = short_id(&t.id);
        let proof = self.console_proof(t);
        let mut body = v_flex().id("console-detail-body").flex_1().min_h_0().overflow_y_scroll().px(px(8.)).pb(px(8.)).gap(px(2.));
        body = body.child(div().pt(px(6.)).text_size(px(14.)).line_height(px(18.)).text_color(c(WHITE)).font_weight(FontWeight::BOLD).child(t.title.clone()));
        let mut meta = vec![format!("{} old", short_age(t.created_ms, now))];
        if let Some(n) = self.task_tokens(t) {
            meta.push(format!("{} tokens", short_tokens(n)));
        }
        if let Some(w) = t.week_share.filter(|w| *w > 0.0) {
            meta.push(format!("{:.2}% of the week", w * 100.0));
        }
        body = body.child(h_flex().gap(px(12.)).child(line(word, tone)).child(line(meta.join(" · "), GREY)));
        if !t.also.is_empty() {
            let mut row = h_flex().gap(px(12.)).flex_wrap().child(line(format!("also in {}", t.also.iter().map(|a| super::projects::folder_name(&a.repo)).collect::<Vec<_>>().join(", ")), CYAN));
            for (n, a) in t.also.iter().enumerate() {
                if let Some(url) = a.pr.clone() {
                    row = row.child(key(format!("console-also-pr-{id}-{n}"), format!("[{} PR]", super::projects::folder_name(&a.repo)), CYAN).on_click(move |_, _, cx| cx.open_url(&url)));
                }
            }
            body = body.child(row);
        }
        let mut acts = h_flex().gap(px(14.)).pt(px(4.)).flex_wrap();
        let act = |name: &str, text: &str, color: u32, a: TaskAct, cx: &mut Context<Self>| {
            let i = id.clone();
            key(format!("console-act-{name}-{id}"), text.to_owned(), color).on_click(cx.listener(move |this, _, _, cx| this.act_task(&i, a.clone(), cx)))
        };
        if t.state == TaskState::Review {
            acts = acts.child(act("decide", "[B] LET IT DECIDE", GREEN, TaskAct::Decide, cx));
        }
        if t.state == TaskState::Review && t.options.is_empty() {
            acts = acts.child(act("land", "[L] LAND", GREEN, TaskAct::Land, cx));
        }
        if t.state == TaskState::Draft {
            acts = acts.child(act("start", "[S] START", GREEN, TaskAct::Ready, cx));
        }
        if draft_pr(t) {
            let why = draft_reason(t).unwrap_or_default();
            let i = id.clone();
            acts = acts.child(key(format!("console-act-continue-{id}"), "[C] CONTINUE".into(), GREEN).on_click(cx.listener(move |this, _, _, cx| this.act_task(&i, TaskAct::Change { text: format!("Finish what's still open in this pull request: {why}") }, cx))));
        }
        if t.state == TaskState::Dropped {
            acts = acts.child(act("revive", if t.session.is_some() { "[BRING BACK]" } else { "[START AGAIN]" }, GREEN, TaskAct::Ready, cx));
        }
        if !t.state.finished() || pr_open(t) {
            let tell = format!("t @{short} ");
            acts = acts.child(key(format!("console-act-tell-{id}"), "[T] TELL".into(), CYAN).on_click(cx.listener(move |this, _, window, cx| this.console_prompt(tell.clone(), window, cx))));
        }
        if let Some(s) = t.session {
            let k = t.id.clone();
            acts = acts.child(key(format!("console-act-log-{id}"), "[G] LOG".into(), CYAN).on_click(cx.listener(move |this, _, _, cx| {
                this.console_agent = Some(k.clone());
                cx.notify();
            })));
            acts = acts.child(key(format!("console-act-chat-{id}"), "[O] CHAT".into(), CYAN).on_click(cx.listener(move |this, _, _, cx| {
                this.factory_view = false;
                this.switch_open(s, false, cx);
                cx.notify();
            })));
        }
        for (name, url) in [("ISSUE", t.issue.clone()), ("SLACK", t.source.clone())] {
            if let Some(url) = url {
                acts = acts.child(key(format!("console-{name}-{id}"), format!("[{name}]"), CYAN).on_click(move |_, _, cx| cx.open_url(&url)));
            }
        }
        if t.state == TaskState::Landed {
            acts = acts.child(act("clear", "[X] CLEAR", GREY, TaskAct::Clear, cx));
        }
        if !t.state.finished() {
            acts = acts.child(act("drop", "[D] DROP", RED, TaskAct::Drop, cx));
        }
        body = body.child(acts);
        if let Some(o) = &t.outcome {
            let word = tessel_proto::task::outcome_word(&o.kind);
            let by = if t.notes.iter().any(|n| n.by == "you" && n.text.starts_with("marked it")) { "marked by you" } else if o.confirmed { "checked" } else { "being checked" };
            body = body.child(label(&format!("OUTCOME  {word}  ({by})"))).child(div().text_color(c(WHITE)).child(o.why.clone()));
        }
        if t.state == TaskState::Review {
            body = body.child(label(if stuck(t) { "WHERE IT GOT STUCK" } else { "WHAT IT NEEDS FROM YOU" })).child(div().text_size(px(13.)).line_height(px(17.)).text_color(c(WHITE)).child(t.ask.clone().unwrap_or_else(|| self.outcome(t))));
            for (n, o) in t.options.iter().enumerate() {
                let i = id.clone();
                let text = format!("[{}] {}{}", n + 1, o.label, if o.what.is_empty() { String::new() } else { format!(" — {}", o.what) });
                body = body.child(key(format!("console-choose-{id}-{n}"), text, if n == 0 { GREEN } else { CYAN }).on_click(cx.listener(move |this, _, _, cx| this.act_task(&i, TaskAct::Choose { index: n }, cx))));
            }
            let pics: Vec<(usize, String)> = t.options.iter().enumerate().filter_map(|(n, o)| o.shots.first().map(|s| (n, s.clone()))).collect();
            if !pics.is_empty() {
                let mut row = h_flex().gap(px(6.)).pt(px(4.));
                for (n, path) in pics {
                    row = row.child(v_flex().flex_1().min_w_0().child(self.console_shot(format!("console-opt-shot-{n}"), &path, 120.)).child(line(format!("[{}]", n + 1), GREY)));
                }
                body = body.child(row);
            }
        }
        body = body.child(label("PULL REQUEST"));
        let ci: Vec<&tessel_proto::task::TaskEvent> = self.task_events.iter().filter(|e| e.task_id == t.id && matches!(e.kind, TaskEventKind::Ci | TaskEventKind::OpenedPr | TaskEventKind::Merging | TaskEventKind::Merged)).collect();
        match &t.pr {
            Some(pr) => {
                let name = pr.rsplit('/').next().filter(|n| n.chars().all(|c| c.is_ascii_digit())).map_or_else(|| "PR".to_owned(), |n| format!("PR #{n}"));
                let (ci_word, ci_tone) = match t.state {
                    TaskState::Checking => ("CI RUNNING", YELLOW),
                    TaskState::Landed => ("MERGED", GREEN),
                    TaskState::Landing => ("MERGING", YELLOW),
                    _ if ci.last().is_some_and(|e| e.detail.contains('✗') || e.detail.to_lowercase().contains("fail")) => ("CI FAILED", RED),
                    _ => ("OPEN", WHITE),
                };
                let url = pr.clone();
                body = body.child(h_flex().gap(px(12.)).child(key(format!("console-pr-{id}"), format!("[P] {name}"), CYAN).on_click(move |_, _, cx| cx.open_url(&url))).child(line(ci_word, ci_tone)));
                for e in ci.iter().rev().take(4).rev() {
                    for l in e.detail.lines().filter(|l| !l.trim().is_empty()).take(6) {
                        body = body.child(h_flex().gap(px(8.)).child(div().flex_shrink_0().text_color(c(DIM)).child(clock(e.at_ms))).child(div().flex_1().min_w_0().text_color(c(if l.contains('✗') { RED } else { GREY })).child(l.to_owned())));
                    }
                }
            }
            None => {
                let dest = t.land.clone().unwrap_or_else(|| self.daemon_settings.as_ref().map_or_else(|| "main".into(), |d| d.land.clone()));
                let text = match (&t.landed, &t.link) {
                    (Some(sha), _) => format!("No PR: committed {} straight to {dest}", sha.chars().take(7).collect::<String>()),
                    _ if dest == "pr" => "Opens a PR when it lands.".to_owned(),
                    _ => format!("No PR: it commits straight to {dest} when it lands."),
                };
                body = body.child(line(text, GREY));
                if let Some(url) = t.link.clone() {
                    body = body.child(key(format!("console-commit-{id}"), "[COMMIT]".into(), CYAN).on_click(move |_, _, cx| cx.open_url(&url)));
                }
            }
        }
        body = body.child(label("VERDICT"));
        match &proof {
            Some(p) => {
                let (v, vt) = match p.verdict {
                    Verdict::Proven => ("PROVEN", GREEN),
                    Verdict::Concerns => ("CONCERNS", YELLOW),
                    Verdict::Failed => ("FAILED", RED),
                    Verdict::Proving => ("PROVING…", YELLOW),
                    Verdict::Broken => ("BROKEN", RED),
                };
                let standing = p.standing().filter(|f| f.severity != Severity::Note).count();
                body = body.child(h_flex().gap(px(12.)).child(line(v, vt)).child(line(format!("{} reviewers · {} open findings · {} checks · {} scenarios", p.reviewers.len(), standing, p.verify.len(), p.tried.len()), GREY)));
            }
            None if t.session.is_some() => body = body.child(line("Not proven yet.", GREY)),
            None => body = body.child(line("Not started.", DIM)),
        }
        if let Some(r) = &t.review {
            body = body.child(label("WHY THE REVIEWER APPROVED")).child(div().text_color(c(WHITE)).child(r.clone()));
        }
        if let Some(p) = &proof {
            if !p.verify.is_empty() {
                body = body.child(label("CHECKS RUN"));
                for v in &p.verify {
                    body = body.child(
                        h_flex()
                            .gap(px(8.))
                            .child(div().w(px(36.)).flex_shrink_0().text_color(c(if v.ok { GREEN } else { RED })).child(if v.ok { "PASS" } else { "FAIL" }))
                            .child(div().flex_1().min_w_0().truncate().text_color(c(WHITE)).child(v.command.clone()))
                            .child(div().flex_shrink_0().text_color(c(DIM)).child(format!("{:.1}s", v.ms as f64 / 1000.0))),
                    );
                    if !v.ok {
                        for l in v.output.lines().filter(|l| !l.trim().is_empty()).rev().take(4).collect::<Vec<_>>().into_iter().rev() {
                            body = body.child(div().pl(px(44.)).truncate().text_color(c(GREY)).child(l.to_owned()));
                        }
                    }
                }
            }
            if !p.tried.is_empty() {
                body = body.child(label("TRIED LIKE A USER"));
                for tr in &p.tried {
                    body = body.child(h_flex().gap(px(8.)).child(div().w(px(36.)).flex_shrink_0().text_color(c(if tr.ok { GREEN } else { RED })).child(if tr.ok { "PASS" } else { "FAIL" })).child(div().flex_1().min_w_0().text_color(c(WHITE)).child(tr.title.clone())));
                    if !tr.said.trim().is_empty() {
                        body = body.child(div().pl(px(44.)).text_color(c(GREY)).child(tr.said.trim().to_owned()));
                    }
                }
            }
            let findings: Vec<&tessel_proto::proof::Finding> = p.standing().filter(|f| f.severity != Severity::Note).collect();
            if !findings.is_empty() {
                body = body.child(label("FINDINGS"));
                for f in findings.into_iter().take(10) {
                    let at = match (&f.file, f.line) {
                        (Some(file), Some(n)) => format!("{file}:{n}"),
                        (Some(file), None) => file.clone(),
                        _ => String::new(),
                    };
                    body = body.child(h_flex().gap(px(8.)).child(div().flex_shrink_0().text_color(c(if f.severity == Severity::Block { RED } else { YELLOW })).child(f.lens.to_uppercase())).child(div().flex_1().min_w_0().text_color(c(WHITE)).child(f.title.clone())));
                    if !at.is_empty() || !f.why.is_empty() {
                        body = body.child(div().pl(px(12.)).text_color(c(GREY)).child(if at.is_empty() { f.why.clone() } else { format!("{at}  {}", f.why) }));
                    }
                }
            }
        }
        let shots = self.console_shots(t);
        if !shots.is_empty() {
            body = body.child(label(&format!("SCREENSHOTS  {}", shots.len())));
            let mut grid = h_flex().flex_wrap().gap(px(6.));
            for (n, path) in shots.iter().take(8).enumerate() {
                grid = grid.child(div().w(relative(0.48)).child(self.console_shot(format!("console-shot-{n}"), path, 170.)));
            }
            body = body.child(grid);
        }
        if t.state.finished() || !t.changes.is_empty() {
            let (added, removed) = t.changes.iter().fold((0u32, 0u32), |(a, r), f| (a + f.added, r + f.removed));
            let open = self.console_diff;
            body = body.child(
                h_flex()
                    .gap(px(12.))
                    .child(label(&format!("CHANGES  {} files  +{added} −{removed}", t.changes.len())))
                    .when(!t.changes.is_empty(), |d| {
                        d.child(div().pt(px(8.)).child(key(format!("console-diff-{id}"), if open { "[F] HIDE DIFF".into() } else { "[F] SHOW DIFF".into() }, CYAN).on_click(cx.listener(|this, _, _, cx| {
                            this.console_diff = !this.console_diff;
                            cx.notify();
                        }))))
                    }),
            );
            for f in t.changes.iter().take(30) {
                body = body.child(h_flex().gap(px(8.)).child(div().flex_1().min_w_0().truncate().text_color(c(WHITE)).child(f.path.clone())).child(div().text_color(c(GREEN)).child(format!("+{}", f.added))).child(div().text_color(c(RED)).child(format!("−{}", f.removed))));
            }
            if open
                && self.stage_diff_for.as_deref() == Some(t.id.as_str())
                && let Some(diff) = self.stage_diff_el(&self.palette.get())
            {
                body = body.child(div().pt(px(4.)).child(diff));
            }
        }
        if super::live::busy(t.state)
            && let Some(s) = t.session
        {
            let steps = self.steps(s, 8);
            if !steps.is_empty() {
                let last = steps.len() - 1;
                body = body.child(label("NOW"));
                for (i, st) in steps.iter().enumerate() {
                    body = body.child(step_row(st, i == last, 56.));
                }
            }
        }
        if !t.spec.trim().is_empty() {
            body = body.child(label("SPEC"));
            for l in t.spec.lines().take(20) {
                body = body.child(line(l.to_owned(), AMBER));
            }
        }
        if !t.notes.is_empty() {
            body = body.child(label("HISTORY"));
            for n in t.notes.iter().rev().take(20) {
                body = body.child(h_flex().gap(px(8.)).child(div().flex_shrink_0().text_color(c(DIM)).child(clock(n.at_ms))).child(div().flex_1().min_w_0().text_color(c(if n.by == "you" { WHITE } else { AMBER })).child(super::sentence(&n.text))));
            }
        }
        let back = key("console-back".into(), "[ESC] BACK".into(), WHITE).on_click(cx.listener(|this, _, _, cx| {
            this.stage_pick = None;
            this.console_agent = None;
            cx.notify();
        }));
        panel().size_full().child(bar_el(format!("TSK  {short}  {word}"), back.into_any_element(), BAR_BLUE, WHITE)).child(body).into_any_element()
    }

    fn console_new(&self, cx: &mut Context<Self>) -> AnyElement {
        let repo = self.board_repo().map(|r| super::projects::folder_name(&r)).unwrap_or_else(|| "no project: type  project <name>".into());
        let dest = self.board_land.clone().unwrap_or_else(|| self.daemon_settings.as_ref().map_or_else(|| "main".into(), |d| d.land.clone()));
        let attached: Vec<String> = self.board_attachments.iter().map(|a| a.name.clone()).chain(self.board_files.iter().map(|f| f.rsplit('/').next().unwrap_or(f).to_owned())).collect();
        let me = cx.entity().downgrade();
        panel()
            .size_full()
            .child(bar("NEW  NEW TASK".into(), format!("{repo} → {dest}"), BAR_BLUE, WHITE))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .p(px(8.))
                    .gap(px(8.))
                    .child(
                        div()
                            .id("console-new-box")
                            .flex_1()
                            .min_h(px(120.))
                            .p(px(6.))
                            .border_1()
                            .border_color(c(0x444444))
                            .text_color(c(WHITE))
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.board_attach_paths(paths.paths().to_vec(), cx)))
                            .child(gpui_kit::component::input::Textarea::new(&self.task_title).appearance(false).on_paste(move |item, window, cx| me.update(cx, |this, cx| this.board_paste(item, window, cx)).unwrap_or(false))),
                    )
                    .when(!attached.is_empty(), |d| d.child(line(format!("attached: {}", attached.join(", ")), GREY)))
                    .child(line("A list makes one task per line. A long spec gets planned first. #42 brings in that issue.", DIM))
                    .child(
                        h_flex()
                            .gap(px(14.))
                            .child(key("console-new-start".into(), "[START]".into(), GREEN).on_click(cx.listener(|this, _, window, cx| this.add_task(true, window, cx))))
                            .child(key("console-new-draft".into(), "[DRAFT]".into(), CYAN).on_click(cx.listener(|this, _, window, cx| this.add_task(false, window, cx))))
                            .child(line("dest main|pr|keep|branch <name> changes where it lands", DIM)),
                    ),
            )
            .into_any_element()
    }

    fn console_issues(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = v_flex().id("console-issues").flex_1().min_h_0().overflow_y_scroll().p(px(6.));
        match &self.board_issues {
            None => body = body.child(line("Pick a project: project <name>", GREY)),
            Some((_, Err(e))) => body = body.child(line(e.clone(), RED)),
            Some((_, Ok(list))) if list.is_empty() => body = body.child(line(if self.issues_loading { "Asking GitHub…" } else { "No open issues." }, GREY)),
            Some((repo, Ok(list))) => {
                for (i, issue) in list.iter().enumerate() {
                    let filed = self.tasks.iter().any(|t| t.issue.as_deref() == Some(issue.url.as_str()) && t.state != TaskState::Dropped);
                    let (r, url) = (repo.clone(), issue.url.clone());
                    body = body.child(
                        h_flex()
                            .h(px(ROW))
                            .gap(px(8.))
                            .when(i % 2 == 1, |d| d.bg(c(ZEBRA)))
                            .child(cell(format!("#{}", issue.number), WHITE, Some(56.)))
                            .child(cell(issue.title.clone(), AMBER, None))
                            .child(if filed {
                                line("queued", DIM).into_any_element()
                            } else {
                                key(format!("console-solve-{}", issue.number), "[START]".into(), GREEN)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.cmd(Cmd::Ask { tag: "task", req: Request::TaskFromIssue { repo: r.clone(), issue: url.clone(), ready: true } });
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            }),
                    );
                }
            }
        }
        panel().size_full().child(bar("ISS  ISSUES".into(), "solve <number>".into(), BAR_BLUE, WHITE)).child(body).into_any_element()
    }

    fn console_rules(&self) -> AnyElement {
        let mut body = v_flex().id("console-rules").flex_1().min_h_0().overflow_y_scroll().p(px(6.));
        match &self.board_rules {
            None => body = body.child(line("Pick a project: project <name>", GREY)),
            Some((_, None)) => body = body.child(line("Reading them…", GREY)),
            Some((_, Some(Err(e)))) => body = body.child(line(e.clone(), RED)),
            Some((_, Some(Ok(book)))) => {
                body = body.child(label("RULES"));
                for r in &book.rules {
                    body = body.child(h_flex().gap(px(8.)).child(cell(r.id.clone(), WHITE, Some(180.))).child(cell(r.title.clone(), AMBER, None)));
                }
                if !book.knowledge.is_empty() {
                    body = body.child(label("KNOWLEDGE"));
                    for k in &book.knowledge {
                        body = body.child(h_flex().gap(px(8.)).child(cell(k.id.clone(), WHITE, Some(180.))).child(cell(k.title.clone(), AMBER, None)));
                    }
                }
                if !book.verify.is_empty() {
                    body = body.child(label("VERIFY"));
                    for v in &book.verify {
                        body = body.child(line(v.clone(), GREY));
                    }
                }
            }
        }
        panel().size_full().child(bar("RUL  RULES".into(), "teach <how we do things here>".into(), BAR_BLUE, WHITE)).child(body).into_any_element()
    }

    fn console_help(&self) -> AnyElement {
        let hosts: Vec<String> = std::iter::once("mac".to_owned()).chain(self.hosts.list.hosts.iter().map(|h| h.name.clone())).collect();
        let projects: Vec<String> = self.groups().iter().map(|g| format!("{} ({})", g.name, g.repos.iter().map(|r| super::projects::folder_name(r)).collect::<Vec<_>>().join(", "))).chain(self.board_projects().iter().map(|p| super::projects::folder_name(p))).collect();
        let rows: Vec<(&str, &str)> = vec![
            ("any key", "starts the command line; Enter runs it, Esc backs out"),
            ("↑ ↓  j k", "select a task"),
            ("1 2 3 …", "select that row, or answer that option when the task asks"),
            ("l d s b x m", "land / drop / start / let it decide / clear / mark blocked: fills the command, Enter commits"),
            ("t", "tell the selected task what to change"),
            ("g / o / p / f", "its live log / its chat / its pull request / show the diff"),
            ("tab", "talk to the factory agent (TLK) and back"),
            ("? / esc", "this help / back"),
            ("BRD STS TSK LOG TLK", "the views: board, status, a task, its log, talk; type a code to go there"),
            ("<anything else>", "goes to the factory agent: ask it anything, tell it what to do"),
            ("new [+main] [+repo] <text>", "start a task; +repo makes it span that repository"),
            ("project <name>|all|add|link", "projects: groups of repositories"),
            ("slack <channel> [since mon]", "read a channel into tasks, skipping what's done"),
            ("merge auto|off", "pull requests merge themselves once green"),
            ("bother anything|critical|ui|never", "when it stops to ask you"),
            ("dest pr|main|branch <name>|keep", "where finished work goes"),
            ("teach <how we do things>", "add a house rule"),
            ("claude token <token> [as name]", "which Claude account agents use"),
            ("pause / resume / checkup", "the whole factory / look for things to fix"),
            ("host <name>|mac", "which machine"),
            ("⌃⌘F", "fullscreen"),
        ];
        let mut body = v_flex().id("console-help").flex_1().min_h_0().overflow_y_scroll().p(px(6.));
        for (cmd, what) in rows {
            body = body.child(h_flex().gap(px(10.)).child(div().w(px(250.)).flex_shrink_0().text_color(c(WHITE)).child(cmd)).child(div().flex_1().min_w_0().text_color(c(AMBER)).child(what)));
        }
        body = body.child(label("HOSTS")).child(line(hosts.join("  "), WHITE));
        if !projects.is_empty() {
            body = body.child(label("PROJECTS")).child(line(projects.join("  "), WHITE));
        }
        panel().size_full().child(bar("HLP  HELP".into(), String::new(), BAR_BLUE, WHITE)).child(body).into_any_element()
    }

    pub(crate) fn console_talk_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.talk_input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let said = self.console_foreman(&text);
        if said.0 {
            self.talk_input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.console_said = Some(said);
        cx.notify();
    }

    fn console_talk(&self, cx: &mut Context<Self>) -> AnyElement {
        use tessel_proto::item::ItemBody;
        let mut body = v_flex().id("console-talk").flex_1().min_h_0().overflow_y_scroll().justify_end().px(px(8.)).py(px(6.)).gap(px(6.));
        let items = self.foreman.and_then(|s| self.items_of(s)).map(|i| i.to_vec()).unwrap_or_default();
        let plain = |text: &str| -> String {
            let text = if text.starts_with("You run the software factory") { text.rsplit("\n\n").next().unwrap_or(text) } else { text };
            let text = text.split("\n\nTasks mentioned:").next().unwrap_or(text);
            text.split("\n\nThe task selected on screen").next().unwrap_or(text).trim().to_owned()
        };
        let start = items.len().saturating_sub(80);
        if items.is_empty() {
            body = body.child(line("Ask it anything about the factory, or tell it what to do. It files tasks, reads Slack, changes settings and explains how things work.", GREY));
        }
        for it in &items[start..] {
            match &it.body {
                ItemBody::User { text, .. } => {
                    body = body.child(v_flex().child(div().text_color(c(CYAN)).font_weight(FontWeight::BOLD).child("YOU")).child(div().text_color(c(WHITE)).child(plain(text))));
                }
                ItemBody::Text { text, .. } if it.parent.is_none() && !text.trim().is_empty() => {
                    body = body.child(v_flex().child(div().text_color(c(YELLOW)).font_weight(FontWeight::BOLD).child("AGENT")).child(div().text_color(c(AMBER)).child(text.trim().to_owned())));
                }
                ItemBody::Tool { tool, input, .. } if it.parent.is_none() => {
                    let (_, verb, what, _) = super::tool_parts(tool, input);
                    body = body.child(div().pl(px(12.)).truncate().text_color(c(DIM)).child(format!("{verb} {what}")));
                }
                _ => {}
            }
        }
        let busy = self.foreman.and_then(|s| self.model.sessions.iter().find(|x| x.id == s)).is_some_and(|s| matches!(s.run_state, tessel_proto::RunState::Starting | tessel_proto::RunState::Working));
        panel()
            .id("console-talk-panel")
            .size_full()
            .child(bar("TLK  TALK · factory agent · tab".into(), if busy { "working…".into() } else { String::new() }, BAR_BLUE, WHITE))
            .child(body)
            .child(
                h_flex()
                    .h(px(34.))
                    .flex_shrink_0()
                    .px(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .border_t_1()
                    .border_color(c(RULE))
                    .child(div().text_color(c(YELLOW)).font_weight(FontWeight::BOLD).child("›"))
                    .child(div().flex_1().min_w_0().text_color(c(0xffbf3f)).child(Input::new(&self.talk_input).id("console-talk-input").appearance(false))),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.talk_focus = true;
                cx.notify();
            }))
            .into_any_element()
    }

    fn console_recent(&self, now: u64, most: usize) -> Div {
        let mut events: Vec<(u64, String, String)> = Vec::new();
        let mine = |id: &str| self.board_project.is_none() || self.tasks.iter().any(|t| t.id == id && self.in_board(&t.repo));
        if self.task_events.is_empty() {
            for t in self.tasks.iter().filter(|t| self.in_board(&t.repo)) {
                for n in &t.notes {
                    events.push((n.at_ms, short_id(&t.id), super::sentence(&n.text)));
                }
            }
        } else {
            for e in self.task_events.iter().filter(|e| mine(&e.task_id)) {
                let what = if e.detail.is_empty() { e.kind.word().to_owned() } else { format!("{} {}", e.kind.word(), e.detail) };
                events.push((e.at_ms, short_id(&e.task_id), what));
            }
        }
        events.sort_by_key(|e| std::cmp::Reverse(e.0));
        let mut rows = v_flex();
        for (at, id, text) in events.into_iter().take(most) {
            rows = rows.child(
                h_flex()
                    .h(px(ROW))
                    .flex_shrink_0()
                    .items_center()
                    .child(div().w(px(64.)).flex_shrink_0().text_color(c(if now.saturating_sub(at) < 60_000 { WHITE } else { DIM })).child(clock(at)))
                    .child(div().w(px(54.)).flex_shrink_0().text_color(c(WHITE)).child(id))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(AMBER)).child(text.lines().next().unwrap_or("").to_owned())),
            );
        }
        rows
    }

    pub(crate) fn console_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.console_input.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            return;
        }
        let said = self.console_do(&typed, window, cx);
        if said.0 {
            self.console_input.update(cx, |s, cx| s.set_value("", window, cx));
            if !said.1.starts_with("sent to the factory") {
                self.console_palette = false;
            }
        }
        self.console_said = Some(said);
        cx.notify();
    }

    fn console_find(&self, word: &str) -> Option<String> {
        let w = word.trim_start_matches(['#', '@']).to_lowercase();
        if w.len() < 2 {
            return None;
        }
        let hits: Vec<&Task> = self.tasks.iter().filter(|t| t.id.to_lowercase().starts_with(&w)).collect();
        (hits.len() == 1).then(|| hits[0].id.clone())
    }

    fn console_target<'a>(&self, rest: &'a str) -> Option<(String, &'a str)> {
        let first = rest.split_whitespace().next().unwrap_or("");
        if let Some(id) = self.console_find(first) {
            return Some((id, rest[first.len()..].trim()));
        }
        self.console_selected().map(|t| (t.id.clone(), rest))
    }

    fn console_do(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) -> (bool, String) {
        let (verb, rest) = typed.split_once(char::is_whitespace).map_or((typed, ""), |(v, r)| (v, r.trim()));
        let verb = verb.to_lowercase();
        if let Ok(n) = verb.parse::<usize>()
            && rest.is_empty()
        {
            return match self.console_selected().map(|t| (t.id.clone(), t.options.len())) {
                Some((id, count)) if count > 0 && n >= 1 && n <= count => {
                    self.act_task(&id, TaskAct::Choose { index: n - 1 }, cx);
                    (true, format!("chose {n} for {}", short_id(&id)))
                }
                _ => match self.console_tasks().get(n.saturating_sub(1)).map(|t| t.id.clone()) {
                    Some(id) if n >= 1 => {
                        self.stage_pick = Some(id.clone());
                        self.console_agent = None;
                        (true, String::new())
                    }
                    _ => (false, format!("there's no row {n}")),
                },
            };
        }
        let first = rest.split_whitespace().next().unwrap_or("");
        let found = self.console_find(first).is_some();
        let picked = self.console_selected().is_some();
        let aimed = match verb.as_str() {
            "l" | "land" | "d" | "drop" | "s" | "start" | "ready" | "plan" | "o" | "open" => found || (first.is_empty() && picked),
            "clear" => rest == "done" || found || (first.is_empty() && picked),
            "decide" => rest == "all" || found || (first.is_empty() && picked),
            "block" | "mark" => found || picked,
            "pr" => found || picked,
            "choose" | "pick" | "t" | "tell" | "change" => found || picked,
            _ => true,
        };
        if !aimed {
            return self.console_foreman(typed);
        }
        let act = |this: &mut Shell, act: TaskAct, word: &str, cx: &mut Context<Shell>| match this.console_target(rest) {
            Some((id, _)) => {
                this.act_task(&id, act, cx);
                (true, format!("{word} {}", short_id(&id)))
            }
            None => (false, "select a task or give its id".into()),
        };
        match verb.as_str() {
            "l" | "land" => act(self, TaskAct::Land, "landing", cx),
            "d" | "drop" => {
                let r = act(self, TaskAct::Drop, "dropped", cx);
                self.stage_pick = None;
                r
            }
            "s" | "start" | "ready" => act(self, TaskAct::Ready, "started", cx),
            "plan" => act(self, TaskAct::Plan, "planning", cx),
            "clear" if rest == "done" => {
                let ids: Vec<String> = self.tasks.iter().filter(|t| t.state == TaskState::Landed && !t.cleared).map(|t| t.id.clone()).collect();
                for id in &ids {
                    self.act_task(id, TaskAct::Clear, cx);
                }
                (true, format!("cleared {}", ids.len()))
            }
            "clear" => act(self, TaskAct::Clear, "cleared", cx),
            "decide" if rest == "all" => {
                let ids: Vec<String> = self.console_tasks().iter().filter(|t| t.state == TaskState::Review).map(|t| t.id.clone()).collect();
                for id in &ids {
                    self.act_task(id, TaskAct::Decide, cx);
                }
                (true, format!("deciding {} tasks", ids.len()))
            }
            "decide" => act(self, TaskAct::Decide, "deciding", cx),
            "block" | "mark" => match self.console_target(rest) {
                Some((id, text)) => {
                    let (kind, why) = if verb == "block" {
                        ("blocked".to_owned(), text.to_owned())
                    } else {
                        let (k, w) = text.split_once(char::is_whitespace).map_or((text, ""), |(k, w)| (k, w.trim()));
                        let k = match k {
                            "blocked" | "block" => "blocked",
                            "done" | "already_done" | "already" => "already_done",
                            "norepro" | "cant_reproduce" | "repro" => "cant_reproduce",
                            "partial" => "partial",
                            "noroot" | "no_root_cause" => "no_root_cause",
                            _ => return (false, "mark @id blocked|done|norepro|noroot|partial <why>".into()),
                        };
                        (k.to_owned(), w.to_owned())
                    };
                    let word = tessel_proto::task::outcome_word(&kind);
                    self.act_task(&id, TaskAct::Mark { kind, why }, cx);
                    (true, format!("{} is {word}", short_id(&id)))
                }
                None => (false, "block @id <what it's waiting on>".into()),
            },
            "pr" => match self.console_target(rest) {
                Some((id, url)) if url.starts_with("https://") => {
                    self.act_task(&id, TaskAct::Pr { url: url.to_owned() }, cx);
                    (true, format!("linked {} to its pull request", short_id(&id)))
                }
                _ => (false, "pr @id <pull request link>".into()),
            },
            "choose" | "pick" => match self.console_target(rest) {
                Some((id, n)) => match n.trim().parse::<usize>() {
                    Ok(n) if n >= 1 => {
                        self.act_task(&id, TaskAct::Choose { index: n - 1 }, cx);
                        (true, format!("chose {n} for {}", short_id(&id)))
                    }
                    _ => (false, "choose [id] N".into()),
                },
                None => (false, "select a task or give its id".into()),
            },
            "t" | "tell" | "change" => match self.console_target(rest) {
                Some((id, text)) if !text.is_empty() => {
                    self.act_task(&id, TaskAct::Change { text: text.to_owned() }, cx);
                    (true, format!("told {}", short_id(&id)))
                }
                _ => (false, "t <what to change>".into()),
            },
            "o" | "open" => match self.console_target(rest).and_then(|(id, _)| self.tasks.iter().find(|t| t.id == id).and_then(|t| t.session)) {
                Some(s) => {
                    self.factory_view = false;
                    self.switch_open(s, false, cx);
                    (true, "opened its chat".into())
                }
                None => (false, "it has no chat".into()),
            },
            "new" | "do" if rest.is_empty() => {
                self.stage_pick = Some("new".into());
                (true, "write it, then START".into())
            }
            "new" | "do" | "add" => match self.board_repo() {
                Some(_) => {
                    let main = self.board_group().and_then(|g| {
                        rest.split_whitespace().find_map(|w| {
                            let n = w.strip_prefix('+')?.trim_end_matches([',', '.', ':', ';']).to_lowercase();
                            g.repos.iter().find(|r| super::projects::folder_name(r).to_lowercase() == n).map(|r| (w.to_owned(), r.clone()))
                        })
                    });
                    let text = match &main {
                        Some((word, _)) => rest.split_whitespace().filter(|w| w != word).collect::<Vec<_>>().join(" "),
                        None => rest.to_owned(),
                    };
                    self.task_title.update(cx, |s, cx| s.set_value(text, window, cx));
                    let kept = self.board_project.clone();
                    if let Some((_, repo)) = main {
                        self.board_project = Some(repo);
                    }
                    self.add_task(verb != "add", window, cx);
                    self.board_project = kept;
                    (true, if verb == "add" { "saved as a draft".into() } else { "started".into() })
                }
                None => (false, "pick a project first: project <name>".into()),
            },
            "issues" => {
                self.stage_pick = Some("issues".into());
                self.ask_issues();
                (true, "asking github".into())
            }
            "solve" => match (self.board_repo(), rest.trim_start_matches('#').parse::<u64>()) {
                (Some(repo), Ok(n)) => {
                    self.cmd(Cmd::Ask { tag: "task", req: Request::TaskFromIssue { repo, issue: format!("#{n}"), ready: true } });
                    (true, format!("solving #{n}"))
                }
                _ => (false, "solve <issue number>".into()),
            },
            "rules" => {
                self.stage_pick = Some("rules".into());
                self.ask_rules();
                (true, "reading rules".into())
            }
            "teach" if !rest.is_empty() => {
                self.board_teach.update(cx, |s, cx| s.set_value(rest.to_owned(), window, cx));
                self.teach_board(window, cx);
                self.stage_pick = Some("rules".into());
                self.ask_rules();
                (true, "teaching it".into())
            }
            "brd" | "sts" | "home" => {
                self.stage_pick = None;
                self.console_agent = None;
                (true, String::new())
            }
            "hlp" => {
                self.stage_pick = Some("help".into());
                (true, String::new())
            }
            "rul" => {
                self.stage_pick = Some("rules".into());
                self.ask_rules();
                (true, String::new())
            }
            "tsk" | "log" if found => {
                let id = self.console_find(first).unwrap_or_default();
                self.stage_pick = Some(id.clone());
                self.console_agent = (verb == "log").then_some(id);
                (true, String::new())
            }
            "talk" | "chat" | "tlk" => {
                self.stage_pick = Some("talk".into());
                self.talk_focus = true;
                (true, String::new())
            }
            "help" | "?" => {
                self.stage_pick = Some("help".into());
                (true, String::new())
            }
            "pause" => {
                self.set_paused(true, window, cx);
                (true, "paused".into())
            }
            "resume" => {
                self.set_paused(false, window, cx);
                (true, "running".into())
            }
            "checkup" => match self.board_repo() {
                Some(repo) => {
                    self.checkup = Some((repo.clone(), None));
                    self.cmd(Cmd::Ask { tag: "checkup", req: Request::Checkup { repo } });
                    (true, "checkup started".into())
                }
                None => (false, "pick a project first: project <name>".into()),
            },
            "slack" => match self.board_repo() {
                Some(repo) => {
                    let channel = rest.split_whitespace().next().unwrap_or("").to_owned();
                    if channel.is_empty() {
                        return (false, "slack <channel> [since …] [note]".into());
                    }
                    let since = super::slack::since_in(rest, chrono::Local::now());
                    self.slack_run = Some(None);
                    self.cmd(Cmd::Ask { tag: "slack.read", req: Request::SlackRead { repo, channel, since, note: rest.to_owned(), ready: false } });
                    (true, "reading slack…".into())
                }
                None => (false, "pick a project first: project <name>".into()),
            },
            "project" | "projects" => {
                let (sub, args) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(a, b)| (a, b.trim()));
                let mut groups = self.groups();
                let set = |this: &mut Shell, groups: Vec<tessel_proto::Group>, said: String, window: &mut Window, cx: &mut Context<Shell>| match this.exec("daemon.set", &serde_json::json!({"groups": groups}), window, cx) {
                    Ok(_) => (true, said),
                    Err(e) => (false, e),
                };
                match sub {
                    "add" => {
                        let mut words = args.split_whitespace();
                        let Some(name) = words.next() else { return (false, "project add <name> <repo folder>…".into()) };
                        let given: Vec<String> = words.map(str::to_owned).collect();
                        if given.is_empty() {
                            return (false, "project add <name> <repo folder or github link>…".into());
                        }
                        let (urls, repos): (Vec<String>, Vec<String>) = given.into_iter().partition(|r| r.starts_with("https://") || r.starts_with("git@"));
                        for url in &urls {
                            let repo_name = url.trim_end_matches('/').trim_end_matches(".git").rsplit(['/', ':']).next().unwrap_or("repo").to_owned();
                            self.clone_into.insert(repo_name.clone(), name.to_owned());
                            self.cmd(Cmd::Ask { tag: "project.clone", req: Request::ProjectMake { parent: "~/tessel/projects".into(), how: tessel_proto::ProjectHow::Clone { url: url.clone(), name: repo_name } } });
                        }
                        if repos.is_empty() {
                            self.board_project = Some(name.to_owned());
                            return (true, format!("cloning {} into {name}…", urls.len()));
                        }
                        match groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(name)) {
                            Some(g) => g.repos.extend(repos),
                            None => groups.push(tessel_proto::Group { name: name.to_owned(), repos, links: Vec::new() }),
                        }
                        self.board_project = Some(name.to_owned());
                        return set(self, groups, format!("project {name}"), window, cx);
                    }
                    "link" | "unlink" => {
                        let names: Vec<&str> = args.split_whitespace().collect();
                        let [a, b] = names[..] else { return (false, "project link <project> <project>".into()) };
                        for (x, y) in [(a, b), (b, a)] {
                            let Some(g) = groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(x)) else { return (false, format!("no project {x}")) };
                            g.links.retain(|l| !l.eq_ignore_ascii_case(y));
                            if sub == "link" {
                                g.links.push(y.to_owned());
                            }
                        }
                        return set(self, groups, format!("{a} and {b} {}", if sub == "link" { "can see each other" } else { "are apart" }), window, cx);
                    }
                    "rm" | "remove" => {
                        let before = groups.len();
                        groups.retain(|g| !g.name.eq_ignore_ascii_case(args));
                        if groups.len() == before {
                            return (false, format!("no project {args}"));
                        }
                        for g in groups.iter_mut() {
                            g.links.retain(|l| !l.eq_ignore_ascii_case(args));
                        }
                        if self.board_project.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(args)) {
                            self.board_project = None;
                        }
                        return set(self, groups, format!("removed {args}; its repos stay where they are"), window, cx);
                    }
                    _ => {}
                }
                if let Some(g) = groups.iter().find(|g| g.name.eq_ignore_ascii_case(rest)) {
                    self.board_project = Some(g.name.clone());
                    self.board_issues = None;
                    self.board_rules = None;
                    self.foreman = None;
                    self.ask_foreman(String::new());
                    return (true, format!("{}: {}", g.name, g.repos.iter().map(|r| super::projects::folder_name(r)).collect::<Vec<_>>().join(", ")));
                }
                if rest.is_empty() || rest == "all" {
                    self.board_project = None;
                    return (true, "all projects".into());
                }
                let want = rest.to_lowercase();
                match self.board_projects().into_iter().find(|p| super::projects::folder_name(p).to_lowercase() == want || p.to_lowercase().ends_with(&want)) {
                    Some(p) => {
                        self.board_project = Some(p.clone());
                        self.board_issues = None;
                        self.board_rules = None;
                        self.foreman = None;
                        self.ask_foreman(String::new());
                        (true, super::projects::folder_name(&p))
                    }
                    None => (false, format!("no project {rest}: help lists them")),
                }
            }
            "host" => {
                let name = if rest.is_empty() || rest == "mac" { "mac".to_owned() } else { rest.to_owned() };
                match self.exec("host.use", &serde_json::json!({"host": name}), window, cx) {
                    Ok(_) => (true, format!("on {name}")),
                    Err(e) => (false, e),
                }
            }
            "mode" | "bother" | "asks" => {
                let (word, text) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(w, t)| (w, t.trim()));
                let body = match (word, MODES.iter().find(|(w, _)| *w == word)) {
                    ("rule", _) if !text.is_empty() => serde_json::json!({"autonomy": "custom", "bother": text}),
                    (_, Some((_, v))) => serde_json::json!({"autonomy": v}),
                    _ => return (false, "bother anything|critical|ui|never|rule <text>".into()),
                };
                match self.exec("daemon.set", &body, window, cx) {
                    Ok(_) => (true, format!("bother: {word}")),
                    Err(e) => (false, e),
                }
            }
            "dest" | "lands" => {
                let (word, name) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(w, n)| (w, n.trim()));
                let value = match word {
                    "main" | "pr" | "keep" => word.to_owned(),
                    "branch" if !name.is_empty() => format!("branch:{name}"),
                    _ => return (false, "dest pr|main|branch <name>|keep".into()),
                };
                self.board_land = None;
                match self.exec("daemon.set", &serde_json::json!({"land": value}), window, cx) {
                    Ok(_) => (true, format!("finished work becomes {}", land_name(&value))),
                    Err(e) => (false, e),
                }
            }
            "merge" if matches!(rest, "auto" | "on" | "off" | "manual") => {
                let on = matches!(rest, "auto" | "on");
                match self.exec("daemon.set", &serde_json::json!({"auto_merge": on}), window, cx) {
                    Ok(_) => (true, if on { "pull requests merge themselves once green".into() } else { "pull requests wait for you to merge".into() }),
                    Err(e) => (false, e),
                }
            }
            "claude" if rest.starts_with("token") => {
                let given = rest.trim_start_matches("token").trim();
                let (token, name) = given.split_once(" as ").map_or((given, ""), |(t, n)| (t.trim(), n.trim()));
                if token.is_empty() {
                    return (false, "claude token <setup token from `claude setup-token`>, or claude token off".into());
                }
                let token = if token == "off" { String::new() } else { token.to_owned() };
                if !token.is_empty() && !token.starts_with("sk-ant-") {
                    return (false, "that isn't a claude token: they start with sk-ant-oat01-".into());
                }
                let off = token.is_empty();
                self.cmd(Cmd::Ask { tag: "claude.token", req: Request::ClaudeToken { token, name: name.to_owned() } });
                (true, if off { "back to this machine's own claude login".into() } else { "signing in with the token…".into() })
            }
            "chats" => {
                let _ = self.exec("app.view", &serde_json::json!({"view": "chats"}), window, cx);
                (true, String::new())
            }
            "full" => {
                self.console_toggle_full(window, cx);
                (true, String::new())
            }
            _ => self.console_foreman(typed),
        }
    }

    fn console_foreman(&mut self, typed: &str) -> (bool, String) {
        let mut text = typed.to_owned();
        let refs: Vec<String> = typed.split_whitespace().filter(|w| w.starts_with('@')).filter_map(|w| self.console_find(w.trim_end_matches([',', '.', ':', ';', '?', '!']))).collect();
        if !refs.is_empty() {
            let named: Vec<String> = refs.iter().filter_map(|id| self.tasks.iter().find(|t| &t.id == id)).map(|t| format!("{} ({}, {:?})", t.id, t.title, t.state)).collect();
            text.push_str(&format!("\n\nTasks mentioned: {}", named.join("; ")));
        } else if let Some(t) = self.console_selected() {
            text.push_str(&format!("\n\nThe task selected on screen: {} ({}, {:?})", t.id, t.title, t.state));
        }
        if self.ask_foreman(text) { (true, "sent to the factory agent".into()) } else { (false, "pick a project first: project <name>".into()) }
    }

    pub(crate) fn ask_foreman(&mut self, text: String) -> bool {
        let Some(repo) = self.board_repo() else { return false };
        self.cmd(Cmd::Ask { tag: "foreman", req: Request::Foreman { repo, text } });
        true
    }

    pub(crate) fn claude_token_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        self.console_said = Some(match result {
            Ok(_) => (true, "signed in: agents switch over when they're between turns".into()),
            Err(e) => (false, e),
        });
        self.cmd(Cmd::Ask { tag: "usage", req: Request::Usage });
    }

    pub(crate) fn foreman_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        match result {
            Ok(tessel_proto::Response::Foreman { session }) => {
                self.foreman = session;
                if self.console_said.as_ref().is_some_and(|(ok, _)| !ok) {
                    self.console_said = None;
                }
            }
            Ok(_) => {}
            Err(e) => self.console_said = Some((false, e)),
        }
    }
}
