//! Rules over catalogue evidence. The caller supplies either concrete flags or
//! predicates for a set of records. No persistence or query vocabulary here.
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ops::{BitAnd, BitOr, Not};

pub const GUIDE: &str = "tmdb";
pub const SUBJECT: &str = "bangumi";
pub const PRIVATE: &str = "av";
pub const TAG: &str = r"(?i)\[tmdbid=([0-9]+)\]";
pub const WORK_PREFIX: &str = "/tmdb-";
pub const GUIDE_KIND: &str = "tv";
pub const ARCHIVE_KIND: &str = "anime";
pub const GUIDE_MAPPING: &str = "";
pub const AIR_SEASON: i32 = 1;
pub const PREMIERE_EPISODE: i32 = 1;
pub const FIRST_TARGET: i32 = 1;
pub const ANCHOR_OFFSETS: &[i32] = &[-1, 0];
pub const RATING_SOURCE: &str = "imdb";
pub const RATING_ID: &str = "^tt[0-9]+$";
pub const RATING_LOCKS: &[&str] = &["imdbScore", "imdbVotes"];
pub const PERSON_ID: &str = "^[1-9][0-9]{0,9}$";
pub const SUBJECT_ID: &str = "^[1-9][0-9]{0,8}$";
pub const EPISODE_ID: &str = "^[1-9][0-9]{0,4}$";
pub const REVERSE_LINKS: &[(&str, &str)] = &[("前传", "续作"), ("续作", "前传")];
pub const OTHER_LINK: &str = "关联作品";
pub const CORRECTABLE: &[&str] = &["review", "failed", "done"];
pub const COPY_ON_CORRECTION: &[&str] = &["done"];
pub trait Flag: Clone + BitAnd<Output = Self> + BitOr<Output = Self> + Not<Output = Self> {}
impl<T: Clone + BitAnd<Output = T> + BitOr<Output = T> + Not<Output = T>> Flag for T {}
pub fn unique_target<T: Flag>(first: T, other: T) -> T {
    first & !other
}
pub fn anchor<T: Flag>(guide: T, subject: T, season: T, episode: T, grouped: T, inferred: T) -> T {
    guide & subject & season & episode & !grouped & !inferred
}
pub struct Revisit<T> {
    pub anime: T,
    pub guide: T,
    pub automatic: T,
    pub regular: T,
    pub numbered: T,
    pub locked: T,
    pub title: T,
    pub summary: T,
    pub still: T,
    pub grouped: T,
    pub linked: T,
    pub premiere: T,
}
impl<T: Flag> Revisit<T> {
    pub fn eligible(self) -> T {
        self.anime
            & self.guide
            & self.automatic
            & self.regular
            & self.numbered
            & !self.locked
            & !(self.title & self.summary & self.still)
            & !self.grouped
            & !self.linked
            & self.premiere
    }
}
pub fn link_characters(works: &mut [Value], rows: Vec<Value>) {
    let mut owned = HashMap::new();
    let rank = |r: &Value| {
        let text = |key: &str| r[key].as_str().unwrap_or_default().to_owned();
        let s = text("season");
        let e = text("episode");
        (r["held"] == true, s.len(), s, e.len(), e, text("id"))
    };
    for row in &rows {
        if row["provider"] != SUBJECT {
            continue;
        }
        if let Some(id) = row["external_id"].as_str() {
            let current = owned.entry(id).or_insert(row);
            if rank(row) < rank(current) {
                *current = row;
            }
        }
    }
    for work in works {
        if let Some(row) = work["id"].as_str().and_then(|key| owned.get(key)) {
            work["itemId"] = row["id"].clone();
        }
    }
}
/// Consume the ordered snapshot one row at a time. Retain only the two
/// prefixes that can still contribute to the requested page.
#[derive(Default)]
pub struct Quality {
    originals: usize,
    total: usize,
    conflicts: Vec<Value>,
    others: Vec<Value>,
}
impl Quality {
    pub fn push(&mut self, mut r: Value, filter: &str, offset: usize) {
        let text = |key: &str| r[key].as_str().unwrap_or_default();
        let chinese = text("language").starts_with("zh");
        let anime = chinese && text("kind") == ARCHIVE_KIND;
        let original = anime && text("fallback") == "ja";
        self.originals += usize::from(original);
        let mut issues = vec![];
        if filter == "日文原文" {
            if !original {
                return;
            }
            issues.push("日文原文");
        } else {
            if !matches!(text("kind"), "anime" | "tv" | "series")
                || text("episode").is_empty()
                || text("season").is_empty()
            {
                return;
            }
            let tag = if text("provider") == GUIDE && !text("external_id").is_empty() {
                text("external_id")
            } else {
                r["hint"].as_str().unwrap_or_else(|| text("tag"))
            };
            if text("note").contains("映射")
                || text("note") == "已采集，分集资料待自动复查"
                || (!r["bangumi_episode"].is_null()
                    && ((!r["verified_tmdb_id"].is_null()
                        && [
                            ("verified_kind", "target_kind"),
                            ("verified_tmdb_id", "tmdb_id"),
                            ("verified_season", "target_season"),
                            ("verified_episode", "target_episode"),
                        ]
                        .iter()
                        .any(|(a, b)| r[*a] != r[*b]))
                        || text("target_kind") != GUIDE_KIND
                        || text("mapped") != tag))
            {
                issues.push("映射冲突");
            }
            for (field, label) in [
                ("title", "缺标题"),
                ("summary", "缺简介"),
                ("still", "缺剧照"),
            ] {
                if text(field).is_empty() {
                    issues.push(label)
                }
            }
            if chinese && !(anime && matches!(text("fallback"), "zh" | "ja")) {
                let mut run = 0;
                if text("title")
                    .chars()
                    .chain(text("summary").chars())
                    .any(|c| {
                        run = if matches!(c,'ァ'..='ヺ'|'ｦ'..='ﾟ') {
                            run + 1
                        } else {
                            0
                        };
                        matches!(c,'ぁ'..='ゖ'|'가'..='힣') || run >= 4
                    })
                {
                    issues.push("非中文")
                }
            }
            if !text("title").is_empty()
                && !text("air").is_empty()
                && r["first_season"] != r["last_season"]
            {
                issues.push("跨季重复")
            }
        }
        let issues = issues.join("、");
        if issues.is_empty() || !issues.contains(filter) {
            return;
        }
        r.as_object_mut().unwrap().retain(|k, _| {
            matches!(
                k.as_str(),
                "id" | "series" | "season" | "episode" | "revision" | "bangumi_episode"
            )
        });
        r["issues"] = json!(issues);

        self.total += 1;
        let list = if issues.contains("映射冲突") {
            &mut self.conflicts
        } else {
            &mut self.others
        };
        if list.len() < offset.saturating_add(30) {
            list.push(r);
        }
    }
    pub fn finish(self, offset: usize) -> Value {
        let rows = self
            .conflicts
            .into_iter()
            .chain(self.others)
            .skip(offset)
            .take(30)
            .collect::<Vec<_>>();
        json!({"originals":self.originals,"count":self.total,"quality":rows})
    }
}
pub struct Mapping<T> {
    pub guide: T,
    pub grouped: T,
    pub linked: T,
    pub verified: T,
    pub verified_id: T,
    pub same_target: T,
    pub television: T,
    pub same_id: T,
    pub same_tag: T,
    pub same_air: T,
}
impl<T: Flag> Mapping<T> {
    pub fn applicable(self) -> T {
        self.guide
            & !self.grouped
            & self.same_tag
            & self.same_air
            & (!self.linked & self.verified_id
                | (self.television & self.same_id & (!self.verified | self.same_target)))
    }
}
pub fn work_key<T>(tag: T, default: T, first: impl Fn(T, T) -> T) -> T {
    first(tag, default)
}
pub fn guide_mapping<T, F>(subject: F, season: T, group: T, choose: impl Fn(F, T, T) -> T) -> T {
    choose(subject, season, group)
}
pub fn subject<T, F>(direct: F, external: T, linked: T, choose: impl Fn(F, T, T) -> T) -> T {
    choose(direct, external, linked)
}
pub fn collection<T: Flag>(guide: T, identified: T) -> T {
    guide & identified
}
pub fn movie_link<T: Flag>(movie: T, theatrical: T) -> T {
    movie | theatrical
}
pub const THEATRICAL: &str = "剧场版";
pub const STEM: &str = "^(剧场版|劇場版)[[:space:]]*|[[:space:]:：·-]*(前传|前傳|续作|續作|外传|外傳|剧场版|劇場版|特别篇|第[一二三四五六七八九十0-9]+季|OVA|OAD|总集篇).*$";
pub const MOVIE_PREFIXES: &[&str] = &["", "剧场版 ", "劇場版 "];
pub const WATCH_KINDS: &[&str] = &["movie", "series", "anime", "documentary"];
pub fn watch_candidate<T: Flag>(
    primary: T,
    same: T,
    identified: T,
    episode: T,
    named: T,
    linked: T,
    title: T,
) -> T {
    primary | (same & identified & episode & named) | linked | title
}
pub fn primary<T: Flag>(item: T, library: T, named: T, series: T) -> T {
    item | (library & named & series)
}
pub fn valid_edit(series: &str, year: &str, season: i32, episode: i32, action: &str) -> bool {
    !series.is_empty()
        && series.len() <= 4096
        && year.len() <= 16
        && !series.contains('\0')
        && !year.contains('\0')
        && (-1..=65535).contains(&season)
        && (0..=65535).contains(&episode)
        && (episode != 0 || matches!(action, "ignore" | "reset"))
        && (season >= 0 || episode == 0)
        && matches!(action, "ignore" | "expected" | "present" | "reset")
}

pub const LOCAL: &[&str] = &["music", "novel", "comic"];
pub const RATING_SOURCES: &[&str] = &[SUBJECT, GUIDE, RATING_SOURCE];
pub const IDENTIFIERS: &[&str] = &["tmdb", "imdb", "tvdb", "wikidata", "tvmaze"];
pub const SEGMENT_SOURCES: &[&str] = &["imdb", "tmdb", "tvdb"];
pub const AUTO: &str = "auto";
pub const ENDED: &[&str] = &["ended", "已完结", "完结", "finished"];
pub const ONGOING: &[&str] = &[
    "returning series",
    "running",
    "in production",
    "连载中",
    "播出中",
];
pub struct Edit {
    pub assign: bool,
    pub force: bool,
    pub remove: bool,
    pub recheck: bool,
    pub clear: bool,
}
impl Edit {
    pub fn new(action: &str) -> Self {
        Self {
            assign: action == "match",
            force: matches!(action, "match" | "refresh"),
            remove: action == "confirm",
            recheck: action == "recheck",
            clear: matches!(action, "confirm" | "recheck"),
        }
    }
}
pub fn source_id<T, F>(primary: F, id: T, linked: T, choose: impl Fn(F, T, T) -> T) -> T {
    choose(primary, id, linked)
}
pub fn rating<T, F: Flag>(
    no_source: F,
    same: F,
    specific: T,
    default: T,
    choose: impl Fn(F, T, T) -> T,
    first: impl Fn(T, T) -> T,
    null: T,
) -> T {
    first(specific, choose(no_source | same, default, null))
}

pub fn display_note(note: &str) -> String {
    note.replace("无唯一匹配，请确认", "未找到唯一匹配")
        .replace("，请手动重试", "")
}

pub const SERIES_ALIASES: &[(&str, &str)] = &[("newfaceno.1style", "新人no.1style")];
pub const SERIES_PREFIX: &str = "av:series:";
pub const LEGACY_SERIES_PREFIX: &str = "av:";
pub const MOVIE_KIND: &str = "movie";

pub fn sync_refresh<T: Flag>(automatic: T, locked: T, grouped: T, changed: T) -> T {
    automatic & !locked & !(changed & grouped)
}

pub fn unique_link<T: Flag>(missing: T, single: T) -> T {
    missing & single
}
