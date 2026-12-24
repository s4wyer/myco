use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

use super::WikiError;

const PATH_SEGMENT_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'&')
    .add(b'+')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

pub fn page_url(page: &str) -> String {
    if page.is_empty() {
        return "/".to_string();
    }
    // Fast path: pure ASCII URL-safe path needs zero percent-encoding allocations.
    if page
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~'))
    {
        let mut out = String::with_capacity(page.len() + 1);
        out.push('/');
        out.push_str(page);
        return out;
    }
    let mut out = String::with_capacity(page.len() + 1);
    for seg in page.split('/') {
        out.push('/');
        for part in utf8_percent_encode(seg, PATH_SEGMENT_SET) {
            out.push_str(part);
        }
    }
    out
}

pub fn action_url(prefix: &str, page: &str) -> String {
    if page.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}{}", page_url(page))
    }
}

pub fn page_title(page: &str) -> &str {
    if page.is_empty() {
        "Home"
    } else {
        page.rsplit('/').next().unwrap_or(page)
    }
}

pub fn page_display_path(page: &str) -> &str {
    if page.is_empty() { "Home" } else { page }
}

pub fn page_parent(page: &str) -> &str {
    page.rsplit_once('/').map_or("", |(p, _)| p)
}

pub fn page_history_url(page: &str) -> String {
    if page.is_empty() {
        "/_/history/index".to_string()
    } else {
        action_url("/_/history", page)
    }
}

pub fn validate_page_path(raw: &str) -> Result<String, WikiError> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("index") {
        return Ok(String::new());
    }

    let mut segments = Vec::new();
    for (idx, seg) in trimmed.split('/').enumerate() {
        validate_segment(seg, idx == 0)?;
        if seg.ends_with(".myco") || seg.ends_with(".MYCO") {
            return Err(WikiError::InvalidPath("page path must not end with .myco"));
        }
        segments.push(seg);
    }

    Ok(segments.join("/"))
}

pub(crate) fn validate_segment(seg: &str, is_first: bool) -> Result<(), WikiError> {
    if seg.is_empty() {
        return Err(WikiError::InvalidPath("empty path segment"));
    }
    if seg == "." || seg == ".." || seg.starts_with('.') {
        return Err(WikiError::InvalidPath("dotfiles and dot segments are forbidden"));
    }
    if is_first && seg == "_" {
        return Err(WikiError::InvalidPath("top-level '_' is reserved"));
    }
    if seg.contains('\\') || seg.contains('\0') || seg.chars().any(|c| c.is_control()) {
        return Err(WikiError::InvalidPath("illegal character in path"));
    }
    #[cfg(windows)]
    validate_windows_segment(seg)?;
    Ok(())
}

#[cfg(any(windows, test))]
fn validate_windows_segment(seg: &str) -> Result<(), WikiError> {
    if seg.ends_with(['.', ' ']) {
        return Err(WikiError::InvalidPath(
            "trailing dots or spaces are forbidden on Windows",
        ));
    }
    if seg
        .bytes()
        .any(|b| matches!(b, b'<' | b'>' | b':' | b'"' | b'|' | b'?' | b'*'))
    {
        return Err(WikiError::InvalidPath("illegal character in Windows path"));
    }
    let stem = seg.split('.').next().unwrap_or(seg).trim_end_matches(' ');
    if is_windows_reserved_device(stem) {
        return Err(WikiError::InvalidPath("reserved Windows filename"));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn is_windows_reserved_device(stem: &str) -> bool {
    let b = stem.as_bytes();
    match b.len() {
        3 => {
            stem.eq_ignore_ascii_case("CON")
                || stem.eq_ignore_ascii_case("PRN")
                || stem.eq_ignore_ascii_case("AUX")
                || stem.eq_ignore_ascii_case("NUL")
        }
        4 => {
            let prefix = &stem[..3];
            (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
                && matches!(b[3], b'1'..=b'9')
        }
        _ => false,
    }
}

pub fn normalize_local_path(base_dir: &str, raw: &str) -> String {
    let mut parts: Vec<&str> = if raw.starts_with('/') || base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').collect()
    };
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) fn sanitize_slug(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch == ' ') && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "image".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn sanitize_filename(s: &str) -> String {
    let trimmed = s.trim().trim_start_matches('.');
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else if ch.is_whitespace() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches(['-', '.']).to_string()
}

pub(crate) fn split_stem_ext(filename: &str) -> (String, String) {
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            (stem.to_string(), ext.to_ascii_lowercase())
        }
        _ => (filename.to_string(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_paths() {
        assert_eq!(validate_page_path("").unwrap(), "");
        assert_eq!(validate_page_path("/").unwrap(), "");
        assert_eq!(validate_page_path("index").unwrap(), "");
        assert_eq!(
            validate_page_path("/projects/wiki/ideas/").unwrap(),
            "projects/wiki/ideas"
        );
        assert!(validate_page_path("../etc/passwd").is_err());
        assert!(validate_page_path(".git/config").is_err());
        assert!(validate_page_path("_/edit").is_err());
        assert!(validate_page_path("a/b.myco").is_err());
        #[cfg(not(windows))]
        {
            assert_eq!(validate_page_path("notes:2026/CON").unwrap(), "notes:2026/CON");
        }
    }

    #[test]
    fn windows_segment_validation_rejects_reserved_and_illegal_chars() {
        for bad in ["CON", "con.txt", "NUL", "prn", "aux", "COM1", "lpt9.png", "a:b", "a|b", "a?", "a*", "a<b", "a>b", "a\"b", "foo.", "foo "] {
            assert!(validate_windows_segment(bad).is_err(), "expected err for {bad}");
        }
        for ok in ["console", "COM0", "LPT0", "notes-2026", "my.file"] {
            assert!(validate_windows_segment(ok).is_ok(), "expected ok for {ok}");
        }
    }

    #[test]
    fn path_and_size_helpers_handle_root_and_nested_paths() {
        assert_eq!(page_parent(""), "");
        assert_eq!(page_parent("notes"), "");
        assert_eq!(page_parent("projects/wiki/ideas"), "projects/wiki");

        assert_eq!(page_display_path(""), "Home");
        assert_eq!(page_display_path("projects/wiki"), "projects/wiki");

        assert_eq!(page_history_url(""), "/_/history/index");
        assert_eq!(page_history_url("projects/wiki"), "/_/history/projects/wiki");

        assert_eq!(normalize_local_path("a/b", "../c/./d"), "a/c/d");
        assert_eq!(normalize_local_path("a/b", "/root/file.png"), "root/file.png");

        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MB");
    }
}
