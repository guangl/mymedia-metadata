use super::lookup;
use crate::av::{Identifier, tests::fixture};
use reqwest::Client;
use serde_json::json;

#[tokio::test]
async fn reads_only_matching_dvd_pages_and_falls_back_to_the_social_image() {
    let page = r#"
    <meta property="og:image" content="/cover.jpg">
    <div class="movietable">
      <p class="mb-1">No label</p>
      <p class="mb-1"><b>DVD ID:</b>ABC-123</p>
      <p class="mb-1"><b>Runtime:</b>120 min</p>
      <p class="mb-1"><b>Director:</b><a href="/people/1">A</a></p>
      <p class="mb-1"><b>Genre(s):</b><a href="http://example.com/">Travel</a></p>
      <p class="mb-1"><b>Idol(s)/Actress(es):</b><a href="/people/2">B</a></p>
      <div><h4 class="subhead">About DVD</h4> An original description. </div>
      <div data-favoritecount="9"></div>
    </div>
    <div class="image-gallery-section"><a data-image-src="/gallery.jpg"><img src="/preview.jpg"></a>
      <a data-image-src="http://unsafe.invalid/"><img></a>
      <a data-image-src="/two.jpg"><img></a></div>
    <div id="thumbnailContainer"><img src="https://user@example.com/preview.jpg"></div>
    <div id="jav-player"><source src="https://:secret@example.com/sample.mp4"></div>"#;
    let code = Identifier::parse("ABC-123").unwrap();
    let client = Client::new();
    let result = fixture(
        vec![("/movies/abc-123/", Ok(page.into()))],
        lookup(&client, &code),
    )
    .await;
    assert_eq!(result.status, "ok");
    assert_eq!(result.fields["runtime_minutes"], 120);
    assert_eq!(
        result.fields["cover_url"],
        "https://www.javdatabase.com/cover.jpg"
    );
    assert_eq!(result.fields["directors"], json!(["A"]));
    assert_eq!(result.data["favorite_count"], 9);
    assert_eq!(result.data["gallery"].as_array().unwrap().len(), 2);
    assert_eq!(
        result.data["gallery"][1]["full_url"],
        "https://www.javdatabase.com/two.jpg"
    );
    assert!(result.data["gallery"][1]["thumbnail_url"].is_null());
    assert_eq!(result.data["site_description"], "An original description.");
    assert!(result.data["poster_url"].is_null() && result.data["trailer_url"].is_null());
    let other = fixture(
        vec![("/movies/abc-123/", Ok(page.replace("ABC-123", "ABC-124")))],
        lookup(&client, &code),
    )
    .await;
    assert_eq!(other.status, "not_found");
}
