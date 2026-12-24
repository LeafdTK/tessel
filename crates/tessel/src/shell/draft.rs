use super::board::page_card;
use super::face::{Mood, face};
use super::teams::{face_key, tile};
use super::*;
use tessel_proto::Request;
use tessel_proto::team::TeamDraft;

const CARD_W: f32 = 640.;

fn runs(d: &TeamDraft, starts: impl Fn(&tessel_proto::Trigger) -> String) -> String {
    let mut all: Vec<String> = Vec::new();
    for said in d.team.workflows.iter().flat_map(|w| w.on.iter().map(&starts)) {
        if !all.contains(&said) {
            all.push(said);
        }
    }
    let first = if all.is_empty() { "When you ask".to_owned() } else { all.join(", ") };
    match d.team.runs_a_day {
        Some(n) => format!("{first}, {n} a day at most"),
        None => first,
    }
}

impl Shell {
    pub(crate) fn decide_team(&mut self, id: &str, yes: bool, cx: &mut Context<Self>) {
        if self.teams_page.adding.is_some() {
            return;
        }
        self.teams_page.wrong = None;
        self.teams_page.adding = Some(id.to_owned());
        self.cmd(Cmd::Ask { tag: "teams", req: Request::TeamDecide { id: id.to_owned(), yes } });
        cx.notify();
    }

    pub(crate) fn draft_card(&self, d: &TeamDraft, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let t = &d.team;
        let busy = self.teams_page.adding.as_deref() == Some(t.id.as_str());
        let why = if d.why.is_empty() { &t.about } else { &d.why };
        let missing: Vec<AnyElement> = self
            .unconnected(t)
            .into_iter()
            .map(|c| {
                let id = c.id.clone();
                h_flex()
                    .w_full()
                    .gap(theme::z(10.))
                    .items_center()
                    .child(super::avatar::letter(&c.name, 24., theme::R_TILE, &p))
                    .child(div().flex_1().min_w_0().truncate().set(Type::Body).text_color(p.label).child(format!("{} isn't connected yet", c.name)))
                    .child(self.act_button(format!("draft-connect-{}", c.id), "Connect", move |this, _, cx| this.connection_get(&id, cx), cx))
                    .into_any_element()
            })
            .collect();
        let told = |name: &'static str, lines: Vec<String>| h_flex().w_full().items_start().gap(theme::z(12.)).set(Type::Body).line_height(theme::z(20.)).child(div().w(theme::z(76.)).flex_shrink_0().text_color(p.secondary).child(name)).child(v_flex().flex_1().min_w_0().text_color(p.label).children(lines.into_iter().map(|l| div().w_full().child(l))));
        let can: Vec<String> = self.reach_of(t).into_iter().filter(|(ok, _)| *ok).map(|(_, s)| s).collect();
        let button = |yes: bool, label: &'static str, kind: theme::ButtonKind| {
            let id = t.id.clone();
            theme::button(&p, SharedString::from(format!("draft-{}-{}", if yes { "yes" } else { "no" }, t.id)), label, None, kind).on_click(cx.listener(move |this, _, _, cx| this.decide_team(&id, yes, cx))).test_support()
        };
        let line = || div().w_full().border_t_1().border_color(p.separator);
        page_card(&p)
            .id(SharedString::from(format!("draft-{}", t.id)))
            .test_support()
            .aria_label(SharedString::from(t.name.clone()))
            .max_w(theme::z(CARD_W))
            .py(theme::z(14.))
            .gap(theme::z(14.))
            .child(h_flex().w_full().gap(theme::z(10.)).items_center().child(tile(t, 28., &p)).child(div().flex_1().min_w_0().truncate().set(Type::Headline).text_color(p.label).child(t.name.clone())))
            .when(!why.is_empty(), |c| c.child(div().w_full().set(Type::Body).line_height(theme::z(19.)).text_color(p.label).child(why.clone())))
            .child(line().pt(theme::z(14.)).flex().flex_col().gap(theme::z(12.)).children(t.members.iter().map(|m| {
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(theme::z(10.))
                    .child(face(&face_key(t, m), theme::z(24.), Mood::Working, &p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(theme::z(2.))
                            .child(div().set(Type::Body).font_weight(FontWeight::MEDIUM).text_color(p.label).child(m.name.clone()))
                            .when(!m.does.is_empty(), |c| c.child(div().w_full().set(Type::Subheadline).line_height(theme::z(17.)).text_color(p.secondary).child(m.does.clone()))),
                    )
            })))
            .child(line().pt(theme::z(14.)).flex().flex_col().gap(theme::z(8.)).child(told("Starts", vec![runs(d, |on| self.starts(on))])).child(told("Can use", can)))
            .when(!missing.is_empty(), |c| c.child(line().pt(theme::z(14.)).flex().flex_col().gap(theme::z(8.)).children(missing)))
            .children(self.teams_page.wrong.clone().filter(|_| !busy).map(|w| div().w_full().set(Type::Body).text_color(p.failed).child(sentence(&w))))
            .child(h_flex().w_full().gap(theme::z(8.)).child(button(true, if busy { "Setting up…" } else { "Set it up" }, theme::when(!busy, theme::ButtonKind::Primary))).child(button(false, "Not now", theme::ButtonKind::Secondary)))
            .into_any_element()
    }

    pub(crate) fn draft_cards(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cards: Vec<AnyElement> = self.teams_page.drafts.iter().map(|d| self.draft_card(d, cx)).collect();
        (!cards.is_empty()).then(|| v_flex().id("drafts").test_support().w_full().gap(theme::z(12.)).children(cards).into_any_element())
    }

    pub(crate) fn draft_need(&self, d: &TeamDraft, roomy: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let see = |this: &mut Shell, cx: &mut Context<Shell>| {
            this.stage_pick_now(Some("teams".into()));
            this.ask_teams();
            cx.notify();
        };
        self.need_row(format!("now-draft-{}", d.team.id), tile(&d.team, 22., &p).into_any_element(), &format!("New team: {}", d.team.name), if d.why.is_empty() { &d.team.about } else { &d.why }, false, roomy)
            .child(self.act_button(format!("now-draft-see-{}", d.team.id), "Review", move |this, _, cx| see(this, cx), cx))
            .child(div().w(theme::z(theme::CONTROL_H)).flex_shrink_0())
            .child(super::frame::time(&p, super::stage::age_of(d.at_ms, now_ms())))
            .on_click(cx.listener(move |this, _, _, cx| see(this, cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;
    use tessel_proto::Trigger;

    #[test]
    fn when_a_proposed_team_starts_is_said_once() {
        let flow = |on: Vec<Trigger>| tessel_proto::Workflow { on, ..Default::default() };
        let at = || Trigger::Cron { at: "0 8 * * 1-5".into() };
        let mut d = TeamDraft::default();
        assert_eq!(runs(&d, super::super::teams::starts_when), "When you ask");
        d.team.workflows = vec![flow(vec![at()]), flow(vec![at()])];
        assert_eq!(runs(&d, super::super::teams::starts_when), "Weekdays at 8:00");
        d.team.runs_a_day = Some(4);
        assert_eq!(runs(&d, super::super::teams::starts_when), "Weekdays at 8:00, 4 a day at most");
    }
}
