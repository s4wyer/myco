use std::fs::File;
use std::io::{self, Read};

use crate::categories;
use crate::text::{Needle, cmp_ignore_case, eq_ignore_case, escape_attr, push_escaped_attr};
use crate::wiki::{SearchHit, Wiki, page_display_path, page_url};

#[derive(Clone, Copy)]
enum Field {
    Tag,
    Path,
    Title,
}

enum PathFilter {
    RootOnly,
    Prefix(String),
}

enum TermKind {
    Text(Needle),
    Title(Needle),
    Path(PathFilter),
    Tag(String),
}

struct Term {
    negated: bool,
    kind: TermKind,
}

impl Term {
    fn is_meta_only(&self) -> bool {
        matches!(self.kind, TermKind::Title(_) | TermKind::Path(_))
    }
}

enum Token {
    Or,
    Term(Term),
}

/// Parsed search query in conjunctive normal form:
/// every group must match (AND), and within each group any term may match (OR).
struct ParsedQuery {
    groups: Vec<Vec<Term>>,
}

impl ParsedQuery {
    fn parse(query: &str) -> Self {
        let mut tokens = tokenize(query).into_iter().peekable();
        let mut groups: Vec<Vec<Term>> = Vec::new();

        while let Some(tok) = tokens.next() {
            match tok {
                Token::Term(term) => groups.push(vec![term]),
                Token::Or => {
                    if let Some(prev) = groups.last_mut()
                        && matches!(tokens.peek(), Some(Token::Term(_)))
                    {
                        if let Some(Token::Term(next_term)) = tokens.next() {
                            prev.push(next_term);
                        }
                    } else {
                        groups.push(vec![Term {
                            negated: false,
                            kind: TermKind::Text(Needle::new("OR")),
                        }]);
                    }
                }
            }
        }

        Self { groups }
    }

    fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    fn positive_text_needles(&self) -> Vec<&Needle> {
        let mut out = Vec::new();
        for group in &self.groups {
            for term in group {
                if !term.negated
                    && let TermKind::Text(needle) = &term.kind
                {
                    out.push(needle);
                }
            }
        }
        out
    }

    fn matches_meta_groups(&self, page: &str, display_path: &str) -> bool {
        self.groups.iter().all(|group| {
            if group.iter().all(Term::is_meta_only) {
                group.iter().any(|t| eval_meta_term(t, page, display_path))
            } else {
                true
            }
        })
    }

    fn matches_full(&self, page: &str, display_path: &str, buf: &[u8]) -> bool {
        let mut tags_cache: Option<Vec<String>> = None;
        self.groups.iter().all(|group| {
            group
                .iter()
                .any(|t| eval_term(t, page, display_path, buf, &mut tags_cache))
        })
    }

    fn is_title_match(&self, display_path: &str) -> bool {
        let mut has_candidate_group = false;
        for group in &self.groups {
            let has_pos_text_or_title = group
                .iter()
                .any(|t| !t.negated && matches!(t.kind, TermKind::Text(_) | TermKind::Title(_)));
            if has_pos_text_or_title {
                has_candidate_group = true;
                let matched_in_title = group.iter().any(|t| {
                    !t.negated
                        && match &t.kind {
                            TermKind::Text(n) | TermKind::Title(n) => n.matches_str(display_path),
                            _ => false,
                        }
                });
                if !matched_in_title {
                    return false;
                }
            }
        }
        has_candidate_group
    }
}

fn tokenize(query: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < query.len() {
        let Some(first) = query[i..].chars().next() else {
            break;
        };
        if first.is_whitespace() {
            i += first.len_utf8();
            continue;
        }

        if first == '"' {
            let (phrase, next_i) = read_quoted(query, i + 1);
            i = next_i;
            if !phrase.is_empty() {
                tokens.push(Token::Term(Term {
                    negated: false,
                    kind: TermKind::Text(Needle::new(&phrase)),
                }));
            }
            continue;
        }

        // Treat a single leading `-` as negation, leaving bare `-` and `--flag` literal.
        let (negated, term_start) = if first == '-' {
            match query[i + 1..].chars().next() {
                Some(next_ch) if !next_ch.is_whitespace() && next_ch != '-' => (true, i + 1),
                _ => (false, i),
            }
        } else {
            (false, i)
        };

        if negated && query[term_start..].starts_with('"') {
            let (phrase, next_i) = read_quoted(query, term_start + 1);
            i = next_i;
            if !phrase.is_empty() {
                tokens.push(Token::Term(Term {
                    negated: true,
                    kind: TermKind::Text(Needle::new(&phrase)),
                }));
            }
            continue;
        }

        if let Some((field, val_offset)) = parse_field_prefix(&query[term_start..]) {
            let abs_val_start = term_start + val_offset;
            if query[abs_val_start..].starts_with('"') {
                let (val, next_i) = read_quoted(query, abs_val_start + 1);
                i = next_i;
                if let Some(kind) = build_field_term(field, &val) {
                    tokens.push(Token::Term(Term { negated, kind }));
                }
                continue;
            }
            let (raw_val, next_i) = read_unquoted(query, abs_val_start);
            if !raw_val.is_empty() {
                i = next_i;
                if let Some(kind) = build_field_term(field, raw_val) {
                    tokens.push(Token::Term(Term { negated, kind }));
                }
                continue;
            }
        }

        let (word, next_i) = read_unquoted(query, term_start);
        i = next_i;
        if word.is_empty() {
            continue;
        }
        if !negated && word == "OR" {
            tokens.push(Token::Or);
        } else {
            tokens.push(Token::Term(Term {
                negated,
                kind: TermKind::Text(Needle::new(word)),
            }));
        }
    }

    tokens
}

fn read_quoted(s: &str, start: usize) -> (String, usize) {
    let mut out = String::new();
    let mut chars = s[start..].char_indices();
    while let Some((off, ch)) = chars.next() {
        if ch == '"' {
            return (out, start + off + 1);
        }
        if ch == '\\' {
            if let Some((_, next)) = chars.next() {
                if next == '"' || next == '\\' {
                    out.push(next);
                } else {
                    out.push('\\');
                    out.push(next);
                }
                continue;
            }
            out.push('\\');
            return (out, s.len());
        }
        out.push(ch);
    }
    (out, s.len())
}

fn read_unquoted(s: &str, start: usize) -> (&str, usize) {
    for (off, ch) in s[start..].char_indices() {
        if ch.is_whitespace() {
            return (&s[start..start + off], start + off);
        }
    }
    (&s[start..], s.len())
}

fn parse_field_prefix(s: &str) -> Option<(Field, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(..4).is_some_and(|b| b.eq_ignore_ascii_case(b"tag:")) {
        Some((Field::Tag, 4))
    } else if bytes
        .get(..5)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"path:"))
    {
        Some((Field::Path, 5))
    } else if bytes
        .get(..6)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"title:"))
    {
        Some((Field::Title, 6))
    } else {
        None
    }
}

fn build_field_term(field: Field, val: &str) -> Option<TermKind> {
    if val.is_empty() {
        return None;
    }
    match field {
        Field::Tag => Some(TermKind::Tag(val.to_ascii_lowercase())),
        Field::Title => Some(TermKind::Title(Needle::new(val))),
        Field::Path => {
            let trimmed = val.trim_matches('/');
            if trimmed.is_empty() {
                Some(TermKind::Path(PathFilter::RootOnly))
            } else {
                Some(TermKind::Path(PathFilter::Prefix(trimmed.to_string())))
            }
        }
    }
}

fn matches_path(filter: &PathFilter, page: &str) -> bool {
    match filter {
        PathFilter::RootOnly => page.is_empty(),
        PathFilter::Prefix(prefix) => {
            if page.is_empty() {
                return false;
            }
            let mut page_segs = page.split('/');
            for pref_seg in prefix.split('/').filter(|s| !s.is_empty()) {
                let Some(pg_seg) = page_segs.next() else {
                    return false;
                };
                if !eq_ignore_case(pg_seg, pref_seg) {
                    return false;
                }
            }
            true
        }
    }
}

fn eval_meta_term(term: &Term, page: &str, display_path: &str) -> bool {
    let matched = match &term.kind {
        TermKind::Title(needle) => needle.matches_str(display_path),
        TermKind::Path(filter) => matches_path(filter, page),
        _ => false,
    };
    if term.negated { !matched } else { matched }
}

fn eval_term(
    term: &Term,
    page: &str,
    display_path: &str,
    buf: &[u8],
    tags_cache: &mut Option<Vec<String>>,
) -> bool {
    let matched = match &term.kind {
        TermKind::Text(needle) => {
            needle.matches_str(display_path) || needle.find_in_bytes(buf).is_some()
        }
        TermKind::Title(needle) => needle.matches_str(display_path),
        TermKind::Path(filter) => matches_path(filter, page),
        TermKind::Tag(want) => {
            let tags = tags_cache.get_or_insert_with(|| {
                if memchr::memchr(b'#', buf).is_none() {
                    Vec::new()
                } else {
                    std::str::from_utf8(buf)
                        .map(categories::extract_tags)
                        .unwrap_or_default()
                }
            });
            tags.iter().any(|t| t == want)
        }
    };
    if term.negated { !matched } else { matched }
}

pub fn search_pages(
    wiki: &Wiki,
    all_pages: &[String],
    query: &str,
    limit: usize,
) -> io::Result<Vec<SearchHit>> {
    let parsed = ParsedQuery::parse(query);
    if parsed.is_empty() {
        return Ok(Vec::new());
    }

    let highlight_needles = parsed.positive_text_needles();
    let mut hits = Vec::new();
    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);

    for page in all_pages {
        let display_path = if page.is_empty() {
            "index Home"
        } else {
            page.as_str()
        };

        // Fast-path reject on path:/title: clauses before opening any files.
        if !parsed.matches_meta_groups(page, display_path) {
            continue;
        }

        buf.clear();
        let path = wiki.page_file(page);
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        if file.read_to_end(&mut buf).is_err() {
            continue;
        }

        if !parsed.matches_full(page, display_path, &buf) {
            continue;
        }

        let first_body_offset = highlight_needles
            .iter()
            .filter_map(|needle| needle.find_in_bytes(&buf))
            .min();

        let raw_snippet = if let Some(offset) = first_body_offset {
            extract_line_snippet(&buf, offset, 180)
        } else {
            first_nonempty_line_snippet(&buf, 180)
        };

        let snippet_html = highlight_term_refs_html(&raw_snippet, &highlight_needles);
        let title_match = parsed.is_title_match(display_path);

        hits.push(SearchHit {
            url: page_url(page),
            title: page_display_path(page).to_string(),
            path: page.clone(),
            snippet_html,
            title_match,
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
    let refs: Vec<&Needle> = needles.iter().collect();
    highlight_term_refs_html(snippet, &refs)
}

fn highlight_term_refs_html(snippet: &str, needles: &[&Needle]) -> String {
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

    fn hit_paths(wiki: &Wiki, pages: &[String], query: &str) -> Vec<String> {
        search_pages(wiki, pages, query, 50)
            .unwrap()
            .into_iter()
            .map(|h| h.path)
            .collect()
    }

    #[test]
    fn search_operators_phrases_negation_or_tag_path_title() {
        let dir = std::env::temp_dir().join(format!("myco-search-ops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wiki = Wiki::open(&dir, 1024 * 1024).unwrap();

        wiki.write_page("", "= Home\nRoot index page.\n").unwrap();
        wiki.write_page(
            "recipes/sourdough",
            "= Sourdough\nFeed the sourdough starter daily.\n#baking #bread\n",
        )
        .unwrap();
        wiki.write_page(
            "recipes/pancakes",
            "= Pancakes\nStarter batter or sourdough discard.\n#baking\n",
        )
        .unwrap();
        wiki.write_page(
            "journal/2026-12-24",
            "= Today\nWrote a rust parser with --git-remote flag.\n```\n#fake-tag\n```\n#dev #rust\n",
        )
        .unwrap();
        wiki.write_page(
            "journal/2026-12-25",
            "= Tomorrow\nTrying hare language today. Also #draft.\n",
        )
        .unwrap();
        wiki.write_page(
            "journalism/ethics",
            "= Ethics\nNot inside journal/ directory.\n#writing\n",
        )
        .unwrap();
        wiki.write_page(
            "notes/rust guide",
            "= Guide\nRust tips and tricks.\n#rust\n",
        )
        .unwrap();

        let pages = wiki.list_pages().unwrap();

        // 1. Exact phrase (case-insensitive) + phrase highlighting + unclosed quote
        let phrase_hits = search_pages(&wiki, &pages, r#""Sourdough Starter""#, 10).unwrap();
        assert_eq!(phrase_hits.len(), 1);
        assert_eq!(phrase_hits[0].path, "recipes/sourdough");
        assert!(
            phrase_hits[0]
                .snippet_html
                .contains("<mark>sourdough starter</mark>")
        );
        assert_eq!(
            hit_paths(&wiki, &pages, r#""sourdough starter"#),
            vec!["recipes/sourdough"]
        );

        // 2. Negation (-term, -"phrase", -tag:, -path:, -title:, literal --flag)
        assert_eq!(
            hit_paths(&wiki, &pages, "sourdough -pancakes"),
            vec!["recipes/sourdough"]
        );
        assert_eq!(
            hit_paths(&wiki, &pages, r#"sourdough -"sourdough starter""#),
            vec!["recipes/pancakes"]
        );
        assert_eq!(
            hit_paths(&wiki, &pages, "tag:baking -tag:bread"),
            vec!["recipes/pancakes"]
        );
        assert_eq!(
            hit_paths(&wiki, &pages, "rust -path:journal"),
            vec!["notes/rust guide"]
        );
        assert_eq!(
            hit_paths(&wiki, &pages, "rust -title:guide"),
            vec!["journal/2026-12-24"]
        );
        assert_eq!(
            hit_paths(&wiki, &pages, "--git-remote"),
            vec!["journal/2026-12-24"]
        );

        // 3. OR (uppercase only; lowercase `or` searches literally; combines with AND filters)
        assert_eq!(
            hit_paths(&wiki, &pages, "path:journal rust OR hare"),
            vec!["journal/2026-12-24", "journal/2026-12-25"]
        );
        assert_eq!(
            hit_paths(&wiki, &pages, "batter or discard"),
            vec!["recipes/pancakes"]
        );
        assert_eq!(
            hit_paths(&wiki, &pages, "tag:bread OR tag:writing"),
            vec!["journalism/ethics", "recipes/sourdough"]
        );

        // 4. tag:foo uses real tag extraction (ignores code blocks) and bare #foo stays literal
        assert_eq!(
            hit_paths(&wiki, &pages, "tag:RUST"),
            vec!["journal/2026-12-24", "notes/rust guide"]
        );
        assert!(hit_paths(&wiki, &pages, "tag:fake-tag").is_empty());
        assert_eq!(
            hit_paths(&wiki, &pages, "#fake-tag"),
            vec!["journal/2026-12-24"]
        );

        // 5. path:dir matches subtree on segment boundary (not `journalism`) and path:/ matches root
        assert_eq!(
            hit_paths(&wiki, &pages, "path:journal"),
            vec!["journal/2026-12-24", "journal/2026-12-25"]
        );
        assert_eq!(
            hit_paths(&wiki, &pages, "path:/Journal/"),
            vec!["journal/2026-12-24", "journal/2026-12-25"]
        );
        assert_eq!(hit_paths(&wiki, &pages, "path:/"), vec![""]);

        // 6. title: matches path/title only (including quoted title and root Home), not body
        assert_eq!(
            hit_paths(&wiki, &pages, r#"title:"rust guide""#),
            vec!["notes/rust guide"]
        );
        assert_eq!(hit_paths(&wiki, &pages, "title:home"), vec![""]);
        assert!(hit_paths(&wiki, &pages, "title:discard").is_empty());

        // Title match still ranks ahead of body-only match
        let ranked = hit_paths(&wiki, &pages, "rust");
        assert_eq!(ranked, vec!["notes/rust guide", "journal/2026-12-24"]);

        // Empty/degenerate quotes produce no hits
        assert!(hit_paths(&wiki, &pages, r#""" -"" title:"" tag:"" path:"""#).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
