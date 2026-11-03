//! Remembers how long each kind of subagent has taken, to estimate how long a
//! running one has left.
//!
//! Neither agent says how long a subagent will take, but subagents of one kind
//! — Claude Code's `Explore`, say — take similar times for the same user. The
//! estimate is the median of the latest runs of that kind, which a single run
//! that hung does not drag far.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// How many runs of each kind are kept.
const RUNS_KEPT: usize = 20;

static RUNS: LazyLock<Mutex<Option<HashMap<String, VecDeque<u64>>>>> =
    LazyLock::new(|| Mutex::new(None));

fn store_path() -> PathBuf {
    warp_core::paths::data_dir().join("subagent_durations.json")
}

fn read_file() -> HashMap<String, VecDeque<u64>> {
    std::fs::read_to_string(store_path())
        .ok()
        .and_then(|contents| serde_json::from_str(&contents).ok())
        .unwrap_or_default()
}

/// Records that a subagent of `kind` ran for `duration`.
pub(crate) fn record(kind: &str, duration: Duration) {
    let mut cached = RUNS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let runs = cached.get_or_insert_with(read_file);
    let kept = runs.entry(kind.to_owned()).or_default();
    kept.push_back(duration.as_millis() as u64);
    while kept.len() > RUNS_KEPT {
        kept.pop_front();
    }
    match serde_json::to_string(runs) {
        Ok(contents) => {
            if let Err(error) = std::fs::write(store_path(), contents) {
                log::warn!("could not save subagent durations: {error}");
            }
        }
        Err(error) => log::warn!("could not encode subagent durations: {error}"),
    }
}

/// How long a subagent of `kind` usually takes, once one has finished.
pub(crate) fn estimate(kind: &str) -> Option<Duration> {
    let mut cached = RUNS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let runs = cached.get_or_insert_with(read_file).get(kind)?;
    let mut sorted: Vec<u64> = runs.iter().copied().collect();
    sorted.sort_unstable();
    sorted.get(sorted.len() / 2).map(|ms| Duration::from_millis(*ms))
}
