//! Windows-aware path normalization (`allowed_paths`, `path_within`) must never panic,
//! and normalizing a normalized path changes nothing. Input: a path, optionally a NUL
//! and a root.
#![no_main]

use ac_engine::pathnorm::{PathStyle, normalize, path_within};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let (path, root) = text.split_once('\0').unwrap_or((text, "C:/work/**"));
    for style in [PathStyle::Windows, PathStyle::Posix] {
        let Ok(normalized) = normalize(path, style) else {
            continue;
        };
        let _ = normalized.is_absolute();
        let _ = path_within(&normalized, &[root, "/srv/**", "\\\\server\\share\\**"]);
        if let Ok(again) = normalize(normalized.as_str(), style) {
            assert_eq!(
                again.as_str(),
                normalized.as_str(),
                "normalization is not idempotent for {path:?} ({style:?})"
            );
        }
    }
});
