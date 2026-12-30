use super::fixture;
use crate::{
    api::{Backend, Endpoint},
    collect::LookupResponse,
    harvest::{
        apply, apply_confirmation, library_filter, library_works,
        manual::{Host, Rating, Request},
        patch, selected_patch,
    },
};
use reqwest::Client;
use serde_json::{Value, json};

#[test]
fn patch_requires_unambiguous_episode_and_preserves_source_precedence() {
    let mut r = json!({"identity":{"provider":"bangumi"},"fields":{"title":"First","title_en":"Second","description":"x".repeat(16385),"countries":["A","","B"],"cast":[" A ","B","A",""],"extra":"C","rating":{"value":"9","count":"4"},"episodes":[{"number":2},{"number":1,"season":3},{"number":1,"title":"Episode"}]}});
    let fields = patch(&r, "1", "1", &["cast", "extra"]);
    assert_eq!(fields["actors"], "A、B、C");
    assert_eq!(fields["title"], "First");
    assert_eq!(fields["country"], "A、B");
    assert!(fields["summary"].is_null());
    assert_eq!(fields["episodeTitle"], "Episode");
    assert_eq!(fields["votes"], "4");
    assert!(patch(&r, "0", "1", &[])["episodeTitle"].is_null());
    r["fields"]["cast"] = json!("a".repeat(16385));
    assert!(patch(&r, "3", "1", &["cast"])["actors"].is_null());
    r["identity"]["provider"] = json!("tmdb");
    assert!(patch(&r, "1", "1", &[])["episodeTitle"].is_null());
    for (lang, changed) in [("zh", true), ("ja", false), ("en", false)] {
        let fields = selected_patch(
            &r,
            &json!([1, 1, "", "", "custom", lang, "old"]),
            "av",
            changed,
            &[],
        );
        assert!(fields["episodeTitle"].is_null());
    }
}

#[test]
fn applying_a_new_binding_retains_only_locked_values_and_recalculates_schedule() {
    let mut item = json!({"fields":{"title":"custom","summary":"manual","stale":1},"locked":["title"],"season":"1","episode":"2","provider":"tmdb","external_id":"1"});
    let mut r = json!({"identity":{"provider":"tmdb","id":"1"},"fields":{"title":"Film","description":"plot","episodes":[{"season":1,"number":2,"title":"ep","description":"story","still_url":"pic"}]}});
    let a = apply(&r, item.clone(), false, &[]).unwrap();
    assert_eq!(a.fields["summary"], "manual");
    assert_eq!(a.refresh_days, Some(365));
    item["fields"]["_episodeFallback"] = json!("ja");
    assert_eq!(
        apply(&r, item.clone(), false, &[]).unwrap().refresh_days,
        Some(1)
    );
    item["refresh_days"] = json!(12);
    assert_eq!(
        apply(&r, item.clone(), false, &[]).unwrap().refresh_days,
        Some(12)
    );
    r["identity"]["id"] = json!("2");
    assert!(apply(&r, item.clone(), false, &[]).is_none());
    let changed = apply(&r, item.clone(), true, &[]).unwrap();
    assert_eq!(changed.fields["title"], "custom");
    assert_eq!(changed.fields["summary"], "plot");
    assert!(changed.fields["stale"].is_null());
    item["external_id"] = json!("");
    item["provider"] = json!("local");
    item["episode"] = json!("");
    assert_eq!(
        apply(&r, item.clone(), false, &[]).unwrap().refresh_days,
        Some(1)
    );
    item["episode"] = json!("3");
    assert_eq!(
        apply(&r, item.clone(), true, &[]).unwrap().refresh_days,
        Some(1)
    );
    r["identity"] = Value::Null;
    assert_eq!(apply(&r, item, true, &[]).unwrap().refresh_days, None);
}

#[test]
fn catalogue_queries_avoid_unconfirmed_bindings() {
    let rows = vec![
        json!({"library_kind":"movie","title":"Movie","position":1,"filename":"m","provider":"local","year":"x"}),
        json!({"library_kind":"documentary","season":"","filename":"d","year":"xxxx"}),
        json!({"library_kind":"documentary","season":"1","filename":"s","year":"2022"}),
    ];
    assert_eq!(library_works(rows.clone(), false, "")[2]["kind"], "series");
    assert_eq!(
        library_works(rows.clone(), true, "")["works"][0]["query"],
        "Movie"
    );
    assert_eq!(library_works(rows, true, "av")["works"][0]["kind"], "av");
    assert!(library_filter(&json!({})).is_some());
    assert!(library_filter(&json!({"action":"previewLibrary","kind":"music"})).is_none());
    for mut q in [
        json!({"kind":"av","external":""}),
        json!({"kind":"series","external":"","provider":"tmdb"}),
        json!({"kind":"series","external":""}),
    ] {
        for c in [json!({}), json!({"provider":"tmdb"})] {
            apply_confirmation(&mut q, &c);
            assert_eq!(q["external"], "");
        }
    }
}

fn request(data: Value) -> Request {
    serde_json::from_value(data).unwrap()
}

#[test]
fn manual_input_rejects_bad_paths_years_and_private_identifiers() {
    for extra in [
        json!({"query":""}),
        json!({"query":"a".repeat(161)}),
        json!({"query":"a\0"}),
        json!({"year":10}),
        json!({"source_files":vec!["x";30001]}),
        json!({"source_files":["x\0"]}),
        json!({"source_files":["a".repeat(4097)]}),
        json!({"ai":true}),
        json!({"kind":"av","query":"ABC-123","provider":"tmdb"}),
        json!({"kind":"av","query":"ABC-123","external":"x"}),
    ] {
        let mut q = json!({"kind":"movie","query":"Film"});
        q.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(request(q).check(false).is_err());
    }
    for q in [
        json!({"kind":"movie","query":"Film"}),
        json!({"kind":"movie","query":"a/b","provider":"tmdb"}),
    ] {
        assert!(request(q).search_options(true).is_err());
    }
    let mut q = request(
        json!({"kind":"movie","query":"Title: Part (2025)","source_files":["movie.mp4"],"ai":true}),
    );
    q.check(true).unwrap();
    assert!(q.search_options(false).unwrap());
}

enum Response {
    Normal,
    Offline,
    Empty,
    TooLarge,
}
struct Manual {
    private: bool,
    endpoint: Endpoint,
    rating: Option<Rating>,
    response: Response,
}
impl Manual {
    fn new(endpoint: &Endpoint) -> Self {
        Self {
            private: false,
            endpoint: endpoint.clone(),
            rating: None,
            response: Response::Normal,
        }
    }
}
impl Host for Manual {
    fn private_peer(&self) -> Result<Option<Endpoint>, String> {
        if matches!(self.response, Response::Offline) {
            return Err("offline".into());
        }
        Ok(self.private.then(|| self.endpoint.clone()))
    }
    fn backend(&self) -> Result<Backend, String> {
        if matches!(self.response, Response::Offline) {
            return Err("offline".into());
        }
        Ok(Backend::Remote(self.endpoint.clone()))
    }
    async fn localize(&self, mut lookup: LookupResponse, _: Vec<String>) -> LookupResponse {
        if matches!(self.response, Response::Empty) {
            lookup.record = json!({});
            return lookup;
        }
        if self.rating.is_some() || matches!(self.response, Response::TooLarge) {
            lookup.record["fields"]["imdb_id"] = json!("tt1234567");
        }
        if matches!(self.response, Response::TooLarge) {
            lookup.record["fields"]["description"] = json!("a".repeat(24 * 1024 * 1024));
        }
        lookup
    }
    async fn rating(&self, _: &str) -> Option<Rating> {
        self.rating
    }
}

#[tokio::test]
async fn manual_search_and_apply_validate_choices_ratings_and_record_size() {
    let (backend, task, _) = fixture().await;
    let Backend::Remote(endpoint) = &backend else {
        unreachable!()
    };
    let mut host = Manual::new(endpoint);
    host.private = true;
    let client = Client::new();
    assert!(
        request(json!({"kind":"av","query":"ABC-123"}))
            .run(&client, &host)
            .await
            .is_err()
    );
    assert!(
        request(json!({"kind":"av","query":"bad"}))
            .run(&client, &host)
            .await
            .is_err()
    );
    host.response = Response::Offline;
    assert_eq!(
        request(json!({"kind":"av","query":"ABC-123"}))
            .run(&client, &host)
            .await
            .unwrap_err(),
        "offline"
    );
    host.response = Response::Normal;
    host.private = false;
    let mut q = request(json!({"kind":"movie","query":"Alias","provider":"wikidata","year":2024}));
    assert!(q.search_options(true).unwrap());
    q.check(true).unwrap();
    assert_eq!(q.search(&backend, true).await.unwrap()["match"]["id"], "Q1");
    assert_eq!(
        q.search(&backend, false).await.unwrap()["candidates"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        request(json!({"kind":"movie","query":"Film"}))
            .run(&client, &host)
            .await
            .unwrap()["status"],
        "review"
    );
    let known =
        || request(json!({"kind":"movie","query":"Film","external":"Q1","provider":"wikidata"}));
    let mut q = known();
    q.check(false).unwrap();
    assert!(q.search(&backend, true).await.is_err());
    for rating in [
        None,
        Some(Rating {
            value: 0.,
            count: 1,
        }),
        Some(Rating {
            value: 8.,
            count: 0,
        }),
        Some(Rating {
            value: 8.,
            count: 1,
        }),
    ] {
        host.rating = rating;
        let out = known().run(&client, &host).await.unwrap();
        assert_eq!(out["record"]["identity"]["id"], "Q1");
        assert_eq!(
            out["record"]["fields"]["imdb_rating"].is_object(),
            rating.is_some_and(|r| r.value == 8. && r.count == 1)
        );
    }
    host.rating = None;
    host.response = Response::TooLarge;
    assert!(
        known()
            .run(&client, &host)
            .await
            .unwrap_err()
            .contains("24 MiB")
    );
    host.response = Response::Normal;
    assert!(
        request(json!({"kind":"av","query":"invalid"}))
            .run(&client, &host)
            .await
            .is_err()
    );
    task.abort();
}

#[tokio::test]
async fn failed_manual_dependencies_stop_before_publishing_a_record() {
    let (backend, task, _) = fixture().await;
    let Backend::Remote(endpoint) = &backend else {
        unreachable!()
    };
    let client = Client::new();
    for input in [
        json!({"kind":"av","query":"invalid"}),
        json!({"kind":"movie","query":"Show","languages":["und"]}),
    ] {
        assert!(request(input).check(false).is_err());
    }
    let bad = request(json!({"kind":"movie","query":"Film","languages":["bad!"]}));
    for suggest in [true, false] {
        assert!(bad.search(&backend, suggest).await.is_err());
    }
    let mut host = Manual::new(endpoint);
    assert!(bad.run(&client, &host).await.is_err());
    for (response, reason) in [
        (Response::Offline, "offline"),
        (Response::Empty, "未取得有效资料"),
    ] {
        host.response = response;
        let item =
            request(json!({"kind":"movie","query":"Film","provider":"wikidata","external":"Q1"}));
        assert!(item.run(&client, &host).await.unwrap_err().contains(reason));
    }
    let record = json!({"identity":{"provider":"tmdb","id":"1"}});
    for item in [json!({}), json!({"locked":[],"external_id":"2"})] {
        assert!(apply(&record, item, true, &[]).is_none());
    }
    task.abort();
}
