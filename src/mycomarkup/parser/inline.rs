use std::borrow::Cow;

use crate::mycomarkup::{Span, StyleKind};

const STYLE_TOKENS: &[(&str, StyleKind)] = &[
    ("//", StyleKind::Italic),
    ("**", StyleKind::Bold),
    ("^^", StyleKind::Super),
    (",,", StyleKind::Sub),
    ("++", StyleKind::Mark),
    ("~~", StyleKind::Strike),
    ("__", StyleKind::Underline),
];

pub(crate) const URL_PROTOCOLS: &[&str] =
    &["https://", "http://", "gemini://", "gopher://", "ftp://"];

pub fn parse_inline<'a>(line: &'a str) -> Vec<Span<'a>> {
    let mut spans = Vec::new();
    let mut i = 0usize;
    let mut plain_start: Option<usize> = None;
    let mut owned_buf = String::new();

    let flush_text = |end: usize,
                      plain_start: &mut Option<usize>,
                      owned_buf: &mut String,
                      spans: &mut Vec<Span<'a>>| {
        if !owned_buf.is_empty() {
            spans.push(Span::Text(Cow::Owned(std::mem::take(owned_buf))));
            *plain_start = None;
        } else if let Some(s) = plain_start.take()
            && s < end
        {
            spans.push(Span::Text(Cow::Borrowed(&line[s..end])));
        }
    };

    let bytes = line.as_bytes();
    while i < bytes.len() {
        let start = i;
        while i < bytes.len()
            && !matches!(
                bytes[i],
                b'\\'
                    | b'`'
                    | b'['
                    | b'/'
                    | b'*'
                    | b'^'
                    | b','
                    | b'+'
                    | b'~'
                    | b'_'
                    | b'#'
                    | b'h'
                    | b'g'
                    | b'f'
            )
        {
            i += 1;
        }
        if i > start {
            if !owned_buf.is_empty() {
                owned_buf.push_str(&line[start..i]);
            } else if plain_start.is_none() {
                plain_start = Some(start);
            }
            continue;
        }
        let rest = &line[i..];

        if bytes[i] == b'\\' {
            if owned_buf.is_empty()
                && let Some(s) = plain_start.take()
            {
                owned_buf.push_str(&line[s..i]);
            }
            let mut chars = rest.chars();
            chars.next();
            if let Some(escaped) = chars.next() {
                owned_buf.push(escaped);
                i += 1 + escaped.len_utf8();
            } else {
                owned_buf.push('\\');
                i += 1;
            }
            continue;
        }

        if bytes[i] == b'`' {
            flush_text(i, &mut plain_start, &mut owned_buf, &mut spans);
            let after = &rest[1..];
            if let Some(close) = memchr::memchr(b'`', after.as_bytes()) {
                spans.push(Span::Code(Cow::Borrowed(&after[..close])));
                i += 1 + close + 1;
            } else {
                spans.push(Span::Code(Cow::Borrowed(after)));
                i = line.len();
            }
            continue;
        }

        if bytes[i] == b'[' && bytes.get(i + 1) == Some(&b'[') {
            flush_text(i, &mut plain_start, &mut owned_buf, &mut spans);
            let (target, display, consumed) = parse_bracketed_link(rest);
            spans.push(Span::Link { target, display });
            i += consumed;
            continue;
        }

        let style = match bytes.get(i + 1) {
            Some(&b2) if b2 == bytes[i] => match bytes[i] {
                b'/' => Some(StyleKind::Italic),
                b'*' => Some(StyleKind::Bold),
                b'^' => Some(StyleKind::Super),
                b',' => Some(StyleKind::Sub),
                b'+' => Some(StyleKind::Mark),
                b'~' => Some(StyleKind::Strike),
                b'_' => Some(StyleKind::Underline),
                _ => None,
            },
            _ => None,
        };
        if let Some(kind) = style {
            flush_text(i, &mut plain_start, &mut owned_buf, &mut spans);
            spans.push(Span::StyleToggle(kind));
            i += 2;
            continue;
        }

        if matches!(bytes[i], b'h' | b'g' | b'f')
            && let Some(proto) = URL_PROTOCOLS.iter().copied().find(|p| rest.starts_with(p))
        {
            flush_text(i, &mut plain_start, &mut owned_buf, &mut spans);
            let url_len = rest
                .find(|c: char| c.is_whitespace() || "<>{}|\\^[]`,()".contains(c))
                .unwrap_or(rest.len());
            // Trim trailing sentence punctuation and closing Mycomarkup style delimiters
            // (e.g. `**https://example.com**`, `//https://example.com//`) without eating `://`.
            let mut raw_url = &rest[..url_len];
            loop {
                let before = raw_url.len();
                raw_url = raw_url.trim_end_matches(['.', ',', ';', '!', '?']);
                for &(tok, _) in STYLE_TOKENS {
                    if raw_url.len() >= proto.len() + tok.len() && raw_url.ends_with(tok) {
                        raw_url = &raw_url[..raw_url.len() - tok.len()];
                    }
                }
                if raw_url.len() == before {
                    break;
                }
            }
            let consumed = raw_url.len().max(1);
            spans.push(Span::Link {
                target: Cow::Borrowed(raw_url),
                display: Cow::Borrowed(""),
            });
            i += consumed;
            continue;
        }

        if bytes[i] == b'#' {
            let prev_ok = i == 0
                || line[..i]
                    .chars()
                    .next_back()
                    .is_some_and(crate::categories::is_tag_boundary_before);
            if prev_ok
                && let Some((tag, consumed)) = crate::categories::parse_tag_at(rest)
            {
                flush_text(i, &mut plain_start, &mut owned_buf, &mut spans);
                let raw_tag = &rest[1..consumed];
                let cow_tag = if raw_tag.bytes().any(|b| b.is_ascii_uppercase()) {
                    Cow::Owned(tag)
                } else {
                    Cow::Borrowed(raw_tag)
                };
                spans.push(Span::Tag(cow_tag));
                i += consumed;
                continue;
            }
        }

        if !owned_buf.is_empty() {
            owned_buf.push(bytes[i] as char);
        } else if plain_start.is_none() {
            plain_start = Some(i);
        }
        i += 1;
    }

    flush_text(bytes.len(), &mut plain_start, &mut owned_buf, &mut spans);
    spans
}

fn parse_bracketed_link<'a>(rest: &'a str) -> (Cow<'a, str>, Cow<'a, str>, usize) {
    let bytes = rest.as_bytes();
    // Zero-copy fast path when there are no backslash escapes before `]]`.
    let mut j = 2usize;
    let mut pipe_pos = None;
    let mut has_escape = false;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                has_escape = true;
                break;
            }
            b'|' if pipe_pos.is_none() => {
                pipe_pos = Some(j);
                j += 1;
            }
            b']' if bytes.get(j + 1) == Some(&b']') => {
                let (t, d) = match pipe_pos {
                    Some(p) => (rest[2..p].trim(), rest[p + 1..j].trim()),
                    None => (rest[2..j].trim(), ""),
                };
                return (Cow::Borrowed(t), Cow::Borrowed(d), j + 2);
            }
            _ => j += 1,
        }
    }
    if !has_escape {
        let (t, d) = match pipe_pos {
            Some(p) => (rest[2..p].trim(), rest[p + 1..].trim()),
            None => (rest[2..].trim(), ""),
        };
        return (Cow::Borrowed(t), Cow::Borrowed(d), bytes.len());
    }

    let mut i = 2usize;
    let mut escaping = false;
    let mut in_display = false;
    let mut target = String::new();
    let mut display = String::new();

    while i < bytes.len() {
        let Some(ch) = rest[i..].chars().next() else {
            break;
        };
        if escaping {
            if in_display {
                display.push(ch);
            } else {
                target.push(ch);
            }
            escaping = false;
            i += ch.len_utf8();
            continue;
        }
        if ch == '\\' {
            escaping = true;
            i += 1;
            continue;
        }
        if ch == '|' && !in_display {
            in_display = true;
            i += 1;
            continue;
        }
        if ch == ']' && rest[i..].starts_with("]]") {
            i += 2;
            break;
        }
        if in_display {
            display.push(ch);
        } else {
            target.push(ch);
        }
        i += ch.len_utf8();
    }

    (
        Cow::Owned(target.trim().to_string()),
        Cow::Owned(display.trim().to_string()),
        i,
    )
}
