use super::now::{Hop, origin_hop};
use super::*;
use gpui_kit::component::Icon;
use tessel_proto::task::{Task, TaskState};
use tessel_proto::{Origin, PermissionDecision, SessionSummary};

const FROM_W: f32 = 132.;
const TASK_W: [f32; 2] = [200., 420.];
const WHERE_W: f32 = 124.;
const RESULT_W: f32 = 148.;
const GAP: f32 = 28.;
const SIDE_W: f32 = 300.;
const BESIDE: f32 = 980.;
const INDENT: f32 = 18.;
const NODE_H: f32 = 48.;
const ROW: f32 = 64.;
const TOP: f32 = 44.;

struct Run<'a> {
    key: String,
    title: String,
    sub: String,
    needs: bool,
    done: bool,
    live: bool,
    origin: Hop,
    group: String,
    place: String,
    result: Option<Hop>,
    task: Option<&'a Task>,
    session: Option<&'a SessionSummary>,
    filed_by: Option<SessionId>,
    updated: u64,
}

fn group_of(o: Option<&Origin>) -> String {
    o.map(|o| format!("{}:{}", o.kind, o.link.clone().unwrap_or_else(|| o.label.clone()))).unwrap_or_else(|| "you".into())
}

impl Shell {
    fn map_runs(&self) -> Vec<Run<'_>> {
        let now = super::now_ms();
        let day = now.saturating_sub(now % 86_400_000);
        let busy = |s: TaskState| matches!(s, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking | TaskState::Planned | TaskState::Review);
        let mut runs = Vec::new();
        for t in self.tasks.iter().filter(|t| self.in_board(&t.repo) && !t.cleared && (busy(t.state) || t.updated_ms >= day)) {
            let session = t.session.and_then(|s| self.model.summary(s));
            let origin = session
                .and_then(|s| s.origin.clone())
                .or_else(|| t.filed_by.and_then(|f| self.model.summary(f)).and_then(|f| f.origin.clone()))
                .or_else(|| t.source.as_deref().or(t.issue.as_deref()).and_then(Origin::of_link));
            let result = match (&t.pr, &t.landed) {
                (Some(pr), _) => Some(Hop { icon: "git-pull-request", label: pr.rsplit('/').next().map(|n| format!("PR #{n}")).unwrap_or_else(|| "PR".into()) }),
                (None, Some(sha)) => Some(Hop { icon: "git-merge", label: format!("Landed {}", super::stage::short_id(sha)) }),
                _ if t.state == TaskState::Review => Some(Hop { icon: "git-pull-request", label: "PR when it lands".into() }),
                _ => None,
            };
            runs.push(Run {
                key: format!("task:{}", t.id),
                title: t.title.clone(),
                sub: if t.state == TaskState::Review { super::stage::needs_split(&t.ask.clone().unwrap_or_else(|| self.outcome(t))).0.replace('`', "") } else { self.stage_doing(t) },
                needs: t.state == TaskState::Review,
                done: t.state == TaskState::Landed,
                live: self.task_live(t),
                origin: origin.as_ref().map_or(Hop { icon: "user", label: "You".into() }, origin_hop),
                group: group_of(origin.as_ref()),
                place: super::projects::folder_name(&t.repo),
                result,
                task: Some(t),
                session,
                filed_by: t.filed_by,
                updated: t.updated_ms,
            });
        }
        for s in self.model.sessions.iter().filter(|s| !self.tasks.iter().any(|t| t.session == Some(s.id))) {
            let live = s.run_state == tessel_proto::RunState::Working || s.asking.is_some();
            let filed = self.tasks.iter().any(|t| t.filed_by == Some(s.id) && t.updated_ms >= day);
            if !live && !filed && s.updated_ms < day {
                continue;
            }
            let told = s.asking.is_none() && super::now::told_you(s);
            let note = s.attention.as_ref().and_then(|a| a.note.clone()).unwrap_or_default();
            let slack = s.origin.as_ref().is_some_and(|o| o.kind == "slack");
            runs.push(Run {
                key: format!("session:{}", s.id),
                title: s.goal.clone(),
                sub: if told { note } else { s.activity.clone().unwrap_or_else(|| if live { "Working".into() } else { "Done".into() }) },
                needs: s.asking.is_some() || told,
                done: !live && !told,
                live: s.run_state == tessel_proto::RunState::Working,
                origin: s.origin.as_ref().map_or(Hop { icon: "user", label: "You".into() }, origin_hop),
                group: group_of(s.origin.as_ref()),
                place: super::projects::folder_name(&s.cwd),
                result: slack.then(|| Hop { icon: "hash", label: format!("Reply in {}", s.origin.as_ref().map(|o| o.label.clone()).unwrap_or_default()) }),
                task: None,
                session: Some(s),
                filed_by: None,
                updated: s.updated_ms,
            });
        }
        let mut latest: HashMap<String, u64> = HashMap::new();
        for r in &runs {
            let e = latest.entry(r.group.clone()).or_default();
            *e = (*e).max(r.updated);
        }
        runs.sort_by(|a, b| {
            let (la, lb) = (latest[&a.group], latest[&b.group]);
            lb.cmp(&la).then_with(|| a.group.cmp(&b.group)).then_with(|| a.task.is_some().cmp(&b.task.is_some())).then_with(|| b.updated.cmp(&a.updated))
        });
        runs
    }

    pub(crate) fn map_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let runs = self.map_runs();
        let pick = self.map_pick.clone().filter(|k| runs.iter().any(|r| &r.key == k)).or_else(|| runs.iter().find(|r| r.needs).or(runs.first()).map(|r| r.key.clone()));
        let chosen = runs.iter().find(|r| Some(&r.key) == pick.as_ref());
        let chain = |r: &Run| chosen.is_some_and(|c| c.group == r.group && (c.key == r.key || r.filed_by.zip(c.session).is_some_and(|(f, s)| f == s.id) || c.filed_by.zip(r.session).is_some_and(|(f, s)| f == s.id)));
        let room = self.map_w.get() / theme::scale();
        let beside = room >= BESIDE;
        let task_w = (room - 80. - if beside { SIDE_W } else { 0. } - FROM_W - WHERE_W - RESULT_W - 3. * GAP).clamp(TASK_W[0], TASK_W[1]);
        let cols = [(0., FROM_W), (FROM_W + GAP, task_w), (FROM_W + task_w + 2. * GAP, WHERE_W), (FROM_W + task_w + WHERE_W + 3. * GAP, RESULT_W)];
        let end = |i: usize| cols[i].0 + cols[i].1;
        let height = TOP + (runs.len().max(1) as f32) * ROW + 24.;

        let mut first_of: HashMap<String, usize> = HashMap::new();
        for (i, r) in runs.iter().enumerate() {
            first_of.entry(r.group.clone()).or_insert(i);
        }
        let row_y = |i: usize| TOP + i as f32 * ROW;
        let mut edges: Vec<(f32, f32, f32, f32, bool)> = Vec::new();
        for (i, r) in runs.iter().enumerate() {
            let on = chain(r);
            let oy = row_y(first_of[&r.group]) + NODE_H / 2.;
            let ry = row_y(i) + NODE_H / 2.;
            if let Some(f) = r.filed_by.and_then(|f| runs.iter().position(|x| x.session.is_some_and(|s| s.id == f))) {
                edges.push((cols[1].0 + 6., row_y(f) + NODE_H, cols[1].0 + INDENT, ry, on));
            } else {
                edges.push((end(0), oy, cols[1].0, ry, on));
            }
            edges.push((end(1), ry, cols[2].0, ry, on));
            if r.result.is_some() {
                edges.push((end(2), ry, cols[3].0, ry, on));
            }
        }
        let (ink, faint) = (p.label, p.tertiary.opacity(0.55));
        let lines = canvas(
            |_, _, _| (),
            move |b, (), window, _| {
                for (x1, y1, x2, y2, on) in &edges {
                    let a = point(b.origin.x + theme::z(*x1), b.origin.y + theme::z(*y1));
                    let z = point(b.origin.x + theme::z(*x2), b.origin.y + theme::z(*y2));
                    let mut path = PathBuilder::stroke(px(if *on { 1.6 } else { 1.2 }));
                    path.move_to(a);
                    if (a.y - z.y).abs() < px(0.5) {
                        path.line_to(z);
                    } else if (a.x - z.x).abs() < px(24.) {
                        let r = (z.y - a.y).abs().min(px(22.));
                        path.line_to(point(a.x, z.y - r));
                        path.arc_to(point(r, r), px(0.), false, false, point(a.x + r, z.y));
                        path.line_to(z);
                    } else {
                        let r = (z.y - a.y).abs().min(theme::z(22.));
                        let mid = a.x + (z.x - a.x) / 2.;
                        let down = z.y > a.y;
                        path.line_to(point(mid - r, a.y));
                        path.arc_to(point(r, r), px(0.), false, down, point(mid, if down { a.y + r } else { a.y - r }));
                        path.line_to(point(mid, if down { z.y - r } else { z.y + r }));
                        path.arc_to(point(r, r), px(0.), false, !down, point(mid + r, z.y));
                        path.line_to(z);
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, if *on { ink } else { faint });
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let node = |id: String, (x, w): (f32, f32), y: f32, on: bool, edge: Option<Hsla>, body: Div| {
            div()
                .id(SharedString::from(id))
                .test_support()
                .absolute()
                .left(theme::z(x))
                .top(theme::z(y))
                .w(theme::z(w))
                .h(theme::z(NODE_H))
                .px(theme::z(10.))
                .flex()
                .flex_col()
                .justify_center()
                .gap(theme::z(1.))
                .rounded(theme::z(theme::R_CONTROL + 1.))
                .bg(p.raised)
                .border_1()
                .border_color(edge.unwrap_or(if on { p.label } else { p.separator }))
                .child(body)
        };
        let line = |icon: Option<&'static str>, text: String, strong: bool, on: bool| {
            h_flex()
                .min_w_0()
                .gap(theme::z(6.))
                .items_center()
                .children(icon.map(|i| Icon::empty().path(format!("icons/{i}.svg")).size(theme::z(12.)).text_color(p.tertiary)))
                .child(div().min_w_0().truncate().set(if strong { Type::Callout } else { Type::Subheadline }).when(strong, |d| d.font_weight(FontWeight::MEDIUM)).text_color(if strong && on { p.label } else { p.secondary }).child(text))
        };
        let mut field = div().relative().w(theme::z(end(3))).h(theme::z(height)).child(lines);
        let label = |x: f32, text: &'static str| div().absolute().left(theme::z(x)).top_0().set(Type::Subheadline).text_color(p.tertiary).child(text);
        field = field.child(label(cols[0].0, "Asked from")).child(label(cols[1].0, "Agents")).child(label(cols[2].0, "Where")).child(label(cols[3].0, "Results"));
        let (here, here_icon) = (self.host_label(), if self.on_host() { "server" } else { "laptop" });
        if !runs.is_empty() {
            field = field.child(
                div()
                    .absolute()
                    .left(theme::z(cols[2].0 - 10.))
                    .top(theme::z(TOP - 12.))
                    .w(theme::z(WHERE_W + 20.))
                    .h(theme::z(runs.len() as f32 * ROW + 8.))
                    .rounded(theme::z(theme::R_CARD))
                    .border_1()
                    .border_dashed()
                    .border_color(p.separator)
                    .child(h_flex().absolute().top(theme::z(-9.)).left(theme::z(12.)).px(theme::z(6.)).gap(theme::z(5.)).bg(p.window).items_center().child(Icon::empty().path(format!("icons/{here_icon}.svg")).size(theme::z(11.)).text_color(p.tertiary)).child(div().set(Type::Subheadline).text_color(p.secondary).child(here.clone()))),
            );
        }
        for (i, r) in runs.iter().enumerate() {
            let on = chain(r);
            let y = row_y(i);
            if first_of[&r.group] == i {
                let group_on = chosen.is_some_and(|c| c.group == r.group);
                field = field.child(node(format!("map-origin-{i}"), cols[0], y, group_on, None, v_flex().child(line(Some(r.origin.icon), r.origin.label.clone(), true, group_on))));
            }
            let key = r.key.clone();
            let edge = r.needs.then(|| theme::needs(&p));
            let dot = if let Some(c) = edge { c } else if r.live { theme::working(&p) } else if r.done { p.finished } else { p.tertiary };
            field = field.child(
                node(
                    format!("map-run-{}", r.key.replace(':', "-")),
                    if r.filed_by.is_some() { (cols[1].0 + INDENT, task_w - INDENT) } else { cols[1] },
                    y,
                    on,
                    edge,
                    v_flex()
                        .child(h_flex().gap(theme::z(8.)).items_center().child(h_flex().w(theme::z(16.)).flex_shrink_0().justify_center().child(super::status_dot(dot, r.live, &p))).child(div().min_w_0().flex_1().child(line(None, r.title.clone(), true, on))))
                        .when(!r.sub.is_empty(), |d| d.child(div().pl(theme::z(24.)).child(line(None, r.sub.clone(), false, on)))),
                )
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.map_pick = Some(key.clone());
                    cx.notify();
                })),
            );
            field = field.child(node(format!("map-where-{i}"), cols[2], y, on, None, v_flex().child(line(None, r.place.clone(), true, on))));
            if let Some(res) = &r.result {
                field = field.child(node(format!("map-result-{i}"), cols[3], y, on, None, v_flex().child(line(Some(res.icon), res.label.clone(), true, on))));
            }
        }
        if runs.is_empty() {
            field = field.child(div().absolute().top(theme::z(TOP)).left_0().set(Type::Body).text_color(p.secondary).child("Nothing ran today."));
        }

        let canvas_col = v_flex()
            .id("map")
            .test_support()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(beside, |d| d.h_full())
            .when(!beside, |d| d.w_full())
            .overflow_y_scroll()
            .px(theme::z(40.))
            .pt(theme::z(28.))
            .pb(theme::z(32.))
            .gap(theme::z(16.))
            .child(self.page_head("Map").child(div().set(Type::Subheadline).text_color(p.secondary).child("Today")))
            .child(field);
        let page = if beside { h_flex().items_start() } else { v_flex() };
        page.relative().size_full().child(super::stage::width_of(self.map_w.clone())).child(canvas_col).children(chosen.map(|r| self.map_inspector(r, beside, cx))).into_any_element()
    }

    fn map_inspector(&self, r: &Run, beside: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette.get();
        let mut col = v_flex().id("map-inspector").test_support().flex_shrink_0().overflow_y_scroll().border_color(p.separator).gap(theme::z(12.));
        col = if beside { col.w(theme::z(SIDE_W)).h_full().border_l_1().px(theme::z(22.)).pt(theme::z(28.)).pb(theme::z(22.)) } else { col.w_full().max_h(relative(0.45)).border_t_1().px(theme::z(40.)).py(theme::z(16.)) };
        let mut more = h_flex().flex_wrap().gap(theme::z(8.)).items_center();
        col = col.child(div().set(Type::Title).text_color(p.label).child(r.title.clone()));
        let mut hops = vec![Hop { icon: r.origin.icon, label: r.origin.label.clone() }];
        hops.push(Hop { icon: if self.on_host() { "server" } else { "laptop" }, label: self.host_label() });
        col = col.child(self.trail(hops));
        if let Some(t) = r.task {
            let id = t.id.clone();
            col = col.when(!r.sub.is_empty(), |d| d.child(div().set(Type::Body).text_color(p.label).child(r.sub.clone())));
            if let Some(answers) = self.stage_answers(t, 0, false, true, cx) {
                col = col.child(answers);
            }
            more = more.child(
                theme::button(&p, "map-open", "Open task", None, theme::ButtonKind::Secondary)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_pick_now(Some(id.clone()));
                        cx.notify();
                    }))
                    .test_support(),
            );
        } else if let Some(s) = r.session {
            let (sid, yes, no) = (s.id, s.id, s.id);
            col = col.child(div().set(if s.asking.is_some() { Type::Code } else { Type::Body }).text_color(p.label).child(r.sub.clone()));
            if s.asking.is_some() {
                col = col.child(
                    h_flex()
                        .gap(theme::z(8.))
                        .child(theme::button(&p, "map-deny", "Deny", None, theme::ButtonKind::Secondary).on_click(cx.listener(move |this, _, _, cx| this.map_answer(no, false, cx))).test_support())
                        .child(theme::button(&p, "map-allow", "Allow", None, theme::ButtonKind::Primary).on_click(cx.listener(move |this, _, _, cx| this.map_answer(yes, true, cx))).test_support()),
                );
            }
            if let Some(link) = s.origin.as_ref().and_then(|o| o.link.clone()) {
                more = more.child(theme::button(&p, "map-origin-link", "Open in Slack", Some("arrow-up-right"), theme::ButtonKind::Secondary).on_click(move |_, _, cx| super::open_url(cx, &link)).test_support());
            }
            more = more.child(
                theme::button(&p, "map-open", "Open chat", None, theme::ButtonKind::Secondary)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_key("app.view", serde_json::json!({"view": "chats"}), window, cx);
                        this.run_key("session.open", serde_json::json!({"session": sid.to_string()}), window, cx);
                    }))
                    .test_support(),
            );
        }
        col.child(more).into_any_element()
    }

    fn map_answer(&mut self, session: SessionId, allow: bool, cx: &mut Context<Self>) {
        let Some(request_id) = self.model.summary(session).and_then(|s| s.asking.clone()) else { return };
        let decision = if allow { PermissionDecision::Allow { updated_input: None } } else { PermissionDecision::Deny { message: String::new() } };
        self.cmd(Cmd::Answer { session, request_id, decision });
        cx.notify();
    }
}
