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
                "xml" => data_xml(s),
                "csv" => plain_text(s) && csv_records(s),
                "txt" | "log" => plain_text(s),
                _ => false,
            }
        }
    }
}

// A literal comparison such as "2 < 3" is text. A tag, declaration, comment
// or processing instruction anywhere in a log or CSV field is markup.
fn plain_text(s: &str) -> bool {
    s.chars().all(|c| !c.is_control() || matches!(c, '\t' | '\r' | '\n'))
        && s.split('<').skip(1).all(|tail| {
            tail.chars()
                .next()
                .is_none_or(|c| !c.is_alphabetic() && !matches!(c, '!' | '?' | '/' | '_' | ':'))
        })
}

// Unqualified data elements have an explicit vocabulary. Custom field names use
// namespace prefixes, which distinguish them from HTML fragment tags.
fn data_element(name: &xml::name::OwnedName) -> bool {
    let local = name.local_name.as_str();
    if name.prefix.is_some() {
        return !["html", "svg", "math"].iter().any(|v| local.eq_ignore_ascii_case(v));
    }
    matches!(
        local,
        "root"
            | "document"
            | "record"
            | "records"
            | "field"
            | "fields"
            | "value"
            | "values"
            | "item"
            | "items"
            | "entry"
            | "entries"
            | "name"
            | "message"
            | "note"
            | "report"
            | "row"
            | "rows"
            | "catalog"
            | "book"
            | "invoice"
            | "amount"
            | "id"
    )
}

/// Vocabularies a browser renders (XHTML, SVG, MathML): never data XML, under any prefix.
const PRESENTATION_NAMESPACES: [&str; 3] = [
    "http://www.w3.org/1999/xhtml",
    "http://www.w3.org/2000/svg",
    "http://www.w3.org/1998/Math/MathML",
];

fn data_xml(s: &str) -> bool {
    use xml::reader::{ParserConfig, XmlEvent};
    // Exclude the declaration before the parser can expand a DTD or its internal subset.
    if s.contains("<!DOCTYPE") {
        return false;
    }
    let reader = ParserConfig::new()
        .ignore_comments(false)
        .allow_multiple_root_elements(false)
        .max_attributes(128)
        .max_name_length(1024)
        .create_reader(s.as_bytes());
    let mut depth = 0_u16;
    for event in reader {
        match event {
            Ok(XmlEvent::StartDocument { encoding, .. }) if encoding.eq_ignore_ascii_case("utf-8") => {}
            Ok(XmlEvent::StartElement {
                name,
                attributes,
                namespace,
            }) => {
                if depth >= 128
                    || !data_element(&name)
                    || namespace.iter().any(|(_, uri)| PRESENTATION_NAMESPACES.contains(&uri))
                    || !attributes.iter().all(|attr| {
                        !attr
                            .name
                            .local_name
                            .get(..2)
                            .is_some_and(|p| p.eq_ignore_ascii_case("on"))
                            && plain_text(&attr.value)
                    })
                {
                    return false;
                }
                depth += 1;
            }
            Ok(XmlEvent::EndElement { .. }) => depth = depth.saturating_sub(1),
            Ok(XmlEvent::Characters(text) | XmlEvent::Comment(text) | XmlEvent::CData(text)) if plain_text(&text) => {}
            Ok(XmlEvent::Whitespace(_)) => {}
            Ok(XmlEvent::EndDocument) => return true,
            _ => return false,
        }
    }
    false
}

// Validate quoting and row width in place, including escaped quotes and
// newlines inside fields. A large CSV never needs a second copy of its cells.
fn csv_records(mut input: &str) -> bool {
    let mut width = None;
    let mut fields = 1_usize;
    loop {
        if let Some(mut quoted) = input.strip_prefix('"') {
            loop {
                let Some((_, after)) = quoted.split_once('"') else {
                    return false;
                };
                if let Some(rest) = after.strip_prefix('"') {
                    quoted = rest;
                } else {
                    input = after;
                    break;
                }
            }
        } else {
            input = input.trim_start_matches(|c| !matches!(c, ',' | '"' | '\n' | '\r'));
        }
        if let Some(rest) = input.strip_prefix(',') {
            fields += 1;
            input = rest;
            continue;
        }
        if width.get_or_insert(fields) != &fields {
            return false;
        }
        if input.is_empty() {
            return true;
        }
        let Some(rest) = input.strip_prefix("\r\n").or_else(|| input.strip_prefix(['\r', '\n'])) else {
            return false;
        };
        if rest.is_empty() {
            return true;
        }
        input = rest;
        fields = 1;
    }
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
    let (brand_chunks, _) = brands.as_chunks::<4>();
    ftyp.get(8..12)
        .into_iter()
        .chain(brand_chunks.iter().map(<[u8; 4]>::as_slice))
        .any(|brand| {
            matches!(brand, b"isom" | b"mp41" | b"mp42" | b"avc1" | b"M4V " | b"dash")
                || brand
                    .strip_prefix(b"iso")
                    .is_some_and(|suffix| suffix.iter().all(u8::is_ascii_digit))
        })
}
