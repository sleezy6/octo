use std::sync::Arc;
use std::time::Duration;

use octo_core::settings::{AppSettings, AudioMuseSettings, SettingsStore};
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

/// A plan as AudioMuse-AI's transition call answers one (its fields, shortened curves).
fn a_plan() -> Value {
    json!({
        "type": "beat_mix", "start": 201.5, "duration": 8.0, "middle": 4.0, "step": 0.5,
        "filters": {"high_hz": 6000.0, "mid_hz": 1000.0, "mid_q": 0.7, "bass_hz": 200.0},
        "from": {"gain": 0.9, "speed": [1.0, 1.01], "volume": [1.0, 0.0], "high_db": [0.0, -40.0], "mid_db": [0.0, -12.0], "bass_db": [0.0, -40.0]},
        "to": {"gain": 1.1, "speed": [0.99, 1.0], "volume": [0.0, 1.0], "high_db": [-40.0, 0.0], "mid_db": [-12.0, 0.0], "bass_db": [-40.0, 0.0],
               "start": 12.25, "highpass_hz": null, "continue_from": 20.25},
        "tempo_from": 124.0, "tempo_to": 122.0, "confidence": "high"
    })
}

fn settings_for(server: &MockServer, fades: bool) -> Arc<SettingsStore> {
    Arc::new(SettingsStore::for_tests(AppSettings {
        audio_muse: AudioMuseSettings {
            url: format!("{}/", server.uri()),
            api_token: "secret-token".into(),
            fades,
        },
        ..Default::default()
    }))
}

async fn points(server: &MockServer, out: Value, entry: Value) {
    Mock::given(method("POST"))
        .and(path("/api/recording_search/smart_fade"))
        .and(header("authorization", "Bearer secret-token"))
        .and(body_json(json!({"item_ids": ["a", "b"], "keep_order": true})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "count": 2,
            "results": [
                {"item_id": "a", "fade_in_seconds": 0.0, "fade_out_seconds": out, "duration_seconds": 240.0},
                {"item_id": "b", "fade_in_seconds": entry, "fade_out_seconds": 180.0, "duration_seconds": 200.0}
            ]
        })))
        .mount(server)
        .await;
}

/// Asks until the answer is no longer pending.
async fn settled(fades: &AudioMuseFades, from: &str, to: &str) -> PlanLookup {
    for _ in 0..200 {
        match fades.plan(from, to) {
            PlanLookup::Pending => tokio::time::sleep(Duration::from_millis(20)).await,
            other => return other,
        }
    }
    panic!("the ask never finished");
}

#[tokio::test]
async fn the_first_ask_is_pending_and_the_next_has_audio_muses_plan() {
    let server = MockServer::start().await;
    points(&server, json!(201.5), json!(12.25)).await;
    Mock::given(method("GET"))
        .and(path("/api/recording_search/transition"))
        .and(header("authorization", "Bearer secret-token"))
        .and(query_param("from_id", "a"))
        .and(query_param("to_id", "b"))
        .and(query_param("out", "201.5"))
        .and(query_param("in", "12.25"))
        .respond_with(ResponseTemplate::new(200).set_body_json(a_plan()))
        .expect(1)
        .mount(&server)
        .await;
    let fades = AudioMuseFades::new(settings_for(&server, true));
    assert!(fades.offered());

    assert_eq!(fades.plan("a", "b"), PlanLookup::Pending);
    assert_eq!(
        fades.plan("a", "b"),
        PlanLookup::Pending,
        "a second ask joins the first"
    );
    let PlanLookup::Ready(plan) = settled(&fades, "a", "b").await else {
        panic!("a plan");
    };
    assert_eq!(*plan, a_plan());
    assert_eq!(
        fades.plan(" a ", "b"),
        PlanLookup::Ready(plan),
        "kept, the ids trimmed"
    );
}

#[tokio::test]
async fn nothing_is_asked_while_fades_are_off_or_for_one_song() {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let off = AudioMuseFades::new(settings_for(&server, false));
    assert!(!off.offered());
    assert_eq!(off.plan("a", "b"), PlanLookup::None);
    let on = AudioMuseFades::new(settings_for(&server, true));
    assert_eq!(on.plan("a", "a"), PlanLookup::None);
    assert_eq!(on.plan("", "b"), PlanLookup::None);
}

#[tokio::test]
async fn a_song_without_a_fingerprint_has_no_plan_and_no_transition_is_asked() {
    let server = MockServer::start().await;
    points(&server, Value::Null, Value::Null).await;
    Mock::given(path("/api/recording_search/transition"))
        .respond_with(ResponseTemplate::new(200).set_body_json(a_plan()))
        .expect(0)
        .mount(&server)
        .await;
    let fades = AudioMuseFades::new(settings_for(&server, true));
    fades.plan("a", "b");
    assert_eq!(settled(&fades, "a", "b").await, PlanLookup::None);
}

#[tokio::test]
async fn no_room_to_mix_is_no_plan_and_a_failure_waits_before_another_ask() {
    let server = MockServer::start().await;
    points(&server, json!(201.5), json!(12.25)).await;
    Mock::given(path("/api/recording_search/transition"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "no room"})))
        .expect(1)
        .mount(&server)
        .await;
    let fades = AudioMuseFades::new(settings_for(&server, true));
    fades.plan("a", "b");
    assert_eq!(settled(&fades, "a", "b").await, PlanLookup::None);
    assert_eq!(
        fades.plan("a", "b"),
        PlanLookup::None,
        "kept as none, not asked again"
    );

    let down = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&down)
        .await;
    let fades = AudioMuseFades::new(settings_for(&down, true));
    fades.plan("a", "b");
    assert_eq!(settled(&fades, "a", "b").await, PlanLookup::None);
    assert_eq!(
        fades.plan("a", "b"),
        PlanLookup::None,
        "not asked again right away"
    );
}

#[tokio::test]
async fn an_answer_that_is_not_a_plan_is_not_handed_out() {
    let server = MockServer::start().await;
    points(&server, json!(201.5), json!(12.25)).await;
    Mock::given(path("/api/recording_search/transition"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"type": "crossfade"})))
        .mount(&server)
        .await;
    let fades = AudioMuseFades::new(settings_for(&server, true));
    fades.plan("a", "b");
    assert_eq!(settled(&fades, "a", "b").await, PlanLookup::None);
}

#[tokio::test]
async fn another_address_forgets_the_pairs_kept() {
    let first = MockServer::start().await;
    points(&first, json!(201.5), json!(12.25)).await;
    Mock::given(path("/api/recording_search/transition"))
        .respond_with(ResponseTemplate::new(200).set_body_json(a_plan()))
        .mount(&first)
        .await;
    let store = settings_for(&first, true);
    let fades = AudioMuseFades::new(Arc::clone(&store));
    fades.plan("a", "b");
    assert!(matches!(settled(&fades, "a", "b").await, PlanLookup::Ready(_)));

    let second = MockServer::start().await;
    let mut moved = (*store.current()).clone();
    moved.audio_muse.url = second.uri();
    store.set(moved);
    assert_eq!(
        fades.plan("a", "b"),
        PlanLookup::Pending,
        "asked of the new address"
    );
}

#[test]
fn a_plan_needs_its_type_timing_and_both_volume_curves() {
    assert!(is_plan(&a_plan()));
    for field in ["type", "start", "duration", "step"] {
        let mut plan = a_plan();
        plan.as_object_mut().expect("an object").remove(field);
        assert!(!is_plan(&plan), "{field}");
    }
    let mut no_curve = a_plan();
    no_curve["to"]["volume"] = json!([]);
    assert!(!is_plan(&no_curve));
    let mut no_step = a_plan();
    no_step["step"] = json!(0.0);
    assert!(!is_plan(&no_step));
}
