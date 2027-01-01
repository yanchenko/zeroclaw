use fluent_syntax::{ast, parser};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtlError {
    pub line: usize,
    pub message: String,
}

pub fn message_ids(src: &str) -> Result<Vec<String>, Vec<FtlError>> {
    let resource = match parser::parse(src) {
        Ok(resource) => resource,
        Err((_resource, errors)) => {
            return Err(errors
                .into_iter()
                .map(|error| FtlError {
                    line: line_for_offset(src, error.pos.start),
                    message: error.to_string(),
                })
                .collect());
        }
    };

    Ok(resource
        .body
        .into_iter()
        .filter_map(|entry| match entry {
            ast::Entry::Message(message) => Some(message.id.name.to_string()),
            _ => None,
        })
        .collect())
}

pub fn message_ids_from_file(path: &Path) -> anyhow::Result<Vec<String>> {
    let src = std::fs::read_to_string(path)?;
    message_ids(&src).map_err(|errors| {
        anyhow::Error::msg(format!("{}: {}", path.display(), format_errors(errors)))
    })
}

pub fn format_errors(errors: Vec<FtlError>) -> String {
    errors
        .into_iter()
        .map(|error| format!("line {}: {}", error.line, error.message))
        .collect::<Vec<_>>()
        .join("; ")
}

fn line_for_offset(src: &str, offset: usize) -> usize {
    let offset = src
        .char_indices()
        .map(|(index, _)| index)
        .take_while(|index| *index <= offset)
        .last()
        .unwrap_or(0);

    src[..offset].bytes().filter(|byte| *byte == b'\n').count() + 1
}

/// Decode the static subset used by the dashboard's synchronous string lookup.
/// Variables, selectors, references and attributes need a different runtime
/// API; never silently flatten them or expose syntax as UI text.
pub fn web_entries(src: &str) -> anyhow::Result<Vec<(String, String)>> {
    let resource = parser::parse(src).map_err(|(_, errors)| {
        anyhow::Error::msg(format!("invalid web Fluent catalog: {errors:?}"))
    })?;
    let mut result = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in resource.body {
        let message = match entry {
            ast::Entry::Message(message) => message,
            ast::Entry::Comment(_)
            | ast::Entry::GroupComment(_)
            | ast::Entry::ResourceComment(_) => {
                continue;
            }
            _ => anyhow::bail!("unsupported web Fluent entry"),
        };
        let id = message.id.name;
        anyhow::ensure!(
            id.strip_prefix("web-").is_some_and(|key| {
                key.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && key.split('-').all(|segment| {
                        !segment.is_empty()
                            && segment
                                .bytes()
                                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
                    })
            }),
            "invalid web Fluent message ID {id}"
        );
        anyhow::ensure!(seen.insert(id), "duplicate web Fluent message ID {id}");
        anyhow::ensure!(
            message.attributes.is_empty(),
            "web Fluent attributes unsupported: {id}"
        );
        let pattern = message
            .value
            .ok_or_else(|| anyhow::Error::msg(format!("missing web Fluent value: {id}")))?;
        let mut value = String::new();
        for element in pattern.elements {
            match element {
                ast::PatternElement::TextElement { value: text } => value.push_str(text),
                ast::PatternElement::Placeable {
                    expression:
                        ast::Expression::Inline(ast::InlineExpression::StringLiteral { value: literal }),
                } => fluent_syntax::unicode::unescape_unicode(&mut value, literal)?,
                _ => anyhow::bail!("unsupported web Fluent expression: {id}"),
            }
        }
        anyhow::ensure!(!value.trim().is_empty(), "empty web Fluent value: {id}");
        result.push((id.to_owned(), value));
    }
    anyhow::ensure!(!result.is_empty(), "empty web Fluent catalog");
    Ok(result)
}

/// Build literal FTL values, escaping syntax and significant whitespace.
/// Validate through the same parser to avoid emitting an invalid catalog.
pub fn encode_web_entries(entries: &[(String, String)]) -> anyhow::Result<String> {
    use std::fmt::Write as _;
    let mut result = String::new();
    for (key, value) in entries {
        write!(result, "{key} = ")?;
        if value.trim() == value
            && !value.contains(['{', '}', '\n', '\r'])
            && !value.starts_with(['.', '[', '*'])
        {
            writeln!(result, "{value}")?;
        } else {
            result.push_str("{ \"");
            for ch in value.chars() {
                match ch {
                    '\\' | '"' => {
                        result.push('\\');
                        result.push(ch);
                    }
                    ch if ch.is_control() => write!(result, "\\u{:04X}", ch as u32)?,
                    ch => result.push(ch),
                }
            }
            result.push_str("\" }\n");
        }
    }
    anyhow::ensure!(
        web_entries(&result)?.as_slice() == entries,
        "web Fluent encoding changed literal content"
    );
    Ok(result)
}

/// Parse a provider response without collapsing duplicate requested keys.
pub fn parse_web_translation_response(json: &str) -> anyhow::Result<Vec<(String, String)>> {
    use serde::de::{Deserializer as _, MapAccess, Visitor};
    struct UniqueStrings;
    impl<'de> Visitor<'de> for UniqueStrings {
        type Value = Vec<(String, String)>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an object with unique translation keys and string values")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut seen = std::collections::HashSet::new();
            let mut result = Vec::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                if !seen.insert(key.clone()) {
                    return Err(serde::de::Error::custom(format!(
                        "duplicate translation key {key}"
                    )));
                }
                result.push((key, value));
            }
            Ok(result)
        }
    }
    let mut decoder = serde_json::Deserializer::from_str(json);
    let result = decoder.deserialize_map(UniqueStrings)?;
    decoder.end()?;
    Ok(result)
}

/// Append a delta without rewriting existing translator comments or values.
pub fn append_web_entries(source: &str, added: &[(String, String)]) -> anyhow::Result<String> {
    let mut result = source.to_owned();
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result.push('\n');
    result.push_str(&encode_web_entries(added)?);
    web_entries(&result)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_ids_ignore_multiline_value_text() {
        let src = r#"
cli-agent-long-about =
    Start the AI agent loop.

    Examples:
      zeroclaw agent

cli-about = The fastest, smallest AI assistant.
"#;

        assert_eq!(
            message_ids(src).unwrap(),
            vec!["cli-agent-long-about", "cli-about"]
        );
    }

    #[test]
    fn message_ids_report_parse_errors_with_line_numbers() {
        let errors = message_ids(
            r#"
valid-key = ok
bad key = nope
"#,
        )
        .unwrap_err();

        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].line, 3);
    }

    #[test]
    fn message_ids_report_parse_errors_after_multibyte_text() {
        let errors = message_ids(
            r#"
valid-key = 日本語
bad key = nope
"#,
        )
        .unwrap_err();

        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].line, 3);
    }
}

#[cfg(test)]
mod web_tests {
    use super::*;

    #[test]
    fn web_static_strings_roundtrip_literal_braces_whitespace_and_escapes() {
        let entries = vec![
            (
                "web-sop-condition".into(),
                " {session_key} and \"quote\" \\ 😊 ".into(),
            ),
            ("web-plain".into(), "plain text".into()),
        ];
        let encoded = encode_web_entries(&entries).unwrap();
        assert_eq!(web_entries(&encoded).unwrap(), entries);
        assert_eq!(
            web_entries("web-plain = hello { \"{name}\" }!\n").unwrap(),
            vec![("web-plain".into(), "hello {name}!".into())]
        );
    }

    #[test]
    fn web_rejects_invalid_static_catalogs() {
        for source in [
            "web-example = first\nweb-example = second\n",
            "web-example = { $dynamic }\n",
            "web-example = { \" \" }\n",
            "web-example = hi\n    .tooltip = hint\n",
            "bad-key = unsupported namespace\n",
            "web-common--cancel = ambiguous key\n",
            "web-common-cancel- = empty final segment\n",
            "web-example = { broken\n",
        ] {
            assert!(web_entries(source).is_err(), "accepted {source:?}");
        }
    }

    #[test]
    fn web_translation_response_rejects_duplicate_and_nonstring_keys() {
        assert_eq!(
            parse_web_translation_response(r#"{ "web-a": "One", "web-b": "Two" }"#).unwrap(),
            [
                ("web-a".to_string(), "One".to_string()),
                ("web-b".to_string(), "Two".to_string())
            ]
        );
        for invalid in [
            r#"{ "web-a": "One", "web-a": "Two" }"#,
            r#"{ "web-a": null }"#,
            r#"{ "web-a": "One" } trailing"#,
        ] {
            assert!(parse_web_translation_response(invalid).is_err());
        }
    }

    #[test]
    fn web_delta_append_preserves_existing_catalog_source() {
        let original = "# Keep translator context.\nweb-old = Existing\n";
        let added = vec![("web-new".to_owned(), " New {name} ".to_owned())];
        let source = append_web_entries(original, &added).unwrap();
        assert!(source.starts_with(original));
        assert_eq!(
            web_entries(&source).unwrap(),
            [
                ("web-old".to_owned(), "Existing".to_owned()),
                ("web-new".to_owned(), " New {name} ".to_owned())
            ]
        );
        assert!(
            append_web_entries(original, &[("web-old".to_owned(), "Duplicate".to_owned())])
                .is_err()
        );
    }
}
