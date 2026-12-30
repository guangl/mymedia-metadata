use super::{CreditNames, Evidence, actress_sources, directory::roster};
use crate::{Catalog, transfer::Query};
use crate::{av::tests::fixture, providers::Failure};
use crate::{localization::Texts, refresh::translation::translation_inputs};
use reqwest::Client;
use serde_json::json;

#[test]
fn malformed_identity_pairs_are_rejected() {
    assert!(serde_json::from_value::<CreditNames>(json!({"aliases":[42]})).is_err());
    assert!(serde_json::from_value::<Evidence>(json!({"entries":[false]})).is_err());
}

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
    let review = directory.review(config, "", [].iter());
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
    let first = directory.review(config, "", [].iter());
    assert_eq!((first.confirmed, first.pending), (1, 0));
    assert!(
        first
            .evidence
            .contains("https://ja.wikipedia.org/?curid=123")
    );
    let later = Evidence::default().review(config, &first.evidence, [].iter());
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
    let old = Evidence::default().review("", "", std::slice::from_ref(&film).iter());
    assert_eq!(old.pending, 1);
    let mut directory = Evidence::default();
    directory.add(
        false,
        "林はる",
        "林晴叶",
        "https://aduo.com.tw/talent?slug=example",
    );
    let next = directory.review("", &old.evidence, std::slice::from_ref(&film).iter());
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

#[tokio::test(start_paused = true)]
async fn public_directory_requires_shared_profiles_and_complete_pagination() {
    let client = Client::new();
    let card = |slug: &str, name: &str| {
        format!(r#"<a class="creator-wall-link" href="/talent?slug={slug}" title="{name}"></a>"#)
    };
    let ja = card("a", "林はる") + &card("b", "林あき") + &card("c", "Aki");
    let zh = card("a", "林葉")
        + &card("b", "Aki")
        + &card("c", "秋&lt;")
        + &card("x", "未知")
        + &card("", "空");
    let pages = || vec![("lang=zh-TW", Ok(zh.clone())), ("lang=ja", Ok(ja.clone()))];
    let public = fixture(pages(), CreditNames::directory(&client))
        .await
        .unwrap();
    let catalog = Catalog::new("", "").unwrap();
    assert!(
        fixture(pages(), catalog.transfer(Query::Directory))
            .await
            .unwrap()
            .starts_with(&[31, 139])
    );
    let public: CreditNames =
        serde_json::from_value(serde_json::to_value(public).unwrap()).unwrap();
    let names = CreditNames::default().with_directory(&public);
    assert_eq!(
        names.actresses(&json!({"actresses":"林はる"}), &json!({}))[0].display,
        "林叶"
    );
    let page = json!({"query":{"pages":[
        {"ns":0,"pageid":2,"title":"春ゆき (AV女優)","langlinks":[{"lang":"zh","title":"春雪"}]},
        {"ns":0,"pageid":3,"title":"冬 (AV男優)","langlinks":[{"lang":"zh","title":"冬天"}]},
        {"ns":1,"langlinks":[{"lang":"zh"}]},{"ns":0,"langlinks":[{"lang":"zh"}]}
    ]}});
    let mut next = page.clone();
    next["continue"] = json!({"continue":"go"});
    let mut replies = pages();
    replies.push(("formatversion=2", Ok(next.to_string())));
    replies.push(("continue=go", Ok(page.to_string())));
    for _ in 0..2 {
        replies.push(("formatversion=2", Ok(page.to_string())));
    }
    assert!(
        fixture(replies.clone(), catalog.transfer(Query::Evidence))
            .await
            .unwrap()
            .starts_with(&[31, 139])
    );
    let (found, ok) = fixture(replies, Evidence::discover(&client)).await;
    let found: Evidence = serde_json::from_value(serde_json::to_value(found).unwrap()).unwrap();
    assert!(ok);
    let report = found.review(
        "",
        "",
        std::slice::from_ref(&json!({"actors":"春ゆき"})).iter(),
    );
    assert!(report.evidence.contains("春雪"));
    let mut replies = pages();
    replies.extend([("formatversion=2", Ok(next.to_string()))]);
    for _ in 1..30 {
        replies.push(("continue=go", Ok(next.to_string())));
    }
    assert!(!fixture(replies, Evidence::discover(&client)).await.1);
}

#[test]
fn rejects_unsafe_evidence_and_preserves_confirmed_profiles() {
    let mut ev = Evidence::default();
    for (raw, name, url) in [
        ("", "甲", "https://a"),
        ("AA", "", "https://a"),
        ("AA", "Alice", "https://a"),
        ("AA", "春（はる）", "https://a"),
        ("AA", "春", "http://a"),
        ("AA", "春", "https://a b"),
        ("AA", "春<", "https://a"),
        ("A", "春", "https://a"),
    ] {
        ev.add(false, raw, name, url);
    }
    let mut fields = json!({"actors":"AA、A、张三","directors":"BB","actresses":"林叶","_machineSource":{"actresses":"林叶"}});
    assert_eq!(
        ev.review("", "bad", std::slice::from_ref(&fields).iter())
            .pending,
        4
    );
    let pending = "cast\t李春\tAA|春天\thttps://a\tpending";
    let conflict = format!("{pending}\ncast\t李秋\tAA\thttps://b\tpending");
    let old = "cast\t旧名\taa\thttps://ja.wikipedia.org/1\ndirector\t旧名\tbb\thttps://a\ncast\t甲\tcc\thttps://a\ncast\t乙\tcc\thttps://b";
    for _ in 0..2 {
        ev.add(false, "AA", "新名", "https://aduo.com.tw/1");
        ev.add(true, "BB", "不同", "https://ja.wikipedia.org/2");
    }
    for config in [pending, &conflict] {
        for report in [
            ev.review(config, old, [].iter()),
            ev.review(config, old, std::slice::from_ref(&fields).iter()),
        ] {
            assert!(report.evidence.contains("director\t旧名"));
            assert!(!report.evidence.contains("cc\t"));
        }
    }
    let report = ev.review(pending, old, std::slice::from_ref(&fields).iter());
    assert!(report.evidence.contains("新名"));
    let mut other = Evidence::default();
    other.add(false, "AA", "小花", "https://ja.wikipedia.org/2");
    assert_eq!(
        other.review(pending, old, [].iter()).evidence,
        other
            .review(pending, old, std::slice::from_ref(&fields).iter())
            .evidence
    );
    let config = "cast\t花\tRose|Lily\thttps://a";
    let evidence = format!("{old}\ncast\t百合\tlily\thttps://b\ncast\t花\tother\thttps://a");
    let registry = CreditNames::with_evidence(config, &evidence);
    fields["actors"] = json!("Lily");
    registry.apply(&mut fields, &[], "zh");
    assert_eq!(fields["actors"], "花");
    for line in [
        "cast\t李\tAA\thttps://a\tother",
        "cast\t\tAA\thttps://a",
        "cast\tあ\tAA\thttps://a",
        "cast\t李\t\thttps://a",
    ] {
        assert!(CreditNames::parse(line).aliases.is_empty());
    }
}

#[test]
fn identities_keep_role_specific_aliases_and_ignore_missing_or_ambiguous_ids() {
    let ids=actress_sources(&json!({"sources":[{"provider":"R18.dev","status":"ok","data":{"combined_json":{"actresses":[{"id":0},{"id":1,"name":"林叶","name_kanji":"林叶"}]}}}]})).unwrap();
    let directory = names();
    let rows = directory.actresses(&json!({"actresses":"Haru Lin、林秋"}), &ids);
    assert_eq!(rows[0].r18_id, Some(1));
    assert_eq!(rows[0].rank, 2);
    assert!(rows[1].aliases.is_empty());
    let sources = json!({"林秋":1,"林叶":3,"林晴":4,"":1});
    let rows = directory.actresses(&json!({"actresses":"林秋、Haru Lin、ゆき、Jane"}), &sources);
    assert_eq!(rows[0].r18_id, Some(1));
    assert_eq!(rows[1].r18_id, None);
    for visible in ["春、夏", ",", "あき"] {
        let row=directory.actresses(&json!({"actresses":visible,"_machine":{"actresses":visible},"_machineSource":{"actresses":"花子"}}),&json!({}));
        assert_eq!(row[0].rank, 0);
    }
}

#[test]
fn validates_partial_credit_lists_roles_and_replacements() {
    assert!(CreditNames::enabled("av", "zh"));
    assert!(!CreditNames::enabled("movie", "zh"));
    let mut names = CreditNames::parse(
        "cast\t林春\tAlice|A|林はる\thttps://a\ncast\t其他\tBB\thttps://b\ncast\t不同\tBB\thttps://c",
    );
    for (raw, reply) in [
        ("", "林春"),
        ("Alice", "春（はる）"),
        ("Alice", ""),
        ("Alice", "Alice"),
        ("Alice、Bob", "林春、李秋"),
        ("Alice,Bob", "林春"),
        ("Alice", "林,春"),
    ] {
        names.previous(false, raw, reply);
        let source = Texts::from([
            ("actors".into(), raw.into()),
            ("actresses".into(), raw.into()),
        ]);
        let mut values = Texts::from([("actresses".into(), reply.into())]);
        CreditNames::check_replies("zh", &source, &mut values);
        if reply.contains(',') {
            assert!(values.is_empty());
        }
    }
    let mut film = json!({"actresses":"Alice","title":"Alice xAlice Alice2","summary":"Alice","aliases":"Alice（はる）","_machine":{"title":"Alice xAlice Alice2"},"_machineSource":{"title":"Previous"}});
    names.apply(&mut film, &[], "zh");
    assert_eq!(film["title"], "林春 xAlice Alice2");
    assert_eq!(film["_machineSource"]["title"], "Previous");
    assert_eq!(film["aliases"], "Alice（はる）");
    assert!(names.apply(&mut film, &[], "en").is_empty());
    for (raw, visible) in [
        ("Alice、Bob", "林"),
        ("Alice、Bob", "Al、Bob"),
        ("Alice、Bob", "春（はる）、秋"),
        ("Alice", "春"),
        ("Alice", "林はる"),
        ("Alice、Bob", "旧、花子"),
    ] {
        let mut v =
            json!({"actors":visible,"_machine":{"actors":visible},"_machineSource":{"actors":raw}});
        names.apply(&mut v, &[], "zh");
        names.reconcile(&mut v, &[], "zh");
        assert!(!v["actors"].as_str().unwrap().is_empty());
    }
    let long = "春".repeat(6000);
    let mut v = json!({"actors":"Alice、あき","title":format!("Alice{long}")});
    names.reconcile(&mut v, &[], "zh");
    assert_eq!(v["actors"], "Alice、あき");
    assert!(v["title"].as_str().unwrap().starts_with("Alice"));
    let mut v = json!({"actors":format!("Alice、{long}")});
    names.reconcile(&mut v, &[], "zh");
    assert!(v["actors"].as_str().unwrap().starts_with("Alice"));
    assert!(!super::valid(&long));
}

#[tokio::test(start_paused = true)]
async fn invalid_rosters_and_pagination_stop_without_claiming_completion() {
    let client = Client::new();
    let missing = || vec![("lang=zh-TW", Err(Failure::NotFound))];
    let catalog = Catalog::new("", "").unwrap();
    assert!(
        fixture(missing(), catalog.transfer(Query::Directory))
            .await
            .is_err()
    );
    assert!(
        fixture(missing(), CreditNames::directory(&client))
            .await
            .is_none()
    );
    for response in [
        Err(Failure::NotFound),
        Ok("broken".into()),
        Ok("{}".into()),
        Ok(json!({"query":{"pages":[]},"continue":{"continue":1}}).to_string()),
    ] {
        let mut responses = missing();
        responses.push(("formatversion=2", response));
        assert!(!fixture(responses, Evidence::discover(&client)).await.1);
    }
    assert!(
        roster(
            r#"<a class="creator-wall-link" title="林" href="/other"></a>"#,
            ""
        )
        .is_none()
    );
    assert!(actress_sources(&json!({"sources":[{"provider":"R18.dev","status":"ok"}]})).is_none());
    assert!(
        CreditNames::default()
            .apply(&mut json!({}), &[], "zh")
            .is_empty()
    );
    let registry = CreditNames::parse("cast\tStar\tAlice\thttps://a");
    let mut film = json!({"actors":"Alice","title":"Alice"});
    registry.apply(&mut film, &[], "zh");
    assert_eq!(film["title"], "Alice");
    let source = Texts::from([
        ("actors".into(), "Alice".into()),
        ("actresses".into(), "Alice".into()),
    ]);
    let mut reply = Texts::from([
        ("actors".into(), "原译".into()),
        ("actresses".into(), format!("{}林春", " ".repeat(260))),
    ]);
    CreditNames::check_replies("zh", &source, &mut reply);
    assert_eq!(reply["actors"], "原译");
}
