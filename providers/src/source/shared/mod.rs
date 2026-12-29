// Coalesce concurrent reads and reuse fresh episode metadata between scans.
use super::{Fetch, Source, fail, fetch};
use crate::reuse;
use crate::source::Result;
use connectrpc::{ConnectError, ErrorCode};
use reqwest::{Request, RequestBuilder};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;

const MAX_AGE: Duration = Duration::from_secs(15 * 60);
const MAX_BYTES: usize = 48 * 1024 * 1024;
const MAX_ENTRIES: usize = 1024;

// Charge the cache for the parsed tree, including spare array capacity and
// an allowance for map nodes. Only the immutable tree is retained.
fn heap_size(value: &Value) -> usize {
    match value {
        Value::String(s) => s.capacity(),
        Value::Array(rows) => {
            rows.capacity() * size_of::<Value>() + rows.iter().map(heap_size).sum::<usize>()
        }
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| {
                size_of::<(String, Value)>() + 64 + key.capacity() + heap_size(value)
            })
            .sum(),
        _ => 0,
    }
}

const COOLDOWN: Duration = Duration::from_secs(60);
// The metadata queue allows retry delays as short as five seconds. An old
// outage must not consume those retries without making a new request.
const MIN_RETRY_DELAY: Duration = Duration::from_secs(5);
type Response = Arc<OnceCell<std::result::Result<(Arc<Value>, usize), (Instant, ConnectError)>>>;
struct Entry {
    started: Instant,
    response: Response,
}
type Cache = HashMap<blake3::Hash, Entry>;
/// Scope is selected by the caller. Standalone requests never share a map.
#[derive(Clone, Default)]
pub struct Responses(Arc<Mutex<Cache>>);

fn slot(cache: &mut Cache, key: blake3::Hash, since: Instant, due: Instant) -> Response {
    if let Some(entry) = cache.get(&key)
        && entry.started >= since
        && entry.started.elapsed() < MAX_AGE
        && !matches!(entry.response.get(), Some(Err((at, error))) if at.elapsed() >= COOLDOWN
            || *at < due && at.elapsed() >= MIN_RETRY_DELAY && Source::transient(error))
    {
        return entry.response.clone();
    }
    let response = Response::default();
    cache.insert(
        key,
        Entry {
            started: Instant::now(),
            response: response.clone(),
        },
    );
    if cache.len() > MAX_ENTRIES {
        trim(cache);
    }
    response
}

fn trim(cache: &mut Cache) {
    cache.retain(|_, entry| entry.started.elapsed() < MAX_AGE);
    let size = |entry: &Entry| {
        entry
            .response
            .get()
            .and_then(|v| v.as_ref().ok())
            .map_or(0, |(_, size)| *size)
    };
    let mut total: usize = cache.values().map(size).sum();
    while total > MAX_BYTES || cache.len() > MAX_ENTRIES {
        let (&key, entry) = cache
            .iter()
            .min_by_key(|(_, entry)| entry.started)
            .expect("an over-budget cache contains at least one entry");
        total -= size(entry);
        cache.remove(&key);
    }
}

impl Source {
    // MediaWiki can report an API failure inside a successful HTTP response.
    // Apply the same check to prior responses and newly fetched documents.
    fn wiki_error<'a>(&self, value: &'a Value) -> Option<&'a str> {
        if !matches!(self.name.as_str(), "wikidata" | "wikipedia") {
            return None;
        }
        let error = value
            .get("error")
            .filter(|v| !v.is_null())
            .or_else(|| value["errors"].as_array()?.first())?;
        Some(error["code"].as_str().unwrap_or("unknown"))
    }

    async fn checked_fetch(&self, request: RequestBuilder) -> Result<Value> {
        // One operation owns all attempts, including an explicit wiki busy reply.
        let direct = self.executor.as_ref().and_then(|e| e.read_retries());
        let mut remaining = direct.unwrap_or(u8::from(self.name == "wikidata"));
        let read = remaining > 0
            && request
                .try_clone()
                .and_then(|r| r.build().ok())
                .is_some_and(|r| r.method() == reqwest::Method::GET);
        let mut next = request;
        let mut delay = Duration::from_millis(250);
        let data = loop {
            let backup = if read && remaining > 0 {
                next.try_clone()
            } else {
                None
            };
            let response = fetch(next).await;
            let Some(request) = backup else {
                break response?;
            };
            let wait = match &response {
                Err(error) if direct.is_some() && Self::transient(error) => delay,
                Ok(data) if self.wiki_error(data) == Some("cirrussearch-too-busy-error") => {
                    Duration::from_secs(2)
                }
                _ => break response?,
            };
            remaining -= 1;
            tokio::time::sleep(wait).await;
            delay = (delay * 2).min(Duration::from_secs(4));
            next = request;
        };
        match self.wiki_error(&data) {
            None if !reuse::api_error(&data) => Ok(data),
            Some("missingtitle") => Err(ConnectError::not_found("来源页面不存在")),
            Some("cirrussearch-too-busy-error" | "maxlag" | "ratelimited") => {
                Err(ConnectError::resource_exhausted("元数据来源繁忙"))
            }
            _ => Err(ConnectError::failed_precondition("元数据来源未能完成请求")),
        }
    }

    // Include POST search filters and credential changes without retaining plaintext keys.
    fn request_key(&self, library: &str, request: &RequestBuilder) -> Option<blake3::Hash> {
        let req = request.try_clone().and_then(|copy| copy.build().ok())?;
        self.key_for_request(library, &req)
    }

    fn key_for_request(&self, library: &str, req: &Request) -> Option<blake3::Hash> {
        let mut hash = blake3::Hasher::new();
        if let Some(retries) = self.executor.as_ref().and_then(|e| e.read_retries()) {
            hash.update(&[retries]);
        }
        for part in [
            library,
            &self.name,
            &self.lang,
            &self.kind,
            &self.key,
            req.method().as_str(),
            req.url().as_str(),
        ] {
            hash.update(&(part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        if let Some(auth) = req.headers().get(reqwest::header::AUTHORIZATION) {
            hash.update(&(auth.as_bytes().len() as u64).to_le_bytes());
            hash.update(auth.as_bytes());
        }
        if let Some(body) = req.body() {
            hash.update(body.as_bytes()?);
        }
        Some(hash.finalize())
    }

    pub(super) async fn shared(&self, request: RequestBuilder) -> Result<Arc<Value>> {
        self.shared_checked(request, &|_| true).await
    }

    pub(super) async fn shared_checked(
        &self,
        request: RequestBuilder,
        valid: &(dyn Fn(&Value) -> bool + Sync),
    ) -> Result<Arc<Value>> {
        let checked = |value: Arc<Value>| valid(&value).then_some(value).ok_or_else(fail);
        let Some((library, due)) = &self.batch else {
            return checked(Arc::new(self.checked_fetch(request).await?));
        };
        let Some(key) = self.request_key(library, &request) else {
            return checked(Arc::new(self.checked_fetch(request).await?));
        };
        let persistent = request
            .try_clone()
            .and_then(|r| r.build().ok())
            .is_some_and(|r| {
                (r.method() == reqwest::Method::GET && !r.url().path().contains("/search/"))
                    || r.url()
                        .path()
                        .ends_with("/mymedia.metadata.v1.MetadataService/Lookup")
            });
        let since = if self.refresh == Some(false) {
            Instant::now()
                .checked_sub(if persistent { MAX_AGE } else { COOLDOWN })
                .unwrap_or(*due)
        } else {
            *due
        };
        let response = slot(&mut self.responses.0.lock().unwrap(), key, since, *due);
        if let Some(Ok((value, _))) = response.get() {
            return checked(value.clone());
        }
        let result = response
            .get_or_init(|| async {
                let data = self
                    .load_response(key, request, persistent, valid)
                    .await
                    .map_err(|e| (Instant::now(), e))?;
                let size = heap_size(&data);
                Ok((Arc::new(data), size))
            })
            .await;
        if matches!(result, Err((_, e)) if !matches!(e.code, ErrorCode::DeadlineExceeded | ErrorCode::Unavailable | ErrorCode::NotFound))
        {
            let mut cache = self.responses.0.lock().unwrap();
            if cache
                .get(&key)
                .is_some_and(|e| Arc::ptr_eq(&response, &e.response))
            {
                cache.remove(&key);
            }
        }
        trim(&mut self.responses.0.lock().unwrap());
        let (value, _) = result.as_ref().map_err(|(_, e)| e.clone())?;
        checked(value.clone())
    }

    async fn load_response(
        &self,
        key: blake3::Hash,
        request: RequestBuilder,
        persistent: bool,
        valid: &(dyn Fn(&Value) -> bool + Sync),
    ) -> Result<Value> {
        let operation = async move {
            let value = self.checked_fetch(request).await?;
            if !valid(&value) {
                return Err(fail());
            }
            Ok(value)
        };
        match &self.executor {
            Some(executor) if persistent => {
                executor
                    .execute(Fetch {
                        key,
                        refresh: self.force(),
                        valid,
                        request: Box::pin(operation),
                    })
                    .await
            }
            _ => operation.await,
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/providers/source/shared/tests.rs"]
mod tests;
