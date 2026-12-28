//! Catalogue export projection and file naming. No file or network access.
use crate::{CAST_FIELDS, OutputOptions};
use serde_json::Value;

fn string(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().into(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn name(template: &str, record: &Value, id: &str) -> String {
    let title = ["title", "title_original", "title_ja", "title_en"]
        .into_iter()
        .find_map(|k| record["fields"][k].as_str())
        .unwrap_or(id);
    let year = string(&record["fields"]["release_date"])
        .chars()
        .take(4)
        .collect::<String>();
    let text = template
        .replace("${", "{")
        .replace("{title}", title)
        .replace("{series}", title)
        .replace("{id}", id)
        .replace("{year}", &year)
        .replace("{type}", &string(&record["media_type"]));
    text.chars()
        .filter(|c| c.is_alphanumeric() || " -_()（）".contains(*c))
        .take(64)
        .collect::<String>()
        .trim()
        .to_owned()
}

pub struct Names {
    pub directory: String,
    pub prefix: String,
    episode_names: bool,
    index: usize,
    key: String,
}

impl Names {
    pub fn new(options: &OutputOptions, record: &Value, index: usize) -> Self {
        let key = string(record.get("work_id").unwrap_or(&record["query"]));
        let template = |s: &str| name(&s.replace("{row}", &(index + 1).to_string()), record, &key);
        let dir = format!("{:03}-{}/", index + 1, template(&options.directory));
        let episode_names =
            options.prefix.contains("{episode") || options.prefix.contains("{season");
        let prefix = if episode_names {
            String::new()
        } else {
            template(&options.prefix)
        };
        let prefix = if prefix.is_empty() {
            prefix
        } else {
            format!("{prefix}-")
        };

        Self {
            directory: dir,
            prefix,
            episode_names,
            index,
            key,
        }
    }

    pub fn episodes<'a>(
        &self,
        options: &OutputOptions,
        record: &'a Value,
    ) -> Vec<(String, &'a Value)> {
        let mut files = Vec::new();
        let index = self.index;
        if self.episode_names
            && options.metadata
            && let Some(episodes) = record["fields"]["episodes"].as_array()
        {
            for (i, ep) in episodes.iter().enumerate() {
                let Some(n) = ep["number"].as_u64() else {
                    continue;
                };
                let s = ep["season"].as_u64().unwrap_or(1);
                let pattern = options
                    .prefix
                    .replace("${", "{")
                    .replace("{seasonFormat}", &format!("{s:02}"))
                    .replace("{episodeFormat}", &format!("{n:02}"))
                    .replace("{season}", &s.to_string())
                    .replace("{episode}", &n.to_string())
                    .replace("{episodeTitle}", &string(&ep["title"]))
                    .replace("{row}", &(index + 1).to_string());
                let file = name(&pattern, record, &self.key);

                files.push((format!("episodes/{:03}/{file}-metadata.json", i + 1), ep));
            }
        }
        files
    }
}

pub fn source_names(record: &Value) -> Vec<String> {
    let mut filenames = record["fields"]["episodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(format!(
                "S{:02}E{:02}.mkv",
                e["season"].as_u64().unwrap_or(1),
                e["number"].as_u64()?
            ))
        })
        .collect::<Vec<_>>();
    if let Some(paths) = record["source_files"].as_array().filter(|p| !p.is_empty()) {
        filenames = paths.iter().map(string).collect();
    }

    filenames
}

impl OutputOptions {
    pub fn select_fields(&self, record: &mut Value) {
        if let Some(fields) = record.get_mut("fields").and_then(Value::as_object_mut) {
            for (enabled, keys) in [
                (
                    self.synopsis,
                    &["description", "description_original", "tagline"][..],
                ),
                (self.credits, &CAST_FIELDS[..]),
                (
                    self.credits,
                    &[
                        "directors",
                        "writers",
                        "producers",
                        "voices",
                        "credits",
                        "crew",
                        "characters",
                    ][..],
                ),
                (
                    self.ratings,
                    &["rating", "imdb_rating", "critic_rating"][..],
                ),
                (self.episodes, &["episodes", "seasons"][..]),
            ] {
                if !enabled {
                    for k in keys {
                        fields.remove(*k);
                    }
                }
            }
        }
        if let Some(episodes) = record
            .pointer_mut("/fields/episodes")
            .and_then(Value::as_array_mut)
        {
            for fields in episodes.iter_mut().filter_map(Value::as_object_mut) {
                if !self.synopsis {
                    fields.remove("description");
                    fields.remove("description_original");
                }
                if !self.ratings {
                    fields.remove("rating");
                }
                if !self.credits {
                    for key in CAST_FIELDS.into_iter().chain([
                        "crew",
                        "directors",
                        "writers",
                        "guest_stars",
                    ]) {
                        fields.remove(key);
                    }
                }
            }
        }
    }
    pub fn select_locales(&self, record: &mut Value) {
        let Some(record) = record.as_object_mut() else {
            return;
        };
        record.remove("sources");
        for key in ["localized_metadata", "localized_sources"] {
            if let Some(locales) = record.get_mut(key).and_then(Value::as_object_mut) {
                for fields in locales.values_mut().filter_map(Value::as_object_mut) {
                    fields.retain(|key, _| {
                        (self.episodes || !key.starts_with("episodes/"))
                            && (self.synopsis
                                || !(key.ends_with("description") || key == "tagline"))
                    });
                }
            }
        }
    }
}
