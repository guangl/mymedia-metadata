use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use connectrpc::{ConnectError, RequestContext, Response as Reply, ServiceRequest, ServiceResult};
use metadata_providers::mymedia::metadata::v1::{
    ArtworkRequest, ArtworkResponse, DetailsRequest, DetailsResponse, DocumentRequest,
    DocumentResponse, LookupRequest, LookupResponse, MetadataService, ResolveRequest,
    ResolveResponse, SearchRequest, SearchResponse, SegmentsRequest, SegmentsResponse,
    SubscriptionRequest, SubscriptionResponse, TransferRequest, TransferResponse, ValidateRequest,
    ValidateResponse,
};
use metadata_providers::{
    Catalog, CatalogFactory,
    api::{Details, Search, Validate},
    artwork,
    document::Document,
    subscriptions::Query as Subscription,
    transfer::Query as Transfer,
};
use reqwest::RequestBuilder;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::timeout};

struct Service {
    catalog: CatalogFactory,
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
    let seconds = if request.uri().path().ends_with("/Transfer") {
        1200
    } else {
        60
    };
    with_deadline(next.run(request), seconds).await
}

pub(super) async fn with_deadline(
    future: impl Future<Output = Response>,
    seconds: u64,
) -> Response {
    let mut response = timeout(Duration::from_secs(seconds), future)
        .await
        .unwrap_or_else(deadline_exceeded);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn deadline_exceeded(_: tokio::time::error::Elapsed) -> Response {
    StatusCode::GATEWAY_TIMEOUT.into_response()
}

async fn upstream(
    request: RequestBuilder,
    lookup: Option<&Subscription>,
) -> Result<Value, ConnectError> {
    let mut response = request
        .send()
        .await
        .map_err(|_| ConnectError::unavailable("来源连接失败"))?;
    let status = response.status();
    if !status.is_success() {
        if status == StatusCode::MOVED_PERMANENTLY
            && let Some(query) = lookup
            && let Some(id) = response
                .headers()
                .get(header::LOCATION)
                .and_then(|h| h.to_str().ok())
                .and_then(|url| query.lookup_id(url))
        {
            return Ok(json!({"id":id}));
        }
        let mut error = match status {
            StatusCode::NOT_FOUND => ConnectError::not_found("未找到来源资料"),
            StatusCode::UNAUTHORIZED => ConnectError::unauthenticated("来源拒绝授权"),
            StatusCode::FORBIDDEN => ConnectError::permission_denied("来源拒绝访问"),
            StatusCode::TOO_MANY_REQUESTS => ConnectError::resource_exhausted("来源限流"),
            _ if status.is_server_error() => ConnectError::unavailable("来源暂不可用"),
            _ => ConnectError::failed_precondition("来源拒绝请求"),
        };
        if response.headers().contains_key(header::RETRY_AFTER) {
            error
                .response_headers_mut()
                .insert(header::RETRY_AFTER, header::HeaderValue::from_static("60"));
        }
        return Err(error);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ConnectError::unavailable("来源响应中断"))?
    {
        if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
            return Err(ConnectError::resource_exhausted("来源响应过大"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| ConnectError::data_loss("来源返回的 JSON 无法解析"))
}

fn invalid() -> ConnectError {
    ConnectError::invalid_argument("无效的查询参数")
}
fn parse<T: serde::de::DeserializeOwned>(data: Value) -> Result<T, ConnectError> {
    serde_json::from_value(data).map_err(|_| invalid())
}

#[allow(refining_impl_trait)]
impl MetadataService for Service {
    async fn transfer(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, TransferRequest>,
    ) -> ServiceResult<TransferResponse> {
        let query: Transfer =
            serde_json::from_str(&r.to_owned_message().query_json).map_err(|_| invalid())?;
        let data = self
            .catalog
            .for_request()
            .transfer(query)
            .await
            .map_err(ConnectError::unavailable)?;
        Reply::ok(TransferResponse {
            data,
            ..Default::default()
        })
    }

    async fn artwork(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, ArtworkRequest>,
    ) -> ServiceResult<ArtworkResponse> {
        let request = r.to_owned_message();
        let image = artwork::retrieve(&request.address, request.cover)
            .await
            .map_err(ConnectError::unavailable)?
            .ok_or_else(|| ConnectError::not_found("无法获取来源图片"))?;
        Reply::ok(ArtworkResponse {
            image,
            ..Default::default()
        })
    }

    async fn resolve(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, ResolveRequest>,
    ) -> ServiceResult<ResolveResponse> {
        let data = self
            .catalog
            .for_request()
            .resolve(r.to_owned_message())
            .await?;
        Reply::ok(ResolveResponse {
            result_json: data.to_string(),
            ..Default::default()
        })
    }

    async fn lookup(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, LookupRequest>,
    ) -> ServiceResult<LookupResponse> {
        let data = self
            .catalog
            .for_request()
            .lookup(r.to_owned_message())
            .await?;
        Reply::ok(LookupResponse {
            fields_json: data.to_string(),
            ..Default::default()
        })
    }

    async fn search(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, SearchRequest>,
    ) -> ServiceResult<SearchResponse> {
        let request = r.to_owned_message();
        let query: Search = parse(json!({
            "kind": request.kind,
            "query": request.query,
            "language": request.language,
            "provider": request.provider,
        }))?;
        let year = request
            .year
            .map(u16::try_from)
            .transpose()
            .map_err(|_| invalid())?;
        let (result, selected) = if request.select_match {
            self.catalog
                .for_request()
                .search_match(query, year, request.manual)
                .await
        } else {
            self.catalog
                .for_request()
                .search(query)
                .await
                .map(|hits| (hits, None))
        }
        .map_err(ConnectError::failed_precondition)?;
        Reply::ok(SearchResponse {
            result_json: json!(result).to_string(),
            selected: selected.map(|index| index as u32),
            ..Default::default()
        })
    }

    async fn details(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, DetailsRequest>,
    ) -> ServiceResult<DetailsResponse> {
        let q: Details = parse(json!(r.to_owned_message()))?;
        let result = self
            .catalog
            .for_request()
            .details(q)
            .await
            .map_err(ConnectError::failed_precondition)?;
        Reply::ok(DetailsResponse {
            result_json: json!(result).to_string(),
            ..Default::default()
        })
    }

    async fn validate(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, ValidateRequest>,
    ) -> ServiceResult<ValidateResponse> {
        let request = r.to_owned_message();
        if request.check_matching {
            return Reply::ok(ValidateResponse {
                matching_configured: self.catalog.for_request().matching_configured(),
                ..Default::default()
            });
        }
        let q: Validate = parse(json!({"provider":request.provider}))?;
        self.catalog
            .for_request()
            .validate(q.provider)
            .await
            .map_err(ConnectError::failed_precondition)?;
        Reply::ok(ValidateResponse::default())
    }

    async fn document(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, DocumentRequest>,
    ) -> ServiceResult<DocumentResponse> {
        let v = r.to_owned_message();
        let q = Document {
            provider: parse(json!(v.provider))?,
            movie: v.movie,
            language: v.language,
            operation: serde_json::from_str(&v.operation_json).map_err(|_| invalid())?,
        };
        let result = upstream(
            self.catalog
                .for_request()
                .document(&q)
                .ok_or_else(invalid)?,
            None,
        )
        .await?;
        Reply::ok(DocumentResponse {
            result_json: result.to_string(),
            ..Default::default()
        })
    }

    async fn segments(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, SegmentsRequest>,
    ) -> ServiceResult<SegmentsResponse> {
        let results = r
            .to_owned_message()
            .lookup(None)
            .await
            .ok_or_else(invalid)?;
        Reply::ok(results)
    }

    async fn subscription(
        &self,
        _: RequestContext,
        r: ServiceRequest<'_, SubscriptionRequest>,
    ) -> ServiceResult<SubscriptionResponse> {
        let q: Subscription =
            serde_json::from_str(&r.to_owned_message().query_json).map_err(|_| invalid())?;
        let result = upstream(
            self.catalog
                .for_request()
                .subscription(&q)
                .ok_or_else(invalid)?,
            Some(&q),
        )
        .await?;
        Reply::ok(SubscriptionResponse {
            result_json: result.to_string(),
            ..Default::default()
        })
    }
}

pub(super) fn router(catalog: Catalog, token: String) -> Result<Router, &'static str> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("请设置 MYMEDIA_METADATA_TOKEN");
    }
    let state = Arc::new(Service {
        catalog: catalog.into_factory(),
        authorization: format!("Bearer {token}"),
        permits: Semaphore::new(8),
    });
    let mut routes = connectrpc::Router::new().add_service(state.clone());
    for method in [
        "Artwork",
        "Lookup",
        "Search",
        "Details",
        "Validate",
        "Document",
        "Segments",
        "Subscription",
    ] {
        let path = format!("/mymedia.metadata.v1.MetadataService/{method}");
        routes = routes.with_route_limits(
            &path,
            connectrpc::Limits::default().with_max_request_body_size(4096),
        );
    }
    let rpc = routes
        .with_route_limits(
            "/mymedia.metadata.v1.MetadataService/Transfer",
            connectrpc::Limits::default()
                .with_max_request_body_size(16 << 20)
                .with_max_message_size(257 << 20),
        )
        .with_route_limits(
            "/mymedia.metadata.v1.MetadataService/Resolve",
            connectrpc::Limits::default().with_max_request_body_size(64 * 1024),
        )
        .into_axum_service();
    Ok(Router::new()
        .route_service("/mymedia.metadata.v1.MetadataService/{method}", rpc)
        .route_layer(middleware::from_fn_with_state(state, guard))
        .route("/health", get(|| async { StatusCode::NO_CONTENT })))
}
