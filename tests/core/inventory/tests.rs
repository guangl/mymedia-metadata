use super::{Checked, Episode, View, missing, reconcile};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn catalog_projection_only_keeps_reconciled_missing_episodes_in_numeric_order() {
    let mut checked = BTreeMap::new();
    for (series, season, episode, state) in [
        ("B", 2, 100, "missing"),
        ("B", 1, 7, "missing"),
        ("B", 1, 3, "missing"),
        ("A", 3, 1, "missing"),
        ("C", 1, 2, "present"),
        ("C", 1, 3, "unknown"),
        ("C", 1, 4, "ignored"),
        ("C", 1, 5, "upcoming"),
    ] {
        checked.insert(
            ((series.into(), "2026".into()), season, episode),
            Checked {
                ep: Episode::default(),
                action: None,
                muted: false,
                ignored: false,
                uncertain: false,
                state,
            },
        );
    }
    assert_eq!(
        missing(checked, false),
        json!({"include":false,"works":[
            {"series":"B","year":"2026","episodes":"S01E03、S01E07、S02E100"},
            {"series":"A","year":"2026","episodes":"S03E01"}
        ]})
    );
    assert_eq!(
        missing(BTreeMap::new(), true),
        json!({"include":true,"works":[]})
    );
}

#[test]
fn repeated_subject_is_unknown_everywhere_unless_explicitly_expected() {
    let files:Vec<super::File>=serde_json::from_value(json!(["1","2"].map(|season|json!({"series":"Show","year":"","season":season,"episode":"1","tag":"","provider":"bangumi","external_id":"42","mapping":season,"unavailable":false,"broken":false})))).unwrap();
    let run = |view, edits| {
        reconcile(&files,serde_json::from_value(edits).unwrap(),serde_json::from_value(json!([{"provider":"bangumi","external_id":"42","mapping":"2","season":2,"episode":2,"air":"2026-01-01","updated":"1"}])).unwrap(),vec![],view,"2026-01-02")
    };
    assert_eq!(run(View::Count, json!([])), 0);
    assert_eq!(run(View::Full, json!([]))[0]["seasons"][0]["unknown"], 1);
    assert_eq!(run(View::Summary, json!([]))["Show"][""]["missing"], 0);
    assert_eq!(
        run(View::Missing { include: true }, json!([]))["works"],
        json!([])
    );
    assert_eq!(
        run(
            View::Count,
            json!([{"series":"Show","year":"","season":2,"episode":2,"action":"expected"}])
        ),
        1
    );
}
