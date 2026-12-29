use super::{Recent, api_error, digest};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn failed_fetch() -> Result<Option<String>, ()> {
    Err(())
}

#[tokio::test]
async fn shares_success_only_and_separates_inputs() {
    let owner = Recent::default();
    let key = digest(&[b"one", b"two"]);
    assert_ne!(key, digest(&[b"onet", b"wo"]));
    assert!(owner.recent(key, failed_fetch()).await.is_err());
    assert_eq!(
        owner
            .recent(key, async { Ok::<_, ()>(Some("invalid".to_owned())) })
            .await
            .unwrap()
            .unwrap(),
        "invalid"
    );
    let count = AtomicUsize::new(0);
    let fetch = || async {
        count.fetch_add(1, Ordering::Relaxed);
        tokio::task::yield_now().await;
        Ok::<_, ()>(Some("{}".to_owned()))
    };
    let (a, b) = tokio::join!(owner.recent(key, fetch()), owner.recent(key, fetch()));
    assert_eq!(a.unwrap(), b.unwrap());
    assert_eq!(count.load(Ordering::Relaxed), 1);
    assert!(Recent::default().recent(key, failed_fetch()).await.is_err());
}

#[tokio::test]
async fn successful_http_responses_with_api_errors_do_not_poison_later_attempts() {
    let owner = Recent::default();
    for error in [
        json!({"error":{"code":"maxlag"}}),
        json!({"errors":[{"code":"ratelimited"}]}),
        json!({"success":false,"status_code":7}),
        json!({"status":503,"title":"Service unavailable"}),
    ] {
        let body = error.to_string();
        let key = digest(&[body.as_bytes()]);
        assert_eq!(
            owner
                .recent(key, async { Ok::<_, ()>(Some(body.clone())) })
                .await,
            Ok(Some(body))
        );
        let valid = r#"{"results":[]}"#.to_owned();
        assert_eq!(
            owner
                .recent(key, async { Ok::<_, ()>(Some(valid.clone())) })
                .await,
            Ok(Some(valid))
        );
        assert!(owner.recent(key, failed_fetch()).await.is_ok());
    }
    assert!(!api_error(
        &json!({"error":null,"errors":[],"status":"Released"})
    ));
    assert!(!api_error(&json!({"error":false,"results":[1]})));
    assert!(!api_error(
        &json!({"status":200,"episodes":[{"error":"demo"}]})
    ));
}

#[tokio::test]
async fn shares_temporary_negative_results_without_masking_other_inputs() {
    let owner = Recent::default();
    let key = digest(&[b"completion", b"no-response"]);
    assert_eq!(
        owner.recent(key, async { Ok::<_, ()>(None) }).await,
        Ok(None)
    );
    assert_eq!(owner.recent(key, failed_fetch()).await, Ok(None));
    let other = digest(&[b"completion", b"other"]);
    assert!(owner.recent(other, failed_fetch()).await.is_err());
}

#[tokio::test]
async fn evicts_by_count_and_bytes_and_bypasses_scalars() {
    let owner = Recent::default();
    for error in [json!(null), json!(false), json!(0), json!("")] {
        assert!(!api_error(&json!({"error":error})));
    }
    let key = |i| {
        let mut bytes = [13; 32];
        bytes[1] = i;
        blake3::Hash::from_bytes(bytes)
    };
    let fetch = |i, body: String| owner.recent(key(i), async move { Ok::<_, ()>(Some(body)) });
    for i in 0..33 {
        fetch(i, "[]".into()).await.unwrap();
    }
    assert_eq!(fetch(0, "{}".into()).await.unwrap().unwrap(), "{}");
    assert_eq!(fetch(0, "[]".into()).await.unwrap().as_deref(), Some("{}"));
    for i in 33..35 {
        fetch(i, json!({"long":"x".repeat(300_000)}).to_string())
            .await
            .unwrap();
    }
    assert_eq!(fetch(33, "[]".into()).await.unwrap().unwrap(), "[]");
    for (i, body) in [
        (36, "1".into()),
        (37, json!(["x".repeat(525_000)]).to_string()),
    ] {
        fetch(i, body).await.unwrap();
        assert_eq!(fetch(i, "{}".into()).await.unwrap().unwrap(), "{}");
    }
}

#[tokio::test]
async fn a_failed_fill_can_be_retried_then_served_without_fetching() {
    let owner = Recent::default();
    let key = digest(&[b"retry"]);
    let calls = AtomicUsize::new(0);
    for (response, expected) in [
        (Err(()), Err(())),
        (Ok(Some("[]".to_owned())), Ok(Some("[]".to_owned()))),
        (Err(()), Ok(Some("[]".to_owned()))),
    ] {
        let result = owner
            .recent(key, async {
                calls.fetch_add(1, Ordering::Relaxed);
                response
            })
            .await;
        assert_eq!(result, expected);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}
