use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    pub landed: u32,
    pub review: u32,
    pub working: u32,
    pub ready: u32,
    pub dropped: u32,
    pub cost_per_landed: f64,
    pub waste: f64,
    pub escaped: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lenses: Vec<Graded>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spend: Vec<(u64, f64)>,
    #[serde(default)]
    pub tokens_today: crate::TurnUsage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub week_today: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<Machine>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub cpus: u32,
    pub load: f64,
    pub disk_free: u64,
    pub disk_total: u64,
    pub agents: u32,
}

impl Machine {
    pub fn tight(&self) -> bool {
        tight(self.disk_free, self.disk_total)
    }
}

pub fn tight(disk_free: u64, disk_total: u64) -> bool {
    disk_total > 0 && disk_free < (disk_total / 20).min(3_000_000_000)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Graded {
    pub lens: String,
    pub found: u32,
    pub refuted: u32,
    pub fixed: u32,
    pub ignored: u32,
}
