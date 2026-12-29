use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Heavy {
    pub command: String,
    #[serde(default)]
    pub splits: bool,
    #[serde(default)]
    pub loose: bool,
    #[serde(default)]
    pub specs: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChecksAsk {
    pub id: String,
    pub repo: String,
    pub at: String,
    pub sha: String,
    #[serde(default)]
    pub setup: String,
    #[serde(default)]
    pub first: Vec<String>,
    pub heavy: Vec<Heavy>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckRan {
    pub command: String,
    pub ran: bool,
    pub ok: bool,
    pub ms: u64,
    #[serde(default)]
    pub output: String,
}
