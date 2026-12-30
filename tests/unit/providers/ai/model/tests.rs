use super::Model;
use crate::ai::tests::{Fixture, client};
use crate::tests::log_only_host;
use axum::http::StatusCode;
use reqwest::Url;
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn model(url: &str) -> Model {
    Model {
        endpoint: Url::parse(url).unwrap(),
        model: "fixture".into(),
        api_key: Some("private-token".into()),
        deepseek_format: true,
    }
}

#[tokio::test]
async fn rejects_failed_truncated_or_oversized_chat_responses_without_leaking_payloads() {
    let _subscriber = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish(),
    );
    let fixture = Fixture::raw([
        (StatusCode::UNAUTHORIZED, "private-token".to_owned()),
        (StatusCode::OK, "x".repeat(256 * 1024 + 1)),
        (StatusCode::OK, "invalid".to_owned()),
        (
            StatusCode::OK,
            json!({"choices":[{"finish_reason":"length","message":{"content":"{}"}}]}).to_string(),
        ),
        (StatusCode::OK, json!({"choices":[]}).to_string()),
        (
            StatusCode::OK,
            json!({"choices":[{"message":{"content":"{}"}}]}).to_string(),
        ),
    ])
    .await;
    let client = client();
    let model = model(&fixture.url);
    let call = || {
        model.complete(
            &client,
            "prompt",
            json!({"title":"Film"}),
            256,
            Duration::from_secs(3),
        )
    };
    for expected in ["请求失败", "过大", "格式无效", "不完整", "未返回可用结果"]
    {
        let error = call().await.unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("private-token"));
    }
    assert_eq!(call().await.unwrap(), "{}");
    let requests = fixture.requests();
    assert_eq!(requests.len(), 6);
    let (headers, body) = &requests[0];
    assert_eq!(headers["authorization"], "Bearer private-token");
    assert_eq!(body["max_tokens"], 256);
    assert_eq!(body["thinking"]["type"], "disabled");
    assert_eq!(body["temperature"], 0.1);
    assert_eq!(
        body["messages"][0],
        json!({"role":"system","content":"prompt"})
    );
}

#[tokio::test]
async fn distinguishes_a_truncated_response_body_from_a_failed_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model = model(&format!("http://{}/", listener.local_addr().unwrap()));
    let serve = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let n = socket.read(&mut request).await.unwrap();
        assert!(n > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    });
    let client = client();
    let call = || model.complete(&client, "prompt", json!({}), 256, Duration::from_secs(3));
    assert!(
        crate::tests::PEER_ONLY
            .scope((), call())
            .await
            .unwrap_err()
            .contains("元数据服务")
    );
    assert_eq!(call().await.unwrap_err(), "无法读取 AI 响应");
    serve.await.unwrap();
    assert!(call().await.unwrap_err().contains("无法连接"));
}

#[tokio::test]
async fn model_failure_logs_status_without_credentials_or_body() {
    let Some(log) = log_only_host() else { return };
    let fixture = Fixture::raw([(StatusCode::UNAUTHORIZED, "private-body".into())]).await;
    let result = model(&fixture.url)
        .complete(&client(), "prompt", json!({}), 256, Duration::from_secs(3))
        .await;
    assert!(result.is_err());
    let text = log.lock().unwrap().join(" ");
    assert!(
        text.contains("AI 服务请求失败") && text.contains("401"),
        "{text}"
    );
    assert!(!text.contains("private-token") && !text.contains("private-body"));
}
