//! Lightweight Markdown parser and GPUI renderer for `Detail` bodies.
//!
//! Covers the subset LLMs and structured plugins actually emit: headings,
//! fenced code blocks (including unclosed fences while streaming), blockquotes,
//! horizontal rules, bullet and numbered lists, and inline bold, italic,
//! strikethrough, inline code, and links. Everything degrades gracefully to
//! plain text on incomplete input.

use std::ops::Range;

use gpui::{
    AnyElement, FontStyle, FontWeight, HighlightStyle, IntoElement, ParentElement, SharedString,
    StrikethroughStyle, Styled, StyledText, UnderlineStyle, div, px,
};

use crate::theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Block {
    Heading {
        level: u8,
        text: String,
        meta: Option<String>,
    },
    Paragraph(String),
    CodeFence {
        language: Option<String>,
        code: String,
    },
    Quote(String),
    ListItem {
        indent: usize,
        marker: String,
        text: String,
    },
    Rule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineKind {
    Bold,
    Italic,
    BoldItalic,
    Code,
    Strikethrough,
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineText {
    pub(crate) text: String,
    pub(crate) spans: Vec<(Range<usize>, InlineKind)>,
}

/// Renders Markdown `source` as a vertical stack of GPUI elements.
#[must_use]
pub(crate) fn render(source: &str) -> AnyElement {
    let blocks = parse_blocks(source);
    let mut container = div().flex().flex_col().gap_2().w_full().text_sm();
    for (index, block) in blocks.into_iter().enumerate() {
        container = container.child(render_block(block, index == 0));
    }
    container.into_any_element()
}

fn render_block(block: Block, is_first: bool) -> AnyElement {
    match block {
        Block::Heading { level, text, meta } => {
            let mut el = div()
                .w_full()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text());
            if !is_first {
                el = el.pt_1();
            }
            el = match level {
                1 => el.text_lg(),
                2 => el.text_base(),
                _ => el.text_sm(),
            };
            if let Some(meta) = meta {
                el.flex()
                    .items_baseline()
                    .justify_between()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(render_inline(&text)))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme::tertiary())
                            .child(meta),
                    )
                    .into_any_element()
            } else {
                el.child(render_inline(&text)).into_any_element()
            }
        }
        Block::Paragraph(text) => div()
            .w_full()
            .text_color(theme::text())
            .child(render_inline(&text))
            .into_any_element(),
        Block::CodeFence { language, code } => render_code_fence(language, code),
        Block::Quote(text) => div()
            .w_full()
            .pl_3()
            .py_0p5()
            .border_l_2()
            .border_color(theme::accent())
            .text_color(theme::muted())
            .child(render_inline(&text))
            .into_any_element(),
        Block::ListItem {
            indent,
            marker,
            text,
        } => {
            let pad = px(f32::from(u16::try_from(indent.min(4)).unwrap_or(4)) * 12.0);
            div()
                .w_full()
                .pl(pad)
                .flex()
                .items_start()
                .gap_2()
                .child(div().flex_none().text_color(theme::muted()).child(marker))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme::text())
                        .child(render_inline(&text)),
                )
                .into_any_element()
        }
        Block::Rule => div()
            .w_full()
            .h(px(1.0))
            .my_1()
            .bg(theme::separator())
            .into_any_element(),
    }
}

fn render_code_fence(language: Option<String>, code: String) -> AnyElement {
    let radius = px(theme::active().metrics.row_radius);
    let mut box_el = div()
        .w_full()
        .rounded(radius)
        .bg(theme::field())
        .border_1()
        .border_color(theme::border())
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1();
    if let Some(lang) = language.filter(|value| !value.is_empty()) {
        box_el = box_el.child(div().text_xs().text_color(theme::tertiary()).child(lang));
    }
    let code_text = if code.is_empty() {
        " ".to_owned()
    } else {
        code
    };
    box_el
        .child(
            div()
                .w_full()
                .text_xs()
                .font_family("monospace")
                .text_color(theme::text())
                .child(code_text),
        )
        .into_any_element()
}

fn render_inline(source: &str) -> AnyElement {
    let parsed = parse_inline(source);
    if parsed.spans.is_empty() {
        return div().child(parsed.text).into_any_element();
    }
    let highlights = parsed
        .spans
        .into_iter()
        .map(|(range, kind)| (range, highlight_for(kind)));
    StyledText::new(SharedString::from(parsed.text))
        .with_highlights(highlights)
        .into_any_element()
}

fn highlight_for(kind: InlineKind) -> HighlightStyle {
    match kind {
        InlineKind::Bold => HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        },
        InlineKind::Italic => HighlightStyle {
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        },
        InlineKind::BoldItalic => HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        },
        InlineKind::Code => HighlightStyle {
            color: Some(theme::accent()),
            background_color: Some(theme::field()),
            ..Default::default()
        },
        InlineKind::Strikethrough => HighlightStyle {
            strikethrough: Some(StrikethroughStyle {
                thickness: px(1.0),
                color: None,
            }),
            ..Default::default()
        },
        InlineKind::Link => HighlightStyle {
            color: Some(theme::accent()),
            underline: Some(UnderlineStyle {
                thickness: px(1.0),
                color: None,
                wavy: false,
            }),
            ..Default::default()
        },
    }
}

pub(crate) fn parse_blocks(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = source.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        if let Some(fence_lang) = parse_fence_open(trimmed) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() && !is_fence_close(lines[i].trim()) {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(Block::CodeFence {
                language: (!fence_lang.is_empty()).then(|| fence_lang.to_owned()),
                code: code_lines.join("\n"),
            });
            continue;
        }

        if is_horizontal_rule(trimmed) {
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }

        if let Some((level, text, meta)) = parse_heading(trimmed) {
            blocks.push(Block::Heading {
                level,
                text: text.to_owned(),
                meta: meta.map(str::to_owned),
            });
            i += 1;
            continue;
        }

        if let Some(first_quote) = strip_blockquote(trimmed) {
            let mut quote_lines = vec![first_quote];
            i += 1;
            while i < lines.len() {
                let next_trimmed = lines[i].trim();
                if let Some(rest) = strip_blockquote(next_trimmed) {
                    quote_lines.push(rest);
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::Quote(quote_lines.join("\n")));
            continue;
        }

        if let Some((indent, marker, text)) = parse_list_item(line) {
            blocks.push(Block::ListItem {
                indent,
                marker,
                text: text.to_owned(),
            });
            i += 1;
            continue;
        }

        // Paragraph: collect contiguous normal lines, preserving line breaks.
        let mut para = vec![line.trim_end()];
        i += 1;
        while i < lines.len() {
            let next = lines[i];
            let next_trimmed = next.trim();
            if next_trimmed.is_empty()
                || parse_fence_open(next_trimmed).is_some()
                || is_horizontal_rule(next_trimmed)
                || parse_heading(next_trimmed).is_some()
                || strip_blockquote(next_trimmed).is_some()
                || parse_list_item(next).is_some()
            {
                break;
            }
            para.push(next.trim_end());
            i += 1;
        }
        blocks.push(Block::Paragraph(para.join("\n")));
    }

    blocks
}

fn parse_fence_open(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix("```")?;
    let rest = rest.trim_start_matches('`');
    // Inline code on a single line like ```foo``` is not a fenced block.
    if rest.contains('`') {
        return None;
    }
    Some(rest.trim())
}

fn is_fence_close(trimmed: &str) -> bool {
    trimmed.len() >= 3 && trimmed.bytes().all(|b| b == b'`')
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let chars: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.len() < 3 {
        return false;
    }
    let first = chars[0];
    matches!(first, '-' | '*' | '_') && chars.iter().all(|&c| c == first)
}

fn parse_heading(trimmed: &str) -> Option<(u8, &str, Option<&str>)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = trimmed[hashes..].strip_prefix(' ')?.trim();
    let level = u8::try_from(hashes).unwrap_or(6);
    if let Some((left, comment)) = rest.rsplit_once("<!-- right:")
        && let Some(meta) = comment.strip_suffix("-->")
    {
        let meta = meta.trim();
        let meta = (!meta.is_empty()).then_some(meta);
        return Some((level, left.trim_end(), meta));
    }
    Some((level, rest, None))
}

fn strip_blockquote(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn parse_list_item(line: &str) -> Option<(usize, String, &str)> {
    let leading_spaces = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = leading_spaces / 2;
    let rest = &line[leading_spaces..];

    if let Some(after) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        return Some((indent, "•".to_owned(), after.trim_end()));
    }

    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && digits <= 4 {
        let after_digits = &rest[digits..];
        if let Some(after) = after_digits.strip_prefix(". ") {
            let marker = format!("{}.", &rest[..digits]);
            return Some((indent, marker, after.trim_end()));
        }
    }

    None
}

pub(crate) fn parse_inline(source: &str) -> InlineText {
    let mut text = String::with_capacity(source.len());
    let mut spans = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Backslash escape for punctuation.
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() {
            text.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }

        // Inline code: `...`
        if bytes[i] == b'`'
            && let Some(end) = find_closing_single(source, i + 1, b'`')
        {
            let content = &source[i + 1..end];
            if !content.is_empty() {
                let start = text.len();
                text.push_str(content);
                spans.push((start..text.len(), InlineKind::Code));
                i = end + 1;
                continue;
            }
        }

        // Link: [label](url)
        if bytes[i] == b'['
            && let Some((label, after)) = parse_link(source, i)
        {
            let start = text.len();
            text.push_str(label);
            if text.len() > start {
                spans.push((start..text.len(), InlineKind::Link));
            }
            i = after;
            continue;
        }

        // Bold + italic: ***...***
        if source[i..].starts_with("***")
            && let Some(end) = find_closing_delim(source, i + 3, "***")
        {
            let content = &source[i + 3..end];
            if !content.is_empty() {
                let start = text.len();
                text.push_str(content);
                spans.push((start..text.len(), InlineKind::BoldItalic));
                i = end + 3;
                continue;
            }
        }

        // Bold: **...**
        if source[i..].starts_with("**")
            && let Some(end) = find_closing_delim(source, i + 2, "**")
        {
            let content = &source[i + 2..end];
            if !content.is_empty() {
                let start = text.len();
                text.push_str(content);
                spans.push((start..text.len(), InlineKind::Bold));
                i = end + 2;
                continue;
            }
        }

        // Strikethrough: ~~...~~
        if source[i..].starts_with("~~")
            && let Some(end) = find_closing_delim(source, i + 2, "~~")
        {
            let content = &source[i + 2..end];
            if !content.is_empty() {
                let start = text.len();
                text.push_str(content);
                spans.push((start..text.len(), InlineKind::Strikethrough));
                i = end + 2;
                continue;
            }
        }

        // Italic: *...* (must not begin with space so list-like `* ` isn't matched).
        if bytes[i] == b'*'
            && i + 1 < bytes.len()
            && !bytes[i + 1].is_ascii_whitespace()
            && bytes[i + 1] != b'*'
            && let Some(end) = find_closing_single(source, i + 1, b'*')
        {
            let content = &source[i + 1..end];
            if !content.is_empty() && !content.ends_with(char::is_whitespace) {
                let start = text.len();
                text.push_str(content);
                spans.push((start..text.len(), InlineKind::Italic));
                i = end + 1;
                continue;
            }
        }

        // Copy the next UTF-8 character verbatim.
        let Some(ch) = source[i..].chars().next() else {
            break;
        };
        text.push(ch);
        i += ch.len_utf8();
    }

    InlineText { text, spans }
}

fn find_closing_single(source: &str, from: usize, needle: u8) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == needle && (i == from || bytes[i - 1] != b'\\') {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_closing_delim(source: &str, from: usize, delim: &str) -> Option<usize> {
    let rest = &source[from..];
    let limit = rest.find('\n').unwrap_or(rest.len());
    let pos = rest[..limit].find(delim)?;
    Some(from + pos)
}

fn parse_link(source: &str, from: usize) -> Option<(&str, usize)> {
    let rest = &source[from + 1..];
    let close_bracket = rest.find(']')?;
    let label = &rest[..close_bracket];
    if label.contains('\n') {
        return None;
    }
    let after_bracket = &rest[close_bracket + 1..];
    let after_paren = after_bracket.strip_prefix('(')?;
    let close_paren = after_paren.find(')')?;
    let url = &after_paren[..close_paren];
    if url.is_empty() || url.contains('\n') {
        return None;
    }
    let next = from + 1 + close_bracket + 1 + 1 + close_paren + 1;
    Some((label, next))
}

#[cfg(test)]
mod tests {
    use super::{Block, InlineKind, parse_blocks, parse_inline};

    #[test]
    fn parses_headings_lists_quotes_rules_and_code_blocks() {
        let src = "\
# Title
## Subtitle

Paragraph line 1
Paragraph line 2

> Quoted line 1
> Quoted line 2

- bullet one
  - nested bullet
1. first
2. second

---

```rust
fn main() {}
```
";
        let blocks = parse_blocks(src);
        assert_eq!(
            blocks,
            vec![
                Block::Heading {
                    level: 1,
                    text: "Title".into(),
                    meta: None,
                },
                Block::Heading {
                    level: 2,
                    text: "Subtitle".into(),
                    meta: None,
                },
                Block::Paragraph("Paragraph line 1\nParagraph line 2".into()),
                Block::Quote("Quoted line 1\nQuoted line 2".into()),
                Block::ListItem {
                    indent: 0,
                    marker: "•".into(),
                    text: "bullet one".into(),
                },
                Block::ListItem {
                    indent: 1,
                    marker: "•".into(),
                    text: "nested bullet".into(),
                },
                Block::ListItem {
                    indent: 0,
                    marker: "1.".into(),
                    text: "first".into(),
                },
                Block::ListItem {
                    indent: 0,
                    marker: "2.".into(),
                    text: "second".into(),
                },
                Block::Rule,
                Block::CodeFence {
                    language: Some("rust".into()),
                    code: "fn main() {}".into(),
                },
            ]
        );
    }

    #[test]
    fn unclosed_fence_renders_as_code_block_during_streaming() {
        let blocks = parse_blocks("```python\nprint(1)");
        assert_eq!(
            blocks,
            vec![Block::CodeFence {
                language: Some("python".into()),
                code: "print(1)".into(),
            }]
        );
    }

    #[test]
    fn parses_inline_formatting_and_utf8_safely() {
        let parsed = parse_inline(
            "你好 **粗体** 和 *斜体* 以及 `code`、~~删除~~、[链接](https://example.com) 和 ***组合***",
        );
        assert_eq!(
            parsed.text,
            "你好 粗体 和 斜体 以及 code、删除、链接 和 组合"
        );
        let kinds: Vec<(&str, InlineKind)> = parsed
            .spans
            .iter()
            .map(|(range, kind)| (&parsed.text[range.clone()], *kind))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("粗体", InlineKind::Bold),
                ("斜体", InlineKind::Italic),
                ("code", InlineKind::Code),
                ("删除", InlineKind::Strikethrough),
                ("链接", InlineKind::Link),
                ("组合", InlineKind::BoldItalic),
            ]
        );
    }

    #[test]
    fn parses_right_aligned_heading_metadata() {
        let blocks = parse_blocks("### Assistant <!-- right:19:45:12 -->\nHello");
        assert_eq!(
            blocks,
            vec![
                Block::Heading {
                    level: 3,
                    text: "Assistant".into(),
                    meta: Some("19:45:12".into()),
                },
                Block::Paragraph("Hello".into()),
            ]
        );
    }

    #[test]
    fn unclosed_inline_markers_stay_literal() {
        let parsed = parse_inline("streaming **partial token");
        assert_eq!(parsed.text, "streaming **partial token");
        assert!(parsed.spans.is_empty());
    }
}
