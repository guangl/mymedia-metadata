use super::{
    OutputOptions, Role,
    export::{Names, source_names},
    media::{Kind, links},
};
use serde_json::json;

#[test]
fn validates_export_limits_and_role_names() {
    let mut options = OutputOptions {
        prefix: "a".repeat(256),
        ..Default::default()
    };
    assert!(options.validate().is_ok());
    options.prefix.push('b');
    assert!(options.validate().is_err());
    for role in [
        Role::Actor,
        Role::Director,
        Role::Voice,
        Role::Crew,
        Role::Writer,
    ] {
        assert_eq!(json!(role), role.code());
    }
}

#[test]
fn merges_video_sources_without_credentials_or_duplicates() {
    let result = links(&json!({
        "fields":{"videos":[
            {"type":"Teaser","url":"https://example.org/1"},
            {"type":"Theme Video","url":"https://example.org/2"},
            {"type":"Theme Music","url":"https://example.org/3"},
            {"type":"Interview","url":"https://example.org/4"},
            {"type":"Trailer","url":"https://user@example.org/private"}
        ]},
        "sources":[{"provider":"other","fields":{"trailer_url":"https://example.org/1","extra_url":"file:///tmp/local"}}]
    }));
    assert_eq!(result.len(), 4);
    assert!(result[0].kind == Kind::Trailer);
    assert!(result[3].kind == Kind::Extra);
}

#[test]
fn filters_export_fields_and_uses_safe_episode_names() {
    let mut options = OutputOptions {
        metadata: true,
        episodes: true,
        directory: "{title}-{year}".into(),
        prefix: "S{seasonFormat}E{episodeFormat}-{episodeTitle}".into(),
        ..Default::default()
    };
    let mut record = json!({"work_id":"1","fields":{"title":"A/B","release_date":"2020-01-01","rating":3,"imdb_rating":8,"crew":["a"],"description":"hidden","episodes":[{"title":"Part:1","number":2,"rating":8,"guest_stars":["a"],"description":"hidden"},{}]},
        "sources":["raw"],"localized_metadata":{"zh-CN":{"title":"标题","description":"简介","episodes/1/title":"第一集"}}});
    let names = Names::new(&options, &record, 0);
    assert_eq!(names.directory, "001-AB-2020/");
    assert_eq!(names.prefix, "");
    options.select_fields(&mut record);
    let files = names.episodes(&options, &record);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "episodes/001/S01E02-Part1-metadata.json");
    assert_eq!(files[0].1, &json!({"title":"Part:1","number":2}));
    assert_eq!(source_names(&record), ["S01E02.mkv"]);
    for key in ["rating", "imdb_rating", "description", "crew"] {
        assert!(record["fields"].get(key).is_none());
    }
    record["source_files"] = json!(["file.mkv"]);
    assert_eq!(source_names(&record), ["file.mkv"]);
    options.episodes = false;
    options.prefix = "{row}-{id}".into();
    options.select_fields(&mut record);
    options.select_locales(&mut record);
    assert!(record.get("sources").is_none());
    assert!(record["fields"].get("episodes").is_none());
    assert_eq!(
        record["localized_metadata"]["zh-CN"],
        json!({"title":"标题"})
    );
    assert_eq!(Names::new(&options, &record, 1).prefix, "2-1-");
}

#[test]
fn retains_enabled_metadata_and_skips_unavailable_episode_files() {
    let mut options = OutputOptions {
        directory: "{id}".into(),
        prefix: "{episode}".into(),
        synopsis: true,
        ratings: true,
        credits: true,
        episodes: true,
        metadata: true,
        ..Default::default()
    };
    let mut record = json!({"work_id":42,"fields":{"episodes":[{"number":1,"rating":8,"description":"Plot","actors":["A"]}]},
        "localized_metadata":{"zh-CN":{"episodes/1/description":"剧情"}}});
    let original = record.clone();
    options.select_fields(&mut record);
    options.select_locales(&mut record);
    assert_eq!(record, original);
    let names = Names::new(&options, &record, 0);
    assert_eq!(names.directory, "001-42/");
    let mut empty = json!(null);
    options.select_fields(&mut empty);
    options.select_locales(&mut empty);
    assert!(empty.is_null());
    assert!(names.episodes(&options, &empty).is_empty());
    options.metadata = false;
    assert!(names.episodes(&options, &record).is_empty());
    options.prefix.clear();
    let plain = Names::new(&options, &record, 0);
    assert!(plain.episodes(&options, &record).is_empty());
}

#[test]
fn ranks_mapping_conflicts_first_without_counting_japanese_fallback_as_an_error() {
    let mut quality = super::catalog::Quality::default();
    let mut row = json!({"id":"original","kind":"anime","language":"zh-CN","fallback":"ja",
        "season":"1","episode":"1","title":"かな","summary":"説明","still":"image"});
    quality.push(row.clone(), "", 0);
    row["id"] = json!("missing");
    row["fallback"] = json!("");
    row["title"] = json!("");
    quality.push(row.clone(), "", 0);
    row["id"] = json!("conflict");
    row["note"] = json!("映射冲突");
    quality.push(row, "", 0);
    let page = quality.finish(0);
    assert_eq!(page["originals"], 1);
    assert_eq!(page["count"], 2);
    assert_eq!(page["quality"][0]["id"], "conflict");
    assert_eq!(page["quality"][1]["issues"], "缺标题");
}

#[test]
fn character_links_prefer_available_episodes_from_the_same_provider() {
    let mut works = [json!({"id":"42"}), json!({"id":"99"})];
    super::catalog::link_characters(
        &mut works,
        vec![
            json!({"provider":"tmdb","external_id":"42","id":"other"}),
            json!({"provider":"bangumi","external_id":"42","id":"hold","episode":"1","held":true}),
            json!({"provider":"bangumi","external_id":"42","id":"later","episode":"10"}),
            json!({"provider":"bangumi","external_id":"42","id":"first","episode":"2"}),
        ],
    );
    assert_eq!(works[0]["itemId"], "first");
    assert!(works[1].get("itemId").is_none());
}

#[test]
fn harvest_resume_preserves_review_and_retry_resets_only_failures() {
    let pause = super::harvest::transition("pause").unwrap();
    assert!(pause.remember.contains(&"review"));
    assert!(!pause.allowed.contains(&"done"));
    let resume = super::harvest::transition("resume").unwrap();
    assert!(resume.restore && !resume.reset);
    assert_eq!(resume.allowed, ["paused"]);
    let retry = super::harvest::transition("retry").unwrap();
    assert!(retry.reset && !retry.restore);
    assert_eq!(retry.allowed, ["failed"]);
    assert!(super::harvest::transition("unknown").is_none());
}

#[test]
fn sync_guards_respect_locks_manual_groups_and_ambiguous_targets() {
    assert!(!super::catalog::sync_refresh(true, true, false, true));
    assert!(!super::catalog::sync_refresh(true, false, true, true));
    assert!(super::catalog::sync_refresh(true, false, true, false));
    assert!(!super::catalog::sync_refresh(false, false, false, false));
    assert!(super::catalog::unique_link(true, true));
    assert!(!super::catalog::unique_link(false, true));
    assert!(!super::catalog::unique_target(true, true));
    assert!(super::catalog::unique_target(true, false));
}

#[test]
fn watch_order_preserves_input_and_breaks_air_date_ties_by_story() {
    let mut rows = vec![
        json!({"id":"last","linked_relation":"续作","air":"2025-01-01"}),
        json!({"id":"first","title":"前傳","air":"2025-01-01"}),
        json!({"id":"main","season":"1","episode":"1","primary_work":true,"air":"2024-12-31"}),
    ];
    super::ordering::annotate(&mut rows);
    assert_eq!(rows[0]["id"], "last");
    assert_eq!(rows[1]["plan"]["story_rank"], 0);
    assert_eq!(rows[2]["plan"]["air_rank"], 0);
    assert_eq!(rows[1]["plan"]["air_rank"], 1);
    for (label, relation, special) in [
        ("前传", "prequel", false),
        ("续作", "sequel", false),
        ("外传", "side_story", false),
        ("剧场版", "movie", false),
        ("特别篇", "special", true),
        ("OVA", "ova", true),
        ("OAD", "oad", true),
        ("Recap", "recap", false),
        ("other", "related", false),
    ] {
        for field in ["title", "linked_relation"] {
            let mut sample =
                [json!({field:label,"filename":if label=="Recap" {"总集篇"} else {""}})];
            super::ordering::annotate(&mut sample);
            assert_eq!(sample[0]["plan"]["relation"], relation);
            assert_eq!(sample[0]["plan"]["special"], special);
        }
    }
}

#[test]
fn revisits_only_incomplete_unlocked_automatic_premieres() {
    let episode = || super::catalog::Revisit {
        anime: true,
        guide: true,
        automatic: true,
        regular: true,
        numbered: true,
        locked: false,
        title: true,
        summary: true,
        still: false,
        grouped: false,
        linked: false,
        premiere: true,
    };
    assert!(episode().eligible());
    assert!(
        !super::catalog::Revisit {
            locked: true,
            ..episode()
        }
        .eligible()
    );
    assert!(
        !super::catalog::Revisit {
            still: true,
            ..episode()
        }
        .eligible()
    );
    assert!(
        !super::catalog::Revisit {
            grouped: true,
            ..episode()
        }
        .eligible()
    );
    assert!(super::catalog::anchor(true, true, true, true, false, false));
    assert!(!super::catalog::anchor(true, true, true, true, false, true));
    let link = || super::catalog::Mapping {
        guide: true,
        grouped: false,
        linked: true,
        verified: true,
        verified_id: true,
        same_target: true,
        television: true,
        same_id: true,
        same_tag: true,
        same_air: true,
    };
    assert!(link().applicable());
    assert!(
        !super::catalog::Mapping {
            same_target: false,
            ..link()
        }
        .applicable()
    );
    assert!(
        !super::catalog::Mapping {
            same_air: false,
            ..link()
        }
        .applicable()
    );
}

#[test]
fn selection_uses_only_identified_sources_and_preserves_rating_provenance() {
    let choose = |flag: bool, a, b| if flag { a } else { b };
    assert_eq!(
        super::catalog::source_id(false, "other", "linked", choose),
        "linked"
    );
    assert_eq!(
        super::catalog::subject(true, "external", "fallback", choose),
        "external"
    );
    assert_eq!(
        super::catalog::guide_mapping(false, "1", "group", choose),
        "group"
    );
    assert_eq!(
        super::catalog::work_key(None, Some("file"), Option::or),
        Some("file")
    );
    assert_eq!(
        super::catalog::rating(
            false,
            false,
            None,
            Some(8),
            |ok, a, b| if ok { a } else { b },
            Option::or,
            None
        ),
        None
    );
    assert!(!super::catalog::collection(true, false));
    assert!(super::catalog::movie_link(false, true));
    assert!(!super::catalog::primary(false, false, true, true));
    assert!(!super::catalog::watch_candidate(
        false, true, false, true, true, false, false
    ));
    assert!(super::catalog::watch_candidate(
        false, false, false, false, false, true, false
    ));
}

#[test]
fn inventory_edits_distinguish_episode_and_series_scope() {
    assert!(super::catalog::valid_edit("Show", "2025", -1, 0, "ignore"));
    assert!(!super::catalog::valid_edit(
        "Show", "2025", -1, 2, "expected"
    ));
    assert!(super::catalog::valid_edit("Show", "2025", 1, 2, "expected"));
    assert!(!super::catalog::valid_edit("Show", "2025", 1, 2, "unknown"));
    let edit = super::catalog::Edit::new("match");
    assert!(edit.assign && edit.force && !edit.clear && !edit.remove && !edit.recheck);
    assert_eq!(
        super::catalog::display_note("无唯一匹配，请确认，请手动重试"),
        "未找到唯一匹配"
    );
    assert_eq!(super::harvest::export_status("done"), "pending");
    assert_eq!(super::harvest::export_status("failed"), "");
    assert!(
        super::harvest::transition("cancel")
            .unwrap()
            .allowed
            .contains(&"paused")
    );
}

#[test]
fn quality_distinguishes_original_audio_language_from_mapping_conflicts() {
    let mut q = super::catalog::Quality::default();
    let mut r = json!({"kind":"anime","language":"zh","season":"1","episode":"2","title":"カタカナ",
        "provider":"tmdb","external_id":"42","bangumi_episode":3,"verified_tmdb_id":42,
        "tmdb_id":42,"target_kind":"tv","verified_kind":"tv","mapped":"42",
        "first_season":1,"last_season":2,"air":"2025-01-01"});
    q.push(r.clone(), "映射冲突", 0);
    r["target_episode"] = json!(9);
    q.push(r.clone(), "映射冲突", 0);
    let page = q.finish(0);
    assert_eq!(page["count"], 1);
    let issues = page["quality"][0]["issues"].as_str().unwrap();
    assert!(issues.contains("非中文") && issues.contains("跨季重复"));
    let mut q = super::catalog::Quality::default();
    q.push(r.clone(), "日文原文", 0);
    r["fallback"] = json!("ja");
    q.push(r, "日文原文", 0);
    assert_eq!(q.finish(0)["count"], 1);
}
