//! Only the role-specific actress list is identity evidence. Never infer the
//! role from a combined cast, or pair two different providers by list order.
use super::{CreditNames, key, original, valid};
use crate::providers::japanese;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub struct Actress {
    pub original: String,
    pub display: String,
    pub r18_id: Option<i64>,
    pub aliases: BTreeSet<String>,
    pub rank: i16,
}

pub fn actress_sources(record: &Value) -> Option<Value> {
    let source = record["sources"]
        .as_array()?
        .iter()
        .find(|s| s["provider"] == "R18.dev" && s["status"] == "ok")?;
    let rows = source["data"]["combined_json"]["actresses"].as_array()?;
    let mut ids = BTreeMap::<String, Option<i64>>::new();
    for row in rows {
        let Some(id) = row["id"].as_i64().filter(|id| *id > 0) else {
            continue;
        };
        for name in ["name_kanji", "name_romaji", "name"]
            .iter()
            .filter_map(|k| row[*k].as_str())
            .filter(|s| valid(s))
        {
            ids.entry(key(name))
                .and_modify(|old| {
                    if *old != Some(id) {
                        *old = None;
                    }
                })
                .or_insert(Some(id));
        }
    }
    (!ids.is_empty()).then(|| json!(ids))
}

impl CreditNames {
    pub fn actresses(&self, fields: &Value, sources: &Value) -> Vec<Actress> {
        let mut cast = Vec::new();
        let raw = original(fields, "actresses");
        let current = fields["actresses"].as_str().unwrap_or_default();
        let aligned = raw.split('、').count() == current.split('、').count();
        let mut display = current.split('、');
        for name in raw.split('、').map(str::trim) {
            let shown = display.next().unwrap_or_default().trim();
            if !valid(name) {
                continue;
            }
            let native = key(name);
            let trusted = self
                .aliases
                .get(&(false, native.clone()))
                .and_then(Option::as_ref);
            let mut aliases = BTreeSet::new();
            if let Some(trusted) = trusted {
                for ((director, alias), canonical) in &self.aliases {
                    if !director && canonical.as_ref() == Some(trusted) {
                        aliases.insert(alias.clone());
                    }
                }
            }
            // A local alias can match the source in another script. Never
            // infer an ID when its spellings refer to multiple source rows.
            let r18_id = if sources.get(&native).is_some() {
                sources[&native].as_i64()
            } else {
                let candidates = aliases
                    .iter()
                    .filter_map(|a| sources[a].as_i64())
                    .collect::<BTreeSet<_>>();
                (candidates.len() == 1).then(|| *candidates.first().unwrap())
            }
            .filter(|v| *v > 0);
            if let (Some(id), Some(entries)) = (r18_id, sources.as_object()) {
                for (alias, value) in entries {
                    if value.as_i64() == Some(id) && valid(alias) {
                        aliases.insert(alias.clone());
                    }
                }
            }
            let translated = aligned && valid(shown) && shown != name && !japanese(shown);
            let display = trusted
                .cloned()
                .unwrap_or_else(|| if translated { shown } else { name }.to_owned());
            if trusted.is_some()
                || fields["_machineSource"]["actresses"] == raw
                || japanese(name)
                || name.is_ascii()
                || r18_id.is_some()
            {
                aliases.insert(name.to_owned());
            }
            cast.push(Actress {
                original: name.to_owned(),
                display,
                r18_id,
                aliases,
                rank: if trusted.is_some() {
                    2
                } else if translated {
                    1
                } else {
                    0
                },
            });
        }
        cast
    }
}
