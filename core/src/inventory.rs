//! Reconcile a single library snapshot. Counts and lists share the same final states.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

#[cfg(test)]
#[path = "../../tests/core/inventory/tests.rs"]
mod tests;
type Name = (String, String);
type Key = (Name, i32, i32);

#[derive(Deserialize)]
pub struct File {
    pub series: String,
    pub year: String,
    pub season: String,
    pub episode: String,
    tag: String,
    provider: String,
    pub external_id: String,
    mapping: String,
    pub unavailable: bool,
    pub broken: bool,
}
impl File {
    pub fn has_source(&self) -> bool {
        !self.series.is_empty() && !self.episode.is_empty() && !self.external_id.is_empty()
    }
}

#[derive(Deserialize)]
pub struct Guide {
    provider: String,
    external_id: String,
    mapping: String,
    #[serde(flatten)]
    entry: Episode,
    updated: String,
}
#[derive(Deserialize)]
pub struct Edit {
    series: String,
    year: String,
    season: i32,
    episode: i32,
    action: String,
}
#[derive(Default, Deserialize, Clone)]
struct Episode {
    season: i32,
    episode: i32,
    title: Option<String>,
    summary: Option<String>,
    air: Option<String>,
}
struct Checked {
    ep: Episode,
    action: Option<String>,
    muted: bool,
    ignored: bool,
    uncertain: bool,
    state: &'static str,
}
impl Checked {
    fn order(&self) -> (bool, bool, bool, bool, bool, &Option<String>) {
        (
            !self.muted,
            !self.ignored,
            self.action.is_none(),
            self.state != "present",
            self.uncertain,
            &self.ep.title,
        )
    }
}
fn number(s: &str) -> Option<i32> {
    if s.len() > 5 || !s.bytes().all(|n| n.is_ascii_digit()) {
        None
    } else {
        s.parse().ok()
    }
}
#[derive(Deserialize)]
pub struct Relation {
    series: String,
    year: String,
    id: String,
    title: String,
    relation: String,
}

pub enum View {
    Full,
    Missing { include: bool },
    Summary,
    Count,
}

pub fn reconcile(
    files: &[File],
    edits: Vec<Edit>,
    guides: Vec<Guide>,
    relations: Vec<Relation>,
    view: View,
    today: &str,
) -> Value {
    let mut actions = HashMap::new();
    let mut plan: BTreeMap<Key, (&str, Episode)> = BTreeMap::new();
    for edit in edits {
        let k = ((edit.series, edit.year), edit.season, edit.episode);
        if edit.action == "expected" {
            plan.insert(
                k.clone(),
                (
                    "",
                    Episode {
                        season: edit.season,
                        episode: edit.episode,
                        ..Default::default()
                    },
                ),
            );
        }
        actions.insert(k, edit.action);
    }
    let mut labels: HashMap<Name, (usize, HashSet<&str>)> = HashMap::new();
    let mut sources: HashMap<_, HashSet<Name>> = HashMap::new();
    let mut present = HashSet::new();
    let mut first = HashMap::new();
    let mut bindings: HashMap<_, HashSet<_>> = HashMap::new();
    for f in files {
        let name = (f.series.clone(), f.year.clone());
        {
            let (n, tags) = labels.entry(name.clone()).or_default();
            *n += 1;
            tags.insert(&f.tag);
        }
        if let Some(season) = number(&f.season) {
            if !f.unavailable
                && let Some(episode) = number(&f.episode)
            {
                present.insert((name.clone(), season, episode));
            }
            if !f.external_id.is_empty() && season > 0 {
                bindings
                    .entry((name.clone(), season))
                    .or_default()
                    .insert((&f.provider, &f.external_id));
                if f.provider == "bangumi" && !f.season.starts_with('0') {
                    let min = first
                        .entry((name.clone(), &f.external_id))
                        .or_insert(season);
                    *min = season.min(*min);
                }
            }
        }
        if f.has_source() {
            sources
                .entry((&f.provider, &f.external_id, &f.mapping))
                .or_default()
                .insert(name);
        }
    }
    let mut canonical = HashMap::new();
    for (name, (count, tags)) in &labels {
        if tags.len() == 1
            && let Some(&tag) = tags.iter().next()
            && !tag.is_empty()
        {
            let best = canonical.entry((tag, &name.1)).or_insert((*count, &name.0));
            if *count > best.0 || (*count == best.0 && name.0 < *best.1) {
                *best = (*count, &name.0);
            }
        }
    }
    let alias = |name: Name| {
        if let Some((_, tags)) = labels.get(&name)
            && tags.len() == 1
            && let Some(&tag) = tags.iter().next()
            && let Some((_, series)) = canonical.get(&(tag, &name.1))
        {
            return ((*series).clone(), name.1);
        }
        name
    };
    for g in &guides {
        if let Some(names) = sources.get(&(&g.provider, &g.external_id, &g.mapping)) {
            let ep = &g.entry;
            for name in names {
                let entry = plan
                    .entry((name.clone(), ep.season, ep.episode))
                    .or_default();
                if entry.0 < g.updated.as_str()
                    || (entry.0 == g.updated && ep.title < entry.1.title)
                {
                    *entry = (&g.updated, ep.clone());
                }
            }
        }
    }
    let mut checked: BTreeMap<Key, Checked> = BTreeMap::new();

    for (key, (_, ep)) in plan {
        let (name, s, e) = &key;
        if *s == 0 {
            continue;
        }
        let action = actions.get(&key).cloned();
        let muted = actions.contains_key(&(name.clone(), -1, 0));
        let ignored = actions.contains_key(&(name.clone(), *s, 0));
        let uncertain = bindings.get(&(name.clone(), *s)).is_some_and(|ids| {
            ids.len() == 1
                && ids.iter().any(|(p, id)| {
                    *p == "bangumi" && first.get(&(name.clone(), *id)).is_some_and(|min| min < s)
                })
        });
        let mut state = if muted || ignored || action.as_deref() == Some("ignore") {
            "ignored"
        } else if present.contains(&key) || action.as_deref() == Some("present") {
            "present"
        } else if action.as_deref() == Some("expected") {
            "missing"
        } else if let Some(air) = &ep.air {
            if air.as_str() > today {
                "upcoming"
            } else {
                "missing"
            }
        } else {
            "unknown"
        };
        if state == "missing" && uncertain && action.is_none() {
            state = "unknown";
        }
        let candidate = Checked {
            ep,
            action,
            ignored,
            muted,
            uncertain,
            state,
        };
        let k = (alias(name.clone()), *s, *e);
        if checked
            .get(&k)
            .is_none_or(|old| candidate.order() < old.order())
        {
            checked.insert(k, candidate);
        }
    }

    match view {
        View::Full => full(relations, checked, alias, &actions),
        View::Missing { include } => missing(checked, include),
        View::Count => json!(checked.values().filter(|r| r.state == "missing").count()),
        View::Summary => {
            let mut totals: BTreeMap<Name, (usize, Option<String>)> = BTreeMap::new();
            for ((name, _, _), row) in checked {
                let (n, next) = totals.entry(name).or_default();
                if row.state == "missing" {
                    *n += 1;
                }
                if row.state == "upcoming" && (next.is_none() || row.ep.air < *next) {
                    *next = row.ep.air;
                }
            }
            let mut out = serde_json::Map::new();
            for name in labels.keys() {
                if let Some((count, next)) = totals.get(&alias(name.clone())) {
                    out.entry(name.0.clone()).or_insert_with(|| json!({}))[&name.1] =
                        json!({"missing":count,"upcoming":next});
                }
            }
            Value::Object(out)
        }
    }
}
pub fn today() -> String {
    (chrono::Utc::now() + chrono::Duration::hours(8))
        .date_naive()
        .to_string()
}

#[derive(Default, Serialize)]
struct Season {
    season: i32,
    present: usize,
    missing: usize,
    unknown: usize,
    upcoming: Option<String>,
    uncertain: bool,
    ignored: bool,
    details: Vec<Value>,
}
#[derive(Default, Serialize)]
struct Work {
    series: String,
    year: String,
    present: usize,
    missing: usize,
    muted: bool,
    upcoming: Option<String>,
    seasons: Vec<Season>,
    related: Vec<Value>,
}

// Catalog filters only need identifiers. Work on reconciled episodes so translated
// titles and conflicting guide rows have exactly the same precedence as the report.
fn missing(checked: BTreeMap<Key, Checked>, include: bool) -> Value {
    let mut grouped: BTreeMap<Name, Vec<String>> = BTreeMap::new();
    for ((name, season, episode), row) in checked {
        if row.state == "missing" && season >= 0 && episode >= 0 {
            grouped
                .entry(name)
                .or_default()
                .push(format!("S{season:02}E{episode:02}"));
        }
    }
    let mut works: Vec<_> = grouped.into_iter().collect();
    works.sort_by_key(|(_, episodes)| std::cmp::Reverse(episodes.len()));
    let works: Vec<_> = works.into_iter().map(|((series,year), episodes)|
        json!({"series": series, "year": year, "episodes": episodes.join("、")})
    ).collect();
    json!({"include":include,"works":works})
}

fn full(
    relations: Vec<Relation>,
    checked: BTreeMap<Key, Checked>,
    alias: impl Fn(Name) -> Name,
    actions: &HashMap<Key, String>,
) -> Value {
    let mut works: BTreeMap<Name, Work> = BTreeMap::new();
    for ((name, season, episode), row) in checked {
        let w = works.entry(name).or_default();
        w.muted |= row.muted;
        if w.seasons.last().is_none_or(|s| s.season != season) {
            w.seasons.push(Season {
                season,
                ..Default::default()
            });
        }
        let s = w.seasons.last_mut().expect("inserted season");
        s.ignored |= row.ignored;
        s.uncertain |= row.uncertain;
        match row.state {
            "present" => {
                s.present += 1;
                w.present += 1;
            }
            "missing" => {
                s.missing += 1;
                w.missing += 1;
            }
            "unknown" => s.unknown += 1,
            "upcoming" => {
                for target in [&mut s.upcoming, &mut w.upcoming] {
                    if target.is_none() || row.ep.air < *target {
                        *target = row.ep.air.clone();
                    }
                }
            }
            _ => {}
        }
        if row.state == "missing" || row.action.is_some() {
            s.details.push(json!({"episode":episode,"title":row.ep.title,"summary":row.ep.summary,"date":row.ep.air,"state":row.state,"action":row.action}));
        }
    }
    for r in relations {
        let w = works.entry(alias((r.series, r.year))).or_default();
        let related = json!({"id":r.id,"title":r.title,"relation":r.relation});
        if !w.related.contains(&related) {
            w.related.push(related);
        }
    }
    let mut out = Vec::new();
    for (name, mut w) in works {
        w.muted |= actions.contains_key(&(name.clone(), -1, 0));
        (w.series, w.year) = name;
        out.push(w);
    }
    out.sort_by_key(|w| std::cmp::Reverse(w.missing));
    json!(out)
}
