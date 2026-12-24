use std::fs;
use std::io;
use std::path::PathBuf;

use crate::wiki::{
    Wiki, atomic_write_file, page_title, page_url, remove_file_if_exists, validate_page_path,
};

pub const TOPBAR_FILENAME: &str = ".myco-topbar";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopBarLink {
    pub label: String,
    pub url: String,
}

const BUILTIN_ROUTES: &[(&str, &str)] = &[
    ("Today", "/_/today"),
    ("Inbox", "/inbox"),
    ("Recent changes", "/_/recent"),
    ("All pages", "/_/all"),
    ("Categories", "/_/categories"),
    ("History", "/_/history"),
    ("Lint", "/_/lint"),
    ("Shared", "/_/shared"),
    ("Sync", "/_/sync"),
    ("Interwiki", "/_/interwiki"),
    ("Orphans", "/_/orphans"),
    ("Wanted", "/_/wanted"),
    ("Random", "/_/random"),
];

const DEFAULT_ROUTES: &[(&str, &str)] = &[
    ("Today", "/_/today"),
    ("Inbox", "/inbox"),
    ("Recent changes", "/_/recent"),
    ("All pages", "/_/all"),
    ("Categories", "/_/categories"),
    ("History", "/_/history"),
    ("Lint", "/_/lint"),
    ("Random", "/_/random"),
];

fn to_links(items: &[(&str, &str)]) -> Vec<TopBarLink> {
    items
        .iter()
        .map(|&(label, url)| TopBarLink {
            label: label.to_string(),
            url: url.to_string(),
        })
        .collect()
}

pub fn builtin_routes() -> Vec<TopBarLink> {
    to_links(BUILTIN_ROUTES)
}

pub fn default_links() -> Vec<TopBarLink> {
    to_links(DEFAULT_ROUTES)
}

fn config_path(wiki: &Wiki) -> PathBuf {
    wiki.root().join(TOPBAR_FILENAME)
}

pub fn load(wiki: &Wiki) -> Vec<TopBarLink> {
    let path = config_path(wiki);
    match fs::read_to_string(path) {
        Ok(raw) => parse(&raw),
        Err(_) => default_links(),
    }
}

pub fn has_custom_config(wiki: &Wiki) -> bool {
    config_path(wiki).is_file()
}

pub fn save(wiki: &Wiki, links: &[TopBarLink]) -> io::Result<()> {
    let path = config_path(wiki);
    let content = serialize(links);
    atomic_write_file(&path, content.as_bytes(), ".myco-topbar-tmp", false)
}

pub fn reset(wiki: &Wiki) -> io::Result<()> {
    remove_file_if_exists(&config_path(wiki))
}

pub fn parse(raw: &str) -> Vec<TopBarLink> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (label_raw, target_raw) = match trimmed.split_once('|') {
            Some((l, t)) => (l.trim(), t.trim()),
            None => ("", trimmed),
        };
        if let Some(link) = normalize_entry(label_raw, target_raw) {
            out.push(link);
        }
    }
    out
}

pub fn serialize(links: &[TopBarLink]) -> String {
    let mut out = String::new();
    for link in links {
        out.push_str(&link.label);
        out.push_str(" | ");
        out.push_str(&link.url);
        out.push('\n');
    }
    out
}

pub fn normalize_entry(label_raw: &str, target_raw: &str) -> Option<TopBarLink> {
    let target = target_raw.trim();
    if target.is_empty() || target.chars().any(|c| c.is_control()) {
        return None;
    }

    let (url, default_label) = if target.starts_with("/_/") {
        if target.starts_with("//") {
            return None;
        }
        let fallback = target
            .trim_start_matches("/_/")
            .split(['?', '/'])
            .next()
            .unwrap_or("Link");
        (target.to_string(), fallback.to_string())
    } else if target == "/" {
        ("/".to_string(), "Home".to_string())
    } else {
        let clean_target = target
            .strip_prefix("[[")
            .and_then(|s| s.strip_suffix("]]"))
            .unwrap_or(target);
        let page = validate_page_path(clean_target).ok()?;
        (page_url(&page), page_title(&page).to_string())
    };

    let label = if label_raw.trim().is_empty() {
        default_label
    } else {
        label_raw.trim().replace(['|', '\r', '\n'], "")
    };

    Some(TopBarLink { label, url })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_serializes_topbar_entries() {
        let raw = "# comment\nToday | /_/today\nprojects/wiki/ideas\nCustom | [[notes/todo]]\n";
        let links = parse(raw);
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].label, "Today");
        assert_eq!(links[0].url, "/_/today");
        assert_eq!(links[1].label, "ideas");
        assert_eq!(links[1].url, "/projects/wiki/ideas");
        assert_eq!(links[2].label, "Custom");
        assert_eq!(links[2].url, "/notes/todo");

        let serialized = serialize(&links);
        assert_eq!(parse(&serialized), links);
    }
}
