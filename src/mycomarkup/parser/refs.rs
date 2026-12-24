use crate::mycomarkup::{LinkRef, ListMarker, RefKind};

use super::{matches_img_header, matches_table_header, parse_list_marker};

pub fn extract_refs(src: &str) -> Vec<LinkRef> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut in_code_block = false;
    let mut in_img = false;
    let mut img_caption_braces = 0usize;

    while pos < src.len() {
        let line_end = src[pos..]
            .find('\n')
            .map_or(src.len(), |rel| pos + rel);
        let line = &src[pos..line_end];
        let trimmed_cr = line.strip_suffix('\r').unwrap_or(line);

        if trimmed_cr.starts_with("```") {
            in_code_block = !in_code_block;
            pos = (line_end + 1).min(src.len());
            continue;
        }
        if in_code_block {
            pos = (line_end + 1).min(src.len());
            continue;
        }

        if in_img {
            scan_img_line_refs(
                pos,
                trimmed_cr,
                &mut out,
                &mut in_img,
                &mut img_caption_braces,
            );
            pos = (line_end + 1).min(src.len());
            continue;
        }

        if matches_img_header(trimmed_cr) {
            if let Some(brace_rel) = trimmed_cr.find('{') {
                let after_brace = &trimmed_cr[brace_rel + 1..];
                in_img = true;
                img_caption_braces = 0;
                scan_img_line_refs(
                    pos + brace_rel + 1,
                    after_brace,
                    &mut out,
                    &mut in_img,
                    &mut img_caption_braces,
                );
            }
            pos = (line_end + 1).min(src.len());
            continue;
        }

        if trimmed_cr.starts_with("=>") {
            extract_arrow_target(src, pos, trimmed_cr, RefKind::RocketLink, &mut out);
            pos = (line_end + 1).min(src.len());
            continue;
        }

        if trimmed_cr.starts_with("<=") {
            extract_arrow_target(src, pos, trimmed_cr, RefKind::Transclusion, &mut out);
            pos = (line_end + 1).min(src.len());
            continue;
        }

        scan_inline_refs(pos, trimmed_cr, &mut out);
        pos = (line_end + 1).min(src.len());
    }

    out
}

fn extract_arrow_target(
    src: &str,
    line_start: usize,
    line: &str,
    kind: RefKind,
    out: &mut Vec<LinkRef>,
) {
    let after = &line[2..];
    let lead_ws = after.len() - after.trim_start().len();
    let body_start = line_start + 2 + lead_ws;
    let body = &src[body_start..line_start + line.len()];
    let raw_part = match body.find('|') {
        Some(p) => &body[..p],
        None => body,
    };
    let trimmed = raw_part.trim();
    if !trimmed.is_empty() {
        let start = body_start + (raw_part.len() - raw_part.trim_start().len());
        let end = start + trimmed.len();
        out.push(LinkRef {
            kind,
            target: trimmed.to_string(),
            target_span: start..end,
        });
    }
}

fn scan_img_line_refs(
    offset: usize,
    slice: &str,
    out: &mut Vec<LinkRef>,
    in_img: &mut bool,
    caption_braces: &mut usize,
) {
    if *caption_braces > 0 {
        let mut i = 0usize;
        let mut cap_end = slice.len();
        for (idx, ch) in slice.char_indices() {
            if ch == '{' {
                *caption_braces += 1;
            } else if ch == '}' {
                *caption_braces -= 1;
                if *caption_braces == 0 {
                    cap_end = idx;
                    i = idx + 1;
                    break;
                }
            }
        }
        scan_inline_refs(offset, &slice[..cap_end], out);
        if *caption_braces == 0 && i < slice.len() {
            let tail = &slice[i..];
            if tail.trim_start().starts_with('}') {
                *in_img = false;
            }
        }
        return;
    }

    let trimmed_start_ws = slice.len() - slice.trim_start().len();
    let rest = &slice[trimmed_start_ws..];
    let rest_offset = offset + trimmed_start_ws;

    if rest.is_empty() {
        return;
    }
    if rest.starts_with('}') {
        *in_img = false;
        return;
    }

    let stop = rest.find(['|', '{', '}']).unwrap_or(rest.len());
    let target_raw = rest[..stop].trim();
    if !target_raw.is_empty() {
        let lead = rest[..stop].len() - rest[..stop].trim_start().len();
        let start = rest_offset + lead;
        let end = start + target_raw.len();
        out.push(LinkRef {
            kind: RefKind::ImgEntry,
            target: target_raw.to_string(),
            target_span: start..end,
        });
    }

    if let Some(open_brace) = rest.find('{') {
        let cap_start = rest_offset + open_brace + 1;
        let after_open = &rest[open_brace + 1..];
        *caption_braces = 1;
        let mut cap_end = after_open.len();
        let mut after_close_idx = None;
        for (idx, ch) in after_open.char_indices() {
            if ch == '{' {
                *caption_braces += 1;
            } else if ch == '}' {
                *caption_braces -= 1;
                if *caption_braces == 0 {
                    cap_end = idx;
                    after_close_idx = Some(idx + 1);
                    break;
                }
            }
        }
        scan_inline_refs(cap_start, &after_open[..cap_end], out);
        if let Some(after_idx) = after_close_idx
            && after_open[after_idx..].contains('}')
        {
            *in_img = false;
        }
    } else if rest.contains('}') {
        *in_img = false;
    }
}

pub(crate) fn find_bracketed_link_end(after_open: &str) -> Option<(Option<usize>, usize)> {
    let bytes = after_open.as_bytes();
    let mut j = 0usize;
    let mut esc = false;
    let mut pipe_pos = None;
    while j < bytes.len() {
        let b = bytes[j];
        if esc {
            esc = false;
            j += if b < 0x80 {
                1
            } else {
                after_open[j..].chars().next().map_or(1, char::len_utf8)
            };
            continue;
        }
        match b {
            b'\\' => {
                esc = true;
                j += 1;
            }
            b'|' if pipe_pos.is_none() => {
                pipe_pos = Some(j);
                j += 1;
            }
            b']' if bytes.get(j + 1) == Some(&b']') => return Some((pipe_pos, j)),
            _ => {
                j += if b < 0x80 {
                    1
                } else {
                    after_open[j..].chars().next().map_or(1, char::len_utf8)
                };
            }
        }
    }
    None
}

fn scan_inline_refs(line_offset: usize, line: &str, out: &mut Vec<LinkRef>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel) = memchr::memchr3(b'\\', b'`', b'[', &bytes[i..]) else {
            break;
        };
        i += rel;
        let rest = &line[i..];
        if rest.starts_with('\\') {
            let mut chars = rest.chars();
            chars.next();
            i += 1 + chars.next().map_or(0, char::len_utf8);
            continue;
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(close) = memchr::memchr(b'`', after.as_bytes()) {
                i += 1 + close + 1;
            } else {
                break;
            }
            continue;
        }
        if let Some(after) = rest.strip_prefix("[[") {
            if let Some((pipe_pos, end_rel)) = find_bracketed_link_end(after) {
                let raw_target_slice = &after[..pipe_pos.unwrap_or(end_rel)];
                let trimmed = raw_target_slice.trim();
                if !trimmed.is_empty() {
                    let lead = raw_target_slice.len() - raw_target_slice.trim_start().len();
                    let abs_start = line_offset + i + 2 + lead;
                    let abs_end = abs_start + trimmed.len();
                    out.push(LinkRef {
                        kind: RefKind::InlineLink,
                        target: trimmed.to_string(),
                        target_span: abs_start..abs_end,
                    });
                }
                i += 2 + end_rel + 2;
                continue;
            } else {
                // No unescaped closing `]]` remains on this line; avoid O(N^2) rescanning.
                break;
            }
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }
}

pub(crate) fn update_block_braces(line: &str, braces: &mut usize, active: &mut bool) {
    let mut i = 0usize;
    let mut escaping = false;
    let mut in_code = false;
    let mut in_link = false;

    while i < line.len() {
        let rest = &line[i..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if escaping {
            escaping = false;
            i += ch.len_utf8();
            continue;
        }
        if in_code {
            if ch == '`' {
                in_code = false;
            }
            i += ch.len_utf8();
            continue;
        }
        match ch {
            '\\' => {
                escaping = true;
                i += 1;
            }
            '`' if !in_link => {
                in_code = true;
                i += 1;
            }
            '[' if rest.starts_with("[[") => {
                in_link = true;
                i += 2;
            }
            ']' if in_link && rest.starts_with("]]") => {
                in_link = false;
                i += 2;
            }
            '{' if !in_link => {
                *braces += 1;
                *active = true;
                i += 1;
            }
            '}' if !in_link => {
                *braces = braces.saturating_sub(1);
                if *braces == 0 {
                    *active = false;
                }
                i += 1;
            }
            _ => i += ch.len_utf8(),
        }
    }
}

// Must match the exact top-to-bottom order of rendered non-table, non-transcluded todos.
pub fn toggle_todo_in_source(src: &str, target_index: usize) -> Option<String> {
    let mut pos = 0usize;
    let mut in_code_block = false;
    let mut in_img = false;
    let mut img_braces = 0usize;
    let mut in_table = false;
    let mut table_braces = 0usize;
    let mut todo_idx = 0usize;

    while pos < src.len() {
        let line_end = src[pos..]
            .find('\n')
            .map_or(src.len(), |rel| pos + rel);
        let line = &src[pos..line_end];
        let trimmed_cr = line.strip_suffix('\r').unwrap_or(line);

        let mut rel = 0usize;
        let bytes = trimmed_cr.as_bytes();
        while rel < bytes.len() && bytes[rel] == b'>' {
            rel += 1;
            while rel < bytes.len() && matches!(bytes[rel], b' ' | b'\t') {
                rel += 1;
            }
        }
        let candidate = &trimmed_cr[rel..];

        if candidate.starts_with("```") {
            in_code_block = !in_code_block;
            pos = (line_end + 1).min(src.len());
            continue;
        }
        if in_code_block {
            pos = (line_end + 1).min(src.len());
            continue;
        }

        if in_img {
            update_block_braces(candidate, &mut img_braces, &mut in_img);
            pos = (line_end + 1).min(src.len());
            continue;
        }
        if matches_img_header(candidate) {
            update_block_braces(candidate, &mut img_braces, &mut in_img);
            pos = (line_end + 1).min(src.len());
            continue;
        }

        if in_table {
            update_block_braces(candidate, &mut table_braces, &mut in_table);
            pos = (line_end + 1).min(src.len());
            continue;
        }
        if matches_table_header(candidate) {
            update_block_braces(candidate, &mut table_braces, &mut in_table);
            pos = (line_end + 1).min(src.len());
            continue;
        }

        if let Some((marker, level, _)) = parse_list_marker(candidate)
            && matches!(marker, ListMarker::Todo | ListMarker::TodoDone)
        {
            if todo_idx == target_index {
                let flip_offset = pos + rel + level;
                let replacement = if marker == ListMarker::Todo { "v" } else { "x" };
                let mut out = String::with_capacity(src.len());
                out.push_str(&src[..flip_offset]);
                out.push_str(replacement);
                out.push_str(&src[flip_offset + 1..]);
                return Some(out);
            }
            todo_idx += 1;
        }

        pos = (line_end + 1).min(src.len());
    }

    None
}
