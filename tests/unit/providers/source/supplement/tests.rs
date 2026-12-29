use super::{imdb_id, links};
use serde_json::json;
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
