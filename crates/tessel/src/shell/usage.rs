use super::cards::{card, card_body, empty, frame, line, rows};
use super::stage::tokens;
use super::*;
use chrono::{Days, NaiveDate};
use gpui_kit::component::tooltip::Tooltip;
use std::collections::HashMap;
use tessel_proto::{Response, Spent};

const DAYS: u64 = 7;
const LISTED: usize = 6;
const PLOT_H: f32 = 96.;

pub(crate) struct Spending {
    pub(crate) today: NaiveDate,
    pub(crate) spent: Vec<Spent>,
}

impl Spending {
    fn since(&self) -> NaiveDate {
        self.today - Days::new(DAYS - 1)
    }

    fn week(&self) -> impl Iterator<Item = (NaiveDate, &Spent)> {
        let since = self.since();
        self.spent.iter().filter_map(move |s| Some((day(&s.day)?, s))).filter(move |(d, _)| (since..=self.today).contains(d))
    }

    pub(crate) fn days(&self) -> Vec<(NaiveDate, u64)> {
        let since = self.since();
        (0..DAYS).map(|i| since + Days::new(i)).map(|d| (d, self.week().filter(|(at, _)| *at == d).map(|(_, s)| s.tokens.weighed()).sum())).collect()
    }

    fn by_team(&self) -> bool {
        self.week().any(|(_, s)| s.project.starts_with("team:"))
    }

    pub(crate) fn by(&self, name: impl Fn(&Spent) -> String) -> Vec<(String, u64)> {
        let mut sums: HashMap<String, u64> = HashMap::new();
        for (_, s) in self.week() {
            *sums.entry(name(s)).or_default() += s.tokens.weighed();
        }
        let mut all: Vec<_> = sums.into_iter().filter(|(_, n)| *n > 0).collect();
        all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        all
    }
}

fn day(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

pub(crate) fn share(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "0%".into();
    }
    let percent = part as f64 / whole as f64 * 100.0;
    if part > 0 && percent < 1.0 { "<1%".into() } else { format!("{percent:.0}%") }
}

impl Shell {
    pub(crate) fn spent_answer(&mut self, result: Result<Response, String>) {
        if let Ok(Response::UsageSpent { spent, today }) = result {
            self.spending = day(&today).map(|today| Spending { today, spent });
        }
    }

    pub(crate) fn open_usage(&mut self, cx: &mut Context<Self>) {
        self.settings_section = "usage";
        self.settings_adding = None;
        self.settings_asks();
        self.open_settings(cx);
    }

    fn spent_on(&self, project: &str) -> String {
        if let Some(id) = project.strip_prefix("team:") {
            return self.crew(id).map_or_else(|| id.to_owned(), |t| t.name.clone());
        }
        match project.trim_end_matches('/').rsplit('/').next() {
            Some(name) if !name.is_empty() => name.to_owned(),
            _ => "No project".into(),
        }
    }

    pub(crate) fn usage_page(&self) -> Div {
        let p = self.palette.get();
        let limits = self.limits_card();
        let week = self.spending.as_ref().filter(|s| s.days().iter().any(|(_, n)| *n > 0));
        let nothing = limits.is_none() && week.is_none();
        v_flex()
            .gap(theme::z(12.))
            .children(limits)
            .when_some(week, |d, s| {
                let projects = s.by(|s| self.spent_on(&s.project));
                let models = s.by(|s| if s.model.is_empty() { "Checks and workers".into() } else { super::composer::pretty_model(&s.model).unwrap_or_else(|| s.model.clone()) });
                d.child(days_card(&p, s))
                    .child(shares_card(&p, "usage-projects", if s.by_team() { "Projects and teams" } else { "Projects" }, &projects))
                    .child(shares_card(&p, "usage-models", "Models", &models))
            })
            .when(nothing, |d| d.child(frame(&p).px(theme::z(16.)).pt(theme::z(12.)).child(empty(&p, "Nothing counted yet."))))
    }

    fn limits_card(&self) -> Option<AnyElement> {
        let p = self.palette.get();
        let now = (super::now_ms() / 1000) as i64;
        let cap = self.week_cap().filter(|c| *c < 1.0 && self.factory_on());
        let all: Vec<_> = ["seven_day", "five_hour"]
            .into_iter()
            .filter_map(|name| Some((name, super::composer::usage_name(name), self.usage.iter().find(|w| w.name == name)?)))
            .enumerate()
            .map(|(i, (name, title, w))| {
                let over = w.resets_at.is_some_and(|r| r <= now);
                let used = if over { 0.0 } else { w.used.clamp(0.0, 1.0) };
                let cap = cap.filter(|_| name == "seven_day");
                let mut said: Vec<String> = Vec::new();
                if let Some(c) = cap {
                    said.push(format!("Tasks stop at {:.0}%", c * 100.0));
                }
                if let Some(at) = w.resets_at.filter(|_| !over) {
                    said.push(format!("Resets {}", super::composer::resets(at)));
                }
                let tone = if used >= 0.9 { p.failed } else { p.label };
                line(&p, format!("usage-{name}"), i == 0)
                    .flex_col()
                    .items_stretch()
                    .py(theme::z(14.))
                    .gap(theme::z(8.))
                    .child(
                        h_flex()
                            .gap(theme::z(12.))
                            .items_baseline()
                            .child(div().set(Type::Body).text_color(p.label).child(title))
                            .child(div().flex_1().whitespace_nowrap().set(Type::Subheadline).text_color(p.secondary).child(said.join(" · ")))
                            .child(div().set(Type::Headline).font_features(theme::tabular()).text_color(tone).child(format!("{:.0}%", used * 100.0))),
                    )
                    .child(
                        div()
                            .relative()
                            .h(theme::z(6.))
                            .w_full()
                            .rounded_full()
                            .bg(p.fill)
                            .child(div().h_full().rounded_full().bg(if used >= 0.9 { p.failed } else { p.secondary }).w(relative(used as f32)))
                            .children(cap.map(|c| div().absolute().top(theme::z(-3.)).left(relative(c as f32)).w(theme::z(2.)).h(theme::z(12.)).rounded_full().bg(p.label))),
                    )
            })
            .collect();
        (!all.is_empty()).then(|| frame(&p).id("usage-limits").child(rows(v_flex().px(theme::z(16.)).children(all))).into_any_element())
    }
}

fn days_card(p: &Palette, s: &Spending) -> AnyElement {
    let days = s.days();
    let most = days.iter().map(|(_, n)| *n).max().unwrap_or(0).max(1);
    let all: u64 = days.iter().map(|(_, n)| *n).sum();
    let total = div()
        .id("usage-total")
        .set(Type::Body)
        .font_features(theme::tabular())
        .text_color(p.secondary)
        .tooltip(|window, cx| Tooltip::new("Without what was read back from the cache").build(window, cx))
        .child(format!("{} tokens", tokens(all)));
    let columns = days.into_iter().map(|(d, n)| {
        let today = d == s.today;
        let said = format!("{}: {} tokens", d.format("%A %-d %B"), tokens(n));
        let height = if n == 0 { 0. } else { (n as f32 / most as f32 * PLOT_H).max(2.) };
        v_flex()
            .id(SharedString::from(format!("usage-day-{d}")))
            .group("usage-day")
            .flex_1()
            .min_w_0()
            .gap(theme::z(6.))
            .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
            .child(
                v_flex()
                    .h(theme::z(PLOT_H))
                    .justify_end()
                    .items_center()
                    .border_b_1()
                    .border_color(p.separator)
                    .child(div().w(theme::z(24.)).h(theme::z(height)).rounded_t(theme::z(4.)).bg(if today { p.label } else { p.tertiary }).group_hover("usage-day", |d| d.bg(p.secondary))),
            )
            .child(div().text_center().set(Type::Subheadline).text_color(if today { p.label } else { p.secondary }).child(if today { "Today".to_owned() } else { d.format("%a").to_string() }))
    });
    card(p, "usage-days", "Last 7 days", vec![total.into_any_element()]).child(card_body().pt(theme::z(4.)).pb(theme::z(14.)).child(h_flex().children(columns))).into_any_element()
}

fn shares_card(p: &Palette, id: &'static str, title: &'static str, all: &[(String, u64)]) -> AnyElement {
    let whole: u64 = all.iter().map(|(_, n)| *n).sum();
    let shown = if all.len() == LISTED + 1 { all.len() } else { all.len().min(LISTED) };
    let mut listed = all[..shown].to_vec();
    if shown < all.len() {
        listed.push((format!("{} more", all.len() - shown), all[shown..].iter().map(|(_, n)| *n).sum()));
    }
    let lines = listed.into_iter().enumerate().map(|(i, (name, n))| {
        let part = n as f32 / whole.max(1) as f32;
        let said = format!("{} tokens", tokens(n));
        h_flex()
            .id(SharedString::from(format!("{id}-{i}")))
            .test_support()
            .h(theme::z(28.))
            .gap(theme::z(16.))
            .tooltip(move |window, cx| Tooltip::new(said.clone()).build(window, cx))
            .child(div().w(relative(0.5)).flex_shrink_0().truncate().set(Type::Body).text_color(p.label).child(name))
            .child(div().flex_1().min_w_0().h(theme::z(6.)).child(div().h_full().min_w(theme::z(2.)).rounded_full().bg(p.tertiary).w(relative(part))))
            .child(div().w(theme::z(40.)).flex_shrink_0().text_right().set(Type::Body).font_features(theme::tabular()).text_color(p.secondary).child(share(n, whole)))
    });
    card(p, id, title, Vec::new()).child(card_body().pb(theme::z(12.)).children(lines)).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Spending, day, share};
    use tessel_proto::{Spent, TurnUsage};

    fn spent(on: &str, project: &str, output: u64) -> Spent {
        Spent { day: on.into(), project: project.into(), model: String::new(), tokens: TurnUsage { output, cache_read: 1_000_000, ..Default::default() } }
    }

    #[test]
    fn a_week_is_seven_days_with_the_empty_ones_kept() {
        let s = Spending { today: day("2026-12-23").unwrap(), spent: vec![spent("2026-12-16", "a", 9), spent("2026-12-17", "a", 5), spent("2026-12-23", "b", 7), spent("2026-12-23", "a", 1), spent("nonsense", "a", 99)] };
        assert_eq!(s.days().iter().map(|(_, n)| *n).collect::<Vec<_>>(), [5, 0, 0, 0, 0, 0, 8]);
        assert_eq!(s.by(|s| s.project.clone()), [("b".to_owned(), 7), ("a".to_owned(), 6)]);
    }

    #[test]
    fn a_small_share_isnt_called_nothing() {
        assert_eq!([share(1, 1000), share(0, 10), share(1, 3), share(0, 0)], ["<1%", "0%", "33%", "0%"]);
    }
}
