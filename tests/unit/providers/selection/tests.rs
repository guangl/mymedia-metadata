use super::{Plan, Work};
use crate::source::{Candidate, Result};
use connectrpc::{ConnectError, ErrorCode};
use serde_json::{Value, json};
use std::{cell::RefCell, future::ready};

type Outcome = Result<Option<Work>>;
type Lookup<'a> = dyn Fn(&'static str, String, String) -> (Outcome, Vec<Candidate>) + 'a;

// All scenarios run through the same provider adapter. The fixtures return immediately.
async fn collect(
    plan: &Plan<'static>,
    supplement: Option<&Value>,
    covers: &mut Vec<String>,
    unresolved: &mut Vec<(&'static str, Vec<Candidate>)>,
    load: &Lookup<'_>,
    alias: &dyn Fn() -> Outcome,
) -> Outcome {
    plan.collect(
        supplement,
        covers,
        unresolved,
        |provider, id, title| ready(load(provider, id, title)),
        || ready(alias()),
    )
    .await
}

fn plan() -> Plan<'static> {
    Plan {
        provider: "auto",
        external_id: "",
        anime: false,
        first_season: true,
        grouped: false,
        tv: true,
        series: "Show",
        subject: None,
        mapped: String::new(),
        tmdb_hint: None,
        language: "zh-CN",
        allow_movie_alias: false,
    }
}

#[tokio::test]
async fn collects_primary_first_and_ignores_conflicting_episode_mapping() {
    let mut plan = plan();
    plan.anime = true;
    plan.provider = "tmdb";
    plan.external_id = "9";
    plan.mapped = "8".into();
    let order = RefCell::new(Vec::new());
    let mut unresolved = Vec::new();
    let mut covers = Vec::new();
    let work = collect(
        &plan,
        None,
        &mut covers,
        &mut unresolved,
        &|name, id, title| {
            order.borrow_mut().push((name, id.clone(), title));
            let result = match name {
                "tmdb" => Some((
                    "tmdb".to_owned(),
                    id,
                    json!({"bangumiId":"7","title":"Show"}),
                )),
                "bangumi" => Some(("bangumi".to_owned(), id, json!({"voices":"wrong actor"}))),
                _ => None,
            };
            (Ok(result), vec![Default::default()])
        },
        &|| panic!("unexpected fallback"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(order.borrow()[0], ("tmdb", "9".into(), "Show".into()));
    assert_eq!(order.borrow()[1].1, "8");
    assert_eq!(unresolved.len(), 1);
    assert_eq!(unresolved[0].0, "tvmaze");
    assert_eq!(unresolved[0].1.len(), 1);
    assert_eq!(work.0, "tmdb");
    assert!(work.2["voices"].is_null());
    let empty = collect(
        &plan,
        None,
        &mut covers,
        &mut unresolved,
        &|name, _, _| {
            assert_eq!(name, "tmdb");
            (Ok(None), vec![])
        },
        &|| Ok(None),
    )
    .await
    .unwrap();
    assert!(empty.is_none());
}

#[tokio::test]
async fn honors_season_identity_and_fills_only_missing_anime_fields() {
    let mut plan = plan();
    plan.anime = true;
    plan.subject = Some("8");
    plan.tmdb_hint = Some("9");
    let supplement = json!({"original":"Original","date":"2025","poster":"alt","_anibt":"8"});
    assert_eq!(plan.sources(), ["bangumi", "tmdb"]);
    assert_eq!(
        plan.query("tmdb", Some(&supplement)),
        ("9".into(), "Original".into())
    );
    plan.grouped = true;
    assert_eq!(plan.query("tmdb", None).0, "");
    plan.grouped = false;
    for enabled in [true, false] {
        let mut covers = Vec::new();
        let work = collect(
            &plan,
            Some(&supplement),
            &mut covers,
            &mut vec![],
            &|name, id, _| {
                let value = if name == "bangumi" {
                    json!({"date":"2025-12-01"})
                } else {
                    json!({"poster":"hires"})
                };
                (Ok(enabled.then(|| (name.into(), id, value))), Vec::new())
            },
            &|| Ok(None),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(work.0, "bangumi");
        assert_eq!(work.1, "8");
        assert_eq!(work.2["original"], "Original");
        if enabled {
            assert_eq!(work.2["poster"], "hires");
            assert_eq!(work.2["date"], "2025-12-01");
            assert_eq!(covers.last().unwrap(), "alt");
        } else {
            assert_eq!(work.2, supplement);
        }
    }
}

#[tokio::test]
async fn distinguishes_unconfigured_provider_from_a_transport_failure() {
    let mut plan = plan();
    plan.tv = false;
    let missing =
        |_, _: String, _: String| (Err(ConnectError::invalid_argument("disabled")), Vec::new());
    let alias = || Ok(Some(("wikidata".into(), "Q2".into(), json!({}))));
    for allow in [true, false] {
        plan.allow_movie_alias = allow;
        let result = collect(&plan, None, &mut vec![], &mut vec![], &missing, &alias)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.0, if allow { "wikidata" } else { "auto" });
    }
    let error = collect(
        &plan,
        None,
        &mut vec![],
        &mut vec![],
        &|_, _, _| (Err(ConnectError::unavailable("retry")), Vec::new()),
        &alias,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
}

#[test]
fn supplemental_merges_obey_mapping_locks_and_premiere_identity() {
    let mut p = plan();
    p.mapped = "8".into();
    assert_eq!(p.sources(), ["tmdb", "bangumi", "tvmaze"]);
    p.subject = Some("8");
    p.provider = "tmdb";
    assert_eq!(p.sources(), ["tmdb", "bangumi", "tvmaze"]);
    for (metadata, allowed) in [
        (json!({"_mappingConflict":true}), false),
        (json!({"_pendingBangumi":true}), false),
        (json!({"bangumiId":"8"}), true),
        (json!({"date":"2015"}), false),
        (json!({}), true),
    ] {
        for (anime, first, grouped) in [
            (false, false, false),
            (true, false, false),
            (true, true, true),
            (true, true, false),
        ] {
            p.anime = anime;
            p.first_season = first;
            p.grouped = grouped;
            let mut result = Some(("tmdb".into(), "4".into(), metadata.clone()));
            let mut covers = vec![];
            p.merge(
                &mut result,
                &mut covers,
                (
                    "bangumi".into(),
                    "8".into(),
                    json!({"date":"2024","poster":"new"}),
                ),
            );
            assert_eq!(result.unwrap().2["poster"] == "new", allowed);
            assert_eq!(!covers.is_empty(), allowed);
        }
    }
}

#[tokio::test]
async fn unavailable_secondary_cannot_override_a_primary_or_select_an_unrelated_film() {
    for (tv, anime, mapped, provider) in [
        (true, false, "", "auto"),
        (false, true, "", "auto"),
        (false, false, "8", "auto"),
        (false, false, "", "wikidata"),
    ] {
        let mut p = plan();
        p.tv = tv;
        p.anime = anime;
        p.mapped = mapped.into();
        p.provider = provider;
        let outcome = collect(
            &p,
            Some(&json!({"original":"other"})),
            &mut vec![],
            &mut vec![],
            &|name, _, _| {
                let work = match name {
                    "tmdb" => Err(ConnectError::invalid_argument("unconfigured")),
                    "wikidata" => Ok(Some((name.into(), "Q1".into(), json!({})))),
                    "tvmaze" => Err(ConnectError::invalid_argument("denied")),
                    _ => Ok(None),
                };
                (work, vec![])
            },
            &|| panic!("no unrelated film fallback"),
        )
        .await;
        if tv {
            assert!(outcome.is_err());
        } else if provider == "wikidata" {
            assert_eq!(outcome.unwrap().unwrap().0, provider);
        } else {
            assert!(outcome.unwrap().is_none());
        }
    }
}

#[tokio::test]
async fn established_identity_error_stops_supplementary_queries() {
    let mut p = plan();
    p.provider = "tmdb";
    p.external_id = "42";
    let error = collect(
        &p,
        None,
        &mut vec![],
        &mut vec![],
        &|provider, id, _| {
            assert_eq!((provider, id.as_str()), ("tmdb", "42"));
            (Err(ConnectError::invalid_argument("not found")), vec![])
        },
        &|| panic!("a known identity cannot fall back to an alias"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn unrelated_season_cannot_supply_anime_fields_or_cover() {
    let mut p = plan();
    p.anime = true;
    p.subject = Some("8");
    let supplement = json!({"original":"Other season","poster":"wrong","_anibt":"8"});
    let mut covers = vec![];
    let work = collect(
        &p,
        Some(&supplement),
        &mut covers,
        &mut vec![],
        &|provider, _, _| {
            let found = (provider == "bangumi")
                .then(|| (provider.to_owned(), "7".into(), json!({"title":"Series"})));
            (Ok(found), vec![])
        },
        &|| panic!("series must not use a movie alias"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(work.1, "7");
    assert_eq!(work.2, json!({"title":"Series","bangumiId":"7"}));
    assert!(covers.is_empty());
}
