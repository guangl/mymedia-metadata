use super::{Choice, Completion, Decisions, Hit, Model, decision, suggest};
use crate::{
    ai::tests::{Fixture, client, in_child, isolated},
    providers::media::MediaProvider,
};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{
    net::TcpListener,
    sync::Arc,
    time::{Duration, Instant},
};

#[test]
fn decision_cache_reuses_full_entries_and_expires_old_choices() {
    let mut decisions = Decisions::new();
    let key = |n: u16| blake3::hash(&n.to_be_bytes());
    let first = decision(&mut decisions, key(0));
    for n in 1..512 {
        decision(&mut decisions, key(n));
    }
    assert_eq!(decisions.len(), 512);
    assert!(Arc::ptr_eq(&first, &decision(&mut decisions, key(0))));
    decision(&mut decisions, key(512));
    assert_eq!(decisions.len(), 1);
    let old = decision(&mut decisions, key(512));
    decisions.get_mut(&key(512)).unwrap().0 = Instant::now() - Duration::from_secs(301);
    assert!(!Arc::ptr_eq(&old, &decision(&mut decisions, key(512))));
}

fn candidates() -> Vec<(&'static str, Vec<Hit>)> {
    let hit = |id: &str, year: &str| Hit {
        external_id: id.into(),
        title: "Film".into(),
        original: "Original".into(),
        year: year.into(),
        ..Hit::default()
    };
    vec![
        ("other", vec![hit("0", "2023")]),
        ("tmdb", vec![hit("1", "2024")]),
        ("bangumi", vec![hit("2", "2023")]),
        ("tvmaze", vec![hit("3", "")]),
    ]
}

fn assert_loopback() {
    let model = Model::deepseek().unwrap();
    assert_eq!(model.endpoint.host_str(), Some("127.0.0.1"));
    assert_eq!(model.api_key.as_deref(), Some("fixture"));
    assert_eq!(model.model, "deepseek-flash");
}

#[tokio::test]
async fn concurrent_matches_share_evidence_but_respect_library_year_and_provider_order() {
    if !in_child() {
        let fixture = Fixture::chat([
            json!({"index":1,"confident":true}),
            json!({"index":0,"confident":true}),
            json!({"index":2,"confident":true}),
            json!({"index":1,"confident":false}),
            json!({"index":0,"confident":true}),
        ])
        .await;
        fixture.automatic().await;
        let requests = fixture.requests();
        assert_eq!(requests.len(), 5);
        let input: Value =
            serde_json::from_str(requests[0].1["messages"][1]["content"].as_str().unwrap())
                .unwrap();
        assert_eq!(input["kind"], "series");
        assert_eq!(input["year"], 2023);
        assert_eq!(input["candidates"].as_array().unwrap().len(), 3);
        assert_eq!(input["candidates"][1]["provider"], "bangumi");
        assert_eq!(input["candidates"][1]["aliases"], json!(["Original"]));
        return;
    }
    assert_loopback();
    let client = client();
    let request = || suggest(&client, "a", "Film", "2023", false, candidates());
    let (a, b) = tokio::join!(request(), request());
    for result in [a, b] {
        assert!(matches!(result,Some(Choice::Match(MediaProvider::Bangumi,id)) if id=="2"));
    }
    assert!(
        suggest(&client, "a", "Film", "invalid", false, candidates())
            .await
            .is_none()
    );
    assert!(
        suggest(&client, "b", "Film", "2023", false, candidates())
            .await
            .is_none()
    );
    let mut other = candidates();
    other[1].1[0].external_id = "new".into();
    assert!(
        suggest(&client, "a", "Film", "2023", false, other)
            .await
            .is_none()
    );
    assert!(
        suggest(&client, "a", "Film", "2023", true, candidates())
            .await
            .is_none()
    );
    let mut reordered = candidates();
    reordered.reverse();
    let last = suggest(&client, "a", "Film", "", false, reordered).await;
    assert!(matches!(last,Some(Choice::Match(MediaProvider::Tvmaze,id)) if id=="3"));
}

#[tokio::test]
async fn automatic_search_ignores_repeat_terms_paths_and_invalid_answers() {
    if !in_child() {
        let fixture = Fixture::chat([
            json!({"search_title":"Film"}),
            json!({"search_title":"Film/2"}),
            json!({"search_title":"Film\\2"}),
            json!({"index":99}),
            json!({"search_title":"  Film 2  "}),
        ])
        .await;
        fixture.automatic().await;
        assert_eq!(fixture.requests().len(), 5);
        return;
    }
    assert_loopback();
    let client = client();
    for scope in ["same", "slash", "backslash", "invalid"] {
        assert!(
            suggest(&client, scope, "Film", "", true, vec![])
                .await
                .is_none()
        );
    }
    let result = suggest(&client, "clean", "Film", "", true, vec![]).await;
    assert!(matches!(result,Some(Choice::Search(title)) if title=="Film 2"));
}

#[tokio::test]
async fn completion_prepares_stable_keys_and_returns_only_editorial_answers() {
    if !in_child() {
        let fixture = Fixture::chat([
            json!(["wrong type"]),
            json!({"other":"unrequested"}),
            json!({"tags":"   "}),
            json!({}),
            json!({"tags":"太空"}),
        ])
        .await;
        fixture.automatic().await;
        let requests = fixture.requests();
        assert_eq!(requests.len(), 5);
        let (headers, body) = &requests[0];
        assert_eq!(headers["authorization"], "Bearer fixture");
        assert_eq!(body["max_tokens"], 768);
        let input: Value =
            serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            input,
            json!({"target_language":"zh-CN","evidence":{"title":"Film"},"missing":["tags"]})
        );
        return;
    }
    assert_loopback();
    let client = client();
    let evidence = json!({"title":"Film"});
    let prepare = || Completion::prepare(evidence.clone(), &["tags"], "zh-CN").unwrap();
    for _ in 0..3 {
        assert!(prepare().execute(&client).await.is_none());
    }
    assert_eq!(prepare().execute(&client).await, Some(json!({})));
    assert_eq!(
        prepare().execute(&client).await,
        Some(json!({"tags":"太空"}))
    );
}

#[tokio::test]
async fn completion_returns_failures_to_the_caller_without_retrying() {
    if !in_child() {
        let fixture = Fixture::raw([
            (StatusCode::SERVICE_UNAVAILABLE, "unavailable".into()),
            (
                StatusCode::OK,
                json!({"choices":[{"finish_reason":"stop","message":{"content":"not JSON"}}]})
                    .to_string(),
            ),
        ])
        .await;
        fixture.automatic().await;
        assert_eq!(fixture.requests().len(), 2);
        return;
    }
    assert_loopback();
    let client = client();
    for _ in 0..2 {
        let request = Completion::prepare(json!({"title":"Film"}), &["tags"], "zh-CN").unwrap();
        assert!(request.execute(&client).await.is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn slow_matching_yields_no_guess_before_the_model_timeout() {
    if !in_child() {
        // Accept no requests. The child uses a paused Tokio clock so the
        // matching deadline can expire without a real fifteen-second wait.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        isolated(&[
            ("MYMEDIA_DEEPSEEK_API_KEY", "fixture"),
            ("MYMEDIA_DEEPSEEK_TEST_PORT", &port),
        ]);
        return;
    }
    assert_loopback();
    let now = tokio::time::Instant::now();
    assert!(
        suggest(&client(), "slow", "Film", "", true, candidates())
            .await
            .is_none()
    );
    let elapsed = now.elapsed();
    assert!(
        elapsed >= Duration::from_secs(15) && elapsed < Duration::from_secs(16),
        "{elapsed:?}"
    );
}
