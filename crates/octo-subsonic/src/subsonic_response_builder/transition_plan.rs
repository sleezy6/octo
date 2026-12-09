//! getTransitionPlan (octoTransitionPlans, this fork): AudioMuse-AI's Smart Fade plan for one
//! library song mixing into the next, or that there is none (yet). Always JSON.

use serde_json::{Map, Value, json};

use super::{
    SUBSONIC_VERSION, SubsonicReply, SubsonicResponseBuilder, merge_extensions_json, merge_extensions_xml,
};

/// octoTransitionPlans: getTransitionPlan, a server-made plan for mixing one song into the next.
/// Listed while AudioMuse-AI's fades are set up.
pub const TRANSITION_PLANS_EXTENSION: &str = "octoTransitionPlans";
pub const TRANSITION_PLANS_EXTENSION_VERSION: i32 = 1;

/// Where a ready plan came from, for a client that reads more than one kind.
pub const AUDIO_MUSE_SOURCE: &str = "audiomuse";

/// A getOpenSubsonicExtensions answer with [`TRANSITION_PLANS_EXTENSION`] added when `offered`.
/// A failed or unreadable answer goes out as it came.
pub fn with_transition_plans_extension(reply: SubsonicReply, format: &str, offered: bool) -> SubsonicReply {
    if !offered {
        return reply;
    }
    const OWN: &[(&str, &[i32])] = &[(TRANSITION_PLANS_EXTENSION, &[TRANSITION_PLANS_EXTENSION_VERSION])];
    let merged = if format.eq_ignore_ascii_case("json") {
        merge_extensions_json(&reply.body, OWN)
    } else {
        merge_extensions_xml(&reply.body, OWN)
    };
    match merged {
        Some(text) => SubsonicReply {
            body: text.into_bytes(),
            ..reply
        },
        None => reply,
    }
}

impl SubsonicResponseBuilder {
    /// `transitionPlan` holds the two ids asked for and `ready`. When ready, `source` says who
    /// made the plan and `plan` is the plan as AudioMuse-AI wrote it. When not, `pending` says
    /// whether it is being worked out (ask again before the blend) or there is none (blend your
    /// own way).
    pub fn create_transition_plan_response(
        &self,
        from: &str,
        to: &str,
        plan: Option<&Value>,
        pending: bool,
    ) -> SubsonicReply {
        let mut answer = Map::new();
        answer.insert("from".into(), json!(from));
        answer.insert("to".into(), json!(to));
        match plan {
            Some(plan) => {
                answer.insert("ready".into(), json!(true));
                answer.insert("source".into(), json!(AUDIO_MUSE_SOURCE));
                answer.insert("plan".into(), plan.clone());
            }
            None => {
                answer.insert("ready".into(), json!(false));
                answer.insert("pending".into(), json!(pending));
            }
        }
        self.create_json_response(json!({
            "status": "ok",
            "version": SUBSONIC_VERSION,
            "type": "octo",
            "openSubsonic": true,
            "transitionPlan": Value::Object(answer),
        }))
    }
}
