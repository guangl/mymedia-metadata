use super::{
    private_code, private_flat_number, private_intake_stem, private_number_matches,
    private_organized_stem,
};
use std::path::Path;
#[cfg(unix)]
use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

#[test]
fn sends_only_the_private_identifier() {
    assert_eq!(
        private_code(Path::new("/videos/XYZ-432/snos-489-CD1.mp4")).as_deref(),
        Some("SNOS-489")
    );
    assert_eq!(
        private_code(Path::new("/videos/XYZ-432/part.mkv")).as_deref(),
        Some("XYZ-432")
    );
    assert_eq!(private_code(Path::new("/videos/Title-2025.mp4")), None);
}

#[test]
fn extracts_unique_private_numbers_inside_noisy_names() {
    for (name, expected) in [
        ("[example.test]@abc-001_[4K]", "ABC-001"),
        ("字幕【ＡＢＣ－１２３】CD1", "ABC-123"),
        ("[HD] abc123 [ABC_123]", "ABC-123"),
        ("[tag] (FC2-PPV-123456) [4K]", "FC2-PPV-123456"),
        ("Title-2025 ABC-123 HEVC-265", "ABC-123"),
    ] {
        let path = format!("/videos/XYZ-432/{name}.mkv");
        assert_eq!(
            private_code(Path::new(&path)).as_deref(),
            Some(expected),
            "{name}"
        );
    }
    assert_eq!(
        private_code(Path::new("/videos/XYZ-432/ABC-123 DEF-456.mkv")),
        None
    );
    assert_eq!(
        private_code(Path::new("/videos/[example.test]@1080p HEVC-265.mkv")),
        None
    );
    assert_eq!(
        private_intake_stem(Path::new("/videos/XYZ-432/[tag]@ABC-123.mkv")).as_deref(),
        Some("[tag]@ABC-123")
    );
}

#[test]
fn flattening_preserves_the_only_source_of_a_catalog_number() {
    let stem = private_intake_stem(Path::new("/videos/XYZ-432/part.mkv")).unwrap();
    assert_eq!(stem, "XYZ-432 part");
    assert_eq!(
        private_code(Path::new(&format!("/videos/{stem}.mkv"))).as_deref(),
        Some("XYZ-432")
    );
}

#[test]
fn flat_private_names_keep_parts_and_require_a_unique_number() {
    for (file, expected) in [
        ("@SONE-221_[4K].mkv", "SONE-221"),
        ("SNOS-450-4k.mp4", "SNOS-450"),
        ("[example.test]@ABC-123-C.1080p (2160P).mp4", "ABC-123-C"),
        ("ABC-123-CD1[8K].mkv", "ABC-123-CD1"),
        ("ABC-123-4K-C.mkv", "ABC-123-4K-C"),
        ("@ABC-123 XYZ-432-4k.mkv", "@ABC-123 XYZ-432-4k"),
        ("ABC-123 (2024) [tmdbid=12345].mp4", "ABC-123"),
        ("ABC-123_2024-06-11_4K.mp4", "ABC-123"),
        ("@Clip-4k.mp4", "@Clip-4k"),
    ] {
        assert_eq!(
            private_intake_stem(Path::new(file)).as_deref(),
            Some(expected),
            "{file}"
        );
    }
}

#[test]
fn strips_bare_domains_only_for_unambiguous_private_releases() {
    let path = Path::new("4k688.com@MIDA-886.mp4");
    for incoming in [true, false] {
        assert_eq!(
            super::preserved(path, incoming).as_deref(),
            Some("MIDA-886")
        );
    }
    let stem = "www.some-site.CO.UK@ABC-123-CD2-C.1080p";
    assert_eq!(private_organized_stem(stem), "ABC-123-CD2-C.1080p");
    assert_eq!(super::private_flat_stem(stem), "ABC-123-CD2-C");
    for original in [
        "example.test@clip",
        "example.test@ABC-123 DEF-456",
        "ABC-123.com@DEF-456",
        "tag@ABC-123",
        "cut 2.test@ABC-123",
        "bad..test@ABC-123",
        "bad-.test@ABC-123",
        "v1.2@ABC-123",
    ] {
        assert_eq!(super::private_flat_stem(original), original);
        assert_eq!(private_organized_stem(original), original);
    }
}

#[test]
fn only_standalone_identifiers_may_leave_the_library() {
    assert_eq!(
        private_flat_number("ABC-123.1080p").as_deref(),
        Some("ABC-123")
    );
    for stem in ["@ABC-123", "ABC-123 Title", "ABC-123 XYZ-456", "untitled"] {
        assert!(private_flat_number(stem).is_none());
    }
    assert!(private_number_matches("Release ABC-123", "ABC-123"));
    assert!(!private_number_matches("Release ABC-123", "ABC-124"));
    assert_eq!(private_organized_stem("[example.test]@ABC-123"), "ABC-123");
    assert_eq!(
        private_organized_stem("[example.test]@Title"),
        "[example.test]@Title"
    );
    assert_eq!(private_organized_stem("Title"), "Title");
}

#[test]
fn skips_missing_stems_and_ambiguous_or_absent_parent_numbers() {
    for path in [Path::new(""), Path::new("/")] {
        assert!(private_code(path).is_none());
        assert!(private_intake_stem(path).is_none());
    }
    assert!(private_code(Path::new("part.mkv")).is_none());
    assert!(private_code(Path::new("ABC-123 DEF-456/part.mkv")).is_none());
}

#[cfg(unix)]
#[test]
fn invalid_utf8_never_falls_back_to_a_different_identifier() {
    let path = Path::new(OsStr::from_bytes(b"ABC-123/part-\xff.mkv"));
    assert!(private_code(path).is_none());
    assert!(private_intake_stem(path).is_none());
    let parent = Path::new(OsStr::from_bytes(b"ABC-123-\xff/part.mkv"));
    assert!(private_code(parent).is_none());
    assert!(super::preserved(Path::new(OsStr::from_bytes(b"bad-\xff.mp4")), false).is_none());
}
#[test]
fn preserves_incoming_and_flat_names_for_their_respective_layouts() {
    let path = Path::new("/media/ABC-123.mkv");
    assert_eq!(super::preserved(path, true), private_intake_stem(path));
    assert_eq!(super::preserved(path, false).as_deref(), Some("ABC-123"));
    assert!(super::preserved(Path::new("/"), false).is_none());
}
