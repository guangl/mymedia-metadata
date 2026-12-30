use super::{art, douban, tvdb};
use super::{episodes, show, subject};
use crate::tests::websites;
use axum::{
    Router,
    http::{StatusCode, Uri},
    response::IntoResponse,
};

#[test]
fn verify_series_episode_coordinate_images_and_duplicates() {
    let html = r#"<div id="series_basic_info"><li><strong>TheTVDB.com Series ID</strong><span>309220</span></li></div>
    <div class="change_translation_text" data-language="zho" data-title="律师"><p>简介</p></div>"#;
    assert_eq!(show(html, "309220", "zh-CN").unwrap()["summary"], "简介");
    assert!(show(html, "1", "zh-CN").is_none());
    let row = r#"<li class="list-group-item"><h4><span class="episode-label">S01E02</span>
    <a href="/series/99/episodes/555">Title</a></h4><ul><li>April 24, 2016</li></ul>
    <div class="list-group-item-text"><p>Plot</p><img data-src="https://example.com/fake.jpg"></div></li>"#;
    let rows = episodes(row, "99").unwrap();
    assert_eq!(rows["S01E02"]["episodeAirDate"], "2016-04-24");
    assert_eq!(rows["S01E02"]["episodeSummary"], "Plot");
    assert!(rows["S01E02"]["still"].is_null());
    assert!(episodes(row, "other").is_none());
    assert!(episodes(&row.repeat(2), "99").unwrap()["S01E02"].is_null());
}

#[test]
fn douban_requires_imdb_type_and_subject() {
    let html = r#"<div id="info">tt5487318</div><script type="application/ld+json">{"@type":"TVSeries","name":"剧","url":"/subject/12/","director":[{"name":"导演"}]}</script>"#;
    assert_eq!(
        subject(html, "12", "tt5487318", false).unwrap()["directors"],
        "导演"
    );
    assert!(subject(html, "12", "tt5487318", true).is_none());
    assert!(subject(html, "12", "tt1234567", false).is_none());
    assert!(subject(html, "13", "tt5487318", false).is_none());
}

#[test]
fn tvdb_extracts_translations_cast_and_only_owned_artwork() {
    let mut html = String::from("<ul id='series_basic_info'><li>nothing</li>");
    for (label, value) in [
        ("TheTVDB.com Series ID", "10"),
        ("First Aired", "May 1, 2020"),
        ("Original Country", "Japan"),
        ("Original Language", "Japanese"),
        ("Genres", "Comedy"),
        ("Status", "Ended"),
        ("Other", "ignore"),
    ] {
        html.push_str(&format!(
            "<li><strong>{label}</strong><span>{value}</span></li>"
        ));
    }
    html.push_str(r#"</ul><a href="/other">x</a><a href="https://www.imdb.com/title/tt1/">bad</a>
    <div class="change_translation_text" data-language="eng" data-title="Story"><p>Plot</p></div>
    <div class="change_translation_text" data-language="jpn" data-title="物語"></div>
    <div id="people-actor"><h3>Jane<small>as May</small></h3><h3></h3></div>
    <img><img src="https://artworks.thetvdb.com/banners/posters/1.jpg"><img src="https://artworks.thetvdb.com/banners/posters/2.jpg">"#);
    for (lang, title) in [("en", "Story"), ("ja", "物語")] {
        let v = show(&html, "10", lang).unwrap();
        assert_eq!(v["date"], "2020-05-01");
        assert_eq!(v["actors"], "Jane");
        assert_eq!(v["characters"], "May");
        assert_eq!(v["title"], title);
        assert_eq!(v["summary"], "Plot");
        assert!(v["poster"].as_str().unwrap().ends_with("1.jpg"));
        assert!(v["imdb"].is_null());
    }
    for path in ["../bad", "a?query", &"x".repeat(400)] {
        assert!(!art(&format!(
            "https://artworks.thetvdb.com/banners/{path}"
        )));
    }
    assert!(episodes(r#"<li class="list-group-item"></li><li class="list-group-item"><span class="episode-label">S01E01</span></li>"#,"show").is_none());
}

#[tokio::test]
async fn tvdb_rejects_mismatches_and_keeps_series_when_guides_fail() {
    let app=Router::new().fallback(|uri:Uri|async move{
        let path=uri.path();
        let id=path.rsplit('/').next().unwrap();
        if path.contains("dereferrer") && id!="60" {return (StatusCode::FOUND,[("location",format!("https://thetvdb.com/series/{id}"))]).into_response();}
        if path.starts_with("/thetvdb.com/series/") && ["62","63","64","65"].contains(&id){
            let imdb=if id=="63"{""}else{"<a href='https://www.imdb.com/title/tt1234567/'>link</a>"};
            let key=if id=="62"{"999"}else{id};
            return format!("<div id='series_basic_info'><li><strong>TheTVDB.com Series ID</strong><span>{key}</span></li></div>{imdb}").into_response();
        }
        if path.ends_with("64/allseasons/official"){
            return r#"<li class="list-group-item"><h4><span class="episode-label">S01E01</span><a href="/series/64/episodes/123">One</a></h4><img src="https://artworks.thetvdb.com/banners/one.jpg"></li>"#.into_response();
        }
        StatusCode::NOT_FOUND.into_response()
    });
    websites(app, async {
        for id in ["bad", "60", "61", "62"] {
            assert!(tvdb(id, "", "en", None).await.is_none());
        }
        assert!(tvdb("64", "tt1234568", "en", None).await.is_none());
        for (s, e) in [("x", "1"), ("1", "x")] {
            assert!(tvdb("64", "", "en", Some((s, e))).await.is_none());
        }
        for id in ["63", "64"] {
            let v = tvdb(id, "tt1234567", "en", Some(("1", "2"))).await.unwrap();
            assert!(v["episodeTitle"].is_null());
        }
        for (id, imdb) in [("x", "tt1234567"), ("1", ""), ("1", "tt1234567")] {
            assert!(douban(id, imdb, false).await.is_none());
        }
    })
    .await;
}
