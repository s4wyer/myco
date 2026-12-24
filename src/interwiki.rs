use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::wiki::{Wiki, atomic_write_file, remove_file_if_exists};

pub const INTERWIKI_FILENAME: &str = ".myco-interwiki";

pub const BUILTIN_INTERWIKI: &[(&str, &str)] = &[
    ("lobsters", "https://lobste.rs/{NAME}"),
    ("lob", "https://lobste.rs/s/{NAME}"),
    ("lobt", "https://lobste.rs/t/{NAME}"),
    ("hn", "https://news.ycombinator.com/item?id={NAME}"),
    ("gh", "https://github.com/{NAME}"),
    ("gl", "https://gitlab.com/{NAME}"),
    ("cb", "https://codeberg.org/{NAME}"),
    ("srht", "https://sr.ht/{NAME}"),
    ("crates", "https://crates.io/crates/{NAME}"),
    ("docsrs", "https://docs.rs/{NAME}"),
    ("npm", "https://www.npmjs.com/package/{NAME}"),
    ("pypi", "https://pypi.org/project/{NAME}"),
    ("go", "https://pkg.go.dev/{NAME}"),
    ("mdn", "https://developer.mozilla.org/en-US/docs/{NAME}"),
    ("so", "https://stackoverflow.com/questions/{NAME}"),
    ("wp", "https://en.wikipedia.org/wiki/{NAME}"),
    ("wikt", "https://en.wiktionary.org/wiki/{NAME}"),
    ("arch", "https://wiki.archlinux.org/title/{NAME}"),
    ("nixos", "https://wiki.nixos.org/wiki/{NAME}"),
    ("gentoo", "https://wiki.gentoo.org/wiki/{NAME}"),
    ("debian", "https://wiki.debian.org/{NAME}"),
    ("freebsd", "https://man.freebsd.org/cgi/man.cgi?query={URL}"),
    ("man", "https://man.archlinux.org/man/{NAME}"),
    ("myco", "https://mycorrhiza.wiki/hypha/{NAME}"),
    ("c2", "https://wiki.c2.com/?{NAME}"),
    ("rfc", "https://www.rfc-editor.org/rfc/rfc{NAME}"),
    ("cve", "https://nvd.nist.gov/vuln/detail/{NAME}"),
    ("doi", "https://doi.org/{NAME}"),
    ("arxiv", "https://arxiv.org/abs/{NAME}"),
    ("isbn", "https://openlibrary.org/isbn/{NAME}"),
    ("yt", "https://www.youtube.com/watch?v={NAME}"),
    ("osm", "https://www.openstreetmap.org/search?query={URL}"),
    ("ddg", "https://duckduckgo.com/?q={URL}"),
    ("kagi", "https://kagi.com/search?q={URL}"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterwikiEntry {
    pub prefix: String,
    pub template: String,
    pub is_custom: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InterwikiTable {
    custom: BTreeMap<String, String>,
}

impl InterwikiTable {
    pub fn load(wiki: &Wiki) -> Self {
        let path = config_path(wiki);
        match fs::read_to_string(path) {
            Ok(raw) => Self {
                custom: parse_custom(&raw),
            },
            Err(_) => Self::default(),
        }
    }

    pub fn from_custom(custom: BTreeMap<String, String>) -> Self {
        Self { custom }
    }

    pub fn lookup(&self, prefix: &str) -> Option<&str> {
        let key = prefix.to_ascii_lowercase();
        if let Some(tpl) = self.custom.get(&key) {
            return Some(tpl.as_str());
        }
        BUILTIN_INTERWIKI
            .iter()
            .find(|(p, _)| *p == key)
            .map(|(_, tpl)| *tpl)
    }

    pub fn resolve(&self, prefix: &str, target: &str) -> Option<String> {
        let tpl = self.lookup(prefix)?;
        Some(expand_template(tpl, target))
    }

    pub fn all_entries(&self) -> Vec<InterwikiEntry> {
        let mut map: BTreeMap<String, (String, bool)> = BTreeMap::new();
        for &(p, tpl) in BUILTIN_INTERWIKI {
            map.insert(p.to_string(), (tpl.to_string(), false));
        }
        for (p, tpl) in &self.custom {
            map.insert(p.clone(), (tpl.clone(), true));
        }
        map.into_iter()
            .map(|(prefix, (template, is_custom))| InterwikiEntry {
                prefix,
                template,
                is_custom,
            })
            .collect()
    }

    pub fn custom_entries(&self) -> &BTreeMap<String, String> {
        &self.custom
    }

    pub fn has_custom(&self) -> bool {
        !self.custom.is_empty()
    }
}

pub fn split_interwiki(raw_target: &str) -> Option<(&str, &str)> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('>') {
        return None;
    }
    let gt = trimmed.find('>')?;
    let prefix = &trimmed[..gt];
    // URLs like `https://a>b` contain `:` before `>`.
    if prefix.contains(':') || !is_valid_prefix(prefix) {
        return None;
    }
    Some((prefix, trimmed[gt + 1..].trim()))
}

pub fn is_valid_prefix(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn is_safe_template(tpl: &str) -> bool {
    let t = tpl.trim();
    if t.is_empty() || t.chars().any(|c| c.is_control()) {
        return false;
    }
    t.starts_with("https://")
        || t.starts_with("http://")
        || t.starts_with("gemini://")
        || t.starts_with("gopher://")
        || t.starts_with("mailto:")
}

pub fn expand_template(tpl: &str, target: &str) -> String {
    let has_name = tpl.contains("{NAME}");
    let has_url = tpl.contains("{URL}");
    if !has_name && !has_url {
        return format!("{tpl}{target}");
    }
    let mut out = tpl.to_string();
    if has_name {
        out = out.replace("{NAME}", target);
    }
    if has_url {
        let encoded = utf8_percent_encode(target, NON_ALPHANUMERIC).to_string();
        out = out.replace("{URL}", &encoded);
    }
    out
}

fn config_path(wiki: &Wiki) -> PathBuf {
    wiki.root().join(INTERWIKI_FILENAME)
}

pub fn parse_custom(raw: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((p_raw, tpl_raw)) = trimmed.split_once('|') else {
            continue;
        };
        let prefix = p_raw.trim().to_ascii_lowercase();
        let tpl = tpl_raw.trim();
        if is_valid_prefix(&prefix) && is_safe_template(tpl) {
            out.insert(prefix, tpl.to_string());
        }
    }
    out
}

pub fn serialize_custom(custom: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (p, tpl) in custom {
        out.push_str(p);
        out.push_str(" | ");
        out.push_str(tpl);
        out.push('\n');
    }
    out
}

pub fn save_custom(wiki: &Wiki, custom: &BTreeMap<String, String>) -> io::Result<()> {
    let path = config_path(wiki);
    if custom.is_empty() {
        return remove_file_if_exists(&path);
    }
    let content = serialize_custom(custom);
    atomic_write_file(&path, content.as_bytes(), ".myco-interwiki-tmp", false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_builtin_prefixes_including_lobsters_and_gh() {
        let tbl = InterwikiTable::default();
        assert_eq!(
            tbl.resolve("gh", "rust-lang/rust").as_deref(),
            Some("https://github.com/rust-lang/rust")
        );
        assert_eq!(
            tbl.resolve("lobsters", "t/rust").as_deref(),
            Some("https://lobste.rs/t/rust")
        );
        assert_eq!(
            tbl.resolve("lob", "abc123").as_deref(),
            Some("https://lobste.rs/s/abc123")
        );
        assert_eq!(
            tbl.resolve("lobt", "rust").as_deref(),
            Some("https://lobste.rs/t/rust")
        );
        assert_eq!(
            tbl.resolve("wp", "Rust_(programming_language)").as_deref(),
            Some("https://en.wikipedia.org/wiki/Rust_(programming_language)")
        );
        assert_eq!(
            tbl.resolve("ddg", "rust wiki").as_deref(),
            Some("https://duckduckgo.com/?q=rust%20wiki")
        );
        assert!(tbl.resolve("nonexistent", "foo").is_none());
    }

    #[test]
    fn splits_interwiki_safely() {
        assert_eq!(split_interwiki("gh>a/b"), Some(("gh", "a/b")));
        assert_eq!(split_interwiki("lobsters>t/rust"), Some(("lobsters", "t/rust")));
        assert_eq!(split_interwiki(">escaped"), None);
        assert_eq!(split_interwiki("https://example.com/a>b"), None);
        assert_eq!(split_interwiki("/local/path"), None);
    }
}
