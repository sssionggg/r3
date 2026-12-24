#![forbid(unsafe_code)]

//! An agent that can't run doesn't look ready.

use super::harness::{self, click, info, runtime, says, settle, shows, shows_text};
use crate::protocol::{ProviderHealth, ServerProvider, ServerProviderAuth};

fn provider(status: &str, auth: &str) -> ServerProvider {
    ServerProvider {
        instance_id: "claude-code".to_owned(),
        display_name: Some("Claude Code".to_owned()),
        status: Some(status.to_owned()),
        auth: Some(ServerProviderAuth { status: auth.to_owned(), ..Default::default() }),
        ..Default::default()
    }
}

#[test]
fn health_comes_from_all_the_server_says() {
    use ProviderHealth::*;
    assert_eq!(provider("ready", "authenticated").health(), Ready);
    assert_eq!(ServerProvider::default().health(), Ready, "an older server says nothing");
    assert_eq!(provider("ready", "unauthenticated").health(), SignedOut);
    assert_eq!(provider("error", "unauthenticated").health(), SignedOut);
    assert_eq!(provider("error", "authenticated").health(), Unavailable);
    assert_eq!(provider("warning", "unknown").health(), NeedsAttention);
    assert_eq!(provider("disabled", "unauthenticated").health(), Disabled);

    let missing = |status, auth| ServerProvider {
        installed: Some(false),
        ..provider(status, auth)
    };
    assert_eq!(missing("error", "unknown").health(), NotInstalled);
    assert_eq!(missing("warning", "unknown").health(), Checking, "nobody has looked yet");
    let acp = ServerProvider { driver: "acpRegistry".to_owned(), ..missing("warning", "unknown") };
    assert_eq!(acp.health(), NotInstalled);

    let off = ServerProvider { enabled: Some(false), ..provider("ready", "authenticated") };
    assert_eq!(off.health(), Disabled);
    let gone = ServerProvider {
        availability: Some("unavailable".to_owned()),
        unavailable_reason: Some("No driver for it".to_owned()),
        ..provider("ready", "authenticated")
    };
    assert_eq!(gone.health(), Unavailable);
    assert_eq!(gone.problem().as_deref(), Some("No driver for it"));
}

#[test]
fn one_failed_check_after_a_good_one_warns_about_nothing() {
    let mut flaky = provider("error", "authenticated");
    assert!(flaky.picker_problem().is_some());
    flaky.models_retained = Some(true);
    assert!(flaky.picker_problem().is_none());
    assert!(flaky.problem().is_some(), "Settings still says so");
    let signed_out =
        ServerProvider { models_retained: Some(true), ..provider("error", "unauthenticated") };
    assert!(signed_out.picker_problem().is_some());
}

#[test]
fn settings_calls_only_what_can_run_ready() {
    let rt = harness::runtime(harness::scene("settings-providers-broken"));
    assert!(!shows_text(&rt, "Ready"));
    for label in ["Signed out", "Needs attention", "Unavailable"] {
        assert!(shows_text(&rt, label), "{label}");
    }
    assert!(says(&rt, "claude auth login"), "in the server's own words");
    assert!(says(&rt, "failed its check on the server"), "or in r3's when it gave none");
    let rt = harness::runtime(harness::scene("settings"));
    assert!(shows_text(&rt, "Ready"));
}

#[test]
fn the_model_picker_warns_and_still_lets_the_user_choose() {
    let mut rt = runtime(harness::scene("model-picker-signed-out"));
    assert!(shows(&rt, "model-picker-problem"));
    assert!(shows(&rt, "model-prov-problem/claude-code"));
    assert!(shows(&rt, "composer-model-picker-problem"));
    let label = info(&rt, "composer-model-picker").label.unwrap_or_default();
    assert!(label.contains("Signed out"), "{label}");
    click(&mut rt, "pick-model-1");
    settle(&mut rt);

    let rt = runtime(harness::scene("model-picker"));
    assert!(!shows(&rt, "model-picker-problem"));
    assert!(!shows(&rt, "composer-model-picker-problem"));
}

#[test]
fn a_new_thread_starts_with_an_agent_that_can_run() {
    let mut state = harness::connected();
    let first = state.available_models()[0].1.clone();
    let broken = first.provider_label().to_owned();
    let signed_out = ServerProviderAuth { status: "unauthenticated".to_owned(), ..Default::default() };
    state.providers.iter_mut().find(|p| p.instance_id == broken).unwrap().auth = Some(signed_out);
    let models = state.available_models();
    assert_ne!(models[0].1.provider_label(), broken);
    assert!(models.iter().any(|(_, m)| *m == first), "it is still on offer");
}
