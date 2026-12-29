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
#[test]
fn ignores_missing_anchors_cycles_and_ambiguous_chapter_chains() {
    let make = || facts(&[Some(3), Some(4), Some(5), Some(6)]);
    assert!(infer(make(), 2, 5).is_empty());
    let mut rows = make();
    rows.extend([
        Fact::Anchor {
            subject: 9,
            season: 1,
            number: 1,
        },
        Fact::Anchor {
            subject: 99,
            season: 1,
            number: 2,
        },
        Fact::Linked {
            subject: 99,
            air: "bad".into(),
        },
        Fact::Linked {
            subject: 100,
            air: "2026-04-03".into(),
        },
    ]);
    assert_eq!(infer(rows, 2, 3), [[44, 441]]);
    for (pos, num) in [(0, 0), (3, 3), (2, 1)] {
        let mut rows = make();
        for r in &mut rows {
            if let Fact::Broadcast {
                id: 431,
                position,
                number,
                ..
            } = r
            {
                *position = pos;
                *number = num;
            }
        }
        assert!(infer(rows, 2, 3).is_empty());
    }
    for n in [None, Some(0), Some(1), Some(2)] {
        let mut rows = make();
        rows.push(Fact::Subject {
            subject: 43,
            expected: n,
            sequels: vec![43],
        });
        assert!(infer(rows, 2, 3).is_empty());
    }
    let mut rows = make();
    rows.push(Fact::Linked {
        subject: 50,
        air: "2026-04-03".into(),
    });
    rows.push(Fact::Subject {
        subject: 50,
        expected: Some(4),
        sequels: vec![],
    });
    for n in 1..=4 {
        rows.push(Fact::Broadcast {
            subject: 50,
            position: n,
            id: 500 + n as u32,
            number: n,
            air: Some(format!("2026-04-0{}", n + 2)),
            mapped: false,
        });
    }
    assert_eq!(infer(rows, 2, 3).len(), 2);
}

#[test]
fn rejects_overflow_and_chains_past_the_subject_limit() {
    assert_eq!(super::chapter_end(i32::MAX, 1, usize::MAX), None);
    let mut rows = vec![Fact::Anchor {
        subject: 1,
        season: 1,
        number: 1,
    }];
    for number in 1..=super::MAX_SUBJECTS + 1 {
        let subject = number as u32;
        let air = Some(format!("2026-01-{number:02}"));
        rows.push(Fact::Guide {
            number,
            air: air.clone(),
        });
        rows.push(Fact::Subject {
            subject,
            expected: Some(1),
            sequels: vec![subject + 1],
        });
        rows.push(Fact::Broadcast {
            subject,
            position: 1,
            id: subject,
            number: 1,
            air,
            mapped: false,
        });
    }
    assert!(infer(rows, 1, 1).is_empty());
}
