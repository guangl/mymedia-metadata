//! Per-library Simplified Chinese credits. Source spellings stay available for
//! retries, even when two providers listed the same performer under different names.
use crate::{
    fields::chinese_text, localization::Texts, providers::japanese,
    refresh::translation::acceptable_field,
};
pub use identity::{Actress, actress_sources};
pub use review::{Evidence, Review};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod directory;
mod identity;
mod pairs;
mod review;

const CREDITS: [&str; 3] = ["actresses", "actors", "directors"];

impl Serialize for CreditNames {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        pairs::serialize("aliases", &self.aliases, s)
    }
}

#[derive(Default, Deserialize)]
pub struct CreditNames {
    #[serde(deserialize_with = "pairs::deserialize")]
    // A conflicting alias must never be resolved by file order.
    aliases: BTreeMap<(bool, String), Option<String>>,
}

fn key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn original<'a>(fields: &'a Value, field: &str) -> &'a str {
    let current = fields[field].as_str().unwrap_or_default();
    if !current.is_empty() && fields["_machine"][field] == current {
        fields["_machineSource"][field]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(current)
    } else {
        current
    }
}

impl CreditNames {
    pub fn enabled(provider: &str, language: &str) -> bool {
        provider == Self::PROVIDER && matches!(language, "zh" | "zh-CN" | "zh-Hans")
    }

    /// Reject truncated lists before publication. A single role-specific credit
    /// also supplies the fallback spelling for the same person in the full cast.
    pub fn check_replies(language: &str, originals: &Texts, values: &mut Texts) {
        for field in CREDITS {
            if let (Some(raw), Some(reply)) = (originals.get(field), values.get(field))
                && (raw.split('、').count() != reply.split('、').count()
                    || !reply.split('、').all(|part| valid(part.trim())))
            {
                values.remove(field);
            }
        }
        if let (Some(raw), Some(name), Some(cast)) = (
            originals.get("actresses"),
            values.get("actresses"),
            originals.get("actors"),
        ) && valid(raw)
            && valid(name)
            && acceptable_field(language, "actresses", name)
            && let Some(reply) = values.get("actors")
        {
            let corrected = cast
                .split('、')
                .zip(reply.split('、'))
                .map(|(actor, value)| {
                    if actor.trim() == raw {
                        name.as_str()
                    } else {
                        value
                    }
                })
                .collect::<Vec<_>>()
                .join("、");
            values.insert("actors".into(), corrected);
        }
    }

    pub fn parse(text: &str) -> Self {
        Self::with_evidence(text, "")
    }

    fn insert(&mut self, director: bool, alias: &str, name: &str) {
        self.aliases
            .entry((director, key(alias)))
            .and_modify(|old| {
                if old.as_deref() != Some(name) {
                    *old = None;
                }
            })
            .or_insert_with(|| Some(name.to_owned()));
    }

    /// Reuse only unambiguous, single-person evidence. Never infer aliases by
    /// pairing positions in two independently sorted lists.
    pub fn missing(&self, fields: &Value) -> BTreeSet<(bool, String)> {
        let mut result = BTreeSet::new();
        for field in CREDITS {
            let director = field == "directors";
            for raw in original(fields, field).split('、').map(str::trim) {
                if valid(raw) && !self.aliases.contains_key(&(director, key(raw))) {
                    result.insert((director, raw.to_owned()));
                }
            }
        }
        result
    }

    pub fn previous(&mut self, director: bool, raw: &str, translated: &str) {
        if valid(raw) && valid(translated) && chinese_text(translated) && !japanese(translated) {
            self.aliases
                .entry((director, key(raw)))
                .or_insert_with(|| Some(translated.to_owned()));
        }
    }

    pub fn apply(&self, fields: &mut Value, locks: &[String], language: &str) -> Vec<String> {
        self.apply_inner(fields, locks, language, false)
    }

    pub fn reconcile(&self, fields: &mut Value, locks: &[String], language: &str) {
        self.apply_inner(fields, locks, language, true);
    }

    fn apply_inner(
        &self,
        fields: &mut Value,
        locks: &[String],
        language: &str,
        bulk: bool,
    ) -> Vec<String> {
        let mut resolved = Vec::new();
        if self.aliases.is_empty() || !matches!(language, "zh" | "zh-CN" | "zh-Hans") {
            return resolved;
        }
        let mut present = BTreeSet::new();
        let mut previous = BTreeMap::new();
        for field in CREDITS {
            let locked = locks.iter().any(|lock| lock == field);
            let director = field == "directors";
            let raw = original(fields, field);
            let current = fields[field].as_str().unwrap_or_default();
            let mut seen = BTreeSet::new();
            let mut list = Vec::new();
            let mut complete = true;
            let mut existing = current.split('、');
            for part in raw.split('、') {
                let slot = existing.next();
                if let Some(Some(name)) = self.aliases.get(&(director, key(part))) {
                    present.insert((director, name));
                    // A machine spelling belongs only to this film. Never
                    // promote it to a cross-film identity or infer it from a
                    // differently ordered multi-person translation.
                    if fields["_machine"][field] == current
                        && valid(current)
                        && valid(raw)
                        && current != name
                        && current.chars().count() >= 2
                        && !self.aliases.contains_key(&(director, key(current)))
                    {
                        previous.insert(current.to_owned(), name.as_str());
                    }
                    if seen.insert(name) {
                        list.push(name.as_str());
                    }
                } else {
                    complete = false;
                    list.push(slot.unwrap_or(part));
                }
            }
            // A partial list may be updated only after a successful translation
            // with matching cardinality. Leave raw input intact on failure.
            if locked
                || (!complete
                    && (current.split('、').count() != raw.split('、').count()
                        || (!bulk
                            && (current == raw || !chinese_text(current) || japanese(current)))))
            {
                continue;
            }
            if complete {
                resolved.push(field.to_owned());
            }
            let localized = list.join("、");
            if localized != current
                && localized.len() <= 16384
                && (complete || !japanese(&localized))
            {
                fields["_machineSource"][field] = json!(raw);
                fields["_machineTarget"][field] = json!(language);
                fields["_machine"][field] = json!(localized);
                fields[field] = json!(localized);
            }
        }
        if present.is_empty() {
            return resolved;
        }
        // Only names credited on this work can affect its prose. Match the
        // longest spelling once, without rewriting part of a replacement.
        let mut aliases: BTreeMap<_, _> = self
            .aliases
            .iter()
            .filter_map(|((director, alias), name)| {
                let name = name.as_ref()?;
                (present.contains(&(*director, name))
                    && alias.chars().count() >= 2
                    && !self
                        .aliases
                        .get(&(!director, alias.clone()))
                        .is_some_and(|other| other.as_ref() != Some(name)))
                .then_some((alias.as_str(), name.as_str()))
            })
            .collect();
        for (old, name) in &previous {
            aliases.entry(old.as_str()).or_insert(*name);
        }
        for field in ["title", "summary", "aliases"] {
            let Some(text) = fields[field].as_str() else {
                continue;
            };
            if locks.iter().any(|lock| lock == field) {
                continue;
            }
            let localized = replace(text, &aliases);
            if localized != text
                && localized.len() <= 16384
                && chinese_text(&localized)
                && !japanese(&localized)
            {
                if fields["_machine"][field] != text || !fields["_machineSource"][field].is_string()
                {
                    fields["_machineSource"][field] = json!(text);
                }
                fields["_machine"][field] = json!(localized);
                fields["_machineTarget"][field] = json!(language);
                fields[field] = json!(localized);
            }
        }
        resolved
    }
}

fn valid(text: &str) -> bool {
    !text.is_empty() && text.len() <= 256 && !text.contains(['、', ',', '，', '|', '\n', '\t'])
}

fn replace(mut text: &str, aliases: &BTreeMap<&str, &str>) -> String {
    let mut out = String::with_capacity(text.len());
    while let Some(c) = text.chars().next() {
        let found = aliases
            .iter()
            .filter(|(alias, _)| {
                text.get(..alias.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(alias))
                    && (!alias.is_ascii()
                        || (!out.ends_with(|c: char| c.is_ascii_alphanumeric())
                            && !text[alias.len()..]
                                .starts_with(|c: char| c.is_ascii_alphanumeric())))
            })
            .max_by_key(|(alias, _)| alias.len());
        if let Some((alias, name)) = found {
            out.push_str(name);
            text = &text[alias.len()..];
        } else {
            out.push(c);
            text = &text[c.len_utf8()..];
        }
    }
    out
}

#[cfg(test)]
#[path = "../../../../tests/unit/providers/av/credits/tests.rs"]
mod tests;
