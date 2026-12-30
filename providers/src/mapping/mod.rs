//! Parse and verify provider archives on the service before transferring selected data.
pub use archive::{Archive, archive};
pub use ratings::ratings;
use reqwest::Client;
pub use snapshot::{Record, Snapshot, snapshot};

mod archive;
pub mod episode;
mod ratings;
mod snapshot;

type Result<T> = std::result::Result<T, &'static str>;

fn fixture() -> Option<u16> {
    #[cfg(debug_assertions)]
    return std::env::var("MYMEDIA_MAPPING_FIXTURE_PORT")
        .ok()
        .and_then(|port| port.parse().ok());
    #[cfg(not(debug_assertions))]
    None
}

async fn download(client: &Client, url: String, max: usize) -> Result<Vec<u8>> {
    if crate::peer_only() {
        return Err("请通过元数据服务访问来源");
    }

    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| "release download failed")?;
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.map_err(|_| "release interrupted")? {
        if bytes.len() + part.len() > max {
            return Err("oversized snapshot");
        }
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/mapping/tests.rs"]
pub(crate) mod tests;

pub enum Feed {
    Anime,
    Ratings,
}
impl Feed {
    pub fn schedule(&self, success: bool) -> (&'static str, bool, Option<i32>, Option<i32>) {
        match self {
            Self::Anime => ("Bangumi", true, success.then_some(1), None),
            Self::Ratings => ("IMDb", false, None, success.then_some(7)),
        }
    }
}
