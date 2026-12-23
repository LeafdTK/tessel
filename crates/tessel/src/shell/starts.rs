use super::*;
use gpui_kit::base::test_support::Observed;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::popover::{Popover, PopoverState};
use tessel_proto::task::IssueInfo;
use tessel_proto::{BranchInfo, PullInfo, Request, Starts, WorktreeSpec};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Shelf {
    #[default]
    Branches,
    Pulls,
    Issues,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Origin {
    Branch(String),
    Pull(PullInfo),
    Issue(IssueInfo),
}

impl Origin {
    pub(crate) fn spec(&self) -> WorktreeSpec {
        let mut spec = WorktreeSpec::default();
        match self {
            Origin::Branch(name) => spec.branch = Some(name.clone()),
            Origin::Pull(pr) => spec.pr = Some(pr.number.to_string()),
            Origin::Issue(issue) => spec.issue = Some(issue.number.to_string()),
        }
        spec
    }

    fn icon(&self) -> &'static str {
        match self {
            Origin::Branch(_) => "icons/git-branch.svg",
            Origin::Pull(_) => "icons/git-pull-request.svg",
            Origin::Issue(_) => "icons/circle-dot.svg",
        }
    }

    fn name(&self) -> String {
        match self {
            Origin::Branch(name) => name.clone(),
            Origin::Pull(pr) => format!("#{} {}", pr.number, pr.title),
            Origin::Issue(issue) => format!("#{} {}", issue.number, issue.title),
        }
    }

    pub(crate) fn warning(&self) -> Option<String> {
        match self {
            Origin::Pull(pr) if pr.edits_off => Some(format!("#{} is from a fork that doesn't allow edits, so GitHub refuses pushes unless the fork is yours.", pr.number)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Listed {
    Asking,
    Here(Starts),
    Failed(String),
}

pub(crate) struct Picking {
    pub(crate) search: Entity<InputState>,
    pub(crate) shelf: Shelf,
    pub(crate) lists: HashMap<String, Listed>,
    asked: std::collections::VecDeque<String>,
    chosen: Option<(String, Origin)>,
}

impl Picking {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self { search: cx.new(|cx| InputState::new(window, cx).placeholder("Search")), shelf: Shelf::Branches, lists: HashMap::new(), asked: Default::default(), chosen: None }
    }

    pub(crate) fn forget(&mut self) {
        self.lists.clear();
        self.asked.clear();
        self.chosen = None;
    }
}

struct Row {
    id: String,
    from: Origin,
    title: String,
    detail: String,
    held: Option<String>,
}

fn matches(query: &str, words: &[&str]) -> bool {
    query.split_whitespace().all(|q| words.iter().any(|w| w.to_lowercase().contains(q)))
}

pub(crate) fn joined(parts: &[String]) -> String {
    parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
}

fn when(ms: u64) -> String {
    if ms == 0 { String::new() } else { crate::model::ago(ms, now_ms()) }
}

fn branch_row(b: &BranchInfo) -> Row {
    let held = b.checked_out.as_deref().map(|at| format!("In use in {}", projects::tilde(at)));
    Row { id: format!("start-branch-{}", b.name), from: Origin::Branch(b.name.clone()), title: b.name.clone(), detail: joined(&[when(b.updated_ms), b.author.clone(), b.subject.clone()]), held }
}

fn pull_row(p: &PullInfo) -> Row {
    let held = p.checked_out.as_deref().map(|at| format!("In use in {}", projects::tilde(at)));
    let detail = joined(&[if p.draft { "Draft".into() } else { String::new() }, when(p.updated_ms), p.author.clone(), p.branch.clone()]);
    Row { id: format!("start-pr-{}", p.number), from: Origin::Pull(p.clone()), title: format!("#{} {}", p.number, p.title), detail, held }
}

fn issue_row(i: &IssueInfo) -> Row {
    Row { id: format!("start-issue-{}", i.number), from: Origin::Issue(i.clone()), title: format!("#{} {}", i.number, i.title), detail: i.labels.join(", "), held: None }
}

fn rows(starts: &Starts, shelf: Shelf, query: &str) -> Vec<Row> {
    match shelf {
        Shelf::Branches => starts.branches.iter().filter(|b| matches(query, &[&b.name, &b.author, &b.subject])).map(branch_row).collect(),
        Shelf::Pulls => starts.prs.iter().filter(|p| matches(query, &[&p.title, &p.branch, &p.author, &format!("#{}", p.number)])).map(pull_row).collect(),
        Shelf::Issues => starts.issues.iter().filter(|i| matches(query, &[&i.title, &i.labels.join(" "), &format!("#{}", i.number)])).map(issue_row).collect(),
    }
}

const SHOWN: usize = 60;

impl Shell {
    pub(crate) fn starting_from(&self) -> Option<&Origin> {
        let folder = self.new_folder()?;
        self.starts.chosen.as_ref().filter(|(at, _)| *at == folder).map(|(_, from)| from)
    }

    pub(crate) fn start_from(&mut self, from: Option<Origin>, cx: &mut Context<Self>) {
        self.starts.chosen = self.new_folder().zip(from);
        cx.notify();
    }

    pub(crate) fn ask_starts(&mut self) {
        let Some(repo) = self.new_folder() else { return };
        if self.starts.asked.contains(&repo) {
            return;
        }
        if !matches!(self.starts.lists.get(&repo), Some(Listed::Here(_))) {
            self.starts.lists.insert(repo.clone(), Listed::Asking);
        }
        self.starts.asked.push_back(repo.clone());
        self.cmd(Cmd::Ask { tag: "starts", req: Request::StartList { repo } });
    }

    pub(crate) fn starts_answer(&mut self, result: Result<tessel_proto::Response, String>) {
        let Some(repo) = self.starts.asked.pop_front() else { return };
        let had = matches!(self.starts.lists.get(&repo), Some(Listed::Here(_)));
        match result {
            Ok(tessel_proto::Response::StartList { starts }) => {
                self.starts.lists.insert(repo, Listed::Here(starts));
            }
            Ok(_) => {}
            Err(_) if had => {}
            Err(e) => {
                self.starts.lists.insert(repo, Listed::Failed(e));
            }
        }
    }

    pub(crate) fn start_chip(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        if self.new_folder().is_none() || !crate::bridge::STARTS_FROM.load(std::sync::atomic::Ordering::Relaxed) {
            let connected = matches!(self.model.connection, crate::model::Connection::Connected);
            return h_flex()
                .id("start-from-waiting")
                .h(theme::z(theme::CONTROL_H))
                .px(theme::z(8.))
                .gap(theme::z(6.))
                .child(div().flex().flex_shrink_0().size(theme::z(16.)).items_center().justify_center().child(Icon::empty().path("icons/git-branch.svg").size(theme::z(14.)).text_color(p.secondary)))
                .child(div().set(Type::Callout).font_weight(FontWeight::MEDIUM).text_color(p.label).child("New branch"))
                .when(connected && self.new_folder().is_some(), |d| d.tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Restart the daemon to start from another branch").build(w, cx)))
                .into_any_element();
        }
        let from = self.starting_from().cloned();
        let (icon, name) = from.as_ref().map_or(("icons/git-branch.svg", "New branch".to_owned()), |f| (f.icon(), f.name()));
        let (me, opened, search) = (cx.entity().downgrade(), cx.entity().downgrade(), self.starts.search.clone());
        let letters = name.chars().count() as f32;
        let tip: SharedString = if from.is_some() { name.clone().into() } else { "Branch, pull request or issue to start from".into() };
        let picker = Popover::new("start-from-popover")
            .rounded(theme::z(theme::R_FLOAT))
            .p_0()
            .anchor(Anchor::TopRight)
            .on_open_change(move |open, window, cx| {
                if *open {
                    search.update(cx, |s, cx| {
                        s.set_value("", window, cx);
                        s.focus(window, cx);
                    });
                    let _ = opened.update(cx, |this, _| this.ask_starts());
                }
            })
            .trigger(
                super::composer::tool_button("start-from").tooltip(tip).w_full().justify_start().child(super::composer::pick_face(
                    &p,
                    Icon::empty().path(icon).size(theme::z(14.)).text_color(p.secondary),
                    name,
                    true,
                )),
            )
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = me.upgrade() else { return div().into_any_element() };
                shell.read(cx).start_list(&me, &popover, cx)
            });
        div().min_w_0().map(|d| if letters > 14. { d.flex_basis(theme::z(150.)).flex_grow(1.).max_w(theme::z(letters * 7.5 + 58.)) } else { d.flex_shrink_0() }).child(picker).into_any_element()
    }

    fn start_list(&self, me: &WeakEntity<Shell>, popover: &Entity<PopoverState>, cx: &App) -> AnyElement {
        let p = self.palette.get();
        let shelf = self.starts.shelf;
        let query = self.starts.search.read(cx).value().trim().to_lowercase();
        let listed = self.new_folder().and_then(|f| self.starts.lists.get(&f));
        let tab = |id: &'static str, label: &'static str, to: Shelf| {
            let me = me.clone();
            theme::segment(&p, id, label, shelf == to).test_support().flex_1().justify_center().on_click(move |_, _, cx| {
                let _ = me.update(cx, |this, cx| {
                    this.starts.shelf = to;
                    cx.notify();
                });
            })
        };
        let choose = |from: Option<Origin>| {
            let (me, popover) = (me.clone(), popover.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                popover.update(cx, |st, cx| st.dismiss(window, cx));
                let _ = me.update(cx, |this, cx| this.start_from(from.clone(), cx));
            }
        };
        let said = |text: String| div().px(theme::z(8.)).py(theme::z(10.)).set(Type::Callout).text_color(p.secondary).child(text);
        let mut list = v_flex().id("start-list").test_support().max_h(theme::z(6. * 45. - 1.)).overflow_y_scroll().gap(px(1.));
        if shelf == Shelf::Branches && query.is_empty() {
            let main = match listed {
                Some(Listed::Here(s)) => s.branches.iter().find(|b| b.default).map(|b| format!("From {}", b.name)),
                _ => None,
            };
            list = list.child(self.start_row(&p, "start-new".into(), "New branch".into(), main.unwrap_or_else(|| "From the main branch".into()), self.starting_from().is_none(), false).on_click(choose(None)));
        }
        match listed {
            None | Some(Listed::Asking) => {
                list = list.child(h_flex().px(theme::z(8.)).py(theme::z(10.)).gap(theme::z(8.)).child(gpui_kit::component::spinner::Spinner::new().xsmall().color(p.tertiary)).child(div().set(Type::Callout).text_color(p.secondary).child("Loading")));
            }
            Some(Listed::Failed(e)) => list = list.child(said(e.clone())),
            Some(Listed::Here(starts)) => {
                let found = rows(starts, shelf, &query);
                if found.is_empty() {
                    let none = match (shelf, &starts.note) {
                        (Shelf::Pulls | Shelf::Issues, Some(note)) => note.clone(),
                        _ if !query.is_empty() => "Nothing matches.".into(),
                        (Shelf::Branches, _) => "No other branches.".into(),
                        (Shelf::Pulls, None) => "No open pull requests.".into(),
                        (Shelf::Issues, None) => "No open issues.".into(),
                    };
                    list = list.child(said(none));
                }
                let more = found.len() > SHOWN || (shelf == Shelf::Branches && starts.more);
                for row in found.into_iter().take(SHOWN) {
                    let on = self.starting_from() == Some(&row.from);
                    let held = row.held.is_some();
                    let el = self.start_row(&p, row.id, row.title, row.held.unwrap_or(row.detail), on, held);
                    list = list.child(if held { el } else { el.on_click(choose(Some(row.from))) });
                }
                if more {
                    list = list.child(said("Search to see the rest.".into()));
                }
            }
        }
        theme::float_list(&p)
            .w(theme::z(360.))
            .gap(theme::z(6.))
            .child(Input::new(&self.starts.search).id("start-search").small())
            .child(theme::tray(&p).child(tab("start-branches", "Branches", Shelf::Branches)).child(tab("start-pulls", "Pull requests", Shelf::Pulls)).child(tab("start-issues", "Issues", Shelf::Issues)))
            .child(list)
            .into_any_element()
    }

    fn start_row(&self, p: &Palette, id: String, title: String, detail: String, on: bool, held: bool) -> Observed<Stateful<Div>> {
        let p = *p;
        h_flex()
            .id(SharedString::from(id))
            .test_support()
            .aria_label(SharedString::from(format!("{title}{}", if on { ", chosen" } else if held { ", not available" } else { "" })))
            .flex_shrink_0()
            .min_h(theme::z(if detail.is_empty() { 32. } else { 44. }))
            .px(theme::z(8.))
            .gap(theme::z(8.))
            .rounded(theme::z(theme::R_FLOAT_ITEM))
            .when(!held, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().set(Type::Body).text_color(if held { p.tertiary } else { p.label }).child(title))
                    .when(!detail.is_empty(), |d| d.child(div().truncate().set(Type::Subheadline).text_color(p.secondary).child(detail))),
            )
            .when(on, |d| d.child(Icon::empty().path("icons/check.svg").size(theme::z(13.)).text_color(p.accent)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_search_finds_every_word_in_any_place() {
        let starts = Starts {
            branches: vec![BranchInfo { name: "fix/login".into(), author: "Sam".into(), ..Default::default() }, BranchInfo { name: "main".into(), checked_out: Some("/work/api".into()), ..Default::default() }],
            prs: vec![PullInfo { number: 42, title: "Coupons at checkout".into(), branch: "coupons".into(), author: "Ada".into(), ..Default::default() }],
            ..Default::default()
        };
        let ids = |shelf, q: &str| rows(&starts, shelf, q).into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(Shelf::Branches, "login sam"), ["start-branch-fix/login"]);
        assert_eq!(ids(Shelf::Pulls, "#42 ada"), ["start-pr-42"]);
        assert!(ids(Shelf::Pulls, "login").is_empty());
        assert_eq!(rows(&starts, Shelf::Branches, "main")[0].held.as_deref(), Some("In use in /work/api"));
    }
}
