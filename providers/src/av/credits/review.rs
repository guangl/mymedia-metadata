//! Match only the original, role-specific credit. Transliterations can be used
//! to display or replace a name, never to establish someone's identity.
use super::{CREDITS, CreditNames, directory::simplify, key, original, valid};
use crate::{fields::chinese_text, providers::japanese};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

type Identity = (bool, String);

impl Serialize for Evidence {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        super::pairs::serialize("entries", &self.entries, s)
    }
}

#[derive(Default, Deserialize)]
pub struct Evidence {
    #[serde(deserialize_with = "super::pairs::deserialize")]
    // None means two different public profiles claim the same spelling.
    entries: BTreeMap<Identity, Option<(String, String)>>,
}

pub struct Review {
    pub evidence: String,
    pub pending: usize,
    pub confirmed: usize,
}

impl Evidence {
    pub(super) fn add(&mut self, director: bool, raw: &str, name: &str, url: &str) {
        if !valid(raw)
            || !valid(name)
            || !chinese_text(name)
            || japanese(name)
            || !url.starts_with("https://")
            || url.chars().any(char::is_whitespace)
            || name.contains(['<', '>', '&'])
            || raw.chars().count() < 2
        {
            return;
        }
        let value = (simplify(name), url.to_owned());
        self.entries
            .entry((director, key(raw)))
            .and_modify(|old| {
                if old.as_ref().is_some_and(|(name, _)| name != &value.0) {
                    *old = None;
                }
            })
            .or_insert(Some(value));
    }

    pub(super) fn supplement(&mut self, other: Self) {
        for (id, value) in other.entries {
            self.entries.entry(id).or_insert(value);
        }
    }

    fn saved(text: &str) -> Self {
        let mut result = Self::default();
        for line in text.lines() {
            if let [role @ ("director" | "cast"), name, raw, url] =
                line.split('\t').collect::<Vec<_>>().as_slice()
            {
                result.add(*role == "director", raw, name, url);
            }
        }
        result
    }

    pub fn review<'a>(
        &self,
        config: &str,
        saved: &str,
        films: impl Iterator<Item = &'a Value>,
    ) -> Review {
        let mut previous = Self::saved(saved);
        let manual = CreditNames::parse(config);
        let mut wanted = BTreeSet::new();
        for row in config.lines().filter_map(record).filter(|row| row.pending) {
            let id = row.identity();
            if manual.aliases.get(&id).is_some_and(Option::is_some) {
                wanted.insert(id);
            }
        }
        for film in films {
            for field in CREDITS {
                for part in original(film, field)
                    .split('、')
                    .map(str::trim)
                    .filter(|name| valid(name))
                {
                    let id = (field == "directors", key(part));
                    if !manual.aliases.contains_key(&id)
                        && (japanese(part)
                            || part.is_ascii()
                            || film["_machineSource"][field].is_string())
                    {
                        wanted.insert(id);
                    }
                }
            }
        }
        let mut pending = 0;
        for id in wanted {
            if let Some(Some((name, url))) = self.entries.get(&id) {
                // A linked activity profile can supersede an encyclopedia
                // entry, never the reverse. Keep the first verified spelling
                // through a temporary outage or a missing directory entry.
                let old = previous.entries.get(&id).and_then(Option::as_ref);
                if old.is_none()
                    || old.is_some_and(|(_, source)| {
                        source.starts_with("https://ja.wikipedia.org/")
                            && url.starts_with("https://aduo.com.tw/")
                    })
                {
                    previous
                        .entries
                        .insert(id.clone(), Some((name.clone(), url.clone())));
                }
            }
            pending += usize::from(!matches!(previous.entries.get(&id), Some(Some(_))));
        }
        let mut evidence = String::new();
        let mut confirmed = 0;
        for ((director, raw), entry) in previous.entries {
            if let Some((name, url)) = entry {
                let role = if director { "director" } else { "cast" };
                evidence.push_str(&format!("{role}\t{name}\t{raw}\t{url}\n"));
                confirmed += 1;
            }
        }
        Review {
            evidence,
            pending,
            confirmed,
        }
    }
}

struct Record<'a> {
    director: bool,
    name: &'a str,
    aliases: &'a str,
    pending: bool,
}

impl Record<'_> {
    fn identity(&self) -> Identity {
        (
            self.director,
            key(self.aliases.split('|').next().unwrap_or_default()),
        )
    }
}

fn record(line: &str) -> Option<Record<'_>> {
    let cols = line.split('\t').map(str::trim).collect::<Vec<_>>();
    let [role @ ("cast" | "director"), name, aliases, url, rest @ ..] = cols.as_slice() else {
        return None;
    };
    if !matches!(rest, [] | ["pending"])
        || !url.starts_with("https://")
        || !valid(name)
        || japanese(name)
        || aliases.is_empty()
    {
        return None;
    }
    Some(Record {
        director: *role == "director",
        name,
        aliases,
        pending: !rest.is_empty(),
    })
}

impl CreditNames {
    pub const PROVIDER: &'static str = "av";

    pub fn with_evidence(config: &str, evidence: &str) -> Self {
        Self::registry(config, evidence, false)
    }

    /// Restrict bulk changes to identities with new evidence. Manual verified
    /// entries and unresolved aliases stay out of the background write set.
    pub fn promotions(config: &str, evidence: &str) -> Self {
        Self::registry(config, evidence, true)
    }

    fn registry(config: &str, evidence: &str, only_promoted: bool) -> Self {
        let mut names = Self::default();
        let mut promoted = BTreeSet::new();
        let mut verified = Evidence::saved(evidence);
        let mut reserved = BTreeSet::new();
        for row in config.lines().filter_map(record) {
            let found = verified
                .entries
                .remove(&row.identity())
                .flatten()
                .filter(|_| row.pending);
            let display = found.as_ref().map_or(row.name, |(name, _)| name.as_str());
            for alias in row
                .aliases
                .split('|')
                .chain([row.name, display])
                .map(str::trim)
                .filter(|s| valid(s))
            {
                let id = (row.director, key(alias));
                reserved.insert(id.clone());
                if found.is_some() {
                    promoted.insert(id);
                }
                names.insert(row.director, alias, display);
            }
        }
        for ((director, raw), entry) in verified.entries {
            if let Some((name, _)) = entry
                && !reserved.contains(&(director, raw.clone()))
                && !reserved.contains(&(director, key(&name)))
            {
                for alias in [raw.as_str(), name.as_str()] {
                    promoted.insert((director, key(alias)));
                    names.insert(director, alias, &name);
                }
            }
        }
        if only_promoted {
            names.aliases.retain(|id, _| promoted.contains(id));
        }
        names
    }
}
