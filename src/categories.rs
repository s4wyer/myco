use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;

use crate::mycomarkup::parser::{
    URL_PROTOCOLS, find_bracketed_link_end, matches_img_header, update_block_braces,
};
use crate::text::cmp_path_ignore_case;
use crate::wiki::{Wiki, page_url};

#[derive(Debug, Clone)]
pub struct CategoryCount {
    pub name: String,
    pub url: String,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub struct CategoryPage {
    pub title: String,
    pub url: String,
}

pub fn category_url(tag: &str) -> String {
    format!("/_/categories/{}", tag.to_ascii_lowercase())
}

pub fn validate_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#');
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    if bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
    {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn extract_tags(src: &str) -> Vec<String> {
    if memchr::memchr(b'#', src.as_bytes()).is_none() {
        return Vec::new();
    }
    let mut tags = BTreeSet::new();
    let mut in_code_fence = false;
    let mut in_img_block = false;
    let mut img_braces = 0usize;

    for line in src.lines() {
        let trimmed_start = line.trim_start();
        if in_code_fence {
            if line.starts_with("```") {
                in_code_fence = false;
            }
            continue;
        }
        if line.starts_with("```") {
            in_code_fence = true;
            continue;
        }
        if in_img_block || matches_img_header(line) {
            update_block_braces(line, &mut img_braces, &mut in_img_block);
            continue;
        }
        if trimmed_start.starts_with("=>") || trimmed_start.starts_with("<=") {
            continue;
        }
        if memchr::memchr(b'#', line.as_bytes()).is_none() {
            continue;
        }

        scan_line_tags(line, &mut tags);
    }

    tags.into_iter().collect()
}

fn scan_line_tags(line: &str, out: &mut BTreeSet<String>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut prev_ok = true;

    while i < bytes.len() {
        let rest = &line[i..];

        if bytes[i] == b'\\' {
            i += 1;
            if let Some(ch) = line[i..].chars().next() {
                i += ch.len_utf8();
            }
            prev_ok = false;
            continue;
        }

        if bytes[i] == b'`' {
            if let Some(close) = memchr::memchr(b'`', &rest.as_bytes()[1..]) {
                i += 1 + close + 1;
            } else {
                break;
            }
            prev_ok = false;
            continue;
        }

        if let Some(after_open) = rest.strip_prefix("[[") {
            if let Some((_, close)) = find_bracketed_link_end(after_open) {
                i += 2 + close + 2;
            } else {
                break;
            }
            prev_ok = false;
            continue;
        }

        if matches!(bytes[i], b'h' | b'g' | b'f')
            && URL_PROTOCOLS.iter().any(|p| rest.starts_with(p))
        {
            let url_len = rest
                .find(|c: char| c.is_whitespace() || "<>{}|\\^[]`,()".contains(c))
                .unwrap_or(rest.len());
            i += url_len.max(1);
            prev_ok = false;
            continue;
        }

        if bytes[i] == b'#'
            && prev_ok
            && let Some((tag, consumed)) = parse_tag_at(rest)
        {
            out.insert(tag);
            i += consumed;
            prev_ok = false;
            continue;
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        prev_ok = is_tag_boundary_before(ch);
        i += ch.len_utf8();
    }
}

pub fn is_tag_boundary_before(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | ',' | ';' | ':')
}

pub fn parse_tag_at(rest: &str) -> Option<(String, usize)> {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'#') || bytes.len() < 2 {
        return None;
    }
    if !bytes[1].is_ascii_alphabetic() {
        return None;
    }
    let mut end = 2usize;
    while end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-' || bytes[end] == b'_')
    {
        end += 1;
    }
    if end - 1 > 64 {
        return None;
    }
    // Reject mid-token paths/interwiki/fragments like `#tag/foo`, `#tag#bar`, `#tag>baz`.
    if let Some(&next) = bytes.get(end)
        && (next == b'/' || next == b'#' || next == b'>')
    {
        return None;
    }
    Some((rest[1..end].to_ascii_lowercase(), end))
}

pub fn list_all_with_tag(
    wiki: &Wiki,
    all_pages: &[String],
    active_tag: Option<&str>,
) -> (Vec<CategoryCount>, Vec<CategoryPage>) {
    let target = active_tag.map(str::to_ascii_lowercase);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut matched_pages = Vec::new();
    let mut buf = Vec::with_capacity(16 * 1024);

    for page in all_pages {
        buf.clear();
        let Ok(mut file) = File::open(wiki.page_file(page)) else {
            continue;
        };
        if file.read_to_end(&mut buf).is_err() || memchr::memchr(b'#', &buf).is_none() {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&buf) else {
            continue;
        };
        let mut page_matched = false;
        for tag in extract_tags(text) {
            if target.as_deref() == Some(tag.as_str()) {
                page_matched = true;
            }
            *counts.entry(tag).or_insert(0) += 1;
        }
        if page_matched {
            matched_pages.push(CategoryPage {
                title: if page.is_empty() {
                    "Home".to_string()
                } else {
                    page.clone()
                },
                url: page_url(page),
            });
        }
    }

    let mut list: Vec<CategoryCount> = counts
        .into_iter()
        .map(|(name, count)| CategoryCount {
            url: category_url(&name),
            name,
            count,
        })
        .collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    matched_pages.sort_by(|a, b| cmp_path_ignore_case(&a.title, &b.title));
    (list, matched_pages)
}

pub fn list_all(wiki: &Wiki, all_pages: &[String]) -> Vec<CategoryCount> {
    list_all_with_tag(wiki, all_pages, None).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_inline_tags_and_ignores_code_links_and_urls() {
        let src = "= Notes\n\nTagged #Rust and (#self-hosted), not #123 or `#ignored` or [[page#anchor]].\nURL https://example.com/#frag and escaped \\#nope.\n\n```\n#in-code-block\n```\n";
        let tags = extract_tags(src);
        assert_eq!(tags, vec!["rust", "self-hosted"]);
    }
}
