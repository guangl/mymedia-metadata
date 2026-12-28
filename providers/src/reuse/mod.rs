// Never keep request text or credentials in cache keys.
use serde_json::Value;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub fn digest(parts: &[&[u8]]) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    for part in parts {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    h.finalize()
}

struct Entry {
    key: blake3::Hash,
    saved: Instant,
    text: Option<String>,
}

// Bound both retained response bytes and the number of concurrent fills.
// Waiting on the same key never holds a database connection.
static BUCKETS: [Mutex<VecDeque<Entry>>; 128] = [const { Mutex::const_new(VecDeque::new()) }; 128];

// HTTP success alone does not mean a provider returned usable data. Recognize
// error envelopes before caching them, including a previously persisted result.
pub fn api_error(value: &Value) -> bool {
    value["success"] == false
        || value
            .get("error")
            .is_some_and(|error| !error.is_null() && error != false && error != 0 && error != "")
        || value["errors"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
        || value["status"]
            .as_u64()
            .is_some_and(|s| (400..600).contains(&s))
}

pub async fn recent<E>(
    key: blake3::Hash,
    fetch: impl Future<Output = Result<Option<String>, E>>,
) -> Result<Option<String>, E> {
    let mut bucket = BUCKETS[key.as_bytes()[0] as usize % BUCKETS.len()]
        .lock()
        .await;
    if let Some(cached) = lookup(&mut bucket, key) {
        return Ok(cached);
    }
    let text = fetch.await?;
    store(&mut bucket, key, &text);
    Ok(text)
}

fn lookup(bucket: &mut VecDeque<Entry>, key: blake3::Hash) -> Option<Option<String>> {
    bucket.retain(|entry| {
        entry.saved.elapsed() < Duration::from_secs(if entry.text.is_some() { 180 } else { 60 })
    });
    bucket
        .iter()
        .find(|entry| entry.key == key)
        .map(|entry| entry.text.clone())
}

fn store(bucket: &mut VecDeque<Entry>, key: blake3::Hash, text: &Option<String>) {
    let size = |v: &Option<String>| v.as_ref().map_or(0, String::len);
    if text.as_ref().is_none_or(|body| {
        body.len() <= 512 * 1024
            && serde_json::from_str::<Value>(body)
                .is_ok_and(|v| v.is_array() || v.is_object() && !api_error(&v))
    }) {
        while bucket.len() >= 32
            || bucket.iter().map(|e| size(&e.text)).sum::<usize>() + size(text) > 512 * 1024
        {
            bucket.pop_front();
        }
        bucket.push_back(Entry {
            key,
            saved: Instant::now(),
            text: text.clone(),
        });
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/reuse/tests.rs"]
mod tests;
