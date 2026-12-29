use super::{CreditNames, Evidence, actress_sources, directory::roster};
use crate::{localization::Texts, refresh::translation::translation_inputs};
use serde_json::json;

fn names() -> CreditNames {
    CreditNames::parse(
        "cast\t林晴叶\t林はる|Haru Lin|林叶|林晴\thttps://example.org/person\ndirector\t林天\t林はる|Haru Lin\thttps://example.org/director\ncast\t赵小雨\t赵雨\thttps://example.org/rain",
    )
}

#[test]
fn resolves_credits_before_translation_without_losing_raw_input() {
    let raw = json!({"actors":"林はる、HARU  LIN、赵雨","actresses":"Haru Lin","directors":"林はる","title":"林叶与赵雨","summary":"林晴叶和林晴在晴天","original":"林はる"});
    let mut fields = raw.clone();
    assert_eq!(names().apply(&mut fields, &[], "zh-CN").len(), 3);
    assert_eq!(fields["actors"], "林晴叶、赵小雨");
    assert_eq!(fields["actresses"], "林晴叶");
    assert_eq!(fields["directors"], "林天");
    assert_eq!(fields["original"], raw["original"]);
    assert_eq!(fields["title"], "林晴叶与赵小雨");
    assert_eq!(fields["summary"], "林晴叶和林晴叶在晴天");
    assert_eq!(fields["_machineSource"]["actors"], raw["actors"]);
    assert!(translation_inputs(&fields, &raw, &[], "zh-CN").is_empty());
    let first = fields.clone();
    names().apply(&mut fields, &[], "zh-CN");
    assert_eq!(fields, first);
}

#[test]
fn prefers_reviewed_names_over_cache_and_respects_locks_and_unrelated_prose() {
    let mut fields = json!({"actresses":"林旧","actors":"林旧","title":"林叶","summary":"赵雨见到林叶","_machine":{"actresses":"林旧","summary":"赵雨见到林叶"},"_machineSource":{"actresses":"林はる"}});
    let first = fields.clone();
    let mut names = names();
    names.previous(false, "林はる", "旧译");
    names.apply(&mut fields, &[], "en");
    assert_eq!(fields, first);
    names.apply(&mut fields, &["actors".into(), "title".into()], "zh");
    assert_eq!(fields["actors"], "林旧");
    assert_eq!(fields["title"], "林叶");
    assert_eq!(fields["actresses"], "林晴叶");
    assert_eq!(fields["summary"], "赵雨见到林晴叶");
    assert_eq!(fields["_machine"]["summary"], fields["summary"]);
}

#[test]
fn partial_lists_retry_and_only_reuse_single_unambiguous_names() {
    let mut names = names();
    let mut fields = json!({"actors":"林はる、雪みき"});
    let first = fields.clone();
    assert_eq!(names.missing(&fields).len(), 1);
    names.previous(false, "雪みき", "雪、雪美");
    names.previous(false, "雪みき", "雪みき");
    names.apply(&mut fields, &[], "zh");
    assert_eq!(fields, first);
    assert!(translation_inputs(&fields, &first, &[], "zh").contains_key("actors"));
    fields = json!({"actors":"林叶、雪美","_machine":{"actors":"林叶、雪美"},"_machineSource":{"actors":"林はる、雪みき"}});
    names.apply(&mut fields, &[], "zh");
    assert_eq!(fields["actors"], "林晴叶、雪美");
    names.previous(false, "雪みき", "雪美纪");
    names.apply(&mut fields, &[], "zh");
    assert_eq!(fields["actors"], "林晴叶、雪美纪");
}

#[test]
fn rejects_ambiguous_or_unattributed_aliases() {
    let names = CreditNames::parse(
        "cast\t林晴\t林はる\thttps://example.org/1\ncast\t林雪\t林はる\thttps://example.org/2\ncast\t李雨\t雨あめ\t\n# invalid",
    );
    let mut fields = json!({"actresses":"林はる","actors":"雨あめ"});
    let original = fields.clone();
    names.apply(&mut fields, &[], "zh-Hans");
    assert_eq!(fields, original);
}

#[test]
fn joins_public_directory_by_profile_link_instead_of_display_order() {
    let card = |slug: &str, name: &str| {
        format!(r#"<a class="creator-wall-link" href="/talent?slug={slug}" title="{name}"></a>"#)
    };
    let zh = card("one", "風鈴") + &card("two", "小葉");
    let ja = card("two", "こは") + &card("another", "はる");
    let mut fields = json!({"actresses":"こは","actors":"はる","title":"新人こは登场"});
    roster(&zh, &ja).unwrap().apply(&mut fields, &[], "zh-CN");
    assert_eq!(fields["actresses"], "小叶");
    assert_eq!(fields["title"], "新人小叶登场");
    assert_eq!(fields["actors"], "はる");
    assert!(roster("", &ja).is_none());
}

#[test]
fn incomplete_cast_is_retried_and_single_credits_agree() {
    let source = Texts::from([
        ("actors".into(), "林はる、風あき".into()),
        ("actresses".into(), "林はる".into()),
    ]);
    let mut reply = Texts::from([
        ("actors".into(), "林叶".into()),
        ("actresses".into(), "林晴".into()),
    ]);
    CreditNames::check_replies("zh-CN", &source, &mut reply);
    assert!(!reply.contains_key("actors"));
    reply.insert("actors".into(), "林叶、风秋".into());
    CreditNames::check_replies("zh-CN", &source, &mut reply);
    assert_eq!(reply["actors"], "林晴、风秋");
}

#[test]
fn unsupported_names_remain_pending_without_promoting_a_guess_or_an_unrelated_credit() {
    let config = "cast\t林叶\t林はる|境叶\thttps://example.org/original\tpending\ndirector\t林风\t林はる\thttps://example.org/original\tpending";
    let mut directory = Evidence::default();
    directory.add(false, "林叶", "另一个人", "https://example.org/someone");
    directory.add(false, "林はる", "林小叶", "https://example.org/a");
    directory.add(false, "林はる", "林春", "https://example.org/b");
    let review = directory.review(config, "", std::iter::empty());
    assert_eq!((review.confirmed, review.pending), (0, 2));
    let mut film = json!({"actors":"林はる","directors":"林はる"});
    CreditNames::with_evidence(config, &review.evidence).apply(&mut film, &[], "zh-CN");
    assert_eq!(film["actors"], "林叶");
    assert_eq!(film["directors"], "林风");
}

#[test]
fn promotes_only_linked_original_names_and_retains_them_when_offline() {
    let config = "director\t林叶\t林はる|Lin Haru|林秋\thttps://example.org/original\tpending\ncast\t林月\t林はる\thttps://example.org/confirmed";
    let mut directory = Evidence::default();
    directory.read_page(true,&json!({"query":{"pages":[
        {"ns":0,"pageid":123,"title":"林はる (AV監督)","langlinks":[{"lang":"zh","title":"林晴葉 (导演)"}]},
        {"ns":0,"pageid":124,"title":"ゆき","langlinks":[{"lang":"en","title":"冰雪"}]}
    ]}})).unwrap();
    let first = directory.review(config, "", std::iter::empty());
    assert_eq!((first.confirmed, first.pending), (1, 0));
    assert!(
        first
            .evidence
            .contains("https://ja.wikipedia.org/?curid=123")
    );
    let later = Evidence::default().review(config, &first.evidence, std::iter::empty());
    assert_eq!(first.evidence, later.evidence);
    let names = CreditNames::promotions(config, &later.evidence);
    let mut a = json!({"directors":"林叶","actors":"林はる","title":"林秋新作","summary":"林叶执导","original":"林はる"});
    let mut b = json!({"directors":"Lin Haru、周文","actors":"林秋","aliases":"林叶作品"});
    let mut other = json!({"actors":"林叶","title":"林叶新作"});
    names.reconcile(&mut a, &["summary".into()], "zh-CN");
    names.reconcile(&mut b, &[], "zh-CN");
    names.reconcile(&mut other, &[], "zh-CN");
    assert_eq!(a["directors"], "林晴叶");
    assert_eq!(a["title"], "林晴叶新作");
    assert_eq!(a["original"], "林はる");
    assert_eq!(a["actors"], "林はる");
    assert_eq!(a["summary"], "林叶执导");
    assert_eq!(b["directors"], "林晴叶、周文");
    assert_eq!(b["aliases"], "林晴叶作品");
    assert_eq!(other["title"], "林叶新作");
    let mut fresh = json!({"actors":"林はる","directors":"林はる"});
    CreditNames::with_evidence(config, &later.evidence).apply(&mut fresh, &[], "zh-CN");
    assert_eq!(fresh["actors"], "林月");
    assert_eq!(fresh["directors"], "林晴叶");
}

#[test]
fn automatically_reviews_new_machine_names_and_updates_prose_only_on_their_films() {
    let mut film = json!({"actors":"林春","title":"林春的新作","_machine":{"actors":"林春"},"_machineSource":{"actors":"林はる"}});
    let old = Evidence::default().review("", "", [&film].into_iter());
    assert_eq!(old.pending, 1);
    let mut directory = Evidence::default();
    directory.add(
        false,
        "林はる",
        "林晴叶",
        "https://aduo.com.tw/talent?slug=example",
    );
    let next = directory.review("", &old.evidence, [&film].into_iter());
    let names = CreditNames::promotions("", &next.evidence);
    names.reconcile(&mut film, &[], "zh-CN");
    assert_eq!(film["actors"], "林晴叶");
    assert_eq!(film["title"], "林晴叶的新作");
    assert_eq!(film["_machineSource"]["actors"], "林はる");
    let before = film.clone();
    names.reconcile(&mut film, &[], "zh-CN");
    assert_eq!(film, before);
}

#[test]
fn actress_ids_require_an_unambiguous_source_and_an_explicit_role() {
    let record = json!({"sources":[{"provider":"R18.dev","status":"ok","data":{"combined_json":{
        "actresses":[{"id":1,"name_kanji":"林はる","name_romaji":"Lin Haru"},{"id":2,"name_kanji":"林はる"}]
    }}}]});
    let ids = actress_sources(&record).unwrap();
    let names = CreditNames::default();
    assert!(
        names
            .actresses(&json!({"actors":"林はる","directors":"Lin Haru"}), &ids)
            .is_empty()
    );
    let people=names.actresses(&json!({"actresses":"LIN HARU、林花","_machine":{"actresses":"LIN HARU、林花"},"_machineSource":{"actresses":"LIN HARU、林はる"}}),&ids);
    assert_eq!(people[0].r18_id, Some(1));
    assert_eq!(people[1].r18_id, None);
    assert!(!people[1].aliases.contains("林花"));
}
