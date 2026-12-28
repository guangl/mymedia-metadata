use super::{Fact, infer};

fn facts(days: &[Option<i32>]) -> Vec<Fact> {
    let mut rows = vec![Fact::Anchor {
        subject: 42,
        season: 1,
        number: 2,
    }];
    let day = |n| format!("2026-04-{n:02}");
    for (i, d) in days.iter().enumerate() {
        rows.push(Fact::Guide {
            number: i as i32 + 1,
            air: d.map(day),
        });
    }
    for subject in 42..=44 {
        rows.push(Fact::Subject {
            subject,
            expected: Some(2),
            sequels: vec![subject + 1],
        });
        for n in 1..=2 {
            rows.push(Fact::Broadcast {
                subject,
                position: n,
                id: subject * 10 + n as u32,
                number: n,
                air: Some(day((subject as i32 - 42) * 2 + n)),
                mapped: false,
            });
        }
    }
    rows
}
#[test]
fn requires_unique_complete_chapters_and_broadcast_agreement() {
    let fixture = || facts(&[Some(3), Some(4), Some(5), Some(6)]);
    assert_eq!(infer(fixture(), 2, 3), [[44, 441]]);
    let mut shifted = facts(&[Some(4), Some(4), Some(5), Some(6)]);
    shifted.reverse();
    assert_eq!(infer(shifted, 2, 3), [[44, 441]]);
    for days in [&[3, 4, 5][..], &[4, 5, 6], &[1, 4, 5, 6], &[4, 4, 4, 4]] {
        assert!(
            infer(
                facts(&days.iter().copied().map(Some).collect::<Vec<_>>()),
                2,
                3
            )
            .is_empty()
        );
    }
    assert!(infer(facts(&[None, Some(4), Some(5), Some(6)]), 2, 3).is_empty());
    let mut duplicate = fixture();
    duplicate.push(Fact::Guide {
        number: 3,
        air: Some("2026-04-05".into()),
    });
    assert!(infer(duplicate, 2, 3).is_empty());
    for number in [1, 3] {
        let mut conflict = fixture();
        conflict.push(Fact::Anchor {
            subject: 42,
            season: 2,
            number,
        });
        assert!(infer(conflict, 2, 3).is_empty());
    }
    let mut missing = fixture();
    missing.retain(|r| !matches!(r, Fact::Guide { number: 1, .. }));
    assert!(infer(missing, 2, 3).is_empty());
    let mut mapped = fixture();
    for row in &mut mapped {
        if let Fact::Broadcast {
            id: 441, mapped, ..
        } = row
        {
            *mapped = true;
        }
    }
    assert!(infer(mapped, 2, 3).is_empty());
    let mut linked = fixture();
    linked.remove(0);
    linked.push(Fact::Linked {
        subject: 43,
        air: "2026-04-03".into(),
    });
    assert_eq!(infer(linked, 2, 3), [[44, 441]]);
}
