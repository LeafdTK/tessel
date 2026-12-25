use super::teams::{CREW, as_yaml, face_key};
use super::*;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use tessel_proto::Request;
use tessel_proto::team::{Access, Member, Team as Crew};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    Folder,
    Web,
    Any,
}

pub(crate) struct MemberRow {
    pub(crate) key: usize,
    pub(crate) was: Option<Member>,
    pub(crate) name: Entity<InputState>,
    pub(crate) does: Entity<TextareaState>,
    pub(crate) model: Option<String>,
}

pub(crate) struct TeamForm {
    pub(crate) of: Option<Crew>,
    pub(crate) id: String,
    pub(crate) name: Entity<InputState>,
    pub(crate) goal: Entity<TextareaState>,
    pub(crate) members: Vec<MemberRow>,
    pub(crate) reach: Reach,
    pub(crate) private: bool,
    pub(crate) saving: bool,
    pub(crate) wrong: Option<String>,
    next: usize,
}

pub(crate) fn team_id(name: &str, taken: &[&str]) -> String {
    let words: Vec<String> = name.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect();
    let mut id = words.join("-").chars().take(34).collect::<String>().trim_matches('-').to_owned();
    if id.is_empty() {
        id = "team".into();
    }
    let mut free = id.clone();
    let mut n = 2;
    while taken.contains(&free.as_str()) {
        free = format!("{id}-{n}");
        n += 1;
    }
    free
}

pub(crate) fn may_edit(t: &Crew) -> bool {
    t.problems.iter().all(|x| t.workflows.iter().any(|w| x.strip_prefix(w.name.as_str()).is_some_and(|rest| rest.starts_with(": "))))
}

pub(crate) fn limits(was: Option<&Access>, reach: Reach, private: bool) -> Option<Access> {
    (reach != Reach::Any).then(|| Access { web: reach == Reach::Web, private: private && reach == Reach::Folder, ..was.cloned().unwrap_or_default() })
}

fn reach_of(a: Option<&Access>) -> Reach {
    match a {
        None => Reach::Any,
        Some(a) if a.web => Reach::Web,
        Some(_) => Reach::Folder,
    }
}

pub(crate) fn left_out(t: &Crew, members: &[Member]) -> Option<String> {
    let has = |all: &[Member], name: &str| all.iter().any(|m| m.name.eq_ignore_ascii_case(name));
    t.workflows.iter().find_map(|w| {
        let by = w.steps.iter().filter_map(|s| s.by.as_deref()).find(|by| has(&t.members, by) && !has(members, by))?;
        Some(format!("{} needs {by}", w.name))
    })
}

impl Shell {
    pub(crate) fn open_team_form(&mut self, of: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let of = of.and_then(|id| self.crew(id)).cloned();
        if of.as_ref().is_some_and(|t| !may_edit(t)) {
            return;
        }
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Invoices"));
        let goal = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 4).placeholder("No invoice is more than a week late without you knowing"));
        cx.subscribe(&name, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        let mut form = TeamForm { id: of.as_ref().map(|t| t.id.clone()).unwrap_or_default(), reach: reach_of(of.as_ref().and_then(|t| t.access.as_ref())), private: of.as_ref().is_some_and(Crew::private), of: None, name, goal, members: Vec::new(), saving: false, wrong: None, next: 0 };
        if let Some(t) = &of {
            form.name.update(cx, |s, cx| s.set_value(t.name.clone(), window, cx));
            form.goal.update(cx, |s, cx| s.set_value(if t.goal.is_empty() { t.about.clone() } else { t.goal.clone() }, window, cx));
        }
        let members: Vec<Option<Member>> = match &of {
            Some(t) if !t.members.is_empty() => t.members.iter().cloned().map(Some).collect(),
            _ => vec![None],
        };
        for m in members {
            add_member(&mut form, m, window, cx);
        }
        form.of = of;
        form.name.update(cx, |s, cx| s.focus(window, cx));
        self.teams_page.form = Some(form);
        cx.notify();
    }

    pub(crate) fn fill_team_form(&mut self, name: &str, goal: &str, members: &[(&str, &str)], window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.teams_page.form.as_mut() else { return };
        f.name.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
        f.goal.update(cx, |s, cx| s.set_value(goal.to_owned(), window, cx));
        f.members.clear();
        for (name, does) in members {
            add_member(f, Some(Member { name: (*name).to_owned(), does: (*does).to_owned(), ..Default::default() }), window, cx);
        }
        cx.notify();
    }

    pub(crate) fn close_team_form(&mut self, cx: &mut Context<Self>) {
        self.teams_page.form = None;
        cx.notify();
    }

    pub(crate) fn save_team_form(&mut self, cx: &mut Context<Self>) {
        let taken: Vec<&str> = self.crews().iter().chain(&self.teams_page.shelf).map(|t| t.id.as_str()).collect();
        let Some(f) = self.teams_page.form.as_ref().filter(|f| !f.saving) else { return };
        let name = f.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let mut wrong = None;
        let mut members: Vec<Member> = Vec::new();
        for row in &f.members {
            let (called, does) = (row.name.read(cx).value().trim().to_owned(), row.does.read(cx).value().trim().to_owned());
            if called.is_empty() && does.is_empty() {
                continue;
            }
            if called.is_empty() {
                wrong = Some("One member has no name".to_owned());
            } else if members.iter().any(|m| m.name.eq_ignore_ascii_case(&called)) {
                wrong = Some(format!("Two members are called {called}"));
            }
            members.push(Member { name: called, does, model: row.model.clone(), ..row.was.clone().unwrap_or_default() });
        }
        let id = match &f.of {
            Some(t) => t.id.clone(),
            None => team_id(&name, &taken),
        };
        let mut t = f.of.as_ref().map(|t| self.crew(&t.id).unwrap_or(t).clone()).unwrap_or_default();
        wrong = wrong.or_else(|| left_out(&t, &members));
        t.goal = f.goal.read(cx).value().trim().to_owned();
        t.access = limits(t.access.as_ref(), f.reach, f.private);
        t.name = name;
        t.members = members;
        let Some(f) = self.teams_page.form.as_mut() else { return };
        f.wrong = wrong;
        if f.wrong.is_none() {
            f.saving = true;
            f.id = id.clone();
            self.cmd(Cmd::Ask { tag: "crew.save", req: Request::TeamSave { id, yaml: as_yaml(&t) } });
        }
        cx.notify();
    }

    pub(crate) fn team_saved(&mut self, wrong: Option<String>, cx: &mut Context<Self>) {
        match wrong {
            Some(e) => {
                if let Some(f) = self.teams_page.form.as_mut() {
                    f.saving = false;
                    f.wrong = Some(sentence(&e));
                }
            }
            None => {
                let Some(f) = self.teams_page.form.take_if(|f| f.saving) else { return };
                if self.stage_pick.as_deref() != Some(format!("{CREW}{}", f.id).as_str()) {
                    self.open_room(&f.id, cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn new_team_button(&self, tight: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        theme::button(&p, "team-new", if tight { "" } else { "New team" }, Some("plus"), theme::ButtonKind::Secondary)
            .aria_label("New team")
            .when(tight, |b| b.tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("New team").build(w, cx)))
            .on_click(cx.listener(|this, _, window, cx| this.open_team_form(None, window, cx)))
            .test_support()
            .into_any_element()
    }

    pub(crate) fn team_menu(&self, t: &Crew, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity().downgrade();
        let id = t.id.clone();
        Popover::new("team-menu")
            .rounded(theme::z(theme::R_FLOAT))
            .p_0()
            .anchor(gpui_kit::Anchor::TopRight)
            .trigger(Button::new("team-more").ghost().small().icon(Icon::empty().path("icons/ellipsis.svg")).tooltip("More"))
            .content(move |_, _, cx| {
                let popover = cx.entity();
                let Some(shell) = me.upgrade() else { return div().into_any_element() };
                let p = shell.read(cx).palette.get();
                let (me, id) = (me.clone(), id.clone());
                theme::float_list(&p)
                    .w(theme::z(180.))
                    .child(
                        theme::float_danger(&p, "team-remove", Some("trash"), "Remove team…", None)
                            .on_click(move |_, window, cx| {
                                popover.update(cx, |st, cx| st.dismiss(window, cx));
                                let _ = me.update(cx, |this, cx| {
                                    this.teams_page.removing = Some(id.clone());
                                    cx.notify();
                                });
                            })
                            .test_support(),
                    )
                    .into_any_element()
            })
            .into_any_element()
    }

    fn member_models(&self, current: &str) -> (String, Vec<(String, String)>) {
        let mut all = vec![(String::new(), "Default model".to_owned())];
        all.extend([(tessel_proto::TOUGH, "Fable 5.2"), (tessel_proto::CODING, "Opus 5.6"), (tessel_proto::MEDIUM, "Sonnet 5.6"), ("haiku", "Haiku")].map(|(v, l)| (v.to_owned(), l.to_owned())));
        if !all.iter().any(|(v, _)| v == current) {
            all.push((current.to_owned(), super::settings::model_name(current)));
        }
        let label = all.iter().find(|(v, _)| v == current).map(|(_, l)| l.clone()).unwrap_or_default();
        (label, all)
    }

    fn member_row(&self, f: &TeamForm, i: usize, m: &MemberRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let key = m.key;
        let team = Crew { id: f.id.clone(), ..Default::default() };
        let called = m.name.read(cx).value().to_string();
        let (label, options) = self.member_models(m.model.as_deref().unwrap_or(""));
        let model = self.select(
            super::select::Select { id: format!("member-model-{key}").into(), label, options, current: m.model.clone().unwrap_or_default(), width: Some(132.), height: theme::CONTROL_H, up: false },
            std::rc::Rc::new(move |this: &mut Shell, value: &str, _: &mut Window, cx: &mut Context<Shell>| {
                if let Some(m) = this.teams_page.form.as_mut().and_then(|f| f.members.iter_mut().find(|m| m.key == key)) {
                    m.model = Some(value.to_owned()).filter(|v| !v.is_empty());
                }
                cx.notify();
            }),
            cx,
        );
        v_flex()
            .id(SharedString::from(format!("member-row-{key}")))
            .test_support()
            .w_full()
            .p(theme::z(12.))
            .gap(theme::z(8.))
            .when(i > 0, |d| d.border_t_1().border_color(p.separator))
            .child(
                h_flex()
                    .w_full()
                    .gap(theme::z(8.))
                    .items_center()
                    .child(super::face::face(&face_key(&team, &Member { name: called, ..Default::default() }), theme::z(24.), super::face::Mood::Working, &p))
                    .child(div().flex_1().min_w_0().child(super::cards::input(&p, &m.name, format!("member-name-{key}"))))
                    .child(model)
                    .child(
                        super::cards::icon_button(&p, format!("member-out-{key}"), "x").aria_label("Take out").tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Take out").build(w, cx)).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(f) = this.teams_page.form.as_mut() {
                                f.members.retain(|m| m.key != key);
                                f.wrong = None;
                            }
                            cx.notify();
                        })),
                    ),
            )
            .child(div().w_full().pl(theme::z(32.)).child(area(&p, &m.does)))
            .into_any_element()
    }

    pub(crate) fn team_form_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(f) = &self.teams_page.form else { return div().into_any_element() };
        let p = self.palette.get();
        let named = !f.name.read(cx).value().trim().is_empty();
        let rows: Vec<AnyElement> = f.members.iter().enumerate().map(|(i, m)| self.member_row(f, i, m, cx)).collect();
        let segment = |id: &'static str, label: &'static str, to: Reach, cx: &mut Context<Self>| {
            theme::segment(&p, id, label, f.reach == to)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.teams_page.form.as_mut() {
                        f.reach = to;
                    }
                    cx.notify();
                }))
                .test_support()
        };
        let tray = theme::tray(&p).child(segment("team-reach-folder", "Its own folder", Reach::Folder, cx)).child(segment("team-reach-web", "Its folder and the web", Reach::Web, cx)).child(segment("team-reach-any", super::teams::ANY_REACH, Reach::Any, cx));
        let kept: Vec<String> = f
            .of
            .as_ref()
            .filter(|t| f.reach != Reach::Any && t.access.is_some())
            .map(|t| self.reach_of(&Crew { access: t.access.clone().map(|a| Access { web: false, ..a }), ..t.clone() }).into_iter().skip(1).filter(|(yes, _)| *yes).map(|(_, s)| s).collect())
            .unwrap_or_default();
        let private = (f.reach == Reach::Folder).then(|| {
            h_flex()
                .id("team-private")
                .test_support()
                .w_full()
                .justify_between()
                .items_center()
                .cursor_pointer()
                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Other teams hear that it's done, never what came out").build(w, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = this.teams_page.form.as_mut() {
                        f.private = !f.private;
                    }
                    cx.notify();
                }))
                .child(div().set(Type::Body).text_color(p.label).child("Private"))
                .child(Switch::new("team-private-switch").checked(f.private))
        });
        let fields = v_flex()
            .w_full()
            .gap(theme::z(18.))
            .child(super::cards::field(&p, "Name", super::cards::input(&p, &f.name, "team-name")))
            .child(super::cards::field(&p, "What it's for", area(&p, &f.goal)))
            .child(super::cards::field(
                &p,
                "Members",
                v_flex().w_full().gap(theme::z(8.)).when(!rows.is_empty(), |d| d.child(super::cards::frame(&p).w_full().children(rows))).child(
                    h_flex().child(super::cards::button(&p, "member-add", "Add a member", Some("plus"), theme::ButtonKind::Secondary).on_click(cx.listener(|this, _, window, cx| {
                        if let Some(f) = this.teams_page.form.as_mut() {
                            add_member(f, None, window, cx);
                            if let Some(m) = f.members.last() {
                                m.name.update(cx, |s, cx| s.focus(window, cx));
                            }
                        }
                        cx.notify();
                    }))),
                ),
            ))
            .child(super::cards::field(
                &p,
                "Can use",
                v_flex().w_full().gap(theme::z(12.)).child(h_flex().child(tray)).when(!kept.is_empty(), |d| d.child(div().w_full().set(Type::Body).text_color(p.secondary).child(format!("Also {}", kept.join(" · "))))).children(private),
            ));
        let saves = match (&f.of, f.saving) {
            (_, true) => "Saving…",
            (Some(_), _) => "Save",
            (None, _) => "Add team",
        };
        div()
            .id("team-form-layer")
            .absolute()
            .inset_0()
            .occlude()
            .when(!self.ui.theme.glass.unwrap_or(false), |d| d.bg(gpui_kit::black().opacity(if p.dark { 0.45 } else { 0.18 })))
            .when(crate::glass::liquid(), |d| d.child(super::glass_float(0.)))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    this.close_team_form(cx);
                }
            }))
            .flex()
            .items_center()
            .justify_center()
            .child(
                v_flex()
                    .id("team-form")
                    .test_support()
                    .aria_label(if f.of.is_some() { "Edit team" } else { "New team" })
                    .w(px(600.))
                    .max_w(relative(0.92))
                    .max_h(relative(0.86))
                    .rounded(px(theme::R_PANEL))
                    .border_1()
                    .border_color(p.separator)
                    .when(!crate::glass::liquid(), |d| d.bg(p.raised).shadow_lg())
                    .when(crate::glass::liquid(), |d| d.relative().child(super::glass_float(theme::R_PANEL)).child(super::glass_veil(theme::R_PANEL, &p)))
                    .child(super::cards::dialog_head(&p, f.of.as_ref().map_or_else(|| "New team".to_owned(), |t| format!("Edit {}", t.name)), None))
                    .child(super::cards::dialog_body("team-form-fields", fields))
                    .child(
                        super::cards::dialog_foot()
                            .pt(theme::z(14.))
                            .border_t_1()
                            .border_color(p.separator)
                            .items_center()
                            .child(div().id("team-form-wrong").flex_1().min_w_0().set(Type::Body).text_color(p.failed).children(f.wrong.clone()))
                            .child(super::cards::button(&p, "team-form-cancel", "Cancel", None, theme::ButtonKind::Ghost).on_click(cx.listener(|this, _, _, cx| this.close_team_form(cx))))
                            .child(super::cards::button(&p, "team-form-save", saves, None, theme::when(named && !f.saving, theme::ButtonKind::Primary)).on_click(cx.listener(|this, _, _, cx| this.save_team_form(cx)))),
                    ),
            )
            .into_any_element()
    }
}

fn add_member(f: &mut TeamForm, was: Option<Member>, window: &mut Window, cx: &mut Context<Shell>) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
    let does = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 4).placeholder("What they do"));
    cx.subscribe(&name, |_, _, _: &InputEvent, cx| cx.notify()).detach();
    if let Some(m) = &was {
        name.update(cx, |s, cx| s.set_value(m.name.clone(), window, cx));
        does.update(cx, |s, cx| s.set_value(m.does.clone(), window, cx));
    }
    f.members.push(MemberRow { key: f.next, model: was.as_ref().and_then(|m| m.model.clone()), was, name, does });
    f.next += 1;
}

fn area(p: &Palette, state: &Entity<TextareaState>) -> Div {
    div().w_full().min_h(theme::z(theme::CONTROL_H)).py(theme::z(3.)).rounded(theme::z(theme::R_CONTROL)).border_1().border_color(p.separator).bg(p.window).child(Textarea::new(state).small().appearance(false).set(Type::Body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use tessel_proto::{Step, Workflow};

    #[test]
    fn a_new_team_never_takes_another_ones_place() {
        assert_eq!(team_id("Late invoices!", &[]), "late-invoices");
        assert_eq!(team_id("GDPR", &["gdpr", "gdpr-2"]), "gdpr-3");
        assert_eq!(team_id("日本", &[]), "team");
        assert!(team_id(&"long name ".repeat(9), &[]).len() <= 40);
    }

    #[test]
    fn limits_keep_what_the_form_doesnt_show() {
        let was = Access { folders: vec!["/legal".into()], servers: [("mail".to_owned(), vec!["search".to_owned()])].into(), private: true, web: false };
        assert_eq!(limits(Some(&was), Reach::Folder, true).as_ref(), Some(&was));
        assert_eq!(limits(Some(&was), Reach::Web, true), Some(Access { web: true, private: false, ..was.clone() }));
        assert_eq!(limits(Some(&was), Reach::Any, true), None);
        assert_eq!(limits(None, Reach::Folder, false), Some(Access::default()));
    }

    #[test]
    fn a_member_a_workflow_needs_stays() {
        let m = |n: &str| Member { name: n.into(), ..Default::default() };
        let step = Step { by: Some("Writer".into()), ..serde_json::from_value(serde_json::json!({"id": "a", "name": "A", "does": {"kind": "prompt", "text": "x"}})).unwrap() };
        let mut t = Crew { members: vec![m("Writer"), m("Reader")], workflows: vec![Workflow { name: "Letters".into(), steps: vec![step], ..Default::default() }], ..Default::default() };
        assert_eq!(left_out(&t, &[m("Reader")]).as_deref(), Some("Letters needs Writer"));
        assert_eq!(left_out(&t, &[m("writer")]), None);
        t.members.remove(0);
        assert_eq!(left_out(&t, &[m("Reader")]), None);
        t.problems = vec!["Letters: step \"A\" is for Writer, who isn't in the team".into()];
        assert!(may_edit(&t));
        t.problems.push("it can't be read: line 3".into());
        assert!(!may_edit(&t));
    }
}
