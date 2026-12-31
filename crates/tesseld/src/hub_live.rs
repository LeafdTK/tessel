use super::*;
use tessel_proto::proof::Proof;
use tessel_proto::task::{CheckState, Live, LiveCheck, Task, TaskState};

const FINAL_REVIEW: &str = "Final review";

fn at_work(t: &Task) -> bool {
    matches!(t.state, TaskState::Running | TaskState::Proving | TaskState::Landing | TaskState::Checking)
}

fn named(command: &str, state: CheckState) -> LiveCheck {
    LiveCheck { command: command.to_owned(), state, ..Default::default() }
}

fn at_step(said: &str) -> LiveCheck {
    LiveCheck { rule: Some(said.to_owned()), ..named(said, CheckState::Running) }
}

pub(super) fn checks_of(p: &Proof) -> Vec<LiveCheck> {
    let done = p.verify.iter().filter(|v| v.not_needed().is_none()).map(|v| LiveCheck { rule: v.rule.clone(), took_ms: Some(v.ms), ..named(&v.command, if v.ok { CheckState::Passed } else { CheckState::Failed }) });
    let step = Some(p.stage.as_str()).filter(|s| !s.is_empty() && p.going.is_empty() && !p.verdict.done()).map(at_step);
    done.chain(p.going.iter().map(|c| named(c, CheckState::Running))).chain(step).chain(p.next.iter().map(|c| named(c, CheckState::Next))).collect()
}

fn since(checks: &mut [LiveCheck], before: &[LiveCheck], now: Millis) {
    for c in checks.iter_mut().filter(|c| c.state == CheckState::Running && c.since_ms.is_none()) {
        c.since_ms = before.iter().find(|b| b.state == CheckState::Running && b.command == c.command).and_then(|b| b.since_ms).or(Some(now));
    }
}

impl Hub {
    fn live_of(&self, t: &Task, now: Millis) -> Option<Live> {
        let live = self.sessions.get(&t.session.filter(|_| at_work(t))?)?;
        let said = tessel_proto::look::said(live.state.items(), 1).pop().unwrap_or_default();
        let mut checks = match t.state {
            TaskState::Proving if t.notes.last().is_some_and(|n| n.text == tasks::IN_REVIEW) => vec![at_step(FINAL_REVIEW)],
            TaskState::Proving => live.state.proof.as_ref().filter(|p| !p.verdict.done()).map(checks_of).unwrap_or_default(),
            TaskState::Running => t.session.and_then(|s| self.tries.get(&s)).filter(|t| !*t.done.borrow()).map(|t| t.commands.iter().map(|c| named(c, CheckState::Running)).collect()).unwrap_or_default(),
            _ => Vec::new(),
        };
        since(&mut checks, t.live.as_ref().map_or(&[], |l| &l.checks), now);
        Some(Live { says: said.text, at_ms: said.at_ms, checks }).filter(|l| *l != Live::default())
    }

    pub(super) fn live_tick(&mut self) {
        let now = now_ms();
        let changed: Vec<(String, Option<Live>)> = self
            .tasks
            .values()
            .filter(|t| !self.placed.contains_key(&t.id) && (at_work(t) || t.live.is_some()))
            .map(|t| (t.id.clone(), self.live_of(t, now), &t.live))
            .filter(|(_, new, old)| new != *old)
            .map(|(id, new, _)| (id, new))
            .collect();
        for (id, live) in changed {
            if let Some(t) = self.tasks.get_mut(&id) {
                t.live = live;
            }
            self.live_moved(&id);
        }
    }

    pub(super) fn live_moved(&mut self, id: &str) {
        if let Some(task) = self.tasks.get(id).cloned() {
            self.tell_everyone(Event::TaskUpdated { task });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessel_proto::proof::Verified;

    #[test]
    fn checks_read_in_the_order_they_happen_and_keep_when_they_began() {
        let ran = |command: &str, ok: bool| Verified { command: command.into(), ok, output: String::new(), ms: 40, rule: None };
        let p = Proof { stage: "Running e2e".into(), verify: vec![ran("types", true), ran("lint", false)], going: vec!["e2e".into()], next: vec!["build".into()], ..Default::default() };
        let mut checks = checks_of(&p);
        assert_eq!(checks.iter().map(|c| (c.command.as_str(), c.state)).collect::<Vec<_>>(), [("types", CheckState::Passed), ("lint", CheckState::Failed), ("e2e", CheckState::Running), ("build", CheckState::Next)]);
        since(&mut checks, &[], 100);
        let mut later = checks_of(&p);
        since(&mut later, &checks, 900);
        assert_eq!((later[2].since_ms, later[3].since_ms, later[0].took_ms), (Some(100), None, Some(40)));
        let reading = checks_of(&Proof { stage: "Using it and reviewing it".into(), verify: vec![ran("types", true)], ..Default::default() });
        assert_eq!(reading.last().map(|c| (c.command.as_str(), c.state)), Some(("Using it and reviewing it", CheckState::Running)));
        assert_eq!(checks_of(&Proof { stage: "x".into(), verdict: tessel_proto::proof::Verdict::Proven, ..Default::default() }), []);
    }
}
