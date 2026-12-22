use super::*;
use crate::board;
use tessel_proto::task::{FailureClass, Task, TaskEventKind as Kind, TaskState};

const RELIST: &str = "sent the plan back: ";
const RELISTS: usize = 2;

impl Hub {
    pub(super) fn walks(&self, t: &Task) -> bool {
        t.plan && t.parent.is_none() && board::factory(std::path::Path::new(&t.repo)).decides_itself
    }

    pub(super) fn task_accept(&mut self, id: &str, list: Vec<tessel_proto::task::Accept>) -> Result<Response, RpcError> {
        let bad = |why: String| RpcError::new(ErrorCode::Invalid, why);
        let Some(t) = self.tasks.get(id).cloned() else { return Err(RpcError::new(ErrorCode::NotFound, format!("there's no task {id}"))) };
        let goal = if t.plan { Some(t.clone()) } else { t.parent.as_ref().and_then(|p| self.tasks.get(p)).cloned() };
        let Some(goal) = goal else { return Err(bad(format!("{id} isn't a goal or a step of one"))) };
        if !matches!(goal.state, TaskState::Draft | TaskState::Ready | TaskState::Running | TaskState::Review) {
            return Err(RpcError::new(ErrorCode::Conflict, "the plan is settled: what the goal is checked against can't change now"));
        }
        let list = if t.plan { crate::accept::tidy(list) } else { crate::accept::pick(&goal.accept, &list) }.map_err(bad)?;
        let said = if t.plan {
            format!("its acceptance list has {} items, {} kept back for the final walk", list.len(), list.iter().filter(|a| a.hidden).count())
        } else {
            format!("finishes {}", list.iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join(", "))
        };
        if let Some(task) = self.tasks.get_mut(id) {
            task.accept = list;
        }
        self.record(id, Kind::Edited, said);
        if goal.state == TaskState::Review && self.has_steps(&goal.id) && self.plan_gap(&goal.id).is_none() {
            self.plan_settled(&goal.id, "every item on its list has a step now".into());
        }
        self.task_saved(id);
        Ok(Response::Task { task: self.tasks[id].clone() })
    }

    fn has_steps(&self, id: &str) -> bool {
        self.tasks.values().any(|x| x.parent.as_deref() == Some(id) && x.state != TaskState::Dropped)
    }

    pub(super) fn plan_gap(&self, id: &str) -> Option<String> {
        let t = self.tasks.get(id).filter(|t| self.walks(t))?;
        let steps: Vec<&Task> = self.tasks.values().filter(|x| x.parent.as_deref() == Some(id) && x.state != TaskState::Dropped).collect();
        crate::accept::gap(&t.accept, &steps)
    }

    pub(super) fn unlisted(&self, t: &Task) -> bool {
        t.state == TaskState::Review && t.notes.iter().any(|n| n.by == "tessel" && (n.text.starts_with(RELIST) || n.text.contains("filed no tasks"))) && self.plan_gap(&t.id).is_some()
    }

    pub(super) fn plan_settled(&mut self, id: &str, said: String) {
        if let Some(g) = self.tasks.get_mut(id) {
            g.ask = None;
        }
        let _ = self.advance(id, TaskState::Planned, Kind::Split, said);
        self.task_saved(id);
        self.dispatch();
    }

    pub(super) fn relist(&mut self, id: &str, session: SessionId) -> bool {
        let Some(gap) = self.plan_gap(id) else { return false };
        let Some(t) = self.tasks.get(id).cloned() else { return false };
        let sent = t.notes.iter().filter(|n| n.by == "tessel" && n.text.starts_with(RELIST)).count();
        if sent < RELISTS && self.tell_agent(session, crate::accept::relist_prompt(&gap)) {
            self.note(id, "tessel", format!("{RELIST}{gap}"));
        } else {
            self.hold(id, FailureClass::NoDiff, format!("its plan has no way to tell when it's done: {gap}"));
        }
        self.task_saved(id);
        true
    }
}
