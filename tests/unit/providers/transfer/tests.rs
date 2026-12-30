use super::{FAILED, Query, pack, receive};
use crate::collect::LookupResponse;
use crate::{api::Endpoint, mymedia::metadata::v1::TransferResponse};
use axum::http::Response;
use buffa::Message;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn reply(data: Vec<u8>) -> reqwest::Response {
    Response::new(data).into()
}

#[tokio::test]
async fn bounds_both_wire_size_and_expanded_json() {
    let expected = vec![0u8; 4096];
    let message = TransferResponse {
        data: pack(expected.clone()).await.unwrap(),
        ..Default::default()
    }
    .encode_to_vec();
    let len = message.len();
    assert_eq!(
        receive::<Vec<u8>>(reply(message.clone()), len - 1).await,
        Err(FAILED)
    );
    assert_eq!(
        receive::<Vec<u8>>(reply(message.clone()), len).await,
        Err(FAILED)
    );
    let size = serde_json::to_vec(&expected).unwrap().len();
    assert_eq!(
        receive::<Vec<u8>>(reply(message.clone()), size)
            .await
            .unwrap(),
        expected
    );
    let error = Response::builder()
        .status(StatusCode::BAD_GATEWAY)
        .body(message)
        .unwrap()
        .into();
    assert_eq!(receive::<Vec<u8>>(error, size).await, Err(FAILED));
    for bad in [
        vec![255],
        Vec::new(),
        TransferResponse {
            data: pack("invalid").await.unwrap(),
            ..Default::default()
        }
        .encode_to_vec(),
    ] {
        assert_eq!(receive::<Vec<u8>>(reply(bad), size).await, Err(FAILED));
    }
}

#[tokio::test]
async fn long_running_queries_propagate_peer_disconnects() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Endpoint::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "fixture",
    )
    .unwrap();
    drop(listener);
    assert_eq!(peer.transfer::<Vec<u8>>(Query::Evidence).await, Err(FAILED));
}

#[tokio::test]
async fn decodes_typed_movie_and_cover_transfers() {
    let record = json!({"query":"ABC-123"});
    let image = (420usize, vec![1u8, 2, 3]);
    let body = |data| {
        reply(
            TransferResponse {
                data,
                ..Default::default()
            }
            .encode_to_vec(),
        )
    };
    let encoded = body(pack(record.clone()).await.unwrap());
    assert_eq!(receive::<Value>(encoded, 4096).await.unwrap(), record);
    let encoded = body(pack(image.clone()).await.unwrap());
    assert_eq!(
        receive::<(usize, Vec<u8>)>(encoded, 4096).await.unwrap(),
        image
    );
    let encoded = body(pack(json!({"record":record})).await.unwrap());
    assert_eq!(
        receive::<LookupResponse>(encoded, 4096)
            .await
            .unwrap()
            .record,
        record
    );
}

#[tokio::test]
async fn refused_provider_and_invalid_identifiers_are_not_empty_transfers() {
    let catalog = crate::Catalog::new("", "").unwrap();
    crate::tests::PEER_ONLY
        .scope((), async {
            for q in [
                Query::Snapshot(String::new()),
                Query::Archive(String::new()),
                Query::Ratings(["tt1".into()].into_iter().collect()),
                Query::Manual("!".into()),
                Query::Private("!".into()),
                Query::Portrait("!".into(), 1),
            ] {
                assert!(catalog.transfer(q).await.is_err());
            }
        })
        .await;
}

#[tokio::test]
async fn truncated_transport_cannot_return_partial_data() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Endpoint::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "fixture",
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.read_exact(&mut [0; 4]).await.unwrap();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 90\r\nConnection: close\r\n\r\nabc")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    });
    assert_eq!(
        peer.transfer::<Vec<u8>>(Query::Directory).await,
        Err(FAILED)
    );
    server.await.unwrap();
}
