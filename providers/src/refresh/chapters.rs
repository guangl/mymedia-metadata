//! Link a season to consecutive Bangumi subjects only when the entire guide agrees.
use chrono::NaiveDate;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
#[path = "../../../tests/unit/providers/refresh/chapters.rs"]
mod tests;

pub const MAX_SUBJECTS: i32 = 6;
#[derive(Deserialize)]
#[serde(tag = "fact", rename_all = "lowercase")]
pub enum Fact {
    Guide {
        number: i32,
        air: Option<String>,
    },
    Anchor {
        subject: u32,
        season: i32,
        number: i32,
    },
    Linked {
        subject: u32,
        air: String,
    },
    Subject {
        subject: u32,
        expected: Option<i32>,
        sequels: Vec<u32>,
    },
    Broadcast {
        subject: u32,
        position: i32,
        id: u32,
        number: i32,
        air: Option<String>,
        mapped: bool,
    },
}

struct Broadcast {
    pos: i32,
    id: u32,
    number: i32,
    air: Option<String>,
    mapped: bool,
}
#[derive(Default)]
struct Subject {
    expected: Option<i32>,
    sequels: Vec<u32>,
    episodes: Vec<Broadcast>,
}

fn close(a: &str, b: &str) -> bool {
    match (a.parse::<NaiveDate>(), b.parse::<NaiveDate>()) {
        (Ok(a), Ok(b)) => (a - b).num_days().abs() <= 1,
        _ => false,
    }
}

fn chapter_end(base: i32, count: i32, length: usize) -> Option<i32> {
    base.checked_add(count)
        .filter(|&end| end as usize <= length)
}

pub(super) fn infer(facts: Vec<Fact>, season: i32, episode: i32) -> Vec<[u32; 2]> {
    let mut guide = HashMap::new();
    let mut subjects = HashMap::<u32, Subject>::new();
    let mut anchors = Vec::new();
    let mut linked = Vec::new();
    for fact in facts {
        match fact {
            Fact::Guide { number, air } => {
                let Some(air) = air else { return vec![] };
                if guide.insert(number, air).is_some() {
                    return vec![];
                }
            }
            Fact::Anchor {
                subject,
                season,
                number,
            } => anchors.push((subject, season, number)),
            Fact::Linked { subject, air } => linked.push((subject, air)),
            Fact::Subject {
                subject,
                expected,
                sequels,
            } => {
                let s = subjects.entry(subject).or_default();
                s.expected = expected;
                s.sequels = sequels;
            }
            Fact::Broadcast {
                subject,
                position,
                id,
                number,
                air,
                mapped,
            } => subjects
                .entry(subject)
                .or_default()
                .episodes
                .push(Broadcast {
                    pos: position,
                    id,
                    number,
                    air,
                    mapped,
                }),
        }
    }
    if guide.values().collect::<HashSet<_>>().len() < 3 || !guide.contains_key(&episode) {
        return vec![];
    }
    let mut starts = HashSet::new();
    for &(id, s, n) in &anchors {
        if s == season && n == 1 {
            starts.insert(id);
        }
    }
    if starts.is_empty() {
        let previous = anchors
            .iter()
            .filter(|(_, s, _)| *s == season - 1)
            .map(|(_, _, n)| *n)
            .max();
        for &(id, s, n) in &anchors {
            if s == season - 1
                && Some(n) == previous
                && let Some(subject) = subjects.get(&id)
            {
                starts.extend(&subject.sequels);
            }
        }
        if let Some(first) = guide.get(&1) {
            for (id, air) in linked {
                if close(first, &air) {
                    starts.insert(id);
                }
            }
        }
    }
    let mut answers = Vec::new();
    let mut pending: Vec<_> = starts
        .into_iter()
        .map(|id| (id, 0i32, Vec::new(), None))
        .collect();
    while let Some((id, base, mut path, mut hit)) = pending.pop() {
        if path.contains(&id) || path.len() >= MAX_SUBJECTS as usize {
            continue;
        }
        let Some(subject) = subjects.get(&id) else {
            continue;
        };
        let Some(count) = subject
            .expected
            .filter(|&n| n > 0 && n as usize == subject.episodes.len())
        else {
            continue;
        };
        let Some(end) = chapter_end(base, count, guide.len()) else {
            continue;
        };
        let valid = subject.episodes.iter().all(
            |&Broadcast {
                 pos,
                 id: bid,
                 number: num,
                 air: ref date,
                 mapped,
             }| {
                if num != pos || pos <= 0 || pos > count {
                    return false;
                }
                let index = base + pos;
                if index == episode && !mapped {
                    hit = Some([id, bid]);
                }
                date.as_ref()
                    .zip(guide.get(&index))
                    .is_some_and(|(a, b)| close(a, b))
                    && !anchors
                        .iter()
                        .any(|&(other, s, n)| s == season && n == index && other != id)
            },
        );
        if !valid {
            continue;
        }
        if end as usize == guide.len() {
            if let Some(answer) = hit {
                answers.push(answer);
                if answers.len() == 2 {
                    break;
                }
            }
        } else {
            path.push(id);
            pending.extend(
                subject
                    .sequels
                    .iter()
                    .map(|&next| (next, end, path.clone(), hit)),
            );
        }
    }
    answers
}
