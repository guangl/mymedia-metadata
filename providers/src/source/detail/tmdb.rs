use super::{Query, names, rows, tmdb_image};
use crate::fields::{string, tmdb_work, valid_person};
use crate::providers::media::tmdb::artwork;
use serde_json::{Value, json};

impl Query {
    pub(super) fn tmdb(&self, v: &Value, fields: &mut Value) {
        tmdb_work(v, fields, &self.language, self.movie);
        if self.movie && v.get("belongs_to_collection").is_some() {
            fields["_setId"] = json!(string(&v["belongs_to_collection"]["id"]));
            fields["_setMovie"] = json!(self.id);
        }
        fields["rating"] = v["vote_average"].clone();
        fields["votes"] = v["vote_count"].clone();
        fields["tmdbScore"] = fields["rating"].clone();
        fields["tmdbVotes"] = fields["votes"].clone();
        fields["classification"] = json!(classification(v, self.movie));
        fields["tagline"] = v["tagline"].clone();
        if self.movie {
            fields["runtime"] = v["runtime"].clone();
        } else {
            fields["episodeCount"] = v["number_of_episodes"].clone();
            fields["seasonCount"] = v["number_of_seasons"].clone();
        }
        fields["_seasons"] = v["seasons"].clone();
        if self.group.is_empty()
            && let Some(n) = self.season
            && let Some(row) = rows(&v["seasons"]).find(|s| s["season_number"] == n)
        {
            fields["seasonPoster"] = json!(tmdb_image(&row["poster_path"]));
            fields["seasonTitle"] = row["name"].clone();
        }
        images(v, fields, &self.language);
        let country = names(&v["production_countries"]);
        fields["country"] = json!(if country.is_empty() {
            names(&v["origin_country"])
        } else {
            country
        });
        fields["language"] = v["original_language"].clone();
        fields["companies"] = json!(names(&v["production_companies"]));
        people(&v["credits"], fields);
        fields["_tvdb"] = v["external_ids"]["tvdb_id"].clone();
        fields["imdb"] = v["external_ids"]["imdb_id"].clone();
        fields["wikidata"] = v["external_ids"]["wikidata_id"].clone();
    }
}

fn classification(v: &Value, movie: bool) -> String {
    let category = if movie {
        "release_dates"
    } else {
        "content_ratings"
    };
    rows(&v[category]["results"])
        .filter_map(|row| {
            let region = string(&row["iso_3166_1"]);
            let label = if movie {
                rows(&row["release_dates"])
                    .map(|d| string(&d["certification"]))
                    .find(|s| !s.is_empty())?
            } else {
                string(&row["rating"])
            };
            (!region.is_empty() && !label.is_empty()).then(|| format!("{region} {label}"))
        })
        .take(12)
        .collect::<Vec<_>>()
        .join(" · ")
}

fn poster(v: &Value, language: &str, season: &Value) -> String {
    let direct = tmdb_image(&v["poster_path"]);
    if !direct.is_empty() {
        return direct.replacen("/t/p/w500/", "/t/p/original/", 1);
    }
    let preferred = language.split('-').next().unwrap_or_default();
    rows(&v["images"]["posters"])
        .filter(|p| p["file_path"].as_str().is_some_and(|s| s.starts_with('/')))
        .max_by_key(|p| {
            (
                p["iso_639_1"] == preferred,
                p["width"].as_u64().unwrap_or(0),
            )
        })
        .map(|best| tmdb_image(&best["file_path"]).replace("/w500/", "/original/"))
        .unwrap_or_else(|| string(season))
}

fn images(v: &Value, fields: &mut Value, language: &str) {
    let gallery = rows(&v["images"]["backdrops"])
        .map(|i| tmdb_image(&i["file_path"]))
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .take(12)
        .collect::<Vec<_>>();
    fields["gallery"] = json!(gallery.join("\n"));
    fields["poster"] = json!(poster(v, language, &fields["seasonPoster"]));
    fields["landscape"] = json!(artwork(v, "backdrops", language, true, "w1280"));
    let backdrop = tmdb_image(&v["backdrop_path"]);
    fields["backdrop"] = if backdrop.is_empty() {
        json!(
            artwork(v, "backdrops", language, false, "w1280").or_else(|| gallery.first().cloned())
        )
    } else {
        json!(backdrop)
    };
    fields["logo"] = json!(artwork(v, "logos", language, false, "w500"));
}

pub(in crate::source) fn people(data: &Value, fields: &mut Value) {
    fields["_credits"] = credits(data);
    fields["actors"] = json!(names(&data["cast"]));
    let characters = rows(&data["cast"])
        .filter_map(|i| i["character"].as_str())
        .take(32)
        .collect::<Vec<_>>();
    fields["characters"] = json!(characters.join("、"));
    let directors = rows(&data["crew"])
        .filter(|i| i["job"] == "Director")
        .filter_map(|i| i["name"].as_str())
        .collect::<Vec<_>>();
    fields["directors"] = json!(directors.join("、"));
    let mut writers = Vec::new();
    for name in rows(&data["crew"])
        .filter(|i| {
            matches!(
                i["job"].as_str(),
                Some("Writer" | "Screenplay" | "Teleplay" | "Series Composition")
            )
        })
        .filter_map(|i| i["name"].as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .take(24)
    {
        if !writers.contains(&name) {
            writers.push(name);
        }
    }
    if !writers.is_empty() {
        fields["writer"] = json!(writers.join("、"));
    }
}
fn credits(data: &Value) -> Value {
    let mut rows = Vec::new();
    for group in ["cast", "crew"] {
        for entry in data[group]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| group == "cast" || entry["job"] == "Director")
            .take(32)
        {
            let id = string(&entry["id"]);
            let name = string(&entry["name"]);
            if valid_person(&id) && !name.is_empty() {
                let role = if group == "cast" {
                    "actors"
                } else {
                    "directors"
                };
                rows.push(json!({"id":id,"name":name,"role":role,"character":string(&entry["character"])}));
            }
        }
    }
    Value::Array(rows)
}
