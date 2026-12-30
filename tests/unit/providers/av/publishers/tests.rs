use super::{Release, parse as parse_page, portrait, release, summary};
use crate::av::Identifier;
use crate::av::collect;
use crate::av::tests::fixture;
use crate::collect::Source;
use crate::collect::make_lookup;
use crate::providers::Failure;
use crate::providers::media::MediaKind;
use crate::tests::{log_only_host, websites};
use axum::{Router, routing::get};
use reqwest::Client;
use serde_json::{Value, json};

fn parse(page: &str, release: &Release<'_>) -> Option<String> {
    parse_page(page, release)?
        .fields
        .get("description_original")?
        .as_str()
        .map(str::to_owned)
}

const PAGE: &str = r#"<main><div class="p-workPage">
    <h2 class="p-workPage__title">小さな港の春の物語</h2>
    <div class="p-workPage__table"><div class="item">
        <div class="th">品番</div><div class="td">
            <div class="item"><p><span>DVD</span>ABCD123</p></div>
            <div class="item"><p><span>Blu-ray</span>9ABCD123</p></div>
        </div>
    </div></div>
    <p class="p-workPage__text">春の風が吹くころ、小さな港に船が帰ってきました。</p>
</div></main>"#;

fn source() -> Value {
    json!({"sources":[{"provider":"R18.dev","status":"ok","data":{"combined_json":{
        "content_id":"abcd00123","maker_name_en":"S1 NO.1 STYLE",
        "title_ja":"小さな港の春の物語　出演者"
    }}}]})
}

#[test]
fn only_contacts_the_verified_studio_for_matching_content_ids() {
    let code = Identifier::parse("ABCD-123").unwrap();
    let record = source();
    assert_eq!(release(&code, &record).unwrap().number, "ABCD123");
    for invalid in [
        "ABCD-999",
        "ABCD-123-1",
        "ABCD123",
        "XY-123",
        "A-123",
        "A1-123",
        "ABCD-12",
    ] {
        assert!(release(&Identifier::parse(invalid).unwrap(), &record).is_none());
    }
    for key in ["title_ja", "maker_name_en", "content_id"] {
        let mut invalid = source();
        invalid["sources"][0]["data"]["combined_json"][key] = json!("Another studio");
        assert!(release(&code, &invalid).is_none());
    }
    assert!(release(&code, &json!({})).is_none());
    let mut missing_title = source();
    missing_title["sources"][0]["data"]["combined_json"]["title_ja"] = Value::Null;
    assert!(release(&code, &missing_title).is_none());
    let mut unrelated = source();
    unrelated["sources"][0]["provider"] = json!("Another");
    assert!(release(&code, &unrelated).is_none());
    let mut partial = source();
    partial["sources"][0]["status"] = json!("partial");
    assert!(release(&code, &partial).is_none());
}

#[test]
fn requires_the_main_dvd_row_title_and_unique_original_paragraph() {
    let record = source();
    let entry = release(&Identifier::parse("ABCD-123").unwrap(), &record).unwrap();
    assert_eq!(
        parse(PAGE, &entry).as_deref(),
        Some("春の風が吹くころ、小さな港に船が帰ってきました。")
    );
    for invalid in [
        String::new(),
        PAGE.replace("p-workPage__title", "other"),
        PAGE.replace("DVD", "関連"),
        PAGE.replace(">ABCD123", ">ABCD1234"),
        PAGE.replace("港の春", "山の秋"),
        PAGE.replace("品番", "発売日"),
        PAGE.replace("小さな港に", "<a>小さな港に</a>"),
        PAGE.replace("小さな港に", "https://example.com/"),
        PAGE.replace("春の風", "春の風</p><p class='p-workPage__text'>"),
        PAGE.repeat(2),
    ] {
        assert!(parse(&invalid, &entry).is_none());
    }
}

#[tokio::test]
async fn returns_only_a_unique_verified_publisher_summary() {
    let code = Identifier::parse("ABCD-123").unwrap();
    let client = Client::new();
    let entry = source();
    let _subscriber = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish(),
    );
    for reply in [Err(Failure::NotFound), Ok("<main></main>".into())] {
        assert!(
            fixture(
                vec![("s1s1s1.com/works/detail/ABCD123", reply)],
                summary(&client, &code, &entry),
            )
            .await
            .is_none()
        );
    }
    let result = fixture(
        vec![("s1s1s1.com/works/detail/ABCD123", Ok(PAGE.into()))],
        summary(&client, &code, &entry),
    )
    .await;
    assert_eq!(
        result.as_deref(),
        Some("春の風が吹くころ、小さな港に船が帰ってきました。")
    );
    drop(_subscriber);
    let unlogged = fixture(
        vec![("s1s1s1.com/works/detail/ABCD123", Ok(PAGE.into()))],
        summary(&client, &code, &entry),
    )
    .await;
    assert_eq!(result, unlogged);
    let verified = release(&code, &entry).unwrap();
    for page in [
        PAGE.replace("小さな港の春の物語", "港"),
        PAGE.replace(
            "<div class=\"p-workPage__table\">",
            "<div class=\"p-workPage__table\"><div class='item'><div class='th'>品番</div></div>",
        ),
        PAGE.replace("<span>Blu-ray</span>9ABCD123", "<span>DVD</span>ABCD123"),
        PAGE.replace("春の風が吹くころ、小さな港に船が帰ってきました。", "短文"),
        PAGE.replace(
            "春の風が吹くころ、小さな港に船が帰ってきました。",
            "This is a long English summary.",
        ),
    ] {
        assert!(parse(&page, &verified).is_none());
    }
}

#[tokio::test]
async fn publisher_log_confirms_success_without_revealing_the_identifier() {
    let Some(log) = log_only_host() else { return };
    let entry = source();
    let code = Identifier::parse("ABCD-123").unwrap();
    let result = fixture(
        vec![("s1s1s1.com/works/detail/ABCD123", Ok(PAGE.into()))],
        summary(&Client::new(), &code, &entry),
    )
    .await;
    assert!(result.is_some());
    let text = log.lock().unwrap().join(" ");
    assert!(text.contains("已从发行方补全"), "{text}");
    assert!(!text.contains("ABCD"));
}

#[test]
fn selects_only_the_authenticated_maker_and_separates_dvd_fields() {
    let code = Identifier::parse("ABCD-123").unwrap();
    let html = PAGE.replace(
        "<div class=\"p-workPage__table\">",
        r#"<div class="p-workPage__table">
        <div class="item"><div class="th">女優</div><div class="td"><a>甲</a><a>乙</a></div></div>
        <div class="item"><div class="th">発売日</div><div class="td">2026年7月1日</div></div>
        <div class="item"><div class="th">監督</div><div class="td">田中</div></div>
        <div class="item"><div class="th">収録時間</div><div class="td">
            <div class="item"><p><span>Blu-ray</span>120分</p></div>
            <div class="item"><p><span>DVD</span>110分</p></div>
        </div></div>"#,
    );
    for (maker, host) in [
        ("MOODYZ", "moodyz.com"),
        ("Idea Pocket", "ideapocket.com"),
        ("MADONNA", "madonna-av.com"),
        ("Attackers", "attackers.net"),
        ("PREMIUM", "premium-beauty.com"),
    ] {
        let mut record = source();
        record["sources"][0]["data"]["combined_json"]["maker_name_en"] = json!(maker);
        let verified = release(&code, &record).unwrap();
        let page = parse_page(&html, &verified).unwrap();
        assert_eq!(page.provider, maker);
        assert_eq!(page.url, format!("https://{host}/works/detail/ABCD123"));
        assert_eq!(page.fields["directors"], json!(["田中"]));
        assert_eq!(page.fields["actresses"], json!(["甲", "乙"]));
        assert_eq!(page.fields["release_date"], "2026-07-01");
        assert_eq!(page.fields["runtime_minutes"], 110);
        for invalid in ["", &"x".repeat(201)] {
            let bad = html
                .replace("田中", invalid)
                .replace("甲", invalid)
                .replace("110分", "未知");
            let result = parse_page(&bad, &verified).unwrap();
            assert!(!result.fields.contains_key("directors"));
            assert_eq!(result.fields["actresses"], json!(["乙"]));
        }
        let invalid = html
            .replace("2026年7月1日", "2026年2月30日")
            .replace("110分", "0分");
        let fields = parse_page(&invalid, &verified).unwrap().fields;
        assert!(!fields.contains_key("runtime_minutes") && !fields.contains_key("release_date"));
        record["sources"][0]["data"]["combined_json"]["dvd_id"] = json!("ABCD-999");
        assert!(release(&code, &record).is_none());
    }
}

#[tokio::test]
async fn binds_aircontrol_short_titles_to_a_unique_cast_member_and_profile() {
    let code = Identifier::parse("OAE-123").unwrap();
    let mut record = source();
    record["sources"][0]["data"]["combined_json"] = json!({"content_id":"oae00123",
        "title_ja":"青い海の春 林花","actresses":[{"id":1,"name_kanji":"林花"}],"maker_name_en":"Aircontrol"});
    for (content, expected) in [
        ("oae00012", false),
        ("oae12", false),
        ("oae123", true),
        ("oae00123", true),
    ] {
        record["sources"][0]["data"]["combined_json"]["content_id"] = json!(content);
        assert_eq!(release(&code, &record).is_some(), expected);
    }
    let verified = release(&code, &record).unwrap();
    assert_eq!(
        verified.url().as_str(),
        "https://www.i-dol.tv/works/detail/oae123/"
    );
    let page = r#"<section class="works-detail-content"><div class="works-info-tx-content">
    <div class="works-info-main-ttl">青い海の春</div>
    <div class="works-info-main-actress"><a href="/idol/detail/39/">林花</a></div>
    <div class="works-info-comment"><p>暖かな日差しの下で海の旅が始まります。</p></div>
    <div class="works-info"><dl><dt class="works-info-def">品番</dt>
    <dd><span class="works-info-desc-tx"><span>DVD</span>OAE123</span></dd></dl></div></div>
    <img class="works-info-profile-img" alt="林花" src="/contents/idol/39/39-s.jpg"></section>"#;
    assert!(parse(page, &verified).is_some());
    let entry = &record["sources"][0]["data"]["combined_json"];
    let app = Router::new().route(
        "/www.i-dol.tv/contents/idol/39/39-s.jpg",
        get(|| async { portrait_bytes() }),
    );
    let client = Client::new();
    let got = websites(
        app,
        fixture(
            vec![
                ("/combined=oae00123/json", Ok(entry.to_string())),
                ("/works/detail/oae123/", Ok(page.into())),
            ],
            crate::av::actress_portrait(&client, "OAE-123", 1),
        ),
    )
    .await;
    assert_eq!(got, Some(portrait_bytes()));
    for bad in [
        page.replace("39/", "x/"),
        page.replace("39/", "/"),
        page.replace("39/", "39"),
        page.replace("/idol/detail/", "/untrusted/"),
        page.replace("alt=\"林花\"", "alt=\"李花\""),
        page.replace("href=", "data-link="),
    ] {
        assert!(portrait::profile(&bad, &verified, "林花").is_none());
    }
    assert!(portrait::profile(page, &verified, "他人").is_none());
    assert!(parse(&page.replace("<a ", "<a>林秋</a><a "), &verified).is_none());
    let mut multiple = record.clone();
    multiple["sources"][0]["data"]["combined_json"]["actresses"] = json!([{}, {}]);
    assert!(parse(page, &release(&code, &multiple).unwrap()).is_none());
    assert!(parse_page(&page.replace("林花", "林秋"), &verified).is_none());
    assert_eq!(
        portrait::profile(page, &verified, "林花").unwrap(),
        "https://www.i-dol.tv/contents/idol/39/39-s.jpg"
    );
    assert!(portrait::profile(&page.replace("39-s.jpg", "40-s.jpg"), &verified, "林花").is_none());
}

#[test]
fn checks_profile_name_studio_namespace_and_image_owner() {
    let record = source();
    let work = release(&Identifier::parse("ABCD-123").unwrap(), &record).unwrap();
    let page = PAGE.replace(
        "<div class=\"p-workPage__table\">",
        r#"<div class="p-workPage__table">
      <div class="item"><div class="th">女優</div><div class="td">
        <a href="https://s1s1s1.com/actress/detail/123">林花</a>
        <a href="https://s1s1s1.com/actress/detail/456">林春</a>
      </div></div>"#,
    );
    assert_eq!(portrait::profile(&page, &work, "林花").unwrap(), "123");
    assert!(portrait::profile(&page.replace("林春", "林花"), &work, "林花").is_none());
    assert!(portrait::profile(&page.replace("s1s1s1.com", "other.test"), &work, "林花").is_none());
    let img = "https://cdn.up-timely.com/image/2/actress_main/123/abc12345.jpg";
    let body = format!(
        r#"<main><section><div class="p-profile"><div class="p-profile__title"><h2 class="top">林花</h2></div>
      <div class="p-profile__imgArea"><img data-src="{img}"></div></div></section></main>"#
    );
    assert_eq!(
        portrait::image(&body, "2", "123", "林花").as_deref(),
        Some(img)
    );
    for bad in [
        "../test.jpg",
        "other.png",
        "abc12345.jpg?x=1",
        "sub/abc12345.jpg",
    ] {
        assert!(portrait::image(&body.replace("abc12345.jpg", bad), "2", "123", "林花").is_none());
    }
    assert!(portrait::image(&body, "2", "123", "林春").is_none());
    assert!(portrait::image(&body, "2", "456", "林花").is_none());
    assert!(portrait::image(&body, "4", "123", "林花").is_none());
}

#[tokio::test]
async fn publisher_fills_missing_fields_without_overriding_primary_or_blocking_on_failure() {
    let mut entry = source()["sources"][0]["data"]["combined_json"].clone();
    entry["maker_name_en"] = json!("MOODYZ");
    entry["release_date"] = json!("2026-01-01");
    let doc = entry.to_string();
    let code = Identifier::parse("ABCD-123").unwrap();
    let client = Client::new();
    for ok in [true, false] {
        let reply = if ok {
            Ok(PAGE.into())
        } else {
            Err(Failure::NotFound)
        };
        let result = fixture(
            vec![
                ("/dvd_id=ABCD-123/json", Ok(doc.clone())),
                ("/combined=abcd00123/json", Ok(doc.clone())),
                ("/movies/abcd-123/", Ok(String::new())),
                (
                    "/search?q=ABCD-123&f=all&locale=zh",
                    Ok("<p class='empty-message'></p>".into()),
                ),
                ("moodyz.com/works/detail/ABCD123", reply),
            ],
            collect(&client, &code),
        )
        .await;
        let record = make_lookup(MediaKind::Av, "ABCD-123", None, result)
            .unwrap()
            .record;
        assert_eq!(record["sources"][3]["provider"], "MOODYZ");
        assert_eq!(record["field_sources"]["release_date"], "R18.dev");
        assert_eq!(record["fields"]["release_date"], "2026-01-01");
        assert_eq!(record["fields"]["description_original"].is_string(), ok);
    }
}

#[test]
fn supports_kanji_titles_and_one_masked_character_but_rejects_a_changed_edition() {
    let code = Identifier::parse("ABCD-123").unwrap();
    let mut record = source();
    for (catalogue, official) in [
        ("春夏秋冬海岸風景", "春夏秋冬海岸風景"),
        (
            "春の●い風を待ちながら海の向こうまで続く長い旅の物語",
            "春の暖い風を待ちながら海の向こうまで続く長い旅の物語",
        ),
    ] {
        record["sources"][0]["data"]["combined_json"]["title_ja"] = json!(catalogue);
        let verified = release(&code, &record).unwrap();
        let page = PAGE.replace("小さな港の春の物語", official);
        assert!(parse_page(&page, &verified).is_some());
        assert!(parse_page(&page.replace("春", "夏"), &verified).is_none());
    }
}

fn portrait_bytes() -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    data.extend(80u32.to_be_bytes());
    data.extend(100u32.to_be_bytes());
    data.extend([0; 16]);
    data
}

#[tokio::test]
async fn publisher_portraits_require_verified_work_cast_profile_and_image() {
    let code = Identifier::parse("ABCD-123").unwrap();
    let client = Client::new();
    let mut entry = source()["sources"][0]["data"]["combined_json"].clone();
    assert!(
        portrait::fallback(&client, &code, &entry, 1)
            .await
            .is_none()
    );
    entry["dvd_id"] = json!("");
    for cast in [
        json!([{"id":0,"name_kanji":"林花"}]),
        json!([{"id":0}]),
        json!([{}]),
    ] {
        entry["actresses"] = cast;
        assert!(
            portrait::fallback(&client, &code, &entry, 0)
                .await
                .is_none()
        );
    }
    for cast in [
        json!([{"id":1,"name_kanji":" "}]),
        json!([{"id":1,"name_kanji":"林花"},{"id":2,"name_kanji":"林花"}]),
    ] {
        entry["actresses"] = cast;
        assert!(
            portrait::fallback(&client, &code, &entry, 1)
                .await
                .is_none()
        );
    }
    entry["actresses"] = json!([{"id":1,"name_kanji":"林花"}]);
    let work=PAGE.replace(r#"<div class="p-workPage__table">"#,r#"<div class="p-workPage__table"><div class="item"><div class="th">女優</div><div class="td"><a href="https://s1s1s1.com/actress/detail/123">林花</a></div></div>"#);
    let profile = r#"<main><section><div class="p-profile__title"><h2 class="top">林花</h2></div><div class="p-profile__imgArea"><img data-src="https://cdn.up-timely.com/image/2/actress_main/123/abc12345.jpg"></div></section></main>"#;
    let first = "s1s1s1.com/works/detail/ABCD123";
    let verified = super::verified(&code, &entry).unwrap();
    assert!(portrait::profile(PAGE, &verified, "林花").is_none());
    assert!(portrait::profile(&work.replace("href=", "data-link="), &verified, "林花").is_none());
    let empty = PAGE.replace("p-workPage__text", "omitted");
    assert!(
        fixture(vec![(first, Ok(empty))], summary(&client, &code, &source()))
            .await
            .is_none()
    );
    let second = "s1s1s1.com/actress/detail/123";
    for responses in [
        vec![(first, Err(Failure::NotFound))],
        vec![(first, Ok(String::new()))],
        vec![(first, Ok(work.clone())), (second, Err(Failure::NotFound))],
        vec![(first, Ok(work.clone())), (second, Ok(String::new()))],
        vec![
            (first, Ok(work.clone())),
            (second, Ok(profile.replace("h2", "h3"))),
        ],
    ] {
        assert!(
            fixture(responses, portrait::fallback(&client, &code, &entry, 1))
                .await
                .is_none()
        );
    }
    let app = Router::new().route(
        "/cdn.up-timely.com/image/2/actress_main/123/abc12345.jpg",
        get(|| async { portrait_bytes() }),
    );
    let response = websites(
        app,
        fixture(
            vec![(first, Ok(work)), (second, Ok(profile.into()))],
            portrait::fallback(&client, &code, &entry, 1),
        ),
    )
    .await;
    assert_eq!(response, Some(portrait_bytes()));
    let wrong = Source {
        provider: "other",
        status: "ok",
        url: String::new(),
        fields: Default::default(),
        note: None,
        data: Value::Null,
    };
    assert!(super::lookup(&client, &code, &wrong).await.is_none());
    assert!(summary(&client, &code, &json!({})).await.is_none());
    let mut unknown = entry.clone();
    unknown["maker_name_en"] = Value::Null;
    assert!(super::verified(&code, &unknown).is_none());
    unknown["maker_name_en"] = json!("unknown");
    assert!(super::verified(&code, &unknown).is_none());
    let release = super::verified(&code, &entry).unwrap();
    assert!(!super::matches_title(&"長".repeat(30), &release, &[]));
    entry["title_ja"] = json!("空".repeat(31));
    assert!(!super::matches_title(
        &"長".repeat(30),
        &super::verified(&code, &entry).unwrap(),
        &[]
    ));
}

#[tokio::test]
async fn lookup_rejects_invalid_portraits_and_retries_only_missing_releases() {
    let client = Client::new();
    let lookup = |number| crate::av::actress_portrait(&client, number, 1);
    let combined = "/combined=abcd00123/json";
    let missing = || Err(Failure::NotFound);
    let data = json!({"content_id":"abcd00123","actresses":[{"id":1,"image_url":"profile.jpg"}]});
    assert!(lookup("!").await.is_none());
    let mismatch = json!({"content_id":"zzzz00123"}).to_string();
    assert!(
        fixture(
            vec![
                (combined, Ok(mismatch)),
                ("/dvd_id=ABCD-123/json", missing()),
                ("/combined=abcd123/json", missing())
            ],
            lookup("ABCD-123")
        )
        .await
        .is_none()
    );
    for app in [
        Router::new(),
        Router::new().fallback(|| async {
            let mut small = portrait_bytes();
            small[19] = 20;
            small
        }),
    ] {
        assert!(
            websites(
                app,
                fixture(vec![(combined, Ok(data.to_string()))], lookup("ABCD-123"))
            )
            .await
            .is_none()
        );
    }
    assert!(
        fixture(
            vec![(combined, Err(Failure::Transient("busy".into())))],
            lookup("ABCD-123")
        )
        .await
        .is_none()
    );
    for (code, mut replies) in [
        (
            "ABCD-123",
            vec![(combined, missing()), ("/dvd_id=ABCD-123/json", missing())],
        ),
        ("ABCD123", vec![("/dvd_id=ABCD123/json", missing())]),
    ] {
        replies.push(("/combined=abcd123/json", missing()));
        assert!(fixture(replies, lookup(code)).await.is_none());
    }
    let app = Router::new().route(
        "/pics.dmm.co.jp/mono/actjpgs/profile.jpg",
        get(|| async { portrait_bytes() }),
    );
    let catalog = crate::Catalog::new("", "").unwrap();
    assert!(
        websites(
            app.clone(),
            fixture(
                vec![(combined, Ok(data.to_string()))],
                catalog.transfer(crate::transfer::Query::Portrait("ABCD-123".into(), 1))
            )
        )
        .await
        .unwrap()
        .starts_with(&[31, 139])
    );
    assert_eq!(
        websites(
            app,
            fixture(vec![(combined, Ok(data.to_string()))], lookup("ABCD-123"))
        )
        .await,
        Some(portrait_bytes())
    );
}
