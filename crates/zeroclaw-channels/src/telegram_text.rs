//! Telegram HTML rendering shared by Bot API and ordinary-account TDLib.
//! This is a pure formatting step: no destination, transport, send or retry.

use std::fmt::Write as _;

pub(super) struct MarkdownTableSpan {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) columns: usize,
}

pub(super) fn is_fence_delimiter(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

fn table_cells(line: &str) -> Option<Vec<&str>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let mut body = trimmed;
    if let Some(rest) = body.strip_prefix('|') {
        body = rest;
    }
    if let Some(rest) = body.strip_suffix('|') {
        body = rest;
    }
    let cells: Vec<&str> = body.split('|').collect();
    if cells.is_empty() { None } else { Some(cells) }
}

fn is_separator_cell(cell: &str) -> bool {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return false;
    }
    let core = trimmed.trim_matches(':');
    core.len() >= 3 && core.chars().all(|ch| ch == '-')
}

pub(super) fn separator_column_count(line: &str) -> Option<usize> {
    let cells = table_cells(line)?;
    if cells.iter().all(|cell| is_separator_cell(cell)) {
        Some(cells.len())
    } else {
        None
    }
}

pub(super) fn looks_like_table_row(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && trimmed.contains('|') && separator_column_count(trimmed).is_none()
}

pub(super) fn markdown_lines(text: &str) -> Vec<(usize, usize, &str)> {
    let mut offset = 0usize;
    let mut lines = Vec::new();
    for line in text.split_inclusive('\n') {
        let start = offset;
        let end = offset + line.len();
        offset = end;
        lines.push((start, end, line.trim_end_matches(['\r', '\n'])));
    }
    lines
}

/// GitHub-flavored tables that are not inside a fence.
pub(super) fn markdown_table_spans(text: &str) -> Vec<MarkdownTableSpan> {
    let lines = markdown_lines(text);
    let mut spans = Vec::new();
    let mut in_fence = false;
    let mut index = 0usize;
    while index < lines.len() {
        let (_, _, content) = lines[index];
        if is_fence_delimiter(content) {
            in_fence = !in_fence;
            index += 1;
            continue;
        }
        if !in_fence
            && index + 1 < lines.len()
            && looks_like_table_row(content)
            && let Some(columns) = separator_column_count(lines[index + 1].2)
        {
            let start = lines[index].0;
            let mut end = lines[index + 1].1;
            let mut next = index + 2;
            while next < lines.len() {
                let row = lines[next].2;
                if is_fence_delimiter(row) || !looks_like_table_row(row) {
                    break;
                }
                end = lines[next].1;
                next += 1;
            }
            spans.push(MarkdownTableSpan {
                start,
                end,
                columns,
            });
            index = next;
            continue;
        }
        index += 1;
    }
    spans
}

/// Wrap tables wider than `max_columns` in a fence so they render as code.
/// `max_columns == 0` wraps every table.
pub(super) fn wrap_markdown_tables(text: &str, max_columns: usize) -> String {
    let spans = markdown_table_spans(text);
    if spans
        .iter()
        .all(|span| max_columns > 0 && span.columns <= max_columns)
    {
        return text.to_string();
    }

    let mut out = String::with_capacity(text.len() + spans.len() * 8);
    let mut cursor = 0usize;
    for span in spans {
        // Spans are whole lines of `text`, in order.
        let (Some(before), Some(raw)) =
            (text.get(cursor..span.start), text.get(span.start..span.end))
        else {
            return text.to_string();
        };
        out.push_str(before);
        if max_columns > 0 && span.columns <= max_columns {
            out.push_str(raw);
        } else {
            let body = raw.trim_end_matches(['\n', '\r']);
            let trailing = raw.strip_prefix(body).unwrap_or_default();
            out.push_str("```\n");
            out.push_str(body);
            out.push('\n');
            out.push_str("```");
            out.push_str(trailing);
        }
        cursor = span.end;
    }
    out.push_str(text.get(cursor..).unwrap_or_default());
    out
}

/// The char that starts at byte `index` of `text`; `None` at the end or off a
/// char boundary. The byte scanners below only step by whole chars or past
/// ASCII delimiters, so their `index` is always a boundary.
pub(super) fn char_at(text: &str, index: usize) -> Option<char> {
    text.get(index..)?.chars().next()
}

/// Convert Markdown to Telegram HTML format.
/// Telegram HTML supports: `<b>`, `<i>`, `<u>`, `<s>`, `<code>`, `<pre>`, `<a href="...">`
/// This mirrors OpenClaw's markdownToTelegramHtml approach.
pub fn markdown_to_telegram_html(text: &str) -> String {
    let text = wrap_markdown_tables(text, 0);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut result_lines: Vec<String> = Vec::new();
    let mut in_fence = false;

    for line in &lines {
        let trimmed_line = line.trim_start();
        if trimmed_line.starts_with("```") {
            // Preserve fence lines so the second-pass block parser can consume them
            // without interference from inline backtick handling.
            in_fence = !in_fence;
            result_lines.push(trimmed_line.to_string());
            continue;
        }
        if in_fence {
            // Telegram rejects inline HTML nested inside `<pre><code>`, so a
            // fenced table must be escaped rather than formatted.
            result_lines.push(escape_html(line));
            continue;
        }

        let mut line_out = String::new();

        // Handle code blocks (``` ... ```) - handled at text level below
        // Handle headers: ## Title → <b>Title</b>
        let stripped = line.trim_start_matches('#');
        let header_level = line.len() - stripped.len();
        if header_level > 0 && line.starts_with('#') && stripped.starts_with(' ') {
            let title = escape_html(stripped.trim());
            result_lines.push(format!("<b>{title}</b>"));
            continue;
        }

        // Inline formatting
        let mut i = 0;
        let bytes = line.as_bytes();
        let len = bytes.len();
        // `i` only steps by whole chars or past ASCII markers, so it is
        // always a char boundary of `line`.
        while i < len {
            // Bold: **text** or __text__
            if i + 1 < len
                && bytes[i] == b'*'
                && bytes[i + 1] == b'*'
                && let Some((inner, _)) = line.get(i + 2..).and_then(|rest| rest.split_once("**"))
            {
                i += 4 + inner.len();
                let inner = escape_html(inner);
                let _ = write!(line_out, "<b>{inner}</b>");
                continue;
            }
            if i + 1 < len
                && bytes[i] == b'_'
                && bytes[i + 1] == b'_'
                && let Some((inner, _)) = line.get(i + 2..).and_then(|rest| rest.split_once("__"))
            {
                i += 4 + inner.len();
                let inner = escape_html(inner);
                let _ = write!(line_out, "<b>{inner}</b>");
                continue;
            }
            // Italic: *text* or _text_ (single)
            if bytes[i] == b'*'
                && (i == 0 || bytes[i - 1] != b'*')
                && let Some((inner, _)) = line.get(i + 1..).and_then(|rest| rest.split_once('*'))
                && !inner.is_empty()
            {
                i += 2 + inner.len();
                let inner = escape_html(inner);
                let _ = write!(line_out, "<i>{inner}</i>");
                continue;
            }
            // Inline code: `code`
            if bytes[i] == b'`'
                && (i == 0 || bytes[i - 1] != b'`')
                && let Some((inner, _)) = line.get(i + 1..).and_then(|rest| rest.split_once('`'))
            {
                i += 2 + inner.len();
                let inner = escape_html(inner);
                let _ = write!(line_out, "<code>{inner}</code>");
                continue;
            }
            // Markdown link: [text](url)
            if bytes[i] == b'['
                && let Some((text_part, after_bracket)) =
                    line.get(i + 1..).and_then(|rest| rest.split_once(']'))
                && let Some((url, _)) = after_bracket
                    .strip_prefix('(')
                    .and_then(|rest| rest.split_once(')'))
                && (url.starts_with("http://") || url.starts_with("https://"))
            {
                let text_html = escape_html(text_part);
                let url_html = escape_html(url);
                let _ = write!(line_out, "<a href=\"{url_html}\">{text_html}</a>");
                // `[` text `](` url `)`
                i += 1 + text_part.len() + 2 + url.len() + 1;
                continue;
            }
            // Strikethrough: ~~text~~
            if i + 1 < len
                && bytes[i] == b'~'
                && bytes[i + 1] == b'~'
                && let Some((inner, _)) = line.get(i + 2..).and_then(|rest| rest.split_once("~~"))
            {
                i += 4 + inner.len();
                let inner = escape_html(inner);
                let _ = write!(line_out, "<s>{inner}</s>");
                continue;
            }
            // Default: escape HTML entities
            let Some(ch) = char_at(line, i) else {
                break;
            };
            match ch {
                '<' => line_out.push_str("&lt;"),
                '>' => line_out.push_str("&gt;"),
                '&' => line_out.push_str("&amp;"),
                '"' => line_out.push_str("&quot;"),
                '\'' => line_out.push_str("&#39;"),
                _ => line_out.push(ch),
            }
            i += ch.len_utf8();
        }
        result_lines.push(line_out);
    }

    // Second pass: handle ``` code blocks across lines
    let joined = result_lines.join("\n");
    let mut final_out = String::with_capacity(joined.len());
    let mut in_code_block = false;
    let mut code_buf = String::new();

    for line in joined.split('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if in_code_block {
                in_code_block = false;
                let escaped = code_buf.trim_end_matches('\n');
                // Telegram HTML parse mode supports <pre> and <code>, but not class attributes.
                let _ = writeln!(final_out, "<pre><code>{escaped}</code></pre>");
                code_buf.clear();
            } else {
                in_code_block = true;
                code_buf.clear();
            }
        } else if in_code_block {
            code_buf.push_str(line);
            code_buf.push('\n');
        } else {
            final_out.push_str(line);
            final_out.push('\n');
        }
    }
    if in_code_block && !code_buf.is_empty() {
        let _ = writeln!(final_out, "<pre><code>{}</code></pre>", code_buf.trim_end());
    }

    final_out.trim_end_matches('\n').to_string()
}

pub(super) fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn telegram_markdown_to_html_escapes_quotes_in_link_href() {
        let rendered = markdown_to_telegram_html("[click](https://example.com?q=\"x\"&a='b')");
        assert_eq!(
            rendered,
            "<a href=\"https://example.com?q=&quot;x&quot;&amp;a=&#39;b&#39;\">click</a>"
        );
    }

    #[test]
    fn telegram_markdown_to_html_escapes_quotes_in_plain_text() {
        let rendered = markdown_to_telegram_html("say \"hi\" & <tag> 'ok'");
        assert_eq!(
            rendered,
            "say &quot;hi&quot; &amp; &lt;tag&gt; &#39;ok&#39;"
        );
    }

    #[test]
    fn telegram_markdown_to_html_code_block_drops_language_attribute() {
        let rendered = markdown_to_telegram_html("```rust\" onclick=\"alert(1)\nlet x = 1;\n```");
        assert_eq!(rendered, "<pre><code>let x = 1;</code></pre>");
        assert!(!rendered.contains("language-"));
        assert!(!rendered.contains("onclick"));
    }

    #[test]
    fn telegram_markdown_to_html_wraps_table_in_pre() {
        let rendered = markdown_to_telegram_html("| A | B |\n| --- | --- |\n| 1 | 2 |\n");
        assert!(rendered.contains("<pre><code>"));
        assert!(rendered.contains("| A | B |"));
        assert!(rendered.contains("| 1 | 2 |"));
        assert!(!rendered.contains("<table"));
    }

    #[test]
    fn telegram_markdown_to_html_escapes_formatted_table_cells() {
        let rendered = markdown_to_telegram_html(
            "| **A** | `x` |\n| --- | --- |\n| [n](https://example.com) | 1 |\n",
        );
        assert!(rendered.contains("<pre><code>"));
        assert!(rendered.contains("**A**"));
        assert!(rendered.contains("`x`"));
        assert!(rendered.contains("[n](https://example.com)"));
        assert!(!rendered.contains("<b>"));
        assert!(!rendered.contains("<code>x</code>"));
        assert!(!rendered.contains("<a "));
    }

    #[test]
    fn telegram_shared_formatter_preserves_unicode_and_rejects_active_non_http_link() {
        assert_eq!(
            markdown_to_telegram_html("🦀 **synthetic final**"),
            "🦀 <b>synthetic final</b>"
        );
        assert_eq!(
            markdown_to_telegram_html("[owner](tg://user?id=42)"),
            "[owner](tg://user?id=42)"
        );
    }
}
