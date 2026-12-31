//! Match unambiguous product numbers in a stem without touching the filesystem.
use super::Identifier;
use regex::Regex;
use std::{path::Path, sync::LazyLock};

#[derive(Debug, PartialEq, Eq)]
pub struct AmbiguousNumber;

fn pattern(value: &str) -> Regex {
    Regex::new(value).expect("identifier pattern")
}
static NUMBERED_AV: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)^\s*([a-z]{2,8})[-_－]([0-9]{3,6})(?:$|[^a-z0-9])"));
static COMPACT_AV: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^([A-Z]{2,8})([0-9]{3,6})(?:$|[^A-Za-z0-9])"));
// Private libraries can have a site watermark before the identifier.
// Consume whole special formats so FC2-PPV-123456 is never also PPV-123456.
pub fn private_number(stem: &str) -> Result<Option<String>, AmbiguousNumber> {
    let normalized = Identifier::normalized_filename(without_site(stem));
    let mut rest = normalized.as_str();
    let mut result = None;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        if rest.is_empty() {
            break;
        }
        let candidate = Identifier::special_prefix(rest).or_else(|| {
            let found = NUMBERED_AV
                .captures(rest)
                .or_else(|| COMPACT_AV.captures(rest))?;
            if year_digits(&found[2])
                || matches!(
                    &found[1],
                    "HEVC" | "AVC" | "AAC" | "WEB" | "HD" | "DVD" | "TMDB" | "DTS" | "HDR"
                )
            {
                return None;
            }
            // Both patterns require a prefix and a numeric capture. The
            // whole match can include a separator needed by the next scan.
            let digits = found.get(2).expect("required numeric capture");
            Some((format!("{}-{}", &found[1], digits.as_str()), digits.end()))
        });
        if let Some((code, len)) = candidate {
            if result.as_ref().is_some_and(|previous| previous != &code) {
                return Err(AmbiguousNumber);
            }
            result = Some(code);
            rest = &rest[len..];
        } else {
            rest = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
        }
    }
    Ok(result)
}

pub fn without_site(stem: &str) -> &str {
    if let Some((site, name)) = stem.strip_prefix('[').and_then(|s| s.split_once("]@"))
        && site.contains('.')
        && site
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    {
        return name;
    }
    stem
}

// An unbracketed prefix can also be part of the release name. Only remove
// a domain, and never hide a competing catalogue number in its labels.
fn naming_stem(stem: &str) -> &str {
    static DOMAIN: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"^(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z]{2,63}$")
    });
    if let Some((site, name)) = stem.split_once('@')
        && DOMAIN.is_match(site)
        && matches!(private_number(site), Ok(None))
    {
        return name;
    }
    without_site(stem)
}

pub fn av_code(stem: &str) -> Option<String> {
    if let Some(code) = Identifier::special_filename(stem) {
        return Some(code);
    }
    if let Some(found) = NUMBERED_AV.captures(stem) {
        let digits = &found[2];
        if !year_digits(digits) {
            return Some(format!("{}-{digits}", found[1].to_ascii_uppercase()));
        }
    }
    let found = COMPACT_AV.captures(stem)?;
    let digits = &found[2];
    (!year_digits(digits)).then(|| format!("{}-{digits}", &found[1]))
}

pub fn year_digits(value: &str) -> bool {
    matches!(value.parse::<u16>(), Ok(1900..=2039)) && value.len() == 4
}

// Keep private paths and filenames out of all provider requests.
pub fn private_intake_stem(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    Some(match private_code(path) {
        Some(code) if matches!(private_number(stem), Ok(None)) => {
            format!("{code} {stem}")
        }
        _ => private_flat_stem(stem).to_owned(),
    })
}

pub fn private_flat_stem(stem: &str) -> &str {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        let quality = r"[48]k|(?:4320|2160|1440|1080|720|576|480)p";
        let date = r"(?:19|20)[0-9]{2}(?:[-.]?(?:0[1-9]|1[0-2])[-.]?(?:0[1-9]|[12][0-9]|3[01]))?";
        let tag = format!("(?:{quality}|{date})");
        Regex::new(&format!(
            r"(?i)(?:[-_. ]+{tag}|[-_. ]*(?:\[(?:{tag}|tmdbid=[0-9]+)\]|\({tag}\)))$"
        ))
        .unwrap()
    });
    let mut cleaned = naming_stem(stem).trim_start_matches('@');
    while let Some(found) = SUFFIX.find(cleaned) {
        cleaned = &cleaned[..found.start()];
    }
    if matches!(private_number(cleaned), Ok(Some(_))) {
        cleaned
    } else {
        stem
    }
}

/// A lookup outside the library may use only a standalone catalogue number.
/// Never fall back to the directory, a title or a partially parsed filename.
pub fn private_flat_number(stem: &str) -> Option<String> {
    if stem.starts_with('@') {
        return None;
    }
    let plain = private_flat_stem(stem);
    let code = private_number(plain).ok()??;
    plain.eq_ignore_ascii_case(&code).then_some(code)
}

pub fn private_number_matches(stem: &str, code: &str) -> bool {
    matches!(private_number(stem), Ok(Some(number)) if number == code)
}

pub fn private_code(path: &Path) -> Option<String> {
    private_number(path.file_stem()?.to_str()?)
        .ok()?
        .or_else(|| private_number(path.parent().and_then(Path::file_name)?.to_str()?).ok()?)
}

pub fn private_organized_stem(stem: &str) -> &str {
    let cleaned = naming_stem(stem);
    if cleaned != stem && matches!(private_number(cleaned), Ok(Some(_))) {
        cleaned
    } else {
        stem
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/av/filename/tests.rs"]
mod tests;

pub fn preserved(path: &Path, incoming: bool) -> Option<String> {
    if incoming {
        private_intake_stem(path)
    } else {
        Some(private_flat_stem(path.file_stem()?.to_str()?).to_owned())
    }
}
