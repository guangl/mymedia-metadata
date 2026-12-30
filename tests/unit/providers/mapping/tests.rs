use super::{
    archive, ratings,
    snapshot::{self, records, revision, verify},
};
use crate::{Catalog, transfer::Query};
use axum::{Router, routing::get};
use flate2::{Compression, write::GzEncoder};
use reqwest::{Client, Proxy};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env,
    fmt::Write as _,
    io::{Cursor, Write},
    process::Command,
    sync::Arc,
    time::Duration,
};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::AsyncWrite;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Barrier,
    time::timeout,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

#[test]
fn rejects_dirty_releases_path_injection_and_corrupt_assets() {
    let mut m = json!({"sourceCommit":"e".repeat(40),"schemaVersion":1,"sourceDirty":false,"counts":{"subjects":2,"episodes":4}});
    assert!(revision(&m).is_ok());
    m["schemaVersion"] = json!(2);
    assert!(revision(&m).is_err());
    m["schemaVersion"] = json!(1);
    m["counts"]["episodes"] = json!(0);
    assert!(revision(&m).is_err());
    m["counts"]["episodes"] = json!(4);
    m["sourceDirty"] = json!(true);
    assert!(revision(&m).is_err());
    m["sourceDirty"] = json!(false);
    m["sourceCommit"] = json!("../release");
    assert!(revision(&m).is_err());
    m["sourceCommit"] = json!("z".repeat(40));
    assert!(revision(&m).is_err());
    for hash in ["wrong".to_owned(), "z".repeat(64), digest(b"other")] {
        assert!(verify(vec![0], &json!(hash)).is_err());
    }
    assert!(verify(vec![0xff], &json!(digest(&[0xff]))).is_err());
}
#[test]
fn filters_ratings_before_storage() {
    let ids = ["tt1".to_owned()].into_iter().collect();
    let data = b"tconst\taverageRating\tnumVotes\ntt1\t7.3\t40\ntt2\t8.1\t120\n";
    assert_eq!(
        ratings::parse(&mut &data[..], &ids).unwrap(),
        vec![json!({"id":"tt1","score":"7.3","votes":"40"})]
    );
    assert!(ratings::parse(&mut &b"broken"[..], &ids).is_err());
    assert_eq!(
        ratings::parse(&mut &b"tconst\taverageRating\tnumVotes\n\xff"[..], &ids).unwrap_err(),
        "IMDb 文件损坏"
    );
    for bad in ["-1\t20", "11\t30", "1.0\tnone"] {
        let input = format!("tconst\taverageRating\tnumVotes\ntt1\t{bad}\n");
        assert!(ratings::parse(&mut input.as_bytes(), &ids).is_err());
    }
}

fn digest(bytes: &[u8]) -> String {
    let mut out = String::new();
    for b in Sha256::digest(bytes) {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

async fn fixture(app: Router) -> (u16, tokio::task::JoinHandle<()>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (port, task)
}

#[test]
fn validates_targets_before_returning_storage_rows() {
    assert!(records("bad", &json!(1), true).is_err());
    let mut episode = json!({"schemaVersion":1,"episodes":[{"bangumiId":42,"bangumiEpisodeId":555,
        "targets":[{"type":"tv","id":10,"season":0,"episode":1,"extra":"keep"}]}]});
    let batch = records(&episode.to_string(), &json!(1), true).unwrap();
    let row = &batch.rows[0];
    assert_eq!((row.bangumi, row.bangumi_episode), (42, Some(555)));
    let target = &row.targets[0];
    assert_eq!(
        (&*target.kind, target.id, target.season, target.episode),
        ("tv", 10, Some(0), Some(1))
    );
    assert_eq!(target.extra.len(), 1);
    assert_eq!(target.extra["extra"], "keep");
    assert!(records(&episode.to_string(), &json!(2), true).is_err());
    assert!(records(&episode.to_string(), &json!(1), false).is_err());
    for bad in [
        json!([]),
        json!(null),
        json!([{"id":1,"type":"unknown"}]),
        json!([{"id":0,"type":"movie"}]),
        json!([{"id":1,"type":"tv","season":-1,"episode":1}]),
        json!([{"id":1,"type":"tv","season":0,"episode":0}]),
    ] {
        episode["episodes"][0]["targets"] = bad;
        assert!(records(&episode.to_string(), &json!(1), true).is_err());
    }
    episode["episodes"][0]["targets"] = json!([{"id":2,"type":"movie"}]);
    assert!(records(&episode.to_string(), &json!(1), true).is_ok());
    episode["episodes"][0]["bangumiEpisodeId"] = json!(0);
    assert!(records(&episode.to_string(), &json!(1), true).is_err());
    episode["episodes"][0]["bangumiId"] = json!(-1);
    assert!(records(&episode.to_string(), &json!(1), true).is_err());
    episode["schemaVersion"] = json!(2);
    assert!(records(&episode.to_string(), &json!(1), true).is_err());
    assert!(records(r#"{"schemaVersion":1,"episodes":[]}"#, &json!(0), true).is_err());
}

#[test]
fn rejects_duplicate_parents_across_batches_but_keeps_repeated_targets() {
    let target = json!({"type":"movie","id":17});
    let mut rows: Vec<_> = (1..=501)
        .map(|id| json!({"bangumiId":id,"bangumiEpisodeId":id,"targets":[target,target]}))
        .collect();
    let parse = |rows: &[_], episode| {
        let key = if episode { "episodes" } else { "subjects" };
        records(
            &json!({"schemaVersion":1, (key):rows}).to_string(),
            &json!(501),
            episode,
        )
    };
    assert_eq!(parse(&rows, false).unwrap().rows[0].targets.len(), 2);
    rows[500]["bangumiId"] = json!(1);
    assert!(parse(&rows, false).is_err());
    assert!(parse(&rows, true).is_ok());
    rows[500]["bangumiEpisodeId"] = json!(1);
    assert!(parse(&rows, true).is_err());
}

#[tokio::test]
async fn downloads_immutable_snapshot_and_skips_an_unchanged_revision() {
    let id = "a".repeat(40);
    let subjects =
        json!({"schemaVersion":1,"subjects":[{"bangumiId":42,"targets":[{"id":1,"type":"tv"}]}]})
            .to_string();
    let episodes = json!({"schemaVersion":1,"episodes":[{"bangumiId":42,"bangumiEpisodeId":55,"targets":[{"id":1,"type":"tv","season":0,"episode":1}]}]}).to_string();
    let manifest = json!({"schemaVersion":1,"sourceDirty":false,"sourceCommit":id,
        "generatedAt":"2026-01-01T00:00:00Z","counts":{"subjects":1,"episodes":1},
        "files":{"subjects.json":{"sha256":digest(subjects.as_bytes())},"episodes.json":{"sha256":digest(episodes.as_bytes())}}}).to_string();
    // Neither response is available until both asset requests have arrived.
    let subjects_ready = Arc::new(Barrier::new(2));
    let episodes_ready = Arc::clone(&subjects_ready);
    let app = Router::new()
        .route(
            "/latest/download/manifest.json",
            get(move || async move { manifest }),
        )
        .route(
            &format!("/download/data-{id}/subjects.json"),
            get(move || async move {
                subjects_ready.wait().await;
                subjects
            }),
        )
        .route(
            &format!("/download/data-{id}/episodes.json"),
            get(move || async move {
                episodes_ready.wait().await;
                episodes
            }),
        );
    let (port, task) = fixture(app).await;
    let base = format!("http://127.0.0.1:{port}");
    let release = timeout(Duration::from_secs(5), snapshot::fetch("", &base))
        .await
        .expect("snapshot asset requests did not overlap")
        .unwrap()
        .unwrap();
    assert_eq!(release.revision, id);
    assert_eq!((release.subjects.count, release.episodes.count), (1, 1));
    assert!(snapshot::fetch(&id, &base).await.unwrap().is_none());
    task.abort();
}

fn archive_bytes() -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (member, rows) in [
        (
            "subject",
            vec![
                json!({"id":1,"type":2,"platform":1,"name":" Show ","infobox":"|话数=2"}),
                json!({"id":2,"type":2,"platform":2,"name":"Another","name_cn":"第二季","date":"2026-03-12"}),
                json!({"id":3,"type":2,"platform":5}),
                json!({"id":4,"type":2,"platform":0}),
                json!({"id":5,"type":2,"platform":6}),
                json!({"id":6,"type":2,"platform":1,"nsfw":true}),
                json!({"id":7,"type":2,"platform":1,"nsfw":1}),
                json!({"id":0,"type":2}),
                json!({"id":8,"type":1}),
            ],
        ),
        (
            "episode",
            vec![
                json!({"subject_id":1,"id":10,"sort":2,"type":0}),
                json!({"subject_id":1,"id":11,"sort":1,"type":0,"airdate":"2026-02-01"}),
                json!({"subject_id":1,"id":12,"sort":1.5,"type":0}),
                json!({"subject_id":1,"id":13,"sort":0,"type":0}),
                json!({"subject_id":1,"id":14,"sort":3,"type":1}),
                json!({"subject_id":9,"id":15,"sort":1,"type":0}),
                json!({"type":0}),
            ],
        ),
        (
            "subject-relations",
            vec![
                json!({"subject_id":1,"related_subject_id":2,"relation_type":3}),
                json!({"subject_id":2,"related_subject_id":1,"relation_type":2}),
                json!({"subject_id":1,"related_subject_id":3,"relation_type":4}),
                json!({"subject_id":1,"related_subject_id":1,"relation_type":3}),
                json!({"subject_id":1,"related_subject_id":5,"relation_type":3}),
                json!({"subject_id":5,"related_subject_id":1,"relation_type":3}),
                json!({}),
            ],
        ),
    ] {
        zip.start_file(
            format!("nested/{member}.jsonlines"),
            SimpleFileOptions::default(),
        )
        .unwrap();
        for row in rows {
            writeln!(&mut zip, "{row}").unwrap();
        }
    }
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn archive_fallback_filters_and_sorts_episodes_without_extracting_paths() {
    let bytes = archive_bytes();
    let name = "dump-2026-03-01.zip";
    let manifest =
        json!({"name":name,"size":bytes.len(),"digest":format!("sha256:{}",digest(&bytes))});
    let app = Router::new()
        .route(
            "/archive/latest.json",
            get(move || async move { axum::Json(manifest) }),
        )
        .route(
            &format!("/archive/{name}"),
            get(move || async move { bytes }),
        );
    let (port, task) = fixture(app).await;
    let temp = tempfile::tempdir().unwrap();
    let catalog = archive::fetch("", temp.path(), Some(port))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(catalog.revision, name);
    let shows = serde_json::to_value(catalog.shows).unwrap();
    assert_eq!(shows.as_array().unwrap().len(), 4);
    assert_eq!(shows[0]["title"], "Show");
    assert_eq!(shows[0]["expected"], 2);
    assert_eq!(shows[0]["premiere"], "2026-02-01");
    assert_eq!(shows[0]["sequels"], json!([2]));
    assert_eq!(shows[0]["episodes"][0]["id"], 11);
    assert_eq!(shows[0]["episodes"].as_array().unwrap().len(), 2);
    assert_eq!(shows[1]["title"], "第二季");
    assert_eq!(shows[1]["premiere"], "2026-03-12");
    assert!(
        archive::fetch(name, temp.path(), Some(port))
            .await
            .unwrap()
            .is_none()
    );
    assert!(temp.path().read_dir().unwrap().next().is_none());
    task.abort();
}

#[test]
fn rejects_bad_archive_names_digests_and_sizes() {
    for (name, size, hash) in [
        ("other.zip", 1, "a".repeat(64)),
        ("dump-1.tgz", 1, "a".repeat(64)),
        ("dump-../a.zip", 1, "a".repeat(64)),
        ("dump-1.zip", 0, "a".repeat(64)),
        ("dump-1.zip", 1, "a".repeat(63)),
        ("dump-1.zip", 1, "g".repeat(64)),
    ] {
        let manifest = json!({"name":name,"size":size,"digest":format!("sha256:{hash}")});
        assert!(archive::validate(&manifest).is_err());
    }
}

#[tokio::test]
async fn fetches_gzipped_ratings_for_requested_ids_only() {
    let mut encoder = GzEncoder::new(vec![], Compression::fast());
    encoder
        .write_all(b"tconst\taverageRating\tnumVotes\ntt1\t7.3\t40\ntt2\t8.1\t120\n")
        .unwrap();
    let data = encoder.finish().unwrap();
    let (port, task) =
        fixture(Router::new().route("/ratings", get(move || async move { data }))).await;
    let ids = ["tt2".to_owned()].into_iter().collect();
    let result = ratings::fetch(ids, &format!("http://127.0.0.1:{port}/ratings"))
        .await
        .unwrap();
    assert_eq!(
        result,
        vec![json!({"id":"tt2","score":"8.1","votes":"120"})]
    );
    task.abort();
}

#[tokio::test]
async fn rejects_incomplete_or_corrupt_archives_before_import() {
    let temp = tempfile::tempdir().unwrap();
    for (size, expected) in [
        (1, "oversized archive"),
        (2, "archive checksum"),
        (3, "archive checksum"),
    ] {
        let manifest =
            json!({"name":"dump-1.zip","size":size,"digest":format!("sha256:{}",digest(b"other"))});
        let app = Router::new()
            .route(
                "/archive/raw/latest.json",
                get(move || async move { axum::Json(manifest) }),
            )
            .route("/archive/dump-1.zip", get(|| async { "ab" }));
        let (port, task) = fixture(app).await;
        let result = archive::fetch("", temp.path(), Some(port)).await;
        assert_eq!(result.err(), Some(expected));
        task.abort();
    }
    assert!(temp.path().read_dir().unwrap().next().is_none());
}

#[test]
fn rejects_missing_duplicate_and_empty_archive_members() {
    for (members, expected) in [
        (vec!["subject"], "missing or duplicate archive member"),
        (
            vec!["subject", "other/subject"],
            "missing or duplicate archive member",
        ),
        (
            vec!["subject", "episode", "subject-relations"],
            "empty catalog",
        ),
    ] {
        let mut zip = ZipWriter::new(tempfile::tempfile().unwrap());
        for name in members {
            zip.start_file(format!("{name}.jsonlines"), SimpleFileOptions::default())
                .unwrap();
        }
        assert_eq!(archive::parse(zip.finish().unwrap()).err(), Some(expected));
    }
}

#[tokio::test]
async fn rejects_oversized_manifests_and_untrusted_redirects() {
    let app = Router::new()
        .route(
            "/latest/download/manifest.json",
            get(|| async { "x".repeat(65537) }),
        )
        .route(
            "/bad/latest/download/manifest.json",
            get(|| async { axum::response::Redirect::temporary("/private") }),
        );
    let (port, task) = fixture(app).await;
    let base = format!("http://127.0.0.1:{port}");
    assert_eq!(
        snapshot::fetch("", &base).await.err(),
        Some("oversized snapshot")
    );
    assert_eq!(
        snapshot::fetch("", &format!("{base}/bad")).await.err(),
        Some("release download failed")
    );
    assert!(ratings::fetch(Default::default(), &base).await.is_err());
    task.abort();
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn public_imports_use_configured_fixture_and_skip_current_revisions() {
    const CHILD: &str = "MYMEDIA_TEST_MAPPING_CHILD";
    let revision = "e".repeat(40);
    let name = "dump-2026-04-01.zip";
    if env::var_os(CHILD).is_some() {
        assert!(super::fixture().is_some());
        let catalog = Catalog::new("", "").unwrap();
        for query in [
            Query::Ratings(["tt1".into()].into_iter().collect()),
            Query::Archive(name.into()),
            Query::Snapshot(revision.clone()),
        ] {
            assert!(
                catalog
                    .transfer(query)
                    .await
                    .unwrap()
                    .starts_with(&[31, 139])
            );
        }
        let ratings = super::ratings(["tt1".into()].into_iter().collect())
            .await
            .unwrap();
        assert_eq!(
            ratings,
            vec![json!({"id":"tt1","score":"9.0","votes":"12"})]
        );
        assert!(super::snapshot(&revision).await.unwrap().is_none());
        let dir = tempfile::tempdir().unwrap();
        assert!(super::archive(name, dir.path()).await.unwrap().is_none());
        return;
    }
    let mapping = json!({"schemaVersion":1,"sourceCommit":revision,"sourceDirty":false,"counts":{"subjects":1,"episodes":1}});
    let archive = json!({"name":name,"size":1,"digest":format!("sha256:{}",digest(b"m"))});
    let mut gzip = GzEncoder::new(vec![], Compression::fast());
    gzip.write_all(b"tconst\taverageRating\tnumVotes\ntt1\t9.0\t12\n")
        .unwrap();
    let bytes = gzip.finish().unwrap();
    let app = Router::new()
        .route("/ratings", get(move || async move { bytes }))
        .route(
            "/latest/download/manifest.json",
            get(move || async move { axum::Json(mapping) }),
        )
        .route(
            "/archive/raw/latest.json",
            get(move || async move { axum::Json(archive) }),
        );
    let (port, task) = fixture(app).await;
    // The child owns the override, keeping parallel tests on their normal configuration.
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env::current_exe().unwrap())
            .arg("--exact")
            .arg("mapping::tests::public_imports_use_configured_fixture_and_skip_current_revisions")
            .env(CHILD, "1")
            .env("MYMEDIA_MAPPING_FIXTURE_PORT", port.to_string())
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    task.abort();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[test]
fn corrupt_archives_and_oversized_rows_fail_before_import() {
    assert_eq!(
        archive::parse(tempfile::tempfile().unwrap()).err(),
        Some("invalid archive")
    );
    for (data, expected) in [
        (b"not-json".to_vec(), "invalid JSONL"),
        (vec![b' '; 4_194_304], "archive line too large"),
    ] {
        let mut zip = ZipWriter::new(tempfile::tempfile().unwrap());
        zip.start_file("subject.jsonlines", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&data).unwrap();
        assert_eq!(archive::parse(zip.finish().unwrap()).err(), Some(expected));
    }
    assert_eq!(archive::validate(&json!({})).err(), Some("archive name"));
    assert_eq!(
        archive::validate(&json!({"name":"dump-1.zip"})).err(),
        Some("digest")
    );
}

#[tokio::test]
async fn archive_errors_stop_before_creating_partial_catalogues() {
    let temp = tempfile::tempdir().unwrap();
    for (raw, expected) in [
        ("bad".into(), "manifest download"),
        ("{}".into(), "archive name"),
        (
            json!({"name":"dump-1.zip","size":1,"digest":format!("sha256:{}",digest(b"x"))})
                .to_string(),
            "download",
        ),
    ] {
        let app = Router::new().route("/archive/raw/latest.json", get(move || async move { raw }));
        let (port, task) = fixture(app).await;
        assert_eq!(
            archive::fetch("", temp.path(), Some(port)).await.err(),
            Some(expected)
        );
        task.abort();
    }
    let manifest = json!({"name":"dump-1.zip","size":1,"digest":format!("sha256:{}",digest(b"x"))});
    let app = Router::new()
        .route(
            "/archive/raw/latest.json",
            get(move || async move { axum::Json(manifest) }),
        )
        .route("/archive/dump-1.zip", get(|| async { "x" }));
    let (port, task) = fixture(app).await;
    assert_eq!(
        archive::fetch("", &temp.path().join("absent"), Some(port))
            .await
            .err(),
        Some("temporary file")
    );
    assert_eq!(
        archive::fetch("", temp.path(), Some(port)).await.err(),
        Some("invalid archive")
    );
    task.abort();
    assert!(temp.path().read_dir().unwrap().next().is_none());
}

#[tokio::test]
async fn snapshot_rejects_unusable_release_metadata_and_missing_files() {
    let mut base = json!({"sourceCommit":"f".repeat(40),"schemaVersion":1,"sourceDirty":false,"counts":{"subjects":1,"episodes":1}});
    let without_date = base.to_string();
    base["generatedAt"] = json!("2026-02-01");
    for (data, reason) in [
        ("invalid".into(), "invalid manifest JSON"),
        ("{}".into(), "invalid snapshot manifest"),
        (without_date, "missing release date"),
        (base.to_string(), "release download failed"),
    ] {
        let app = Router::new().route(
            "/latest/download/manifest.json",
            get(move || async move { data }),
        );
        let (port, task) = fixture(app).await;
        assert_eq!(
            snapshot::fetch("", &format!("http://127.0.0.1:{port}"))
                .await
                .err(),
            Some(reason)
        );
        task.abort();
    }
    let app = Router::new().route(
        "/latest/download/manifest.json",
        get(|| async { axum::response::Redirect::temporary("https://invalid.example/release") }),
    );
    let (port, task) = fixture(app).await;
    assert_eq!(
        snapshot::fetch("", &format!("http://127.0.0.1:{port}"))
            .await
            .err(),
        Some("release download failed")
    );
    task.abort();
}

#[test]
fn pins_both_archive_manifests_and_caps_the_uncompressed_size() {
    assert_eq!(
        archive::sources(None),
        [
            "https://raw.githubusercontent.com/bangumi/Archive/master/aux/latest.json",
            "https://api.github.com/repos/bangumi/Archive/contents/aux/latest.json",
        ]
    );
    assert_eq!(
        archive::release_base(None),
        "https://github.com/bangumi/Archive/releases/download/archive"
    );
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(
            "subject.jsonlines",
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )
        .unwrap();
    let row = br#"{"id":1}"#;
    writer.write_all(row).unwrap();
    let mut bytes = writer.finish().unwrap().into_inner();
    let mut normal = tempfile::tempfile().unwrap();
    normal.write_all(&bytes).unwrap();
    let mut archive = ZipArchive::new(normal).unwrap();
    assert_eq!(
        archive::rows(&mut archive, "subject.jsonlines", 1, &mut |_| panic!(
            "oversized member"
        )),
        Err("oversize archive member")
    );
    // The central directory was readable but the archive disappeared before
    // the first member's local header could be read.
    let mut truncated = tempfile::tempfile().unwrap();
    truncated.write_all(&bytes).unwrap();
    let mut opened = ZipArchive::new(truncated.try_clone().unwrap()).unwrap();
    truncated.set_len(0).unwrap();
    assert_eq!(
        archive::rows(&mut opened, "subject.jsonlines", 1024, &mut |_| panic!(
            "missing member"
        )),
        Err("archive member")
    );
    let index = bytes.windows(row.len()).position(|w| w == row).unwrap();
    bytes[index + 6] = b'2';
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    assert_eq!(archive::parse(file).err(), Some("archive read"));
}

#[test]
fn rejects_gzip_input_that_exhausts_the_decompression_budget() {
    let mut encoder = GzEncoder::new(vec![], Compression::fast());
    let header = b"tconst\taverageRating\tnumVotes\n";
    encoder.write_all(header).unwrap();
    let data = encoder.finish().unwrap();
    let size = header.len() as u64;
    assert_eq!(
        ratings::decompress(&data, &Default::default(), size),
        Err("IMDb 文件过大")
    );
    assert_eq!(
        ratings::decompress(&data, &Default::default(), size + 1),
        Ok(vec![])
    );
    assert_eq!(
        ratings::decompress(b"invalid", &Default::default(), size),
        Err("IMDb 格式错误")
    );
}

#[tokio::test]
async fn follows_only_bounded_https_release_redirects_through_a_loopback_proxy() {
    for (url, previous, allowed) in [
        ("https://github.com/a", 4, true),
        ("https://github.com/a", 5, false),
        ("https://objects.githubusercontent.com/a", 1, true),
        ("https://evilgithubusercontent.com/a", 1, false),
        ("http://github.com/a", 1, false),
    ] {
        assert_eq!(
            snapshot::permitted(&url.parse().unwrap(), previous),
            allowed
        );
    }
    let (port, task) = fixture(Router::new().route(
        "/start",
        get(|| async { axum::response::Redirect::temporary("https://github.com/release") }),
    ))
    .await;
    let base = format!("http://127.0.0.1:{port}");
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let client = Client::builder()
        .no_proxy()
        .proxy(Proxy::https(&address).unwrap())
        .redirect(snapshot::redirect_policy())
        .build()
        .unwrap();
    let proxy_received = async {
        let (mut stream, _) = proxy.accept().await.unwrap();
        let expected = b"CONNECT github.com:443";
        let mut bytes = vec![0; expected.len()];
        stream.read_exact(&mut bytes).await.unwrap();
        assert_eq!(bytes, expected);
    };
    let (download, _) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(client.get(format!("{base}/start")).send(), proxy_received)
    })
    .await
    .unwrap();
    assert!(download.is_err());
    task.abort();
}

pub(crate) async fn truncated_response() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0; 4096];
        let _ = socket.read(&mut buf).await.unwrap();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 256\r\nConnection: close\r\n\r\n{}")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    });
    address
}

#[tokio::test]
async fn rejects_client_configuration_errors_before_network_or_filesystem_access() {
    let invalid = || Client::builder().user_agent("bad\nheader").build();
    let temp = tempfile::tempdir().unwrap();
    assert_eq!(
        archive::fetch_with_client(invalid(), "", temp.path(), None)
            .await
            .err(),
        Some("http")
    );
    assert_eq!(
        snapshot::fetch_with_client(invalid(), "", "").await.err(),
        Some("http client")
    );
    assert_eq!(
        ratings::fetch_with_client(invalid(), Default::default(), "")
            .await
            .err(),
        Some("client")
    );
    assert!(temp.path().read_dir().unwrap().next().is_none());
}

struct BrokenDisk {
    accept_writes: bool,
}
impl AsyncWrite for BrokenDisk {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(if self.accept_writes {
            Ok(data.len())
        } else {
            Err(io::Error::other("disk full"))
        })
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Err(io::Error::other("disk unavailable")))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn reports_truncated_release_streams_and_failed_archive_writes() {
    let client = Client::new();
    assert_eq!(
        super::download(&client, truncated_response().await, 512).await,
        Err("release interrupted")
    );
    let mut response = client.get(truncated_response().await).send().await.unwrap();
    assert_eq!(
        archive::store(&mut response, &mut Vec::new(), 256, &digest(b"{}")).await,
        Err("interrupted")
    );
    let (port, server) = fixture(Router::new().route("/", get(|| async { "sample" }))).await;
    for (accept_writes, error) in [(true, "flush"), (false, "write")] {
        let mut response = client
            .get(format!("http://127.0.0.1:{port}"))
            .send()
            .await
            .unwrap();
        let mut disk = BrokenDisk { accept_writes };
        assert_eq!(
            archive::store(&mut response, &mut disk, 6, &digest(b"sample")).await,
            Err(error)
        );
    }
    server.abort();
}

#[test]
fn rejects_corrupt_relation_rows_and_unrepresentable_snapshot_counts() {
    let mut zip = ZipWriter::new(tempfile::tempfile().unwrap());
    for name in ["subject", "episode", "subject-relations"] {
        zip.start_file(format!("{name}.jsonlines"), SimpleFileOptions::default())
            .unwrap();
    }
    zip.write_all(b"invalid").unwrap();
    assert_eq!(
        archive::parse(zip.finish().unwrap()).err(),
        Some("invalid JSONL")
    );
    assert_eq!(
        snapshot::record_count(1, i32::MAX as usize + 1, &json!(1)),
        Err("too many records")
    );
}

#[tokio::test]
async fn validates_the_episode_file_checksum_even_when_subjects_are_valid() {
    let id = "e".repeat(40);
    let subjects =
        json!({"schemaVersion":1,"subjects":[{"bangumiId":1,"targets":[{"id":1,"type":"movie"}]}]})
            .to_string();
    let manifest = json!({"schemaVersion":1,"sourceCommit":id,"sourceDirty":false,"generatedAt":"2026-01-01","counts":{"subjects":1,"episodes":1},
        "files":{"subjects.json":{"sha256":digest(subjects.as_bytes())},"episodes.json":{"sha256":digest(b"expected")}}});
    let app = Router::new()
        .route(
            "/latest/download/manifest.json",
            get(move || async move { axum::Json(manifest) }),
        )
        .route(
            &format!("/download/data-{id}/subjects.json"),
            get(move || async move { subjects }),
        )
        .route(
            &format!("/download/data-{id}/episodes.json"),
            get(|| async { "changed" }),
        );
    let (port, server) = fixture(app).await;
    assert_eq!(
        snapshot::fetch("", &format!("http://127.0.0.1:{port}"))
            .await
            .err(),
        Some("snapshot checksum mismatch")
    );
    server.abort();
}

#[tokio::test]
async fn peer_only_denies_direct_access() {
    crate::tests::PEER_ONLY
        .scope((), async {
            assert_eq!(
                super::download(&reqwest::Client::new(), String::new(), 10)
                    .await
                    .unwrap_err(),
                "请通过元数据服务访问来源"
            );
        })
        .await;
}
