use super::frame::{Mark, mark};
use super::screen::step_says;
use super::stage::{age_of, check_name};
use super::*;
use tessel_proto::task::{CheckState, Live, LiveCheck, TaskLook};

pub(crate) const ROW: f32 = 22.;
const WORD: f32 = 18.;

#[derive(Debug, PartialEq)]
pub(crate) struct Line {
    pub(crate) mark: Mark,
    pub(crate) name: String,
    pub(crate) side: String,
}

fn part_of(command: &str) -> Option<String> {
    let mut words = command.split_whitespace();
    let named = words.by_ref().find(|w| matches!(*w, "--filter" | "-p" | "--package" | "cd" | "-C")).and_then(|_| words.next())?;
    named.trim_matches(['"', '\'']).trim_end_matches('/').rsplit('/').next().filter(|w| !w.is_empty()).map(str::to_owned)
}

pub(crate) fn check_names(checks: &[LiveCheck]) -> Vec<String> {
    let plain: Vec<String> = checks.iter().map(|c| if c.command.contains(' ') || c.rule.is_some() { check_name(&c.command, c.rule.as_deref()) } else { super::sentence(&c.command) }).collect();
    checks
        .iter()
        .zip(&plain)
        .map(|(c, name)| match part_of(&c.command).filter(|_| plain.iter().filter(|n| *n == name).count() > 1) {
            Some(part) => format!("{name}, {part}"),
            None => name.clone(),
        })
        .collect()
}

pub(crate) fn check_lines(checks: &[LiveCheck], room: usize, now: u64) -> Vec<Line> {
    let took = |ms: u64| if ms < 1000 { String::new() } else { age_of(0, ms) };
    let all: Vec<(CheckState, Line)> = checks
        .iter()
        .zip(check_names(checks))
        .map(|(c, name)| {
            let (mark, side) = match c.state {
                CheckState::Passed => (Mark::Done, took(c.took_ms.unwrap_or(0))),
                CheckState::Failed => (Mark::Failed, "Failed".to_owned()),
                CheckState::Running => (Mark::Working, c.since_ms.map(|at| age_of(at, now)).unwrap_or_default()),
                CheckState::Next => (Mark::Queued, String::new()),
            };
            (c.state, Line { mark, name, side })
        })
        .collect();
    if all.len() <= room {
        return all.into_iter().map(|(_, l)| l).collect();
    }
    let passed = all.iter().filter(|(s, _)| *s == CheckState::Passed).count();
    let mut out: Vec<Line> = Vec::new();
    if passed > 1 {
        out.push(Line { mark: Mark::Done, name: format!("{passed} passed"), side: String::new() });
    }
    out.extend(all.into_iter().filter(|(s, _)| passed < 2 || *s != CheckState::Passed).map(|(_, l)| l));
    if out.len() > room {
        let more = out.len() - room + 1;
        let rest = out.split_off(room - 1);
        let mark = if rest.iter().all(|l| l.mark == Mark::Working) { Mark::Working } else { Mark::Queued };
        out.push(Line { mark, name: format!("{more} more"), side: String::new() });
    }
    out
}

pub(crate) fn how_far(live: &Live) -> String {
    let all = live.checks.len();
    match live.running() {
        Some(_) if all > 1 => format!("{} of {all} checked", live.done()),
        _ => String::new(),
    }
}

pub(crate) fn checking(live: &Live) -> Option<String> {
    let at = live.checks.iter().position(|c| c.state == CheckState::Running)?;
    let name = check_names(&live.checks).swap_remove(at);
    let far = how_far(live);
    Some(if far.is_empty() { name } else { format!("{name}, {far}") })
}

pub(crate) fn lines_el(lines: Vec<Line>, p: &Palette) -> Div {
    v_flex().w_full().children(lines.into_iter().map(|l| {
        let on = l.mark == Mark::Working;
        h_flex()
            .w_full()
            .h(theme::z(ROW))
            .flex_shrink_0()
            .gap(theme::z(8.))
            .items_center()
            .set(Type::Subheadline)
            .text_color(if on { p.label } else { p.secondary })
            .child(mark(l.mark, on, p))
            .child(div().flex_1().min_w_0().truncate().when(on, |d| d.font_weight(FontWeight::MEDIUM)).child(l.name))
            .child(div().flex_shrink_0().font_features(theme::tabular()).text_color(if l.mark == Mark::Failed { p.failed } else { p.secondary }).child(l.side))
    }))
}

fn step_lines(look: &TaskLook, most: usize, now: u64) -> Vec<(String, String, String, bool)> {
    look.steps
        .iter()
        .take(most)
        .map(|s| {
            let (_, verb, what) = step_says(&s.tool, &s.input);
            (verb, what, if s.failed { "Failed".to_owned() } else { age_of(s.at_ms, now) }, s.failed)
        })
        .collect()
}

fn all_at_once(checks: &[LiveCheck], now: u64) -> Vec<Line> {
    let since = checks.iter().filter_map(|c| c.since_ms).min();
    vec![Line { mark: Mark::Working, name: format!("{} checks", checks.len()), side: since.map(|at| age_of(at, now)).unwrap_or_default() }]
}

pub(crate) fn at_it(live: &Live, look: &TaskLook, building: bool, tall: f32, now: u64, p: &Palette) -> AnyElement {
    let pane = v_flex().size_full().overflow_hidden().px(theme::z(12.)).py(theme::z(10.));
    let room = ((tall - 20.) / ROW).floor() as usize;
    let many = live.checks.len() > 1;
    let talks = building && !live.says.is_empty();
    if many && !talks || live.says.is_empty() && !live.checks.is_empty() {
        return pane.child(lines_el(check_lines(&live.checks, room, now), p)).into_any_element();
    }
    let under = if many { all_at_once(&live.checks, now) } else { check_lines(&live.checks, 1, now) };
    let quiet = live.says.is_empty();
    let steps = step_lines(look, if quiet { room } else { 2 } - under.len(), now);
    pane.when(!quiet, |d| d.justify_between())
        .when(!quiet, |d| d.child(div().w_full().line_clamp(3).text_ellipsis().set(Type::Body).line_height(theme::z(WORD)).text_color(p.label).child(live.says.clone())))
        .child(
            v_flex()
                .w_full()
                .children(steps.into_iter().map(|(verb, what, side, failed)| {
                    h_flex()
                        .w_full()
                        .h(theme::z(ROW))
                        .gap(theme::z(8.))
                        .items_center()
                        .set(Type::Subheadline)
                        .text_color(p.secondary)
                        .child(div().flex_shrink_0().font_weight(FontWeight::MEDIUM).child(verb))
                        .child(div().flex_1().min_w_0().truncate().child(what))
                        .child(div().flex_shrink_0().font_features(theme::tabular()).text_color(if failed { p.failed } else { p.secondary }).child(side))
                }))
                .child(lines_el(under, p)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{check_lines, check_names, checking};
    use tessel_proto::task::{CheckState, Live, LiveCheck};

    fn check(command: &str, state: CheckState) -> LiveCheck {
        LiveCheck { command: command.into(), state, since_ms: Some(60_000), took_ms: Some(41_000), ..Default::default() }
    }

    #[test]
    fn checks_are_named_plainly_and_told_apart() {
        let all = [check("pnpm --filter ui-docs test:e2e", CheckState::Running), check("pnpm --filter frontend test:e2e", CheckState::Next), check("pnpm typecheck", CheckState::Passed)];
        assert_eq!(check_names(&all), ["End to end, ui-docs", "End to end, frontend", "Types"]);
        let stage = LiveCheck { rule: Some("Using it and reviewing it".into()), ..check("Using it and reviewing it", CheckState::Running) };
        assert_eq!(check_names(&[stage]), ["Using it and reviewing it"]);
    }

    #[test]
    fn a_long_list_keeps_what_runs_in_view() {
        let mut all: Vec<LiveCheck> = (0..6).map(|n| check(&format!("make t{n}"), CheckState::Passed)).collect();
        all.push(check("pnpm test:e2e", CheckState::Running));
        all.extend((0..5).map(|n| check(&format!("make n{n}"), CheckState::Next)));
        let lines = check_lines(&all, 5, 120_000);
        assert_eq!((lines.len(), lines[0].name.as_str(), lines[1].name.as_str(), lines[1].side.as_str(), lines[4].name.as_str()), (5, "6 passed", "End to end", "1m", "3 more"));
        assert_eq!(checking(&Live { checks: all, ..Default::default() }).as_deref(), Some("End to end, 6 of 12 checked"));
        assert_eq!(check_lines(&[check("pnpm lint", CheckState::Passed)], 5, 0)[0].side, "41s");
    }
}
