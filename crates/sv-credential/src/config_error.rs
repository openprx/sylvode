use serde::Deserialize;
use serde_path_to_error::{Path, Segment};
use std::fmt;

/// A configuration diagnostic safe to display or log.
#[derive(Debug)]
pub struct RedactedTomlError {
    pub line: usize,
    pub column: usize,
    reason: String,
}

impl fmt::Display for RedactedTomlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)?;
        if self.line > 0 {
            write!(f, " at line {}, column {}", self.line, self.column)?;
        }
        Ok(())
    }
}

impl std::error::Error for RedactedTomlError {}

/// Decode configuration, retaining the Serde field path for diagnostics.
pub fn parse_toml_config<'de, T: Deserialize<'de>>(source: &'de str) -> Result<T, RedactedTomlError> {
    let de = toml::Deserializer::parse(source).map_err(|error| diagnostic(source, &error, None))?;
    serde_path_to_error::deserialize(de).map_err(|error| diagnostic(source, error.inner(), Some(error.path())))
}

/// Format a TOML error from a caller that has no Serde path.
pub fn redacted_toml_error(source: &str, error: &toml::de::Error) -> String {
    diagnostic(source, error, None).to_string()
}

fn field_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        && !name.contains(super::BOT_TOKEN_PREFIX)
}

fn diagnostic(source: &str, error: &toml::de::Error, path: Option<&Path>) -> RedactedTomlError {
    let (line, column) = error.span().map_or((0, 0), |span| line_and_column(source, span.start));
    RedactedTomlError {
        line,
        column,
        reason: reason(error.message(), path),
    }
}

fn reason(message: &str, path: Option<&Path>) -> String {
    // Serde supplies a schema-defined missing field in this exact message. Other messages may
    // quote the rejected source, so they are never copied. A type mismatch still keeps the
    // schema path. A syntax error has no Serde path and stays location-only.
    let missing = message
        .strip_prefix("missing field `")
        .and_then(|s| s.strip_suffix('`'))
        .filter(|key| field_name(key));
    let (summary, value_error) = match message {
        "missing bot token" | "placeholder bot token" | "invalid bot token" => (message, false),
        msg if msg.starts_with("unknown field `") => ("unknown field", false),
        _ if missing.is_some() => ("missing field", false),
        _ => ("invalid configuration value", true),
    };
    let path = path.filter(|path| {
        path.iter().len() != 0
            && path.iter().all(|segment| match segment {
                Segment::Map { key } => field_name(key),
                Segment::Seq { .. } => true,
                Segment::Unknown | Segment::Enum { .. } => false,
            })
    });
    // A value error may sit under a free-form map whose keys the operator chose (for example
    // `forms.secrets.keys`), so only the top-level section is named; line and column locate it.
    let section = path.and_then(|path| match path.iter().next() {
        Some(Segment::Map { key }) => Some(key.as_str()),
        _ => None,
    });
    match (path, missing) {
        (Some(parent), Some(field)) => format!("{summary} `{parent}.{field}`"),
        (Some(_), None) if value_error => {
            section.map_or_else(|| summary.to_owned(), |section| format!("{summary} in `{section}`"))
        }
        (Some(field), None) => format!("{summary} `{field}`"),
        (None, Some(field)) => format!("{summary} `{field}`"),
        (None, None) if value_error => "invalid configuration value or TOML syntax".to_owned(),
        (None, None) => summary.to_owned(),
    }
}

/// Translates a byte offset into a 1-based line and column.
fn line_and_column(source: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(source.len());
    let consumed = source.get(..offset).unwrap_or(source);
    let line = consumed.matches('\n').count() + 1;
    let column = consumed.rsplit('\n').next().map_or(1, |tail| tail.chars().count() + 1);
    (line, column)
}

#[cfg(test)]
mod tests {
    use super::line_and_column;

    #[test]
    fn byte_offsets_translate_to_one_based_positions() {
        assert_eq!(line_and_column("abc", 0), (1, 1));
        assert_eq!(line_and_column("abc", 2), (1, 3));
        assert_eq!(line_and_column("ab\ncd", 3), (2, 1));
        assert_eq!(line_and_column("ab\ncd", 99), (2, 3));
    }
}
