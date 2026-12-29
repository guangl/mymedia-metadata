use super::{Gaps, Related, binding};
use crate::refresh::Job;
use serde_json::json;

#[test]
fn siblings_only_supply_unlocked_work_and_same_season_fields() {
    let mut job = Job::new("series", "99 9", "zh-CN");
    job.season = "1".into();
    job.episode = "2".into();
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
