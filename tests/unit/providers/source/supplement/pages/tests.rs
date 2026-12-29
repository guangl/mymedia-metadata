use super::{episodes, show, subject};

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
