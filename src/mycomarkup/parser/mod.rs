mod inline;
mod refs;

use std::borrow::Cow;

use crate::mycomarkup::{
    Block, ImgEntry, ImgLayout, ListItem, ListMarker, RocketEntry, TableCell, Transclusion,
    TransclusionSelector, lines_into_owned,
};

pub use inline::parse_inline;
pub(crate) use inline::URL_PROTOCOLS;
pub use refs::{extract_refs, toggle_todo_in_source};
pub(crate) use refs::{find_bracketed_link_end, update_block_braces};

const MAX_PARSE_DEPTH: usize = 64;

pub fn parse_document(src: &str) -> Vec<Block<'_>> {
    parse_document_depth(src, 0)
}

fn parse_document_depth<'a>(src: &'a str, depth: usize) -> Vec<Block<'a>> {
    let mut cursor = Cursor::new(src);
    let mut blocks = Vec::new();
    while !cursor.is_eof() {
        if let Some(b) = next_block(&mut cursor, depth) {
            blocks.push(b);
        }
    }
    blocks
}

struct Cursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    fn next_line(&mut self) -> &'a str {
        let rest = self.rest();
        if let Some(nl) = memchr::memchr(b'\n', rest.as_bytes()) {
            let line = &rest[..nl];
            self.pos += nl + 1;
            line.strip_suffix('\r').unwrap_or(line)
        } else {
            self.pos = self.src.len();
            rest
        }
    }

    fn peek_line(&self) -> &'a str {
        let rest = self.rest();
        match memchr::memchr(b'\n', rest.as_bytes()) {
            Some(nl) => {
                let line = &rest[..nl];
                line.strip_suffix('\r').unwrap_or(line)
            }
            None => rest,
        }
    }

    fn next_char(&mut self) -> Option<char> {
        let bytes = self.src.as_bytes();
        if self.pos >= bytes.len() {
            return None;
        }
        let b = bytes[self.pos];
        if b == b'\r' && bytes.get(self.pos + 1) == Some(&b'\n') {
            self.pos += 2;
            return Some('\n');
        }
        if b < 0x80 {
            self.pos += 1;
            return Some(b as char);
        }
        let ch = self.rest().chars().next()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn advance(&mut self, bytes: usize) {
        self.pos = (self.pos + bytes).min(self.src.len());
    }
}

fn is_blank_line(line: &str) -> bool {
    line.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\r'))
}

pub(crate) fn matches_img_header(line: &str) -> bool {
    let Some(after) = line.strip_prefix("img") else {
        return false;
    };
    let Some(before_brace) = after.split('{').next() else {
        return false;
    };
    after.contains('{')
        && before_brace
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b' ' || b == b'\t')
}

pub(super) fn matches_table_header(line: &str) -> bool {
    let Some(after) = line.strip_prefix("table") else {
        return false;
    };
    let Some(before_brace) = after.split('{').next() else {
        return false;
    };
    after.contains('{') && before_brace.bytes().all(|b| b == b' ' || b == b'\t')
}

pub(super) fn parse_list_marker(line: &str) -> Option<(ListMarker, usize, usize)> {
    let bytes = line.as_bytes();
    if bytes.first() != Some(&b'*') {
        return None;
    }
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b'*' {
        i += 1;
    }
    let level = i;
    if i >= bytes.len() {
        return None;
    }
    match bytes[i] {
        b' ' => Some((ListMarker::Unordered, level, i + 1)),
        b'.' if bytes.get(i + 1) == Some(&b' ') => Some((ListMarker::Ordered, level, i + 2)),
        b'v' if bytes.get(i + 1) == Some(&b' ') => Some((ListMarker::TodoDone, level, i + 2)),
        b'x' if bytes.get(i + 1) == Some(&b' ') => Some((ListMarker::Todo, level, i + 2)),
        _ => None,
    }
}

fn line_starts_block(line: &str) -> bool {
    if is_blank_line(line) {
        return true;
    }
    let prefixes = [
        "=>", "<=", "```", "* ", "*. ", "*v ", "*x ", ">", "----", "= ", "== ", "=== ", "==== ",
    ];
    if prefixes.iter().any(|p| line.starts_with(p)) {
        return true;
    }
    matches_img_header(line) || matches_table_header(line)
}

fn next_line_starts_block(cursor: &Cursor<'_>) -> bool {
    cursor.is_eof() || line_starts_block(cursor.peek_line())
}

fn next_block<'a>(cursor: &mut Cursor<'a>, depth: usize) -> Option<Block<'a>> {
    let line = cursor.peek_line();
    if is_blank_line(line) {
        cursor.next_line();
        return None;
    }
    if let Some((_, level, _)) = parse_list_marker(line)
        && level == 1
    {
        return Some(parse_list(cursor, depth));
    }
    if line.starts_with("```") {
        return Some(parse_code_block(cursor));
    }
    if line.starts_with("=>") {
        return Some(parse_launchpad(cursor));
    }
    if line.starts_with('>') {
        return Some(parse_quote(cursor, depth));
    }
    if line.starts_with("<=") {
        let l = cursor.next_line();
        return Some(Block::Transclusion(parse_transclusion(l)));
    }
    if line.starts_with("----") {
        cursor.next_line();
        return Some(Block::ThematicBreak);
    }
    if let Some(rest) = line.strip_prefix("==== ") {
        cursor.next_line();
        return Some(Block::Heading {
            level: 4,
            lines: vec![parse_inline(rest)],
        });
    }
    if let Some(rest) = line.strip_prefix("=== ") {
        cursor.next_line();
        return Some(Block::Heading {
            level: 3,
            lines: vec![parse_inline(rest)],
        });
    }
    if let Some(rest) = line.strip_prefix("== ") {
        cursor.next_line();
        return Some(Block::Heading {
            level: 2,
            lines: vec![parse_inline(rest)],
        });
    }
    if let Some(rest) = line.strip_prefix("= ") {
        cursor.next_line();
        return Some(Block::Heading {
            level: 1,
            lines: vec![parse_inline(rest)],
        });
    }
    if matches_img_header(line) {
        return Some(parse_img_gallery(cursor));
    }
    if matches_table_header(line) {
        return Some(parse_table(cursor, depth));
    }

    Some(parse_paragraph(cursor))
}

fn parse_paragraph<'a>(cursor: &mut Cursor<'a>) -> Block<'a> {
    let mut lines = Vec::new();
    let first = cursor.next_line();
    lines.push(parse_inline(first));
    while !next_line_starts_block(cursor) {
        let next = cursor.next_line();
        lines.push(parse_inline(next));
    }
    Block::Paragraph { lines }
}

fn parse_code_block<'a>(cursor: &mut Cursor<'a>) -> Block<'a> {
    let header = cursor.next_line();
    let language = Cow::Borrowed(header.strip_prefix("```").unwrap_or("").trim());
    let content_start = cursor.pos;
    let mut content_end = content_start;
    let mut has_lines = false;
    while !cursor.is_eof() {
        let line_start = cursor.pos;
        let line = cursor.next_line();
        if line.starts_with("```") {
            break;
        }
        has_lines = true;
        content_end = line_start + line.len();
    }
    let content = if !has_lines {
        Cow::Borrowed("")
    } else {
        let raw = &cursor.src[content_start..content_end];
        if memchr::memchr(b'\r', raw.as_bytes()).is_some() {
            Cow::Owned(raw.replace("\r\n", "\n"))
        } else {
            Cow::Borrowed(raw)
        }
    };
    Block::CodeBlock { language, content }
}

fn parse_quote<'a>(cursor: &mut Cursor<'a>, depth: usize) -> Block<'a> {
    let mut inner = String::new();
    let mut first = true;
    while !cursor.is_eof() && cursor.starts_with(">") {
        let line = cursor.next_line();
        if !first {
            inner.push('\n');
        }
        first = false;
        let after = &line[1..];
        // Strip a single optional space/tab after `>` so code block indentation inside quotes survives.
        let stripped = after
            .strip_prefix(' ')
            .or_else(|| after.strip_prefix('\t'))
            .unwrap_or(after);
        inner.push_str(stripped);
    }
    let blocks = if depth >= MAX_PARSE_DEPTH {
        let lines = lines_into_owned(inner.lines().map(parse_inline).collect());
        if lines.is_empty() {
            Vec::new()
        } else {
            vec![Block::Paragraph { lines }]
        }
    } else {
        parse_document_depth(&inner, depth + 1)
            .into_iter()
            .map(Block::into_owned)
            .collect()
    };
    Block::Quote { blocks }
}

fn parse_launchpad<'a>(cursor: &mut Cursor<'a>) -> Block<'a> {
    let mut entries = Vec::new();
    while !cursor.is_eof() && cursor.starts_with("=>") {
        let line = cursor.next_line();
        let body = line[2..].trim();
        if body.is_empty() {
            continue;
        }
        let (target, display, description) = match body.split_once('|') {
            Some((t, rest)) => match rest.split_once('|') {
                Some((d, desc)) => (
                    Cow::Borrowed(t.trim()),
                    Cow::Borrowed(d.trim()),
                    Cow::Borrowed(desc.trim()),
                ),
                None => (
                    Cow::Borrowed(t.trim()),
                    Cow::Borrowed(rest.trim()),
                    Cow::Borrowed(""),
                ),
            },
            None => (Cow::Borrowed(body), Cow::Borrowed(""), Cow::Borrowed("")),
        };
        entries.push(RocketEntry {
            target,
            display,
            description,
        });
    }
    Block::LaunchPad { entries }
}

fn parse_transclusion<'a>(line: &'a str) -> Transclusion<'a> {
    let body = line[2..].trim();
    let (target_raw, opts) = match body.split_once('|') {
        Some((t, o)) => (t.trim(), o),
        None => (body, ""),
    };

    let opts_lc = opts.to_ascii_lowercase();
    let selector = if opts_lc.contains("full") {
        TransclusionSelector::Full
    } else if opts_lc.contains("text") {
        TransclusionSelector::Text
    } else if opts_lc.contains("overview") {
        TransclusionSelector::Overview
    } else if opts_lc.contains("description") {
        if opts_lc.contains("attachment") {
            TransclusionSelector::Overview
        } else {
            TransclusionSelector::Description
        }
    } else if opts_lc.contains("attachment") {
        TransclusionSelector::Attachment
    } else if opts_lc.contains("link") {
        TransclusionSelector::Link
    } else {
        TransclusionSelector::Overview
    };

    let blend = opts_lc.contains("blend");
    let no_title = opts_lc.contains("no-title") || opts_lc.contains("notitle");

    Transclusion {
        target: Cow::Borrowed(target_raw),
        selector,
        blend,
        no_title,
    }
}

fn parse_single_line_blocks<'a>(trimmed: &'a str, depth: usize) -> Vec<Block<'a>> {
    if is_blank_line(trimmed) {
        return Vec::new();
    }
    if depth >= MAX_PARSE_DEPTH || !line_starts_block(trimmed) {
        return vec![Block::Paragraph {
            lines: vec![parse_inline(trimmed)],
        }];
    }
    parse_document_depth(trimmed, depth + 1)
}

fn parse_list<'a>(cursor: &mut Cursor<'a>, depth: usize) -> Block<'a> {
    let Some((root_marker, root_level, _)) = parse_list_marker(cursor.peek_line()) else {
        return Block::List {
            marker: ListMarker::Unordered,
            items: Vec::new(),
        };
    };

    let mut items = Vec::new();
    while !cursor.is_eof() {
        let Some((marker, level, prefix_len)) = parse_list_marker(cursor.peek_line()) else {
            break;
        };
        if level != root_level || !marker.same_parent(root_marker) {
            break;
        }
        cursor.advance(prefix_len);

        // Zero-copy fast path for single-line items without `{`, `}`, `\`, or nested sublists.
        let peek = cursor.peek_line();
        if memchr::memchr3(b'{', b'}', b'\\', peek.as_bytes()).is_none() {
            let line = cursor.next_line();
            let has_nested = parse_list_marker(cursor.peek_line())
                .is_some_and(|(_, sub_level, _)| sub_level > root_level);
            if !has_nested {
                let trimmed = line.trim_start_matches(' ');
                items.push(ListItem {
                    marker,
                    blocks: parse_single_line_blocks(trimmed, depth),
                });
                continue;
            }
            let mut item_text = line.trim_start_matches(' ').to_string();
            collect_nested_list_lines(cursor, root_level, &mut item_text);
            let blocks = parse_owned_item_blocks(&item_text, depth);
            items.push(ListItem { marker, blocks });
            continue;
        }

        let mut item_text = read_braced_body(cursor, 0, true, false);
        collect_nested_list_lines(cursor, root_level, &mut item_text);
        let blocks = parse_owned_item_blocks(&item_text, depth);
        items.push(ListItem { marker, blocks });
    }

    Block::List {
        marker: root_marker,
        items,
    }
}

fn collect_nested_list_lines(cursor: &mut Cursor<'_>, root_level: usize, item_text: &mut String) {
    // Grab nested list lines (level > root_level) and un-nest by dropping 1 leading `*`.
    // Preserve `{ ... }` wrappers verbatim so nested multiline items stay intact on recursion.
    while !cursor.is_eof() {
        let Some((_, sub_level, _)) = parse_list_marker(cursor.peek_line()) else {
            break;
        };
        if sub_level <= root_level {
            break;
        }
        let peek = cursor.peek_line();
        let space_idx = peek.find(' ').map_or(peek.len(), |i| i + 1);
        let marker_slice = &peek[1..space_idx];
        item_text.push('\n');
        item_text.push_str(marker_slice);
        cursor.advance(space_idx);
        // Keeps outer `{` / `}` and indentation verbatim so nested multiline items unwrap at their own level.
        item_text.push_str(&read_braced_body(cursor, 0, false, false));
    }
}

fn parse_owned_item_blocks(text: &str, depth: usize) -> Vec<Block<'static>> {
    if depth >= MAX_PARSE_DEPTH {
        let lines = lines_into_owned(text.lines().map(parse_inline).collect());
        if lines.is_empty() {
            Vec::new()
        } else {
            vec![Block::Paragraph { lines }]
        }
    } else {
        parse_document_depth(text, depth + 1)
            .into_iter()
            .map(Block::into_owned)
            .collect()
    }
}

fn read_braced_body(
    cursor: &mut Cursor<'_>,
    initial_braces: usize,
    strip_outer: bool,
    strip_tabs: bool,
) -> String {
    let mut out = String::new();
    let mut on_new_line = strip_outer;
    let mut escaping = false;
    let mut braces = initial_braces;
    let stop_on_newline = initial_braces == 0;

    while let Some(ch) = cursor.next_char() {
        if on_new_line && (ch == ' ' || (strip_tabs && ch == '\t')) {
            continue;
        }
        if !stop_on_newline && ch == '\n' {
            on_new_line = strip_outer;
            out.push('\n');
            continue;
        }
        on_new_line = false;

        if escaping {
            escaping = false;
            if stop_on_newline && ch == '\n' && braces == 0 {
                break;
            }
            out.push(ch);
            continue;
        }

        match ch {
            '\\' => {
                escaping = true;
                out.push('\\');
            }
            '{' => {
                if !strip_outer || braces > 0 {
                    out.push('{');
                }
                braces += 1;
            }
            '}' => {
                if !stop_on_newline {
                    braces -= 1;
                    if braces == 0 {
                        break;
                    }
                    out.push('}');
                } else {
                    if !strip_outer || braces != 1 {
                        out.push('}');
                    }
                    braces = braces.saturating_sub(1);
                }
            }
            '\n' if stop_on_newline && braces == 0 => break,
            '\n' => {
                out.push('\n');
                on_new_line = strip_outer;
            }
            _ => out.push(ch),
        }
    }
    out
}

fn parse_img_gallery<'a>(cursor: &mut Cursor<'a>) -> Block<'a> {
    cursor.advance(3);
    let mut attr = String::new();
    while let Some(ch) = cursor.next_char() {
        if ch == '{' {
            break;
        }
        attr.push(ch);
    }

    let layout = if attr.contains("side") {
        ImgLayout::Side
    } else if attr.contains("grid") {
        ImgLayout::Grid
    } else {
        ImgLayout::Normal
    };

    let mut entries = Vec::new();
    loop {
        if cursor.is_eof() {
            break;
        }
        let (entry_opt, done) = next_img_entry(cursor);
        if let Some(entry) = entry_opt {
            entries.push(entry);
        }
        if done {
            break;
        }
    }

    Block::ImgGallery { layout, entries }
}

fn next_img_entry<'a>(cursor: &mut Cursor<'a>) -> (Option<ImgEntry<'a>>, bool) {
    #[derive(Clone, Copy)]
    enum State {
        Start,
        Target,
        Width,
        Height,
    }

    let mut state = State::Start;
    let mut target = String::new();
    let mut width = String::new();
    let mut height = String::new();
    let mut desc = String::new();
    let mut valid = true;
    let mut done = false;

    while let Some(ch) = cursor.next_char() {
        match state {
            State::Start => match ch {
                '}' => {
                    cursor.next_line();
                    return (None, true);
                }
                '\n' => return (None, false),
                ' ' | '\t' => {}
                '|' => {
                    valid = false;
                    state = State::Width;
                }
                _ => {
                    state = State::Target;
                    target.push(ch);
                }
            },
            State::Target => match ch {
                '}' => {
                    done = true;
                    break;
                }
                '\n' => break,
                '|' => state = State::Width,
                '{' => {
                    desc = read_braced_description(cursor);
                    break;
                }
                _ => target.push(ch),
            },
            State::Width => match ch {
                '}' => {
                    done = true;
                    break;
                }
                '\n' => break,
                '0'..='9' => width.push(ch),
                '*' => state = State::Height,
                '{' => {
                    desc = read_braced_description(cursor);
                    break;
                }
                _ => {}
            },
            State::Height => match ch {
                '}' => {
                    done = true;
                    break;
                }
                '\n' => break,
                '0'..='9' => height.push(ch),
                '{' => {
                    desc = read_braced_description(cursor);
                    break;
                }
                _ => {}
            },
        }
    }

    if cursor.is_eof() {
        done = true;
    }

    let trimmed_target = target.trim().to_string();
    if !valid || trimmed_target.is_empty() {
        return (None, done);
    }

    let description = if desc.trim().is_empty() {
        Vec::new()
    } else {
        lines_into_owned(desc.trim().lines().map(|l| parse_inline(l.trim())).collect())
    };

    (
        Some(ImgEntry {
            target: Cow::Owned(trimmed_target),
            width: Cow::Owned(width),
            height: Cow::Owned(height),
            description,
        }),
        done,
    )
}

fn read_braced_description(cursor: &mut Cursor<'_>) -> String {
    let mut out = String::new();
    let mut open = 0usize;
    while let Some(ch) = cursor.next_char() {
        match ch {
            '{' => {
                open += 1;
                out.push('{');
            }
            '}' => {
                if open == 0 {
                    break;
                }
                open -= 1;
                out.push('}');
            }
            _ => out.push(ch),
        }
    }
    out
}

fn parse_table<'a>(cursor: &mut Cursor<'a>, depth: usize) -> Block<'a> {
    let first = cursor.next_line();
    let brace_pos = first.find('{').unwrap_or(first.len());
    let after = &first[(brace_pos + 1).min(first.len())..];
    let (caption, closed_on_first) = match after.find('}') {
        Some(end) => (Cow::Borrowed(after[..end].trim()), true),
        None => (Cow::Borrowed(after.trim()), false),
    };

    let mut rows = Vec::new();
    if closed_on_first {
        return Block::Table { caption, rows };
    }

    while !cursor.is_eof() {
        let (row_opt, table_done) = parse_table_row(cursor, depth);
        if let Some(row) = row_opt {
            rows.push(row);
        }
        if table_done {
            break;
        }
    }

    Block::Table { caption, rows }
}

fn parse_table_row<'a>(cursor: &mut Cursor<'a>, depth: usize) -> (Option<Vec<TableCell<'a>>>, bool) {
    let mut cells = Vec::new();
    let mut table_done = false;

    let bytes = cursor.src.as_bytes();
    while cursor.pos < bytes.len() && matches!(bytes[cursor.pos], b' ' | b'\t') {
        cursor.pos += 1;
    }

    if cursor.is_eof() {
        return (None, true);
    }

    if cursor.starts_with("\r\n") {
        cursor.advance(2);
        return (None, false);
    }
    if cursor.starts_with("\n") {
        cursor.advance(1);
        return (None, false);
    }

    if cursor.starts_with("}") {
        cursor.next_line();
        return (None, true);
    }

    loop {
        let rest_bytes = cursor.rest().as_bytes();
        let Some(&marker_b) = rest_bytes.first() else {
            table_done = true;
            break;
        };
        if marker_b == b'\r' && rest_bytes.get(1) == Some(&b'\n') {
            cursor.advance(2);
            break;
        }
        if marker_b == b'\n' {
            cursor.advance(1);
            break;
        }
        if marker_b == b'}' {
            cursor.next_line();
            table_done = true;
            break;
        }
        if marker_b != b'|' && marker_b != b'!' {
            cursor.next_line();
            break;
        }

        let mut colspan = 0usize;
        while cursor.src.as_bytes().get(cursor.pos) == Some(&marker_b) {
            cursor.pos += 1;
            colspan += 1;
        }

        let (cell_text, closed_table) = read_table_cell(cursor);
        let blocks = match cell_text {
            Cow::Borrowed(s) => parse_single_line_blocks(s.trim(), depth),
            Cow::Owned(s) => parse_owned_item_blocks(s.trim(), depth),
        };
        cells.push(TableCell {
            is_header: marker_b == b'!',
            colspan: colspan.max(1),
            blocks,
        });

        if closed_table {
            table_done = true;
            break;
        }
    }

    if cells.is_empty() {
        (None, table_done)
    } else {
        (Some(cells), table_done)
    }
}

fn read_table_cell<'a>(cursor: &mut Cursor<'a>) -> (Cow<'a, str>, bool) {
    let bytes = cursor.src.as_bytes();
    let start = cursor.pos;
    let mut owned: Option<String> = None;
    let mut escaping = false;
    let mut in_link = false;
    let mut in_code = false;

    while cursor.pos < bytes.len() {
        let b = bytes[cursor.pos];
        if b == b'\n' || (b == b'\r' && bytes.get(cursor.pos + 1) == Some(&b'\n')) {
            let res = match owned {
                Some(s) => Cow::Owned(s),
                None => Cow::Borrowed(&cursor.src[start..cursor.pos]),
            };
            return (res, false);
        }
        if escaping {
            let Some(ch) = cursor.rest().chars().next() else {
                break;
            };
            let len = ch.len_utf8();
            if let Some(ref mut s) = owned {
                s.push(ch);
            }
            cursor.pos += len;
            escaping = false;
            continue;
        }
        if in_code {
            if b == b'`' {
                if let Some(ref mut s) = owned {
                    s.push('`');
                }
                cursor.pos += 1;
                in_code = false;
            } else {
                let len = if b < 0x80 {
                    1
                } else {
                    cursor.rest().chars().next().map_or(1, char::len_utf8)
                };
                if let Some(ref mut s) = owned {
                    s.push_str(&cursor.src[cursor.pos..cursor.pos + len]);
                }
                cursor.pos += len;
            }
            continue;
        }
        match b {
            b'\\' => {
                if let Some(ref mut s) = owned {
                    s.push('\\');
                }
                cursor.pos += 1;
                escaping = true;
            }
            b'`' if !in_link => {
                if let Some(ref mut s) = owned {
                    s.push('`');
                }
                cursor.pos += 1;
                in_code = true;
            }
            b'[' if bytes.get(cursor.pos + 1) == Some(&b'[') => {
                if let Some(ref mut s) = owned {
                    s.push_str("[[");
                }
                cursor.pos += 2;
                in_link = true;
            }
            b']' if in_link && bytes.get(cursor.pos + 1) == Some(&b']') => {
                if let Some(ref mut s) = owned {
                    s.push_str("]]");
                }
                cursor.pos += 2;
                in_link = false;
            }
            b'|' | b'!' if !in_link => {
                let res = match owned {
                    Some(s) => Cow::Owned(s),
                    None => Cow::Borrowed(&cursor.src[start..cursor.pos]),
                };
                return (res, false);
            }
            b'{' if !in_link => {
                let s = owned.get_or_insert_with(|| cursor.src[start..cursor.pos].to_string());
                cursor.pos += 1;
                s.push_str(&read_braced_body(cursor, 1, true, true));
            }
            b'}' if !in_link => {
                let res = match owned {
                    Some(s) => Cow::Owned(s),
                    None => Cow::Borrowed(&cursor.src[start..cursor.pos]),
                };
                cursor.next_line();
                return (res, true);
            }
            _ => {
                let len = if b < 0x80 {
                    1
                } else {
                    cursor.rest().chars().next().map_or(1, char::len_utf8)
                };
                if let Some(ref mut s) = owned {
                    s.push_str(&cursor.src[cursor.pos..cursor.pos + len]);
                }
                cursor.pos += len;
            }
        }
    }

    let res = match owned {
        Some(s) => Cow::Owned(s),
        None => Cow::Borrowed(&cursor.src[start..cursor.pos]),
    };
    (res, true)
}
