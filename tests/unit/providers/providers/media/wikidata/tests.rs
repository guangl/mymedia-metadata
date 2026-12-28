// Adapted for MyMedia from guangl/collect-metadata 4552833 (Apache-2.0).
use super::{
    bangumi_id, date, entity, entity_from_response, entity_response, known_language, languages,
    matches_kind, runtime, title, tmdb_id,
};
use crate::providers::{
    Failure,
    media::{EntityCache, MediaKind},
};
use reqwest::Client;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn recognizes_animated_shorts_and_open_films_only_as_movies() {
    for class in ["Q17517379", "Q917641"] {
        let mut film = json!({"claims": {"P31": [{
            "rank": "normal", "mainsnak": {"datavalue": {"value": {"id": class}}}
        }]}});
        assert!(matches_kind(&film, MediaKind::Movie));
        assert!(!matches_kind(&film, MediaKind::Series));
        assert!(!matches_kind(&film, MediaKind::Av));
        film["claims"]["P31"][0]["rank"] = json!("deprecated");
        assert!(!matches_kind(&film, MediaKind::Movie));
    }
}

#[tokio::test]
async fn detail_can_reuse_the_entity_fetched_during_search() {
    let client = Client::new();
    let cache = EntityCache::default();
    let entity_data = Arc::new(json!({"id": "Q155653", "claims": {}}));
    cache.insert("Q155653", Arc::clone(&entity_data));
    let entry = entity(&client, &cache, "Q155653").await.ok().unwrap();
    assert!(Arc::ptr_eq(&entity_data, &entry));
}

#[tokio::test]
async fn a_slow_entity_download_can_use_the_action_api() {
    let response = json!({"entities":{"Q155653":{"id":"Q155653","claims":{}}}});
    let entity = entity_response(std::future::pending(), async {
        entity_from_response(response, "Q155653")
    })
    .await
    .unwrap_or_else(|error| panic!("{}", error.description()));
    assert_eq!(entity["id"], "Q155653");
}

#[tokio::test]
async fn an_immediate_server_error_uses_the_action_api_but_rejects_wrong_or_missing_ids() {
    for invalid in [
        json!({"entities":[]}),
        json!({"entities":"unavailable"}),
        json!(false),
    ] {
        assert!(entity_from_response(invalid, "Q1").is_err());
    }
    for id in ["Q1", "Q2", ""] {
        let result = entity_response(
            async { Err(Failure::Transient("HTTP 503".into())) },
            async {
                let data = json!({"entities":{"Q1":{"id":id,"claims":{}}}});
                entity_from_response(data, "Q1")
            },
        )
        .await;
        if id == "Q1" {
            assert_eq!(result.ok().unwrap()["id"], id);
        } else {
            assert!(matches!(result, Err(Failure::Unavailable(_))));
        }
    }
    for failure in [
        Failure::format_changed(),
        Failure::Unavailable("HTTP 429".into()),
    ] {
        let result = entity_response(async { Err(failure) }, async {
            panic!("a definitive error must not trigger another request")
        })
        .await;
        assert!(matches!(result, Err(Failure::Unavailable(_))));
    }
}

#[tokio::test]
async fn a_completed_entity_response_does_not_query_the_action_api() {
    let result = entity_response(async { Err(Failure::NotFound) }, async {
        panic!("the alternate endpoint should not be requested");
    })
    .await;
    assert!(matches!(result, Err(Failure::NotFound)));
}

#[test]
fn rejects_ambiguous_bangumi_links() {
    let statement =
        |id: &str, rank: &str| json!({"rank": rank, "mainsnak": {"datavalue": {"value": id}}});
    let mut entity = json!({"claims": {"P5732": [
        statement("253", "normal"),
        statement("253", "preferred"),
        statement("160209", "deprecated")
    ]}});
    assert_eq!(bangumi_id(&entity), Some(253));
    entity["claims"]["P5732"][2]["rank"] = json!("normal");
    assert_eq!(bangumi_id(&entity), None);
}

#[test]
fn preserves_multiple_original_languages_and_ignores_deprecated_statements() {
    let language = |id: &str, rank: &str| {
        json!({
            "rank": rank, "mainsnak": {"datavalue": {"value": {"id": id}}}
        })
    };
    let entity = json!({"claims": {"P364": [
        language("Q1860","normal"), language("Q9186","normal"), language("Q9176","deprecated")
    ]}});
    assert_eq!(languages(&entity, &Value::Null), ["en", "yue"]);
}

#[test]
fn validates_precision_identity_languages_and_duration_units() {
    for entry in [
        Value::Null,
        json!({"missing":""}),
        json!({"id":"Q1","claims":[]}),
    ] {
        assert!(entity_from_response(json!({"entities":{"Q1":entry}}), "Q1").is_err());
    }
    for (precision, result) in [(10, Some("2025-02")), (9, Some("2025")), (8, None)] {
        assert_eq!(
            date(&json!({"time":"+2025-02-03","precision":precision})),
            result
        );
    }
    for (unit, expected) in [
        ("Q7727", Some(2.0)),
        ("Q25235", Some(120.0)),
        ("Q11574", Some(2.0 / 60.0)),
        ("Q0", None),
    ] {
        assert_eq!(runtime(&json!({"unit":unit,"amount":"+2"})), expected);
    }
    let claim = |value: Value| json!([{"mainsnak":{"datavalue":{"value":value}}}]);
    let work = json!({"claims":{"P1476":claim(json!({"text":"Orbit"})),"P4947":claim(json!("21")),"P364":claim(json!({"id":"Q1"}))}});
    assert_eq!(title(&work), Some("Orbit"));
    assert_eq!(tmdb_id(&work, MediaKind::Movie), Some(21));
    assert_eq!(tmdb_id(&work, MediaKind::Av), None);
    for code in ["FR", "aa1", "a", "abcd", "abc"] {
        let related = json!({"Q1":{"claims":{"P220":claim(json!(code))}}});
        assert_eq!(languages(&work, &related).is_empty(), code != "abc");
    }
    for (id, code) in "Q188 Q150 Q1321 Q652 Q7737 Q5146 Q5287 Q9176 Q9192 Q9186 Q7850 Q21686005"
        .split_whitespace()
        .zip("de fr es it ru pt ja ko cmn yue zh zxx".split_whitespace())
    {
        assert_eq!(known_language(id), Some(code));
    }
}

#[tokio::test(start_paused = true)]
async fn retains_slow_primary_when_alternate_fails_or_never_finishes() {
    let primary = |delay| async move {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        Ok(json!("primary"))
    };
    let lookup = |delay, available| {
        entity_response(primary(delay), async move {
            match available {
                Some(true) => Ok(json!("alternate")),
                Some(false) => Err(Failure::NotFound),
                None => std::future::pending().await,
            }
        })
    };
    let (failed, pending, fast, alternate) = tokio::join!(
        lookup(1600, Some(false)),
        lookup(1600, None),
        lookup(10, Some(true)),
        lookup(1600, Some(true))
    );
    assert_eq!(fast.ok(), Some(json!("primary")));
    assert_eq!(alternate.ok(), Some(json!("alternate")));
    assert_eq!(failed.ok(), Some(json!("primary")));
    assert_eq!(pending.ok(), Some(json!("primary")));
}

#[test]
fn missing_time_precision_and_runtime_units_do_not_invent_values() {
    for value in [
        json!({}),
        json!({"time":"2000","precision":9}),
        json!({"time":"+2000"}),
    ] {
        assert_eq!(date(&value), None);
    }
    assert_eq!(runtime(&json!({})), None);
    assert_eq!(runtime(&json!({"amount":"+2"})), None);
}
