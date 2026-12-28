use super::{Action, Result, Source, auxiliary::Auxiliary, fail};
use crate::fields::{first, valid_id};
use serde_json::{Value, json};
use std::collections::BTreeMap;

impl Source {
    pub fn has_relations(&self) -> bool {
        self.name == "bangumi"
    }

    pub async fn relation_entries(&self, id: &str) -> Result<Value> {
        let op = Auxiliary::Relations { id: id.into() };
        if let Some(result) = self.remote(Action::Auxiliary(op)).await {
            return result;
        }
        self.fetch_relations(id).await
    }

    pub(super) async fn fetch_relations(&self, id: &str) -> Result<Value> {
        if !self.has_relations() || !valid_id("bangumi", id) {
            return Err(fail());
        }
        let response = self
            .shared(self.get(&format!("/subjects/{id}/subjects")))
            .await?;
        let mut entries = BTreeMap::new();
        for row in response.as_array().ok_or_else(fail)? {
            let Some(key) = row["id"].as_u64().filter(|n| *n > 0) else {
                continue;
            };
            if row["type"] != 2 || key.to_string() == id {
                continue;
            }
            let title: String = first(row, &["name_cn", "name"]).chars().take(200).collect();
            let relation = match row["relation"].as_str() {
                Some("前传" | "前傳") => "前传",
                Some("续集" | "续作" | "續集" | "后传" | "後傳") => "续作",
                Some("外传" | "外傳" | "番外篇" | "衍生") => "外传",
                Some("剧场版" | "劇場版" | "电影版") => "剧场版",
                Some("OVA" | "OAD" | "特别篇" | "特別篇") => {
                    row["relation"].as_str().unwrap_or_default()
                }
                _ if title.contains("劇場版") || title.contains("剧场版") => "剧场版",
                _ => continue,
            };
            if !title.is_empty() {
                entries.insert(
                    key,
                    json!({"id":key.to_string(),"relation":relation,"title":title}),
                );
            }
        }
        Ok(Value::Array(entries.into_values().collect()))
    }
}
