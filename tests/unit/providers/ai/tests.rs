use super::{Ai, AiInput};
use crate::providers::media::{Candidate, MediaKind};
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use reqwest::{Client, redirect::Policy};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env,
    process::Command,
    sync::{Arc, Mutex},
    thread,
};
use tokio::{net::TcpListener, task::JoinHandle};

const CHILD: &str = "MYMEDIA_TEST_METADATA_AI_CHILD";

pub(super) fn client() -> Client {
    Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .build()
        .unwrap()
}

pub(crate) fn isolated(settings: &[(&str, &str)]) {
    run_child(thread::current().name().unwrap(), settings);
}

pub(crate) fn run_child(name: &str, settings: &[(&str, &str)]) {
    let mut cmd = Command::new(env::current_exe().unwrap());
    for key in [
        "MYMEDIA_DEEPSEEK_API_KEY",
        "MYMEDIA_DEEPSEEK_MODEL",
        "MYMEDIA_DEEPSEEK_TEST_PORT",
        "MYMEDIA_METADATA_AI_URL",
        "MYMEDIA_METADATA_AI_MODEL",
        "MYMEDIA_METADATA_AI_API_KEY",
    ] {
        cmd.env_remove(key);
    }
    let output = cmd
        .args(["--exact", name])
        .env(CHILD, "1")
        .envs(settings.iter().copied())
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && log.contains("1 passed"),
        "{log}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(crate) fn in_child() -> bool {
    env::var_os(CHILD).is_some()
}

pub(crate) struct Fixture {
    pub url: String,
    #[cfg(debug_assertions)]
    pub port: u16,
    requests: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
    task: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    pub async fn chat(replies: impl IntoIterator<Item = Value>) -> Self {
        Self::raw(replies.into_iter().map(|content| (StatusCode::OK, json!({"choices":[{"finish_reason":"stop","message":{"content":content.to_string()}}]}).to_string()))).await
    }

    pub async fn raw(replies: impl IntoIterator<Item = (StatusCode, String)>) -> Self {
        let replies = Arc::new(Mutex::new(replies.into_iter().collect::<VecDeque<_>>()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let app = Router::new().route(
            "/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                seen.lock().unwrap().push((headers, body));
                let reply = replies
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or((StatusCode::BAD_REQUEST, String::new()));
                async move { reply }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url: format!("http://{address}/chat/completions"),
            #[cfg(debug_assertions)]
            port: address.port(),
            requests,
            task,
        }
    }

    pub fn requests(&self) -> Vec<(HeaderMap, Value)> {
        self.requests.lock().unwrap().clone()
    }

    #[cfg(debug_assertions)]
    pub async fn automatic(&self) {
        let port = self.port.to_string();
        let name = thread::current().name().unwrap().to_string();
        tokio::task::spawn_blocking(move || {
            run_child(
                &name,
                &[
                    ("MYMEDIA_DEEPSEEK_API_KEY", "unused"),
                    ("MYMEDIA_DEEPSEEK_TEST_PORT", &port),
                ],
            );
        })
        .await
        .unwrap();
    }
}

fn settings(url: &str, model: &str, key: Option<&str>) -> AiInput {
    AiInput {
        url: url.to_string(),
        model: model.to_string(),
        api_key: key.map(str::to_owned),
    }
}

#[test]
fn validates_custom_endpoints_and_trims_credentials() {
    for (url, model) in [
        ("invalid", "fixture"),
        ("file:///tmp/model", "fixture"),
        ("ftp://127.0.0.1/", "fixture"),
        ("http://user@127.0.0.1", "fixture"),
        ("http://:password@127.0.0.1", "fixture"),
        ("https://127.0.0.1", "  "),
    ] {
        assert!(Ai::from_input(settings(url, model, None)).is_none());
    }
    let ai = Ai::from_input(settings(
        "  https://127.0.0.1/  ",
        "  fixture ",
        Some("  secret  "),
    ))
    .unwrap();
    assert_eq!(ai.0.api_key.as_deref(), Some("secret"));
    assert_eq!(ai.0.model, "fixture");
    assert!(!ai.0.deepseek_format);
    let ai = Ai::from_input(settings(
        "https://api.deepseek.com/chat/completions",
        "test",
        Some(" "),
    ))
    .unwrap();
    assert!(ai.0.api_key.is_none() && ai.0.deepseek_format);
}

#[test]
fn configured_deepseek_precedes_a_custom_endpoint() {
    if !in_child() {
        let custom = [
            (
                "MYMEDIA_METADATA_AI_URL",
                "http://127.0.0.1/chat/completions",
            ),
            ("MYMEDIA_METADATA_AI_MODEL", "custom"),
        ];
        isolated(&[]);
        isolated(&custom[..1]);
        isolated(&custom);
        isolated(&[
            custom[0],
            custom[1],
            ("MYMEDIA_DEEPSEEK_API_KEY", " test "),
            ("MYMEDIA_DEEPSEEK_MODEL", " configured "),
        ]);
        return;
    }
    if env::var_os("MYMEDIA_METADATA_AI_MODEL").is_none() {
        assert!(Ai::from_environment().is_none());
        return;
    }
    let ai = Ai::from_environment().unwrap();
    if env::var_os("MYMEDIA_DEEPSEEK_API_KEY").is_some() {
        assert_eq!(ai.0.model, "configured");
        assert_eq!(ai.0.api_key.as_deref(), Some("test"));
        assert_eq!(ai.0.endpoint.host_str(), Some("api.deepseek.com"));
    } else {
        assert_eq!(ai.0.model, "custom");
        assert_eq!(ai.0.endpoint.host_str(), Some("127.0.0.1"));
    }
}

#[tokio::test]
async fn matching_sends_bounded_evidence_and_rejects_indices_outside_that_evidence() {
    let server = Fixture::chat([
        json!({"index":19,"confident":true}),
        json!({"index":20,"confident":true}),
        json!({"index":"1"}),
    ])
    .await;
    let ai = Ai::from_input(settings(&server.url, "fixture", Some("token"))).unwrap();
    let candidates: Vec<Candidate> = (0..21)
        .map(|id| {
            serde_json::from_value(json!({
                "id":id.to_string(),"provider":"tmdb","title":format!("Film {id}"),"year":2024,
                "match_titles":["a","b","c","d","e","f","hidden"],"original_languages":["en"],
                "cover_url":"private"
            }))
            .unwrap()
        })
        .collect();
    let client = client();
    let request = || ai.suggest(&client, MediaKind::Movie, "Film", Some(2024), &candidates);
    let reply = request().await.unwrap();
    assert_eq!(reply.index, Some(19));
    assert!(reply.confident);
    assert!(request().await.err().unwrap().contains("范围"));
    assert!(request().await.err().unwrap().contains("有效"));
    assert!(request().await.err().unwrap().contains("请求失败"));
    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    let (headers, body) = &requests[0];
    assert_eq!(headers["authorization"], "Bearer token");
    assert_eq!(body["model"], "fixture");
    assert_eq!(body["response_format"]["type"], "json_object");
    for field in ["thinking", "max_tokens", "temperature"] {
        assert!(body.get(field).is_none());
    }
    let data: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(data["kind"], "movie");
    assert_eq!(data["candidates"].as_array().unwrap().len(), 20);
    assert_eq!(
        data["candidates"][19],
        json!({"index":19,"title":"Film 19","provider":"tmdb","year":2024,"aliases":["a","b","c","d","e","f"]})
    );
}

#[tokio::test]
async fn search_titles_must_be_nonempty_short_and_single_line() {
    let server = Fixture::chat(
        [
            "   ".to_owned(),
            "片".repeat(161),
            "one\ntwo".to_owned(),
            format!(" {} ", "片".repeat(160)),
        ]
        .into_iter()
        .map(|title| json!({"search_title":title})),
    )
    .await;
    let ai = Ai::from_input(settings(&server.url, "fixture", None)).unwrap();
    let client = client();
    for expected in [None, None, None, Some("片".repeat(160))] {
        let reply = ai
            .suggest(&client, MediaKind::Series, "series", None, &[])
            .await
            .unwrap();
        assert_eq!(reply.search_title, expected);
        assert!(!reply.confident);
    }
    assert!(
        server
            .requests()
            .iter()
            .all(|(headers, _)| !headers.contains_key("authorization"))
    );
}
