//! Cover selection uses the front panel of a jacket. Storage stays on the host.
use super::Library;
use crate::transfer::Query;
use reqwest::{Client, Url};
use std::collections::HashSet;

fn front_width(width: usize, height: usize) -> usize {
    if width > height { width / 2 } else { width }
}

pub(super) fn content_id(number: &str) -> Option<String> {
    let (prefix, n) = number.split_once('-')?;
    if prefix.is_empty()
        || n.is_empty()
        || !prefix.chars().all(|c| c.is_ascii_alphabetic())
        || !n.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(format!("{}{n:0>5}", prefix.to_ascii_lowercase()))
}

fn jacket_url(number: &str) -> Option<String> {
    let id = content_id(number)?;
    Some(format!(
        "https://pics.dmm.co.jp/digital/video/{id}/{id}pl.jpg"
    ))
}

fn allowed_url(address: &str) -> Option<Url> {
    let url = Url::parse(address).ok()?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("pics.dmm.co.jp" | "www.javdatabase.com")
        )
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
    {
        return None;
    }
    Some(url)
}

pub(crate) async fn private_poster(client: &Client, address: &str) -> Option<(usize, Vec<u8>)> {
    download(client, allowed_url(address)?).await
}

pub(super) async fn download(client: &Client, url: Url) -> Option<(usize, Vec<u8>)> {
    if crate::peer_only() {
        return None;
    }

    #[cfg(debug_assertions)]
    let url = match std::env::var("MYMEDIA_FIXTURE_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
    {
        Some(port) => Url::parse(&format!("http://127.0.0.1:{port}/images{}", url.path()))
            .expect("loopback URL with a numeric port and an already parsed path"),
        None => url,
    };
    let request = client.get(url);
    #[cfg(test)]
    let request = crate::tests::routed(request);
    let mut response = request.send().await.ok()?;
    const LIMIT: u64 = 8 * 1024 * 1024;
    if !response.status().is_success() || response.content_length().unwrap_or(0) > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > LIMIT as usize {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let dimensions = imagesize::blob_size(&bytes).ok()?;
    Some((front_width(dimensions.width, dimensions.height), bytes))
}

pub(super) async fn choose(
    client: &Client,
    library: &impl Library,
    number: &str,
    cover: String,
    alternate: String,
    previous: String,
) -> Option<String> {
    let (w, h, stored) = library.cover_info(&previous).await;
    if h > w && w >= 320 {
        return None;
    }
    let mut best = front_width(w, h);
    let mut preview = None;
    let mut seen = HashSet::new();
    for address in [
        cover,
        jacket_url(number).unwrap_or_default(),
        alternate,
        previous,
    ] {
        if address.is_empty() || !seen.insert(address.clone()) {
            continue;
        }
        let image = match library.peer() {
            Some(peer) => {
                if allowed_url(&address).is_none() {
                    continue;
                }
                peer.transfer(Query::Jacket(address)).await.ok()
            }
            None => private_poster(client, &address).await,
        };
        let Some((width, bytes)) = image else {
            continue;
        };
        if width < best {
            continue;
        }
        if width >= 320 {
            if let Some(poster) = library.import_cover(bytes).await {
                return Some(poster);
            }
        } else if width > best {
            best = width;
            preview = Some(bytes);
        }
    }
    if stored {
        return None;
    }
    library.import_cover(preview?).await
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/av/poster/tests.rs"]
mod tests;
