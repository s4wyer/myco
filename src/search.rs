use std::fs::File;
use std::io::{self, Read};

use crate::text::{Needle, cmp_ignore_case, escape_attr, push_escaped_attr};
use crate::wiki::{SearchHit, Wiki, page_display_path, page_url};

pub fn search_pages(
    wiki: &Wiki,
    all_pages: &[String],
    query: &str,
    limit: usize,
) -> io::Result<Vec<SearchHit>> {
    let terms: Vec<&str> = query.split_whitespace().collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }

    let needles: Vec<Needle> = terms.iter().map(|t| Needle::new(t)).collect();
    let mut hits = Vec::new();
    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);

    for page in all_pages {
        let display_path = if page.is_empty() {
            "index Home"
        } else {
            page.as_str()
        };
        let all_in_title = needles.iter().all(|n| n.matches_str(display_path));

        buf.clear();
        let path = wiki.page_file(page);
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        if file.read_to_end(&mut buf).is_err() {
            continue;
        }

        let mut first_body_offset: Option<usize> = None;
        let mut all_matched = true;
        for needle in &needles {
            let in_body = needle.find_in_bytes(&buf);
            if let Some(off) = in_body {
                first_body_offset = Some(match first_body_offset {
                    Some(prev) => prev.min(off),
                    None => off,
                });
            } else if !needle.matches_str(display_path) {
                all_matched = false;
                break;
            }
        }

        if !all_matched {
            continue;
        }

        let raw_snippet = if let Some(offset) = first_body_offset {
            extract_line_snippet(&buf, offset, 180)
        } else {
            first_nonempty_line_snippet(&buf, 180)
        };

        let snippet_html = highlight_terms_html(&raw_snippet, &needles);

        hits.push(SearchHit {
            url: page_url(page),
            title: page_display_path(page).to_string(),
            path: page.clone(),
            snippet_html,
            title_match: all_in_title,
        });
    }

    hits.sort_by(|a, b| {
        b.title_match
            .cmp(&a.title_match)
            .then_with(|| cmp_ignore_case(&a.path, &b.path))
    });
    hits.truncate(limit);
    Ok(hits)
}

pub fn highlight_terms_html(snippet: &str, needles: &[Needle]) -> String {
    if snippet.is_empty() || needles.is_empty() {
        return escape_attr(snippet);
    }

    let bytes = snippet.as_bytes();
    let mut ranges: Vec<(usize, usize)> = Vec::new();

    for needle in needles {
        match needle {
            Needle::Ascii { lower, .. } if !lower.is_empty() => {
                let nlen = lower.len();
                let mut pos = 0;
                while pos < bytes.len() {
                    if let Some(rel) = needle.find_in_bytes(&bytes[pos..]) {
                        let start = pos + rel;
                        let end = (start + nlen).min(bytes.len());
                        if snippet.is_char_boundary(start) && snippet.is_char_boundary(end) {
                            ranges.push((start, end));
                        }
                        pos = start + nlen;
                    } else {
                        break;
                    }
                }
            }
            Needle::Unicode(q_lower) if !q_lower.is_empty() => {
                find_unicode_match_ranges(snippet, q_lower, &mut ranges);
            }
            _ => {}
        }
    }

    if ranges.is_empty() {
        return escape_attr(snippet);
    }

    ranges.sort_unstable_by_key(|&(s, e)| (s, e));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
            continue;
        }
        merged.push((s, e));
    }

    let mut out = String::with_capacity(snippet.len() + merged.len() * 13);
    let mut cursor = 0;
    for (s, e) in merged {
        push_escaped_attr(&mut out, &snippet[cursor..s]);
        out.push_str("<mark>");
        push_escaped_attr(&mut out, &snippet[s..e]);
        out.push_str("</mark>");
        cursor = e;
    }
    push_escaped_attr(&mut out, &snippet[cursor..]);
    out
}

fn find_unicode_match_ranges(snippet: &str, q_lower: &str, out: &mut Vec<(usize, usize)>) {
    let mut lower_snip = String::with_capacity(snippet.len());
    let mut byte_map: Vec<(usize, usize)> = Vec::with_capacity(snippet.len());
    for (orig_start, ch) in snippet.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lc in ch.to_lowercase() {
            let mut tmp = [0u8; 4];
            let encoded = lc.encode_utf8(&mut tmp);
            lower_snip.push_str(encoded);
            for _ in 0..encoded.len() {
                byte_map.push((orig_start, orig_end));
            }
        }
    }

    let mut pos = 0;
    while pos < lower_snip.len() {
        let Some(rel) = lower_snip[pos..].find(q_lower) else {
            break;
        };
        let match_start = pos + rel;
        let match_end = match_start + q_lower.len();
        if let (Some(&(orig_s, _)), Some(&(_, orig_e))) =
            (byte_map.get(match_start), byte_map.get(match_end - 1))
        {
            out.push((orig_s, orig_e));
        }
        pos = match_end;
    }
}

fn extract_line_snippet(buf: &[u8], offset: usize, max_chars: usize) -> String {
    let clamped = offset.min(buf.len());
    let start = buf[..clamped]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let end = buf[clamped..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(buf.len(), |i| clamped + i);

    let line = String::from_utf8_lossy(&buf[start..end]);
    truncate_chars(line.trim(), max_chars)
}

fn first_nonempty_line_snippet(buf: &[u8], max_chars: usize) -> String {
    for raw in buf.split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(raw);
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return truncate_chars(trimmed, max_chars);
        }
    }
    String::new()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_and_escapes_html_safely() {
        let needles = vec![Needle::new("rust"), Needle::new("wiki")];
        let out = highlight_terms_html("A <Rust> personal Wiki!", &needles);
        assert_eq!(out, "A &lt;<mark>Rust</mark>&gt; personal <mark>Wiki</mark>!");
    }

    #[test]
    fn highlights_unicode_including_length_changing_case_folds() {
        // Turkish dotted capital 'İ' (2 bytes) lowercases to "i\u{307}" (3 bytes).
        let needles = vec![Needle::new("İstanbul"), Needle::new("café")];
        let out = highlight_terms_html("Visit İstanbul & CAFÉ today", &needles);
        assert_eq!(
            out,
            "Visit <mark>İstanbul</mark> &amp; <mark>CAFÉ</mark> today"
        );
    }

    #[test]
    fn search_matches_root_page_by_home_title() {
        let dir = std::env::temp_dir().join(format!("myco-search-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wiki = Wiki::open(&dir, 1024 * 1024).unwrap();
        wiki.write_page("", "Welcome aboard.").unwrap();
        let pages = wiki.list_pages().unwrap();

        let hits = search_pages(&wiki, &pages, "Home", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Home");
        assert!(hits[0].title_match);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
