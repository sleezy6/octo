//! AudioMuse-AI's Smart Fade plans for the Octo apps (this fork). AudioMuse-AI, which the person
//! runs themselves, works out how one library song mixes into the next: where the first ends,
//! where the second comes in, and curves of speed, volume and EQ for both. Octo asks for a pair's
//! plan when an app first asks (getTransitionPlan), keeps it, and hands it out as AudioMuse wrote
//! it; the app plays it, or blends from octo-sonic's profiles while there is none.
//!
//! A plan takes AudioMuse-AI seconds (it fetches both songs and reads them), so the first ask
//! answers "pending" and starts the work in the background; the app asks again before the blend.
//! A pair AudioMuse-AI has no plan for (a song it never fingerprinted, two songs with no room to
//! mix) is remembered as having none; a pair whose ask failed is tried again after a while.
//!
//! AudioMuse-AI's calls, as its own OpenAPI text describes them (Authorization: Bearer token):
//! `POST /api/recording_search/smart_fade` with `{"item_ids": [from, to], "keep_order": true}`
//! answers each song's `fade_in_seconds` and `fade_out_seconds`; `GET
//! /api/recording_search/transition?from_id=&to_id=&out=&in=` answers the plan.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use octo_core::settings::SettingsStore;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use tracing::{debug, warn};

use super::http_client_factory;

/// How long a plan, or the word that a pair has none, is kept. AudioMuse-AI's plans change as it
/// is updated and as songs are read again, so they are asked for anew now and then.
const KEPT_FOR: Duration = Duration::from_secs(6 * 60 * 60);
/// How long a pair whose ask failed (AudioMuse-AI down, slow or refusing) waits before another.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
/// An ask still running after this long is taken as lost, and the next ask starts another.
const ASK_LOST_AFTER: Duration = Duration::from_secs(150);
/// How long one call to AudioMuse-AI may take: a plan fetches and reads two songs.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Asks running at once: each makes AudioMuse-AI fetch and read two whole songs.
const ASKS_AT_ONCE: usize = 2;
/// The most pairs kept; past it the oldest go first.
const MOST_KEPT: usize = 512;

/// What is known of a pair's plan.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanLookup {
    /// AudioMuse-AI's plan, as it wrote it.
    Ready(Arc<Value>),
    /// Being asked for; ask again shortly.
    Pending,
    /// No plan: fades are off, a song is not in the library, AudioMuse-AI has none for the pair,
    /// or the last ask failed. The app blends its own way.
    None,
}

#[derive(Debug, Clone)]
enum Kept {
    Asking(Instant),
    Plan(Arc<Value>, Instant),
    NoPlan(Instant),
    Failed(Instant),
}

/// AudioMuse-AI's Smart Fade plans, per song pair. Settings are read on every ask.
pub struct AudioMuseFades {
    settings: Arc<SettingsStore>,
    http: reqwest::Client,
    kept: Arc<Mutex<KeptPairs>>,
    gate: Arc<Semaphore>,
}

/// The pairs kept, and the server they were asked of: another address or token forgets them.
#[derive(Default)]
struct KeptPairs {
    server: String,
    pairs: HashMap<(String, String), Kept>,
}

/// What one ask came to.
enum Asked {
    Plan(Value),
    NoPlan(&'static str),
    Failed(String),
}

impl AudioMuseFades {
    pub fn new(settings: Arc<SettingsStore>) -> AudioMuseFades {
        AudioMuseFades {
            settings,
            http: http_client_factory::builder()
                .timeout(CALL_TIMEOUT)
                .build()
                .expect("the AudioMuse-AI client builds"),
            kept: Arc::new(Mutex::new(KeptPairs::default())),
            gate: Arc::new(Semaphore::new(ASKS_AT_ONCE)),
        }
    }

    /// Fades are on, with an address and a token: the Octo apps are offered plans.
    pub fn offered(&self) -> bool {
        self.settings.current().audio_muse.fades_ready()
    }

    /// The plan for `from` mixing into `to` (two ids of library songs, as Navidrome has them),
    /// starting the ask when none is kept or running.
    pub fn plan(&self, from: &str, to: &str) -> PlanLookup {
        let settings = self.settings.current();
        let audio_muse = &settings.audio_muse;
        let (from, to) = (from.trim(), to.trim());
        if !audio_muse.fades_ready() || from.is_empty() || to.is_empty() || from == to {
            return PlanLookup::None;
        }
        let server = format!("{}\n{}", audio_muse.effective_url(), audio_muse.api_token.trim());
        let key = (from.to_string(), to.to_string());
        let now = Instant::now();
        {
            let mut kept = self.kept.lock();
            if kept.server != server {
                kept.server = server.clone();
                kept.pairs.clear();
            }
            match kept.pairs.get(&key) {
                Some(Kept::Plan(plan, at)) if now < *at + KEPT_FOR => {
                    return PlanLookup::Ready(Arc::clone(plan));
                }
                Some(Kept::NoPlan(at)) if now < *at + KEPT_FOR => return PlanLookup::None,
                Some(Kept::Failed(at)) if now < *at + RETRY_AFTER => return PlanLookup::None,
                Some(Kept::Asking(at)) if now < *at + ASK_LOST_AFTER => return PlanLookup::Pending,
                _ => {}
            }
            if kept.pairs.len() >= MOST_KEPT {
                forget_oldest(&mut kept.pairs);
            }
            kept.pairs.insert(key.clone(), Kept::Asking(now));
        }
        let (http, kept, gate) = (self.http.clone(), Arc::clone(&self.kept), Arc::clone(&self.gate));
        let (url, token) = (
            audio_muse.effective_url(),
            audio_muse.api_token.trim().to_string(),
        );
        tokio::spawn(async move {
            let _permit = gate.acquire_owned().await.ok();
            let asked = ask(&http, &url, &token, &key.0, &key.1).await;
            let at = Instant::now();
            let entry = match asked {
                Asked::Plan(plan) => Kept::Plan(Arc::new(plan), at),
                Asked::NoPlan(why) => {
                    debug!(
                        "AudioMuse-AI has no smart fade from {} into {}: {why}",
                        key.0, key.1
                    );
                    Kept::NoPlan(at)
                }
                Asked::Failed(why) => {
                    warn!(
                        "AudioMuse-AI's smart fade from {} into {} could not be read: {why}",
                        key.0, key.1
                    );
                    Kept::Failed(at)
                }
            };
            let mut kept = kept.lock();
            // A settings change while asking forgot the pairs: this answer is the old server's.
            if kept.server == server {
                kept.pairs.insert(key, entry);
            }
        });
        PlanLookup::Pending
    }
}

/// Drops the pair kept longest.
fn forget_oldest(pairs: &mut HashMap<(String, String), Kept>) {
    let since = |kept: &Kept| match kept {
        Kept::Asking(at) | Kept::Plan(_, at) | Kept::NoPlan(at) | Kept::Failed(at) => *at,
    };
    if let Some(oldest) = pairs
        .iter()
        .min_by_key(|(_, kept)| since(kept))
        .map(|(key, _)| key.clone())
    {
        pairs.remove(&oldest);
    }
}

/// The two calls for one pair: where each song ends and starts, then the plan between them.
async fn ask(http: &reqwest::Client, url: &str, token: &str, from: &str, to: &str) -> Asked {
    let points = http
        .post(format!("{url}/api/recording_search/smart_fade"))
        .bearer_auth(token)
        .json(&json!({ "item_ids": [from, to], "keep_order": true }))
        .send()
        .await;
    let points = match read(points).await {
        Ok(body) => body,
        Err(failed) => return failed,
    };
    let results = points.get("results").and_then(Value::as_array);
    let seconds = |index: usize, field: &str| {
        results
            .and_then(|results| results.get(index))
            .and_then(|song| song.get(field))
            .and_then(Value::as_f64)
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
    };
    let (Some(out), Some(entry)) = (seconds(0, "fade_out_seconds"), seconds(1, "fade_in_seconds")) else {
        return Asked::NoPlan("a song without a neural fingerprint");
    };
    let plan = http
        .get(format!("{url}/api/recording_search/transition"))
        .bearer_auth(token)
        .query(&[
            ("from_id", from.to_string()),
            ("to_id", to.to_string()),
            ("out", out.to_string()),
            ("in", entry.to_string()),
        ])
        .send()
        .await;
    match read(plan).await {
        Ok(plan) if is_plan(&plan) => Asked::Plan(plan),
        Ok(_) => Asked::Failed("its answer is not a transition plan this version of Octo reads".into()),
        // AudioMuse-AI answers 400 for two songs with no audible room to mix at these points.
        Err(Asked::Failed(why)) if why.starts_with("status 400") => Asked::NoPlan("no room to mix these two"),
        Err(failed) => failed,
    }
}

/// The JSON body of a call that answered 200; anything else as a failed ask.
async fn read(sent: reqwest::Result<reqwest::Response>) -> Result<Value, Asked> {
    let response = sent.map_err(|e| Asked::Failed(format!("no answer: {e}")))?;
    let status = response.status();
    if status.as_u16() == 503 {
        return Err(Asked::Failed("Search by Recording is off in AudioMuse-AI".into()));
    }
    if !status.is_success() {
        return Err(Asked::Failed(format!("status {}", status.as_u16())));
    }
    response
        .json::<Value>()
        .await
        .map_err(|e| Asked::Failed(format!("an answer that is not JSON: {e}")))
}

/// Whether an answer has what a player needs to play it: the type, where it starts, how long it
/// runs, the step between points, and each song's volume curve.
pub fn is_plan(plan: &Value) -> bool {
    let number = |field: &str| {
        plan.get(field)
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite)
    };
    let curve = |song: &str| {
        plan.get(song)
            .and_then(|song| song.get("volume"))
            .and_then(Value::as_array)
            .is_some_and(|points| !points.is_empty())
    };
    plan.get("type").and_then(Value::as_str).is_some()
        && number("start")
        && number("duration")
        && plan
            .get("step")
            .and_then(Value::as_f64)
            .is_some_and(|step| step > 0.0)
        && curve("from")
        && curve("to")
}

#[cfg(test)]
mod tests;
