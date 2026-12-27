use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use metadata_providers::{
    Catalog,
    api::{Backend, Details, Problem, Search, Validate},
    document::Document,
};
use std::{sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::timeout};

struct Service {
    backend: Backend,
    authorization: String,
    permits: Semaphore,
}

type Shared = Arc<Service>;

async fn guard(State(state): State<Shared>, request: Request, next: Next) -> Response {
    if request
        .headers()
        .get(header::AUTHORIZATION)
        .map(|v| v.as_bytes())
        != Some(state.authorization.as_bytes())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(_permit) = state.permits.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let mut response = timeout(Duration::from_secs(60), next.run(request))
        .await
        .unwrap_or_else(|_| StatusCode::GATEWAY_TIMEOUT.into_response());
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

// Keep upstream status and retry vetoes, but never relay error bodies or redirects.
async fn document(State(state): State<Shared>, Json(query): Json<Document>) -> Response {
    let Backend::Local(catalog) = &state.backend else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(request) = catalog.document(&query) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(mut upstream) = request.send().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    if !upstream.status().is_success() {
        if upstream.status().is_redirection() {
            return StatusCode::UNPROCESSABLE_ENTITY.into_response();
        }
        let mut failure = upstream.status().into_response();
        if upstream.headers().contains_key(header::RETRY_AFTER) {
            failure
                .headers_mut()
                .insert(header::RETRY_AFTER, header::HeaderValue::from_static("60"));
        }
        return failure;
    }
    let mut bytes = Vec::new();
    loop {
        match upstream.chunk().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() <= 8 * 1024 * 1024 => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(Some(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
            Ok(None) => break,
        }
    }
    ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
}

fn problem(error: String) -> (StatusCode, Json<Problem>) {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(Problem { error }))
}

pub(super) fn router(catalog: Catalog, token: String) -> Result<Router, &'static str> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("请设置 MYMEDIA_METADATA_TOKEN");
    }
    let state = Arc::new(Service {
        backend: Backend::Local(Box::new(catalog)),
        authorization: format!("Bearer {token}"),
        permits: Semaphore::new(8),
    });
    Ok(Router::new()
        .route("/v1/search/document", post(document))
        .route("/v1/work/document", post(document))
        .route(
            "/v1/search",
            post(
                |State(s): State<Shared>, Json(q): Json<Search>| async move {
                    s.backend.search(q).await.map(Json).map_err(problem)
                },
            ),
        )
        .route(
            "/v1/details",
            post(
                |State(s): State<Shared>, Json(q): Json<Details>| async move {
                    s.backend.details(q).await.map(Json).map_err(problem)
                },
            ),
        )
        .route(
            "/v1/validate",
            post(
                |State(s): State<Shared>, Json(q): Json<Validate>| async move {
                    s.backend.validate(q).await.map(Json).map_err(problem)
                },
            ),
        )
        .layer(DefaultBodyLimit::max(4096))
        .route_layer(middleware::from_fn_with_state(state.clone(), guard))
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .with_state(state))
}
