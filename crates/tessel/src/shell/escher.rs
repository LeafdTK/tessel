use super::face::{Mood, face};
use super::*;
use tessel_proto::{Request, RunState};

pub(crate) const NAME: &str = tessel_proto::MAIN_AGENT;
const STARTS: [&str; 3] = ["What needs me today?", "Build a new app", "Set up a team for work that repeats"];

impl Shell {
    fn escher(&self) -> Option<&SessionSummary> {
        self.foreman.and_then(|s| self.model.summary(s))
    }

    pub(crate) fn escher_busy(&self) -> bool {
        self.escher().is_some_and(|s| matches!(s.run_state, RunState::Starting | RunState::Working))
    }

    pub(crate) fn escher_mood(&self) -> Mood {
        if self.escher().is_some_and(|s| s.asking.is_some()) { Mood::Needs } else { Mood::Working }
    }

    fn escher_says(&self) -> String {
        match self.escher() {
            Some(s) if s.asking.is_some() => "Has a question for you".to_owned(),
            Some(s) if self.escher_busy() => s.activity.as_deref().map_or_else(|| "Thinking".to_owned(), sentence),
            _ => "Here when you need me".to_owned(),
        }
    }

    pub(crate) fn escher_row(&self, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let asks = self.escher_mood() == Mood::Needs;
        theme::side_row(&p, "stage-escher", on, 48.)
            .aria_label(NAME)
            .items_center()
            .rounded(theme::z(theme::R_CARD))
            .gap(theme::z(10.))
            .mb(theme::z(6.))
            .child(face(NAME, theme::z(30.), self.escher_mood(), &p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().set(Type::Body).font_weight(FontWeight::SEMIBOLD).text_color(p.label).child(NAME))
                    .child(div().truncate().set(Type::Subheadline).text_color(if asks { theme::needs(&p) } else { p.secondary }).child(self.escher_says())),
            )
            .when(self.escher_busy() && !asks, |d| d.child(super::frame::mark(super::frame::Mark::Working, true, &p)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.stage_pick_now(Some("talk".into()));
                this.talk_focus = true;
                cx.notify();
            }))
            .test_support()
            .into_any_element()
    }

    pub(crate) fn escher_hello(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        v_flex()
            .id("escher-hello")
            .test_support()
            .w_full()
            .pb(theme::z(48.))
            .gap(theme::z(16.))
            .items_center()
            .child(face(NAME, theme::z(56.), Mood::Working, &p))
            .child(div().set(Type::Title).text_color(p.label).child(NAME))
            .child(h_flex().flex_wrap().justify_center().gap(theme::z(8.)).children(STARTS.iter().enumerate().map(|(i, said)| {
                theme::button(&p, format!("escher-start-{i}"), *said, None, theme::ButtonKind::Secondary)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.talk_input.update(cx, |s, cx| s.set_value(STARTS[i], window, cx));
                        this.talk_focus = true;
                        cx.notify();
                    }))
                    .test_support()
            })))
            .into_any_element()
    }

    fn on_screen(&self) -> String {
        use super::stage::Focus;
        if let Focus::Room(t) = self.stage_focus() {
            return format!("\n\nThe team selected on screen: {} ({})", t.name, t.id);
        }
        let (repo, task) = match self.stage_focus() {
            Focus::Team(repo) => (Some(repo.to_owned()), None),
            Focus::Task(t) => (Some(t.repo.clone()), Some(t)),
            _ => (self.board_project.clone().or_else(|| self.board_group().and_then(|g| g.repos.first().cloned())), None),
        };
        let mut out = String::new();
        if let Some(r) = repo {
            out.push_str(&format!("\n\nThe project selected on screen: {} ({r})", super::projects::folder_name(&r)));
        }
        if let Some(t) = task {
            out.push_str(&format!("\n\nThe task selected on screen: {} ({}, {:?})", t.id, t.title, t.state));
        }
        out
    }

    pub(crate) fn ask_foreman(&mut self, text: String) {
        let text = if text.is_empty() { text } else { format!("{text}{}", self.on_screen()) };
        self.cmd(Cmd::Ask { tag: "foreman", req: Request::Foreman { repo: String::new(), text, session: None, fresh: false, attachments: Vec::new() } });
    }
}
