use super::*;
use tessel_proto::task::TaskLook;

const BLACK: u32 = 0x16171b;
const BRIGHT: u32 = 0xe4e6eb;
const DIM: u32 = 0x9aa0ac;
const PROMPT: u32 = 0x7fd88f;
const LINE: f32 = 16.;
const PAD: f32 = 10.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Side {
    Same,
    Added,
    Removed,
}

#[derive(Clone)]
pub(crate) enum Show {
    Picture(Arc<RenderImage>),
    Terminal { command: String, output: Vec<String> },
    Code(Vec<(Side, String)>),
    Plain(String),
}

#[derive(Clone)]
pub(crate) struct Screen {
    pub(crate) doing: String,
    pub(crate) show: Show,
}

impl Screen {
    pub(crate) fn plain(said: String) -> Self {
        Screen { doing: said.clone(), show: Show::Plain(said) }
    }
}

fn text<'a>(input: &'a serde_json::Value, key: &str) -> &'a str {
    input.get(key).and_then(|v| v.as_str()).unwrap_or_default()
}

fn unnumbered(line: &str) -> &str {
    let rest = line.trim_start();
    let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    if after.len() == rest.len() {
        return line;
    }
    after.strip_prefix('→').or_else(|| after.strip_prefix("  ")).unwrap_or(line)
}

fn dedent(lines: &mut [(Side, String)]) {
    let least = lines.iter().filter(|(_, l)| !l.trim().is_empty()).map(|(_, l)| l.chars().take_while(|c| *c == ' ').count()).min().unwrap_or(0);
    for (_, l) in lines {
        *l = l.chars().skip(least).collect();
    }
}

pub(crate) fn edited(old: &str, new: &str) -> Vec<(Side, String)> {
    let spaced = |s: &str| s.lines().map(|l| l.replace('\t', "  ")).collect::<Vec<_>>();
    let (old, new) = (spaced(old), spaced(new));
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let mut out: Vec<(Side, String)> = Vec::new();
    out.extend(start.checked_sub(1).map(|i| (Side::Same, old[i].clone())));
    out.extend(old[start..old.len() - end].iter().map(|l| (Side::Removed, l.clone())));
    out.extend(new[start..new.len() - end].iter().map(|l| (Side::Added, l.clone())));
    out.extend(new.get(new.len() - end).filter(|_| end > 0).map(|l| (Side::Same, l.clone())));
    dedent(&mut out);
    out
}

pub(crate) fn step_says(tool: &str, input: &serde_json::Value) -> (&'static str, String, String) {
    let (icon, verb, what, _) = tool_parts(tool, input);
    match tool {
        "Bash" => {
            let first = what.split_whitespace().next().unwrap_or_default();
            let said = !text(input, "description").is_empty() && first.chars().next().is_some_and(char::is_uppercase);
            match what.split_once(' ').filter(|_| said) {
                Some((verb, rest)) => (icon, verb.to_owned(), rest.to_owned()),
                None => (icon, verb, what),
            }
        }
        _ => (icon, verb, what),
    }
}

pub(crate) fn screen_of(look: &TaskLook, frame: Option<Arc<RenderImage>>) -> Option<Screen> {
    let tool = look.tool.as_deref();
    let input = &look.input;
    let doing = tool.map(|t| step_says(t, input)).map(|(_, verb, what)| format!("{verb} {what}").trim().to_owned()).unwrap_or_default();
    let code = |mut lines: Vec<(Side, String)>| {
        dedent(&mut lines);
        Show::Code(lines)
    };
    let output = || look.output.iter().map(|l| (Side::Same, unnumbered(l).to_owned())).collect::<Vec<_>>();
    let show = match tool {
        Some("Edit") if !(text(input, "old_string").is_empty() && text(input, "new_string").is_empty()) => Show::Code(edited(text(input, "old_string"), text(input, "new_string"))),
        Some("Write") if !text(input, "content").is_empty() => Show::Code(edited("", text(input, "content"))),
        _ if frame.is_some() => Show::Picture(frame?),
        None => return None,
        Some("Bash") => Show::Terminal { command: without_cd(text(input, "command")).trim().to_owned(), output: look.output.clone() },
        Some("Read" | "Grep" | "Glob") if !look.output.is_empty() => code(output()),
        Some(_) if !look.output.is_empty() => Show::Plain(look.output.join("\n")),
        Some(_) => Show::Plain(doing.clone()),
    };
    Some(Screen { doing, show })
}

fn terminal_lines(command: &str, output: &[String], room: usize) -> (Vec<String>, Vec<String>) {
    let typed: Vec<String> = command.lines().map(str::trim_end).filter(|l| !l.is_empty()).take((room / 3).max(1)).map(str::to_owned).collect();
    let left = room.saturating_sub(typed.len());
    (typed, output.iter().skip(output.len().saturating_sub(left)).cloned().collect())
}

pub(crate) fn needs(screen: &Show) -> Option<f32> {
    let lines = match screen {
        Show::Terminal { command, output } => command.lines().filter(|l| !l.trim().is_empty()).count() + output.len(),
        Show::Code(lines) => lines.len(),
        Show::Picture(_) | Show::Plain(_) => return None,
    };
    Some(lines.max(1) as f32 * LINE + PAD * 2.)
}

pub(crate) fn glass(screen: &Show, tall: f32, p: &Palette) -> AnyElement {
    let room = ((tall - PAD * 2.) / LINE).floor().max(1.) as usize;
    let line = || div().w_full().h(theme::z(LINE)).flex_shrink_0().overflow_hidden().whitespace_nowrap();
    let round = theme::z(theme::R_CARD - 1.);
    let pane = || v_flex().size_full().overflow_hidden().rounded_b(round).set(Type::Code).text_size(theme::z(11.)).line_height(theme::z(LINE));
    match screen {
        Show::Picture(frame) if tall > MATTED => div().size_full().bg(p.fill).rounded_b(round).p(theme::z(10.)).child(img(ImageSource::Render(frame.clone())).size_full().rounded(theme::z(6.)).object_fit(ObjectFit::Contain)).into_any_element(),
        Show::Picture(frame) => div().size_full().bg(p.fill).rounded_b(round).child(img(ImageSource::Render(frame.clone())).size_full().rounded_b(round).object_fit(ObjectFit::Contain)).into_any_element(),
        Show::Terminal { command, output } => {
            let (typed, output) = terminal_lines(command, output, room);
            pane()
                .bg(rgb(BLACK))
                .p(theme::z(PAD))
                .children(typed.into_iter().enumerate().map(|(i, l)| {
                    h_flex().w_full().h(theme::z(LINE)).flex_shrink_0().gap(theme::z(6.)).child(div().flex_shrink_0().text_color(rgb(PROMPT)).child(if i == 0 { "$" } else { " " })).child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_color(rgb(BRIGHT)).child(l))
                }))
                .children(output.into_iter().map(|l| line().text_color(rgb(DIM)).child(l)))
                .into_any_element()
        }
        Show::Code(lines) => {
            let first = lines.iter().position(|(s, _)| *s != Side::Same).unwrap_or(0).saturating_sub(1);
            pane()
                .bg(p.raised)
                .py(theme::z(PAD))
                .children(lines.iter().skip(if lines.len() > room { first.min(lines.len() - room) } else { 0 }).take(room).map(|(side, l)| {
                    let (mark, ink, back) = match side {
                        Side::Same => (" ", p.secondary, None),
                        Side::Added => ("+", p.label, Some(p.finished.opacity(0.16))),
                        Side::Removed => ("−", p.secondary, Some(p.failed.opacity(0.12))),
                    };
                    h_flex().w_full().h(theme::z(LINE)).flex_shrink_0().px(theme::z(PAD)).gap(theme::z(6.)).when_some(back, |d, b| d.bg(b)).text_color(ink).child(div().w(theme::z(8.)).flex_shrink_0().child(mark)).child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(l.clone()))
                }))
                .into_any_element()
        }
        Show::Plain(said) => div().size_full().overflow_hidden().rounded_b(round).bg(p.fill).p(theme::z(PAD + 2.)).child(div().w_full().line_clamp(room.saturating_sub(1).max(1)).text_ellipsis().set(Type::Body).text_color(p.secondary).child(said.clone())).into_any_element(),
    }
}

const MATTED: f32 = 200.;

struct Row {
    verb: String,
    what: String,
    side: String,
    failed: bool,
    words: bool,
    at_ms: u64,
}

pub(crate) fn latest(look: &TaskLook, said: &[(u64, String)], most: usize, now: u64, p: &Palette) -> Option<AnyElement> {
    let mut rows: Vec<Row> = look
        .steps
        .iter()
        .map(|s| {
            let (_, verb, what) = step_says(&s.tool, &s.input);
            let side = if s.failed { "Failed".to_owned() } else if s.running { "Now".to_owned() } else { super::stage::age_of(s.at_ms, now) };
            Row { verb, what, side, failed: s.failed, words: false, at_ms: s.at_ms }
        })
        .collect();
    rows.extend(look.said.iter().skip(1).map(|w| Row { verb: "Said".into(), what: w.text.clone(), side: super::stage::age_of(w.at_ms, now), failed: false, words: true, at_ms: w.at_ms }));
    rows.extend(said.iter().map(|(at, text)| Row { verb: "You said".into(), what: text.split_whitespace().collect::<Vec<_>>().join(" "), side: super::stage::age_of(*at, now), failed: false, words: true, at_ms: *at }));
    if rows.is_empty() {
        return None;
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.at_ms));
    Some(
        v_flex()
            .id("latest-steps")
            .test_support()
            .w_full()
            .h(theme::z(24. * most as f32))
            .overflow_hidden()
            .children(rows.into_iter().take(most).enumerate().map(|(i, r)| {
                h_flex()
                    .w_full()
                    .h(theme::z(24.))
                    .flex_shrink_0()
                    .gap(theme::z(10.))
                    .items_center()
                    .set(Type::Subheadline)
                    .text_color(if i == 0 || r.words { p.label } else { p.secondary })
                    .child(div().w(theme::z(64.)).flex_shrink_0().truncate().font_weight(FontWeight::MEDIUM).child(r.verb))
                    .child(div().flex_1().min_w_0().truncate().child(r.what))
                    .child(div().flex_shrink_0().font_features(theme::tabular()).text_color(if r.failed { p.failed } else { p.secondary }).child(r.side))
            }))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Show, Side, edited, screen_of, terminal_lines};
    use serde_json::json;
    use tessel_proto::task::TaskLook;

    fn look(tool: &str, input: serde_json::Value, output: &[&str]) -> TaskLook {
        TaskLook { tool: Some(tool.into()), input, output: output.iter().map(|l| (*l).to_owned()).collect(), ..Default::default() }
    }

    #[test]
    fn an_edit_shows_only_the_lines_that_change_with_one_around_them() {
        let lines = edited("    fn a() {\n        one();\n        two();\n        three();\n    }", "    fn a() {\n        one();\n        deux();\n        three();\n    }");
        let want = [(Side::Same, "one();"), (Side::Removed, "two();"), (Side::Added, "deux();"), (Side::Same, "three();")];
        assert_eq!(lines, want.map(|(s, l)| (s, l.to_owned())));
        assert_eq!(edited("", "a\nb").iter().map(|(s, _)| *s).collect::<Vec<_>>(), [Side::Added, Side::Added]);
        assert_eq!(edited("a", "a"), [(Side::Same, "a".to_owned())]);
        assert!(edited("", "").is_empty());
    }

    #[test]
    fn each_kind_of_step_gets_its_own_screen_and_says_it_plainly() {
        let ran = screen_of(&look("Bash", json!({"command": "cd /w && pnpm test auth", "description": "Run the auth tests"}), &["ok"]), None).unwrap();
        assert_eq!(ran.doing, "Run the auth tests");
        assert!(matches!(ran.show, Show::Terminal { command, output } if command == "pnpm test auth" && output == ["ok"]));
        let read = screen_of(&look("Read", json!({"file_path": "/w/src/a.rs"}), &["   12  let a = 1;", "   13→let b = 2;"]), None).unwrap();
        assert_eq!(read.doing, "Read a.rs");
        assert!(matches!(read.show, Show::Code(l) if l.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>() == ["let a = 1;", "let b = 2;"]));
        assert!(screen_of(&TaskLook::default(), None).is_none());
    }

    #[test]
    fn a_terminal_keeps_the_command_and_the_end_of_what_it_said() {
        let output: Vec<String> = (0..20).map(|n| n.to_string()).collect();
        let (typed, shown) = terminal_lines("one\ntwo\nthree\nfour", &output, 7);
        assert_eq!((typed.len(), shown.len(), shown.last().map(String::as_str)), (2, 5, Some("19")));
    }
}
