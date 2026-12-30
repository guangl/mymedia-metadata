use super::{Source, limited_redirect, redirect};
use super::{imdb_id, links};
use crate::tests::websites;
use axum::{
    Json, Router,
    http::{HeaderValue, StatusCode, Uri},
    response::IntoResponse,
};
use serde_json::json;
use tokio::sync::Semaphore;
#[test]
fn links_require_unique_back_reference() {
    let claim = |v: &str| json!({"mainsnak":{"datavalue":{"value":v}}});
    let mut entity = json!({"claims":{"P4983":[claim("66584")],"P345":[claim("tt5487318")],"P4835":[claim("309220")]}});
    assert!(imdb_id("tt5487318"));
    assert!(!imdb_id("tt5487318/"));
    assert_eq!(
        links(&entity, "tmdb", "66584", "tt5487318", false).unwrap()["_tvdb"],
        "309220"
    );
    assert!(links(&entity, "tmdb", "66584", "tt5487318", true).is_none());
    assert!(links(&entity, "tmdb", "66584", "tt1111111", false).is_none());
    entity["claims"]["P4983"] = json!([claim("66584"), claim("1")]);
    assert!(links(&entity, "tmdb", "66584", "", false).is_none());
}

#[tokio::test]
async fn redirects_and_cross_provider_identifiers_fail_closed() {
    let base = "https://api.tvmaze.com/shows/";
    let closed = Semaphore::new(1);
    closed.close();
    assert!(limited_redirect(&closed, base, base).await.is_none());
    assert!(redirect("invalid", base).await.is_none());
    assert!(!imdb_id("tt1"));
    let claim = |v| json!([{"mainsnak":{"datavalue":{"value":v}}}]);
    let entity = json!({"id":"Q1","claims":{"P8600":claim(json!("1")),"P5732":claim(json!("2")),"P345":claim(json!(42))}});
    assert!(links(&entity, "wikidata", "Q1", "", false).is_some());
    assert!(links(&entity, "wikidata", "Q2", "", false).is_none());
    assert!(links(&entity, "other", "2", "", false).is_none());
    assert!(links(&entity, "tvmaze", "1", "", false).is_some());
    assert!(links(&entity, "bangumi", "2", "", false).is_some());
    assert!(links(&json!({"id":"Q1"}), "wikidata", "Q1", "tt1234567", false).is_some());
    let app = Router::new().fallback(move |uri: Uri| async move {
        let location = match uri.path().rsplit('/').next().unwrap() {
            "none" => return StatusCode::FOUND.into_response(),
            "invalid" => {
                return (
                    StatusCode::FOUND,
                    [("location", HeaderValue::from_bytes(b"\xff").unwrap())],
                )
                    .into_response();
            }
            "other" => "https://example.org/1".into(),
            "blank" => base.to_string(),
            "long" => format!("{base}{}", "a".repeat(181)),
            "path" => format!("{base}a/b"),
            "shows" if uri.query() == Some("imdb=tt1234500") => format!("{base}abc"),
            "41" => {
                return Json(json!({"id":41,"name":"Show","externals":{"imdb":"tt1234501"}}))
                    .into_response();
            }
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        (StatusCode::FOUND, [("location", location)]).into_response()
    });
    websites(app, async {
        for path in [
            "none", "invalid", "other", "blank", "long", "path", "missing",
        ] {
            assert!(redirect(&format!("{base}{path}"), base).await.is_none());
        }
        let mut maze = Source::new("tvmaze", "en", "tv".into(), String::new()).unwrap();
        for (imdb, known, coord) in [
            ("tt1234500", "", None),
            ("tt1234502", "", None),
            ("invalid", "", None),
            ("tt1234501", "40", None),
            ("tt1234501", "40", Some(("1", "2"))),
        ] {
            assert!(maze.by_imdb(imdb, known, coord).await.is_none());
        }
        let (_, show) = maze
            .by_imdb("tt1234501", "41", Some(("1", "2")))
            .await
            .unwrap();
        assert_eq!(show["title"], "Show");
        assert!(show["episodeTitle"].is_null());
        for name in ["tvmaze", "tmdb", "wikidata", "bangumi"] {
            maze.name = name.into();
            assert!(maze.season_cast("bad", "1").await.is_none());
            assert!(maze.subject_staff("bad").await.is_none());
            assert!(
                maze.linked_fields("x", "tmdb", "1", "", false)
                    .await
                    .is_none()
            );
        }
        assert!(maze.by_imdb("tt1234500", "41", None).await.is_none());
        assert!(maze.subject_staff("1").await.is_none());
        maze.name = "tmdb".into();
        assert!(maze.season_cast("1", "bad").await.is_none());
        maze.base = "http://127.0.0.1".into();
        assert!(maze.by_imdb("tt1234501", "41", None).await.is_none());
        assert!(maze.season_cast("1", "1").await.is_none());
    })
    .await;
}

#[tokio::test]
async fn linked_labels_are_optional_and_require_a_matching_entry() {
    let app = Router::new().fallback(|uri: Uri| async move {
        let id = uri
            .path()
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".json");
        if id == "missing" {
            return StatusCode::NOT_FOUND.into_response();
        }
        if id == "api.php" {
            if uri.query().unwrap().contains("Q5") {
                return StatusCode::NOT_FOUND.into_response();
            }
            return Json(json!({"entities":{"Q3":{"id":"Q3"}}})).into_response();
        }
        let mut item = json!({"id":id,"labels":{"zh":{"value":"片名"}}});
        if id != "Q1" {
            item["claims"] = json!({"P161":[{"mainsnak":{"datavalue":{"value":{"id":id}}}}]});
        }
        Json(json!({"entities":{(id):item}})).into_response()
    });
    websites(app, async {
        let wiki = Source::new("wikidata", "en", "tv".into(), String::new()).unwrap();
        for id in ["Q1", "Q3", "Q5"] {
            let result = wiki
                .linked_fields(id, "wikidata", id, "", false)
                .await
                .unwrap();
            assert_eq!(result["title"], "片名");
            assert!(result["actors"].is_null());
        }
        assert!(
            wiki.linked_fields("Q1", "tmdb", "1", "", false)
                .await
                .is_none()
        );
    })
    .await;
}

#[tokio::test]
async fn peer_only_denies_direct_access() {
    crate::tests::PEER_ONLY
        .scope((), async {
            assert!(
                super::redirect("http://127.0.0.1:1", "http")
                    .await
                    .is_none()
            );
        })
        .await;
}
