use super::*;
use crate::model::Open;
use gpui_kit::base::SelectableText;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use serde_json::Value;
use std::rc::Rc;
use tessel_proto::Item;

const LEAST: usize = 2;
const KINDS_SHOWN: usize = 5;
const OUTPUT_LINES: usize = 400;
const DIFF_LINES: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fold {
    pub start: usize,
    pub end: usize,
    pub over: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Folds {
    of: Vec<Option<usize>>,
    pub all: Vec<Fold>,
}

impl Folds {
    pub(crate) fn at(&self, row: usize) -> Option<Fold> {
        self.of.get(row).copied().flatten().map(|i| self.all[i])
    }

    pub(crate) fn of(open: &Open) -> Self {
        let mut out = Self { of: vec![None; open.len()], all: Vec::new() };
        let mut from = 0;
        for ix in 0..=open.len() {
            let row = open.row(ix);
            let over = row.is_some_and(|(i, d)| opens_turn(i, d) || closes_turn(i, d));
            if over || row.is_none() {
                out.within(open, from..ix, over);
                from = ix + 1;
            }
        }
        out
    }

    fn within(&mut self, open: &Open, rows: std::ops::Range<usize>, over: bool) {
        let says = |r: usize| open.row(r).is_some_and(|(i, d)| d == 0 && matches!(&i.body, ItemBody::Text { text, .. } if !text.trim().is_empty()));
        let answer = rows.clone().rev().find(|r| says(*r));
        let folds = |r: usize| open.row(r).is_some_and(|(i, d)| if over { Some(r) != answer && folds_away(i, d) } else { is_work(i, d) });
        let mut at = rows.start;
        while at < rows.end {
            if !folds(at) {
                at += 1;
                continue;
            }
            let end = (at..rows.end).find(|r| !folds(*r)).unwrap_or(rows.end);
            if (at..end).filter(|r| open.row(*r).is_some_and(|(i, d)| d == 0 && shows(i))).count() >= LEAST {
                (at..end).for_each(|r| self.of[r] = Some(self.all.len()));
                self.all.push(Fold { start: at, end, over });
            }
            at = end;
        }
    }
}

pub(crate) fn opens_turn(item: &Item, depth: u8) -> bool {
    depth == 0 && matches!(&item.body, ItemBody::User { text, .. } if from_person(text))
}

fn closes_turn(item: &Item, depth: u8) -> bool {
    depth == 0 && matches!(item.body, ItemBody::Turn { .. })
}

fn planned(tool: &str, input: &Value) -> bool {
    tool == "ExitPlanMode" && input.get("plan").is_some()
}

fn is_work(item: &Item, depth: u8) -> bool {
    depth > 0
        || match &item.body {
            ItemBody::Thinking { .. } => true,
            ItemBody::Tool { tool, input, .. } => !(tool == "TodoWrite" || planned(tool, input)),
            _ => false,
        }
}

fn folds_away(item: &Item, depth: u8) -> bool {
    depth > 0
        || match &item.body {
            ItemBody::Tool { tool, input, status, .. } => *status != ToolStatus::AwaitingPermission && !planned(tool, input),
            ItemBody::Text { text, .. } => !text.contains("!["),
            ItemBody::Thinking { .. } | ItemBody::User { .. } | ItemBody::Unknown => true,
            ItemBody::Surface { .. } | ItemBody::Notice { .. } | ItemBody::Turn { .. } => false,
        }
}

pub(crate) fn silent(tool: &str) -> bool {
    let own = tool.strip_prefix("mcp__tessel__").or(tool.strip_prefix("mcp__photon__"));
    own.is_some_and(|t| !matches!(t, "tessel_task" | "tessel_slack" | "tessel_team"))
}

fn shows(item: &Item) -> bool {
    match &item.body {
        ItemBody::Tool { tool, status, .. } => *status == ToolStatus::Failed || !silent(tool),
        ItemBody::Text { text, .. } | ItemBody::Thinking { text, .. } => !text.trim().is_empty(),
        _ => false,
    }
}

fn some(n: usize, one: &str) -> Option<String> {
    (n > 0).then(|| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") })
}

fn trimmed<'a>(old: &'a str, new: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    (a[head..a.len() - tail].to_vec(), b[head..b.len() - tail].to_vec())
}

pub(crate) fn changed(tool: &str, input: &Value) -> Vec<(bool, String)> {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let pairs: Vec<(String, String)> = match tool {
        "Edit" => vec![(s(input, "old_string"), s(input, "new_string"))],
        "MultiEdit" => input.get("edits").and_then(Value::as_array).into_iter().flatten().map(|e| (s(e, "old_string"), s(e, "new_string"))).collect(),
        "Write" => vec![(String::new(), s(input, "content"))],
        _ => return Vec::new(),
    };
    pairs
        .iter()
        .flat_map(|(old, new)| {
            let (gone, came) = trimmed(old, new);
            gone.into_iter().map(|l| (false, l.to_owned())).chain(came.into_iter().map(|l| (true, l.to_owned()))).collect::<Vec<_>>()
        })
        .collect()
}

fn result_of(tool: &str, output: Option<&str>) -> Option<String> {
    let lines = output?.lines().filter(|l| !l.trim().is_empty()).count();
    match tool {
        "Read" => some(lines, "line"),
        "Grep" | "Glob" if output.is_some_and(|o| o.starts_with("No ")) => Some("no matches".into()),
        "Grep" | "Glob" => Some(if lines == 1 { "1 match".into() } else { format!("{lines} matches") }),
        _ => None,
    }
}

pub(crate) struct Call<'a> {
    pub id: &'a ItemId,
    pub tool: &'a str,
    pub input: &'a Value,
    pub status: ToolStatus,
    pub output: Option<&'a str>,
    pub ran_ms: Option<Millis>,
    pub words: Option<(String, String)>,
}

impl Call<'_> {
    pub(crate) fn opens(&self) -> bool {
        self.output.is_some() || !changed(self.tool, self.input).is_empty() || self.command().is_some_and(|c| c.lines().count() > 1)
    }

    fn command(&self) -> Option<&str> {
        self.input.get("command").and_then(Value::as_str).map(str::trim).filter(|c| self.tool == "Bash" && !c.is_empty())
    }
}

fn chip(p: &Palette, text: String) -> Div {
    div().min_w_0().truncate().px(theme::z(6.)).py(theme::z(1.)).rounded(theme::z(6.)).bg(p.fill).set(Type::Code).text_size(theme::z(11.)).text_color(p.secondary).child(text)
}

pub(crate) fn call_head(c: &Call, open: bool, p: &Palette) -> Div {
    let (icon, kind, detail, mono) = tool_parts(c.tool, c.input);
    let (kind, target): (String, Option<AnyElement>) = match (&c.words, c.command()) {
        (Some((verb, what)), _) => (verb.clone(), (!what.is_empty()).then(|| div().min_w_0().truncate().text_color(p.secondary).child(what.clone()).into_any_element())),
        (None, Some(cmd)) => {
            let line = without_cd(cmd).lines().next().unwrap_or_default().trim().to_owned();
            let about = c.input.get("description").and_then(Value::as_str).map(str::trim).filter(|d| !d.is_empty());
            (about.map_or_else(|| "Run".to_owned(), sentence), Some(chip(p, line).into_any_element()))
        }
        (None, None) if detail.is_empty() => (kind, None),
        (None, None) if mono => (kind, Some(chip(p, detail).into_any_element())),
        (None, None) => (kind, Some(div().min_w_0().truncate().text_color(p.secondary).child(detail).into_any_element())),
    };
    let ink = match c.status {
        ToolStatus::Pending | ToolStatus::Running => theme::working(p),
        ToolStatus::Failed => p.failed,
        ToolStatus::AwaitingPermission => theme::needs(p),
        _ => p.secondary,
    };
    let note = match c.status {
        ToolStatus::AwaitingPermission => Some("waiting for you"),
        ToolStatus::Denied => Some("denied"),
        ToolStatus::Aborted => Some("cut off"),
        ToolStatus::Failed => Some("failed"),
        _ => None,
    };
    let lines = changed(c.tool, c.input);
    let (came, gone) = (lines.iter().filter(|l| l.0).count(), lines.iter().filter(|l| !l.0).count());
    let took = c.ran_ms.filter(|ms| *ms >= 1000).map(|ms| ago(0, ms));
    let quiet = |t: String| div().flex_shrink_0().set(Type::Callout).font_features(theme::tabular()).text_color(p.tertiary).child(t);
    h_flex()
        .w_full()
        .min_h(theme::z(26.))
        .gap(theme::z(8.))
        .items_center()
        .set(Type::Body)
        .child(Icon::empty().path(format!("icons/{icon}.svg")).size(theme::z(14.)).flex_shrink_0().text_color(ink))
        .child(div().when_else(target.is_some(), |d| d.flex_shrink_0().max_w(relative(0.6)), |d| d.min_w_0()).truncate().text_color(p.label).child(kind))
        .children(target)
        .when(came > 0, |d| d.child(div().flex_shrink_0().set(Type::Callout).font_features(theme::tabular()).text_color(p.finished).child(format!("+{came}"))))
        .when(gone > 0, |d| d.child(div().flex_shrink_0().set(Type::Callout).font_features(theme::tabular()).text_color(p.failed).child(format!("−{gone}"))))
        .children(result_of(c.tool, c.output).map(quiet))
        .children(note.map(|n| div().flex_shrink_0().set(Type::Callout).text_color(ink).child(n)))
        .children(took.map(quiet))
        .when(c.opens(), |d| d.child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(theme::z(12.)).flex_shrink_0().text_color(p.tertiary)))
}

pub(crate) fn call_body(c: &Call, p: &Palette) -> AnyElement {
    let part = |key: &str, text: String| div().w_full().child(SelectableText::new(SharedString::from(format!("call-{key}-{}", c.id)), text));
    let lines = changed(c.tool, c.input);
    let inside = if lines.is_empty() {
        let short = |o: &str| {
            let n = o.lines().count();
            let head: Vec<&str> = o.trim_end().lines().take(OUTPUT_LINES).collect();
            head.join("\n") + &if n > OUTPUT_LINES { format!("\n… {} more lines", n - OUTPUT_LINES) } else { String::new() }
        };
        v_flex()
            .w_full()
            .gap(theme::z(8.))
            .children(c.command().map(|cmd| part("command", cmd.to_owned()).text_color(p.label)))
            .children(c.output.map(|o| part("output", short(o)).text_color(p.secondary)))
    } else {
        let more = lines.len().saturating_sub(DIFF_LINES);
        v_flex()
            .w_full()
            .children(lines.into_iter().take(DIFF_LINES).enumerate().map(|(i, (came, line))| {
                let ink = if came { p.finished } else { p.failed };
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(theme::z(8.))
                    .px(theme::z(4.))
                    .bg(ink.opacity(0.08))
                    .child(div().flex_shrink_0().w(theme::z(8.)).text_color(ink).child(if came { "+" } else { "−" }))
                    .child(part(&format!("line-{i}"), if line.is_empty() { " ".into() } else { line }).flex_1().min_w_0().text_color(p.label))
            }))
            .when(more > 0, |d| d.child(div().pt(theme::z(6.)).text_color(p.secondary).child(some(more, "more line").unwrap_or_default())))
    };
    div()
        .id(SharedString::from(format!("call-body-{}", c.id)))
        .test_support()
        .ml(theme::z(22.))
        .mt(theme::z(4.))
        .mb(theme::z(6.))
        .max_h(theme::z(320.))
        .overflow_y_scroll()
        .px(theme::z(12.))
        .py(theme::z(10.))
        .rounded(theme::z(theme::R_TILE))
        .border_1()
        .border_color(p.separator)
        .bg(p.raised)
        .set(Type::Code)
        .text_size(theme::z(11.5))
        .child(inside)
        .into_any_element()
}

pub(crate) fn when_said(ms: Millis) -> String {
    use chrono::TimeZone as _;
    chrono::Local.timestamp_millis_opt(ms as i64).single().map_or_else(String::new, |t| {
        let today = t.date_naive() == chrono::Local::now().date_naive();
        t.format(if today { "%H:%M" } else { "%b %-d, %H:%M" }).to_string()
    })
}

impl Shell {
    pub(crate) fn fold_at(&self, session: SessionId, ix: usize) -> Option<(Fold, ItemId)> {
        let open = self.model.open_of(session)?;
        let fold = open.folds().at(ix)?;
        Some((fold, open.row(fold.start)?.0.id.clone()))
    }

    pub(crate) fn said_by_you(&self, id: &str, text: &str, under: Vec<Div>, at: Millis, edit: Option<AnyElement>) -> Div {
        let p = self.palette.get();
        let left = self.transcript_opts.user_left;
        let group = SharedString::from(format!("said-{id}"));
        let copied = text.to_owned();
        let acts = h_flex()
            .h(theme::z(24.))
            .mb(theme::z(-10.))
            .px(theme::z(4.))
            .gap(theme::z(4.))
            .items_center()
            .invisible()
            .group_hover(group.clone(), |d| d.visible())
            .when(at > 0, |d| d.child(div().pr(theme::z(4.)).set(Type::Subheadline).font_features(theme::tabular()).text_color(p.tertiary).child(when_said(at))))
            .children(edit)
            .child(super::cards::icon_button(&p, format!("copy-{id}"), "copy").aria_label("Copy").tooltip(|w, cx| Tooltip::new("Copy").build(w, cx)).on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
            }));
        v_flex()
            .w_full()
            .group(group)
            .map(|d| if left { d.items_start() } else { d.items_end() })
            .gap(theme::z(4.))
            .when(!text.trim().is_empty(), |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("bubble-{id}")))
                        .test_support()
                        .max_w(relative(0.8))
                        .px(theme::z(14.))
                        .py(theme::z(9.))
                        .rounded(theme::z(theme::R_CARD))
                        .bg(p.fill)
                        .set(Type::Prose)
                        .text_color(p.label)
                        .cursor_text()
                        .child(SelectableText::new(SharedString::from(format!("said-text-{id}")), text.to_owned())),
                )
            })
            .when(!under.is_empty(), |d| d.child(h_flex().max_w(relative(0.8)).px(theme::z(4.)).flex_wrap().justify_end().gap(theme::z(12.)).children(under)))
            .child(acts)
    }

    pub(crate) fn fold_head(&self, session: SessionId, fold: Fold, key: &ItemId, open: bool, me: &Entity<Self>) -> AnyElement {
        let p = self.palette.get();
        let Some(chat) = self.model.open_of(session) else { return div().into_any_element() };
        let (mut tools, mut said, mut helpers, mut thoughts, mut failed) = (0, 0, 0, 0, 0);
        let mut kinds: Vec<&'static str> = Vec::new();
        for (item, _) in (fold.start..fold.end).filter_map(|r| chat.row(r)).filter(|(i, d)| *d == 0 && shows(i)) {
            match &item.body {
                ItemBody::Thinking { .. } => thoughts += 1,
                ItemBody::Text { .. } => said += 1,
                ItemBody::Tool { tool, input, status, .. } => {
                    if matches!(tool.as_str(), "Task" | "Agent") { helpers += 1 } else { tools += 1 }
                    failed += usize::from(*status == ToolStatus::Failed);
                    let icon = tool_parts(tool, input).0;
                    if !kinds.contains(&icon) {
                        kinds.push(icon);
                    }
                }
                _ => {}
            }
        }
        let mut parts: Vec<String> = [some(tools, "tool"), some(said, "message"), some(helpers, "subagent")].into_iter().flatten().collect();
        if parts.is_empty() {
            parts.extend(some(thoughts, "thought"));
        }
        let (me, key, rows) = (me.downgrade(), key.clone(), fold.start..fold.end);
        h_flex()
            .id(SharedString::from(format!("work-{key}")))
            .test_support()
            .aria_expanded(open)
            .w_full()
            .min_h(theme::z(28.))
            .gap(theme::z(8.))
            .items_center()
            .set(Type::Body)
            .text_color(p.secondary)
            .cursor_pointer()
            .hover(move |d| d.text_color(p.label))
            .child(div().size(theme::z(14.)).flex_shrink_0().flex().items_center().justify_center().child(Icon::empty().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(theme::z(13.))))
            .child(div().flex_shrink_0().font_features(theme::tabular()).child(parts.join(", ")))
            .child(h_flex().flex_shrink_0().gap(theme::z(6.)).children(kinds.into_iter().take(KINDS_SHOWN).map(|k| Icon::empty().path(format!("icons/{k}.svg")).size(theme::z(12.)).text_color(p.tertiary))))
            .when(failed > 0, |d| d.child(div().flex_shrink_0().text_color(p.failed).child(format!("{failed} failed"))))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = me.update(cx, |this, cx| {
                    if !this.work_open.remove(&key) {
                        this.work_open.insert(key.clone());
                    }
                    this.remeasure_rows(session, rows.clone(), cx);
                    cx.notify();
                });
            })
            .into_any_element()
    }

    pub(crate) fn turn_folded(&mut self, session: SessionId, cx: &mut Context<Self>) {
        let Some(open) = self.model.open_of(session) else { return };
        let len = open.len();
        if !len.checked_sub(1).and_then(|r| open.row(r)).is_some_and(|(i, d)| opens_turn(i, d) || closes_turn(i, d)) {
            return;
        }
        let from = (0..len - 1).rev().find(|r| open.row(*r).is_some_and(|(i, d)| opens_turn(i, d) || closes_turn(i, d))).unwrap_or(0);
        self.remeasure_rows(session, from..len, cx);
    }
}

pub(crate) type Kept = std::cell::RefCell<Option<Rc<Folds>>>;

#[cfg(test)]
mod tests {
    use super::{changed, result_of, silent};
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn an_edit_shows_only_the_lines_that_differ() {
        let edit = json!({"old_string": "a\nb\nc", "new_string": "a\nB\nx\nc"});
        assert_eq!(changed("Edit", &edit), vec![(false, "b".into()), (true, "B".into()), (true, "x".into())]);
        assert_eq!(changed("Write", &json!({"content": "one\ntwo"})).len(), 2);
        assert!(changed("Read", &json!({"file_path": "a"})).is_empty());
    }

    #[test]
    fn results_are_counted_in_words() {
        assert_eq!(result_of("Read", Some("a\nb")).as_deref(), Some("2 lines"));
        assert_eq!(result_of("Grep", Some("No matches found")).as_deref(), Some("no matches"));
        assert_eq!(result_of("Grep", Some("a:1")).as_deref(), Some("1 match"));
        assert_eq!(result_of("Bash", Some("a")), None);
    }

    #[test]
    fn only_work_is_worth_a_line() {
        assert!(silent("mcp__tessel__tessel_note") && !silent("mcp__tessel__tessel_task") && !silent("Bash"));
    }
}
