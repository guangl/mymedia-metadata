//! Public provider images. Validate before each request, including redirects.
//! A configured metadata endpoint is authoritative, even on failure.
use crate::{
    api::Endpoint,
    fields::valid_artwork,
    mymedia::metadata::v1::{ArtworkRequest, ArtworkResponse},
};
use reqwest::{Client, Url, header, redirect::Policy};
use std::{sync::LazyLock, time::Duration};
use tokio::sync::Semaphore;

#[cfg(test)]
#[path = "../../../tests/unit/providers/artwork/tests.rs"]
mod tests;

const MAX_BYTES: usize = 12 * 1024 * 1024;
pub const BACKDROP_SIZES: (&str, &str) = ("/w500/", "/w1280/");
pub const TMDB_BASE: &str = "https://image.tmdb.org/t/p/";
static CLIENT: LazyLock<reqwest::Result<Client>> = LazyLock::new(|| {
    Client::builder()
        .redirect(Policy::none())
        .user_agent("MyMedia/0.1 (home media library)")
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(10))
        .build()
});

pub fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && matches!(
            url.host_str(),
            Some(
                "image.tmdb.org"
                    | "artworks.thetvdb.com"
                    | "static.tvmaze.com"
                    | "lain.bgm.tv"
                    | "upload.wikimedia.org"
                    | "commons.wikimedia.org"
            )
        )
}

fn cover_url(url: &Url) -> bool {
    allowed(url)
        && matches!(
            url.host_str(),
            Some("image.tmdb.org" | "lain.bgm.tv" | "static.tvmaze.com" | "artworks.thetvdb.com")
        )
}

pub fn original_url(address: &str) -> Option<String> {
    let mut url = Url::parse(address).ok()?;
    if !cover_url(&url) || url.query().is_some() {
        return None;
    }
    let path = url.path();
    let original = match url.host_str() {
        Some("image.tmdb.org") => format!(
            "/t/p/original/{}",
            path.strip_prefix("/t/p/")?.split_once('/')?.1
        ),
        Some("lain.bgm.tv") => format!(
            "/pic/cover/l/{}",
            path.split_once("/pic/cover/")?.1.split_once('/')?.1
        ),
        Some("artworks.thetvdb.com") if path.starts_with("/banners/") => path.to_owned(),
        Some("static.tvmaze.com") if path.starts_with("/uploads/images/") => {
            path.replace("/medium_portrait/", "/original_untouched/")
        }
        _ => return None,
    };
    url.set_path(&original);
    Some(url.to_string())
}

pub fn tmdb_parts(address: &str) -> Option<(&str, &str)> {
    let (size, name) = address.strip_prefix(TMDB_BASE)?.split_once('/')?;
    valid_artwork(size, name).then_some((size, name))
}

pub fn tmdb_url(size: &str, name: &str) -> Option<String> {
    valid_artwork(size, name).then(|| format!("{TMDB_BASE}{size}/{name}"))
}

pub fn preview(address: &str) -> Option<String> {
    let ("original", name) = tmdb_parts(address)? else {
        return None;
    };
    tmdb_url("w342", name)
}

pub fn extension(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Some("webp")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("gif")
    } else {
        None
    }
}

pub(crate) type Image = (Vec<u8>, &'static str);

pub async fn fetch(endpoint: Option<&Endpoint>, address: &str) -> Option<Vec<u8>> {
    fetch_image(endpoint, address, false)
        .await
        .map(|image| image.0)
}

pub async fn cover(endpoint: Option<&Endpoint>, address: &str) -> Option<Vec<u8>> {
    let (data, _) = fetch_image(endpoint, address, true).await?;
    let size = imagesize::blob_size(&data).ok()?;
    (size.width.saturating_mul(size.height) <= 40_000_000).then_some(data)
}

pub(crate) async fn fetch_image(
    endpoint: Option<&Endpoint>,
    address: &str,
    cover: bool,
) -> Option<Image> {
    let Some(endpoint) = endpoint else {
        return retrieve_image(address, cover).await.ok().flatten();
    };
    peer_image(endpoint, address, cover).await.ok().flatten()
}

pub(crate) async fn peer_image(
    endpoint: &Endpoint,
    address: &str,
    cover: bool,
) -> Result<Option<Image>, String> {
    if address.len() > 3072 || !Url::parse(address).is_ok_and(|url| policy(cover)(&url)) {
        return Ok(None);
    }
    let reply: Option<ArtworkResponse> = endpoint
        .post_optional(
            "Artwork",
            &ArtworkRequest {
                address: address.into(),
                cover,
                ..Default::default()
            },
        )
        .await?;
    checked_reply(reply.map(|r| r.image))
}

pub(crate) fn checked_reply(data: Option<Vec<u8>>) -> Result<Option<Image>, String> {
    data.map(|bytes| checked(bytes).ok_or_else(|| "元数据服务返回了无效图片".to_owned()))
        .transpose()
}

pub(crate) fn checked(data: Vec<u8>) -> Option<Image> {
    if data.len() > MAX_BYTES {
        return None;
    }
    extension(&data).map(|ext| (data, ext))
}

fn policy(cover: bool) -> fn(&Url) -> bool {
    if cover { cover_url } else { allowed }
}

pub async fn retrieve(address: &str, cover: bool) -> Result<Option<Vec<u8>>, &'static str> {
    Ok(retrieve_image(address, cover).await?.map(|image| image.0))
}

type ImageResult = Result<Option<Image>, &'static str>;
const UNAVAILABLE: &str = "图片来源暂不可用";

async fn retrieve_image(address: &str, cover: bool) -> ImageResult {
    if address.len() > 3072 {
        return Ok(None);
    }
    download_image(address, policy(cover), cover).await
}

pub(crate) async fn download(address: &str, validate: fn(&Url) -> bool) -> ImageResult {
    download_image(address, validate, false).await
}

async fn download_image(address: &str, validate: fn(&Url) -> bool, cover: bool) -> ImageResult {
    let Ok(url) = Url::parse(address) else {
        return Ok(None);
    };
    transfer(
        url,
        validate,
        cover,
        CLIENT.as_ref().ok(),
        &crate::source::NETWORK,
    )
    .await
}

async fn transfer(
    mut url: Url,
    validate: fn(&Url) -> bool,
    cover: bool,
    client: Option<&Client>,
    network: &Semaphore,
) -> ImageResult {
    if crate::peer_only() {
        return Ok(None);
    }

    let client = client.ok_or(UNAVAILABLE)?;
    let _permit = network.acquire().await.map_err(|_| UNAVAILABLE)?;
    for _ in 0..4 {
        if !validate(&url) {
            return Ok(None);
        }
        let target = target(&url, cover);
        let mut response = client
            .get(target)
            .header(header::ACCEPT, "image/*")
            .send()
            .await
            .map_err(|_| UNAVAILABLE)?;
        if response.status().is_redirection() {
            let Some(next) = response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|location| url.join(location).ok())
            else {
                return Ok(None);
            };
            url = next;
            continue;
        }
        if response.status().is_server_error() || matches!(response.status().as_u16(), 408 | 429) {
            return Err(UNAVAILABLE);
        }
        if !response.status().is_success() {
            return Ok(None);
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| UNAVAILABLE)? {
            if data.len() + chunk.len() > MAX_BYTES {
                return Ok(None);
            }
            data.extend_from_slice(&chunk);
        }
        return Ok(checked(data));
    }
    Ok(None)
}

fn target(url: &Url, _cover: bool) -> Url {
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::var("MYMEDIA_FIXTURE_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
    {
        let path = if _cover {
            url.path().strip_prefix("/t/p").unwrap_or(url.path())
        } else {
            url.path()
        };
        let mut target =
            Url::parse(&format!("http://127.0.0.1:{port}")).expect("numeric loopback address");
        target.set_path(&format!("/images{path}"));
        return target;
    }
    url.clone()
}
