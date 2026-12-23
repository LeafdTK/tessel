use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

const EVERY: Duration = Duration::from_secs(1);
const AFTER: Duration = Duration::from_secs(3);
const AGENT_KB: u64 = 600 * 1024;
const OURS: [&str; 5] = ["tesseld", "tesselctl", "sandbox-init", "claude", "sshd"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub free: u64,
    pub swap: u64,
    pub swap_free: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub name: String,
    pub kb: u64,
}

pub fn memory(text: &str) -> Memory {
    let of = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse().ok()).unwrap_or(0);
    Memory { total: of("MemTotal"), free: of("MemAvailable"), swap: of("SwapTotal"), swap_free: of("SwapFree") }
}

pub fn held(status: &str) -> u64 {
    ["VmRSS:", "VmSwap:"].iter().filter_map(|k| status.lines().find_map(|l| l.strip_prefix(k)?.split_whitespace().next()?.parse::<u64>().ok())).sum()
}

pub fn short(m: Memory) -> bool {
    m.total > 0 && m.free * 10 < m.total && m.swap_free * 2 <= m.swap
}

pub fn fits(m: Memory, starting: usize) -> bool {
    m.total == 0 || m.free > m.total / 5 + starting as u64 * AGENT_KB
}

pub fn room(starting: usize) -> bool {
    read("/proc/meminfo").is_none_or(|t| fits(memory(&t), starting))
}

pub fn runaway(m: Memory, procs: Vec<Proc>) -> Option<Proc> {
    if !short(m) {
        return None;
    }
    procs.into_iter().filter(|p| p.pid > 1 && !OURS.contains(&p.name.as_str())).max_by_key(|p| p.kb).filter(|p| p.kb * 4 >= m.total)
}

pub fn said(p: &Proc) -> String {
    format!("stopped {} at {:.1} GB: it was about to use up this computer's memory", p.name, p.kb as f64 / 1_048_576.)
}

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn procs() -> Vec<Proc> {
    let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
    dir.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter_map(|pid| Some(Proc { pid, name: read(&format!("/proc/{pid}/comm"))?.trim().to_owned(), kb: held(&read(&format!("/proc/{pid}/status"))?) }))
        .collect()
}

pub fn watch(hub: UnboundedSender<crate::hub::HubMsg>) {
    if !cfg!(target_os = "linux") {
        return;
    }
    let _ = std::thread::Builder::new().name("guard".into()).spawn(move || {
        while !hub.is_closed() {
            std::thread::sleep(EVERY);
            let m = read("/proc/meminfo").map(|t| memory(&t)).unwrap_or_default();
            if !short(m) {
                continue;
            }
            let Some(p) = runaway(m, procs()) else { continue };
            unsafe { libc::kill(p.pid, libc::SIGKILL) };
            let text = said(&p);
            eprintln!("tesseld: {text}");
            let _ = hub.send(crate::hub::HubMsg::Guarded { text });
            std::thread::sleep(AFTER);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_048_576;

    fn p(pid: i32, name: &str, gb: u64) -> Proc {
        Proc { pid, name: name.into(), kb: gb * GB }
    }

    #[test]
    fn a_runaway_is_stopped_before_the_machine_is_out_of_memory() {
        let roomy = Memory { total: 8 * GB, free: 2 * GB, swap: 12 * GB, swap_free: 12 * GB };
        let swapping = Memory { free: GB / 2, swap_free: 7 * GB, ..roomy };
        let gone = Memory { free: GB / 2, swap_free: 4 * GB, ..roomy };
        let all = || vec![p(1, "sandbox-init", 9), p(782, "claude", 6), p(734, "tesseld", 5), p(32556, "python3", 16), p(900, "rustc", 2)];
        assert_eq!(runaway(roomy, all()), None);
        assert_eq!(runaway(swapping, all()), None, "a big build may lean on swap");
        assert_eq!(runaway(gone, all()).map(|p| p.pid), Some(32556));
        assert_eq!(runaway(gone, vec![p(782, "claude", 6), p(900, "ld", 1)]), None, "small ones aren't to blame, and tessel's own are never stopped");
        assert_eq!(runaway(Memory { swap: 0, swap_free: 0, ..gone }, all()).map(|p| p.pid), Some(32556), "without swap, low memory is enough");
        assert_eq!(runaway(Memory::default(), all()), None, "unreadable is not short");
    }

    #[test]
    fn work_waits_while_there_is_no_room_for_another_agent() {
        let m = |free: u64| Memory { total: 4 * GB, free, swap: 0, swap_free: 0 };
        assert!(fits(m(2 * GB), 2) && !fits(m(2 * GB), 4), "the ones just started count before they show");
        assert!(!fits(m(GB / 2), 0));
        assert!(fits(Memory::default(), 9), "a machine that can't say has room");
    }

    #[test]
    fn memory_is_read_from_what_the_kernel_says() {
        let m = memory("MemTotal:        8604672 kB\nMemFree:          114688 kB\nMemAvailable:     481280 kB\nSwapTotal:      12582908 kB\nSwapFree:        3809280 kB\n");
        assert_eq!(m, Memory { total: 8_604_672, free: 481_280, swap: 12_582_908, swap_free: 3_809_280 });
        assert!(short(m), "what the machine said the minute before it froze");
        assert_eq!(held("Name:\tpython3\nVmRSS:\t 7504912 kB\nVmSwap:\t 8388608 kB\n"), 15_893_520);
        assert_eq!(said(&Proc { pid: 7, name: "python3".into(), kb: 15_893_520 }), "stopped python3 at 15.2 GB: it was about to use up this computer's memory");
    }
}
