//! Media policy for single-use uploads.
use serde::{Deserialize, de::IgnoredAny};

pub(super) fn extension(name: &str) -> Option<&'static str> {
    if name.to_ascii_lowercase().ends_with(".cast") {
        Some("cast")
    } else {
        super::extension_from_filename(name)
    }
}

pub(super) fn content_type(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "zip" => "application/zip",
        "gz" | "tar.gz" => "application/gzip",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "csv" => "text/csv; charset=utf-8",
        "xml" => "application/xml",
        _ => "text/plain; charset=utf-8",
    }
}

pub(super) fn inline(ext: &str) -> bool {
    super::is_image_extension(ext) || matches!(ext, "mp4" | "webm")
}

pub(super) fn matches(ext: &str, data: &[u8]) -> bool {
    match ext {
        "png" => data.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" => data.starts_with(b"\xff\xd8\xff"),
        "gif" => data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
        "webp" => data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"),
        "avi" => data.starts_with(b"RIFF") && data.get(8..12) == Some(b"AVI "),
        "mov" => data.get(4..12) == Some(b"ftypqt  ") || matches!(data.get(4..8), Some(b"moov" | b"mdat" | b"wide")),
        "mp4" => mp4_header(data),
        "webm" => {
            data.starts_with(b"\x1a\x45\xdf\xa3")
                && data
                    .get(..4096)
                    .unwrap_or(data)
                    .windows(7)
                    .any(|w| w == b"\x42\x82\x84webm")
        }
        "pdf" => data.starts_with(b"%PDF-"),
        "zip" => [b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"]
            .iter()
            .any(|s| data.starts_with(*s)),
        "gz" | "tar.gz" => data.starts_with(b"\x1f\x8b\x08"),
        _ => {
            let Ok(s) = std::str::from_utf8(data) else { return false };
            if s.contains('\0') {
                return false;
            }
            match ext {
                "json" => serde_json::from_str::<IgnoredAny>(s).is_ok(),
                "cast" => {
                    #[derive(Deserialize)]
                    struct CastHeader {
                        #[serde(rename = "version")]
                        _version: IgnoredAny,
                    }
                    s.lines().next().is_some_and(|line| {
                        line.trim_start().starts_with('{') && serde_json::from_str::<CastHeader>(line).is_ok()
                    })
                }
                "xml" | "csv" | "txt" | "log" => !active_markup(s),
                _ => false,
            }
        }
    }
}

fn active_markup(s: &str) -> bool {
    let mut start = s.trim_start_matches('\u{feff}').trim_start();
    loop {
        let end = if start.starts_with("<?") {
            "?>"
        } else if start.starts_with("<!--") {
            "-->"
        } else {
            break;
        };
        let Some((_, tail)) = start.split_once(end) else { break };
        start = tail.trim_start();
    }
    let Some(tag) = start.strip_prefix('<') else {
        return false;
    };
    let mut root = tag_word(tag);
    if root.eq_ignore_ascii_case("!doctype") {
        root = tag_word(tag.get(root.len()..).unwrap_or("").trim_start());
    }
    let name = root.rsplit(':').next().unwrap_or(root);
    ["html", "svg", "script", "body", "head", "iframe"]
        .iter()
        .any(|kind| name.eq_ignore_ascii_case(kind))
}

fn tag_word(text: &str) -> &str {
    text.split([' ', '\t', '\n', '\r', '/', '>']).next().unwrap_or("")
}

fn mp4_header(data: &[u8]) -> bool {
    let Some(length) = data.first_chunk::<4>().map(|bytes| u32::from_be_bytes(*bytes) as usize) else {
        return false;
    };
    if data.get(4..8) != Some(b"ftyp") || data.get(8..12) == Some(b"qt  ") {
        return false;
    }
    let Some(ftyp) = data.get(..length) else {
        return false;
    };
    let Some(brands) = ftyp.get(16..) else {
        return false;
    };
    ftyp.get(8..12).into_iter().chain(brands.chunks_exact(4)).any(|brand| {
        matches!(brand, b"isom" | b"mp41" | b"mp42" | b"avc1" | b"M4V " | b"dash")
            || brand
                .strip_prefix(b"iso")
                .is_some_and(|suffix| suffix.iter().all(u8::is_ascii_digit))
    })
}
