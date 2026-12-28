use super::{Action, Result, Source, auxiliary::Auxiliary, fail};
use crate::fields::{first, valid_id};
use chrono::NaiveDate;
use serde_json::{Value, json};
use std::time::Duration;

fn add(rows: &mut Vec<Value>, season: u64, number: u64, ep: &Value) {
    if number == 0 || number > 65535 || season > 65535 {
        return;
    }
    let air = first(ep, &["air_date", "airdate"]);
    let date = NaiveDate::parse_from_str(&air, "%Y-%m-%d")
        .ok()
        .filter(|d| d.to_string() == air && air.as_str() > "0000-12-31")
        .map(|d| d.to_string());
    let title: String = first(ep, &["name_cn", "name"]).chars().take(200).collect();
    let summary: String = first(ep, &["overview", "desc", "summary"])
        .chars()
        .take(1000)
        .collect();
    rows.push(json!({"season":season,"episode":number,"air":date,"title":title,"summary":summary}));
}

impl Source {
    pub fn guide_mapping<'a>(&self, season: &'a str, group: &'a str) -> Option<&'a str> {
        if self.kind != "tv" || season.is_empty() {
            return None;
        }
        match self.name.as_str() {
            "bangumi" => Some(season),
            "tmdb" | "tvmaze" => Some(group),
            _ => None,
        }
    }

    pub async fn schedule(
        &self,
        id: &str,
        season: &str,
        group: &str,
        detail: &Value,
    ) -> Result<Vec<Value>> {
        // The work lookup already resolved group order. Keep this data local.
        if self.name == "tmdb" && !group.is_empty() {
            return Ok(grouped(detail));
        }
        let season = if self.name == "bangumi" {
            season.parse::<u64>().map_err(|_| fail())?
        } else {
            0
        };
        let seasons: Vec<u64> = detail["_seasons"]
            .as_array()
            .into_iter()
            .flatten()
            .take(100)
            .filter_map(|entry| entry["season_number"].as_u64())
            .collect();
        let op = Auxiliary::Schedule {
            id: id.into(),
            season,
            seasons: seasons.clone(),
        };
        if let Some(result) = self.remote(Action::Auxiliary(op)).await {
            return result;
        }
        self.fetch_schedule(id, season, &seasons).await
    }

    pub(super) async fn fetch_schedule(
        &self,
        id: &str,
        season: u64,
        seasons: &[u64],
    ) -> Result<Vec<Value>> {
        if self.kind != "tv" || !valid_id(&self.name, id) || seasons.len() > 100 {
            return Err(fail());
        }
        tokio::time::timeout(
            Duration::from_secs(24),
            self.provider_schedule(id, season, seasons),
        )
        .await
        .map_err(|_| fail())?
    }

    async fn provider_schedule(
        &self,
        id: &str,
        season: u64,
        seasons: &[u64],
    ) -> Result<Vec<Value>> {
        let mut rows = vec![];
        match self.name.as_str() {
            "tmdb" => {
                for &s in seasons {
                    let data = self
                        .shared(self.get(&format!("/tv/{id}/season/{s}")))
                        .await?;
                    for ep in data["episodes"].as_array().ok_or_else(fail)? {
                        if let Some(e) = ep["episode_number"].as_u64() {
                            add(&mut rows, s, e, ep)
                        }
                    }
                }
            }
            "bangumi" => {
                for special in [false, true] {
                    self.visit_episodes(id, special, &mut |number, ep| {
                        add(&mut rows, if special { 0 } else { season }, number, ep);
                        Ok(())
                    })
                    .await?;
                }
            }
            "tvmaze" => {
                let data = self
                    .shared(self.get(&format!("/shows/{id}/episodes?specials=1")))
                    .await?;
                for ep in data.as_array().ok_or_else(fail)? {
                    if let (Some(s), Some(e)) = (ep["season"].as_u64(), ep["number"].as_u64()) {
                        add(&mut rows, s, e, ep)
                    }
                }
            }
            _ => return Err(fail()),
        }
        Ok(rows)
    }
}

fn grouped(detail: &Value) -> Vec<Value> {
    let mut rows = vec![];
    for g in detail["_groups"].as_array().into_iter().flatten() {
        let Some(s) = g["order"].as_u64() else {
            continue;
        };
        for ep in g["episodes"].as_array().into_iter().flatten() {
            if let Some(e) = ep["order"].as_u64() {
                add(&mut rows, s, e.saturating_add(1), ep)
            }
        }
    }
    rows
}
