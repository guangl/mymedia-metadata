use super::{Gaps, Related, binding};
use crate::refresh::Job;
use serde_json::json;

#[test]
fn siblings_only_supply_unlocked_work_and_same_season_fields() {
    let mut job = Job::new("series", "99 9", "zh-CN");
    job.season = "1".into();
    job.episode = "2".into();
    assert_eq!(job.related_scope("bangumi"), (true, "1"));
    assert_eq!(job.related_scope("tmdb"), (false, ""));
    job.fields =
        json!({"_remember":{"provider":"tmdb","id":"66584"},"title":"Edit","imdb":"tt5487318"});
    job.locked.push("logo".into());
    assert_eq!(binding(&job), Some(("tmdb".into(), "66584".into())));
    let mut data = json!({"episodeTitle":"Episode 2","summary":"primary"});
    let mut gaps = Gaps {
        job: &job,
        data: &mut data,
    };
    gaps.local(Related{
        siblings:vec![
            json!({"season":"1","fields":{"imdb":"tt0000000","actors":"Wrong"}}),
            json!({"season":"2","locked":["actors"],"fields":{"poster":"show","seasonPoster":"wrong","actors":"locked","still":"wrong","episodeTitle":"wrong","episodeAirDate":"2023-01-01","summary":"old"}}),
            json!({"season":"1","locked":[],"fields":{"title":"Wrong","actors":"cast","logo":"logo","seasonPoster":"season","still":"wrong","episodeSummary":"wrong"}})
        ],
        guide:json!({"episodeAirDate":"2016-04-24","episodeTitle":"Defense","episodeSummary":"plot"})
    },true);
    assert_eq!(
        data,
        json!({"poster":"show","actors":"cast","seasonPoster":"season","summary":"primary","episodeTitle":"Defense","episodeAirDate":"2016-04-24","episodeSummary":"plot"})
    );
}

#[test]
fn reject_episode_date_conflict_and_ambiguous_mapping() {
    let job = Job::new("series", "show", "zh-CN");
    let mut data = json!({"episodeAirDate":"2016-04-24"});
    let mut gaps = Gaps {
        job: &job,
        data: &mut data,
    };
    gaps.episode(&json!({"episodeAirDate":"2016-05-01","still":"bad"}), true);
    gaps.local(
        Related {
            guide: json!({"episodeTitle":"wrong"}),
            ..Default::default()
        },
        false,
    );
    gaps.episode(
        &json!({"episodeAirDate":"2016-04-24","episodeSummary":"matched","episodeTitle":"第2集"}),
        false,
    );
    assert_eq!(
        data,
        json!({"episodeAirDate":"2016-04-24","episodeSummary":"matched"})
    );
}

#[test]
fn local_credits_and_plots_follow_their_sources_and_season() {
    let mut j = Job::new("anime", "Series", "zh");
    j.season = "1".into();
    j.fields = json!({"_remember":{"provider":"tmdb","id":"42"},"date":"2020-02-02"});
    j.provider = "bangumi".into();
    assert!(binding(&j).is_none());
    j.provider = "tmdb".into();
    assert!(binding(&j).is_some());
    let row = json!({"season":"1","locked":[],"fields":{"actors":"Amy","_credits":[1],"summary":"licensed","_summarySource":{},"seasonTitle":"Spring","date":"2020-01-01","bangumiId":"2"}});
    for (source, target, valid) in [
        ("2", "2", true),
        ("", "2", true),
        ("2", "", true),
        ("2", "1", false),
    ] {
        let mut sibling = row.clone();
        sibling["fields"]["bangumiId"] = json!(source);
        j.fields["bangumiId"] = json!(target);
        let mut data = json!({});
        let mut gaps = Gaps {
            job: &j,
            data: &mut data,
        };
        gaps.local(
            Related {
                siblings: vec![json!({}), sibling, row.clone()],
                guide: json!({"episodeSummary":"plot","_episodeSummarySource":{"license":"CC"}}),
            },
            true,
        );
        assert_eq!(data["_credits"], json!([1]));
        assert!(data["summary"].is_null());
        assert_eq!(data["seasonTitle"].is_string(), valid);
        assert_eq!(data["_episodeSummarySource"]["license"], "CC");
    }
    for (saved, current) in [(json!([2]), json!(null)), (json!(null), json!([3]))] {
        j.fields["_credits"] = saved;
        let mut data = json!({"_credits":current});
        let mut gaps = Gaps {
            job: &j,
            data: &mut data,
        };
        gaps.local(
            Related {
                siblings: vec![row.clone()],
                ..Default::default()
            },
            false,
        );
        gaps.episode(&json!({"episodeTitle":"Wrong"}), false);
        gaps.episode(
            &json!({"episodeAirDate":"2020-10-01","still":"other"}),
            false,
        );
        assert_eq!(data["_credits"], current);
        assert!(data["episodeTitle"].is_null() && data["still"].is_null());
    }
    let mut data = json!({});
    let mut locked = row;
    locked["locked"] = json!(["title"]);
    Gaps {
        job: &j,
        data: &mut data,
    }
    .local(
        Related {
            siblings: vec![locked],
            ..Default::default()
        },
        false,
    );
    assert!(data["_credits"].is_null());
}

#[test]
fn inconsistent_links_cannot_supply_fields_or_redirect_followup_lookups() {
    let j = Job::new("series", "Show", "zh-CN");
    let mut data = json!({"imdb":"tt1234567"});
    let (mut tvdb, mut douban) = (String::new(), String::new());
    Gaps {
        job: &j,
        data: &mut data,
    }
    .linked(
        &json!({"imdb":"tt9999999","title":"Other","_tvdb":"34","_douban":"56"}),
        &mut tvdb,
        &mut douban,
    );
    assert_eq!(data, json!({"imdb":"tt1234567"}));
    assert!(tvdb.is_empty() && douban.is_empty());
}
