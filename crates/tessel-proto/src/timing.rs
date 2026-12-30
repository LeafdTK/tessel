use serde::{Deserialize, Serialize};

use crate::Millis;
use crate::task::{TaskEvent, TaskEventKind, TaskState};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub working_ms: u64,
    pub lost_ms: u64,
    pub queued_ms: u64,
    pub review_ms: u64,
    pub checks_ms: u64,
    #[serde(default)]
    pub proving_ms: u64,
    pub starts: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Together {
    pub wall_ms: u64,
    pub idle_ms: u64,
    pub most: u32,
}

fn stretches(events: &[TaskEvent], now: Millis) -> Vec<(&TaskEvent, u64, u64)> {
    let mut log: Vec<&TaskEvent> = events.iter().collect();
    log.sort_by_key(|e| e.seq);
    log.iter()
        .enumerate()
        .map(|(i, e)| {
            let end = log.get(i + 1).map_or(if e.to.finished() { e.at_ms } else { now }, |n| n.at_ms);
            (*e, e.at_ms, end.max(e.at_ms))
        })
        .collect()
}

pub fn spent(events: &[TaskEvent], now: Millis) -> Spent {
    let mut s = Spent::default();
    let (mut attempt, mut proving) = (0, 0);
    for (e, from, to) in stretches(events, now) {
        if e.kind == TaskEventKind::Dispatched {
            s.starts += 1;
        }
        if e.to == TaskState::Ready {
            s.lost_ms += std::mem::take(&mut attempt);
            proving = 0;
        }
        let ms = to - from;
        match e.to {
            TaskState::Running => attempt += ms,
            TaskState::Proving | TaskState::Landing => {
                attempt += ms;
                proving += ms;
            }
            TaskState::Ready => s.queued_ms += ms,
            TaskState::Review => s.review_ms += ms,
            TaskState::Checking => s.checks_ms += ms,
            TaskState::Draft | TaskState::Planned | TaskState::Landed | TaskState::Dropped | TaskState::Unknown => {}
        }
    }
    s.working_ms = attempt;
    s.proving_ms = proving;
    s
}

pub fn together(tasks: &[Vec<TaskEvent>], now: Millis) -> Together {
    let mut edges: Vec<(u64, i32)> = Vec::new();
    let (mut first, mut last) = (u64::MAX, 0);
    for events in tasks {
        for (e, from, to) in stretches(events, now) {
            first = first.min(from);
            last = last.max(to);
            if e.to.active() && to > from {
                edges.push((from, 1));
                edges.push((to, -1));
            }
        }
    }
    if first > last {
        return Together::default();
    }
    edges.sort_unstable();
    let (mut at, mut busy, mut most, mut idle) = (first, 0, 0, 0);
    for (when, step) in edges {
        if busy == 0 {
            idle += when - at;
        }
        at = when;
        busy += step;
        most = most.max(busy);
    }
    idle += last - at;
    Together { wall_ms: last - first, idle_ms: idle, most: most as u32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(steps: &[(u64, TaskEventKind, TaskState)]) -> Vec<TaskEvent> {
        steps.iter().enumerate().map(|(i, (at, kind, to))| TaskEvent { id: i as i64, task_id: "t1".into(), seq: i as i64, at_ms: *at, kind: *kind, from: None, to: *to, detail: String::new(), cost_usd: None, failure: None }).collect()
    }

    #[test]
    fn work_a_task_had_to_start_over_is_lost_not_worked() {
        use TaskEventKind as K;
        use TaskState::*;
        let events = log(&[(0, K::Filed, Ready), (10, K::Dispatched, Running), (110, K::Watchdog, Review), (120, K::Recovered, Ready), (125, K::Dispatched, Running), (200, K::Proof, Proving), (230, K::Landing, Landing), (235, K::OpenedPr, Checking), (300, K::Merged, Landed)]);
        assert_eq!(spent(&events, 999), Spent { working_ms: 110, lost_ms: 100, queued_ms: 15, review_ms: 10, checks_ms: 65, proving_ms: 35, starts: 2 });
        assert_eq!(together(&[events], 999), Together { wall_ms: 300, idle_ms: 90, most: 1 });
    }

    #[test]
    fn a_task_still_going_counts_up_to_now_and_tasks_overlap() {
        use TaskEventKind as K;
        use TaskState::*;
        let one = log(&[(0, K::Dispatched, Running), (50, K::Landed, Landed)]);
        let two = log(&[(20, K::Dispatched, Running)]);
        assert_eq!(spent(&two, 100).working_ms, 80);
        assert_eq!(together(&[one, two], 100), Together { wall_ms: 100, idle_ms: 0, most: 2 });
        assert_eq!(together(&[], 100), Together::default());
    }
}
