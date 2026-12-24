use crate::text::{ends_with_ignore_case, eq_ignore_case};
use crate::wiki::{normalize_local_path, page_parent, page_url};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WikiLinkTarget {
    Resolved { url: String, path: String },
    Ambiguous {
        search_url: String,
        candidates: Vec<String>,
    },
    Missing { url: String, target_path: String },
}

pub fn resolve(all_pages: &[String], current_page: &str, raw_target: &str) -> WikiLinkTarget {
    let (raw_path, fragment) = match raw_target.split_once('#') {
        Some((p, f)) => (p.trim(), Some(f.trim())),
        None => (raw_target.trim(), None),
    };

    let raw_path = raw_path
        .strip_suffix(".myco")
        .or_else(|| raw_path.strip_suffix(".MYCO"))
        .unwrap_or(raw_path);

    let frag_suffix = match fragment {
        Some(f) if !f.is_empty() => format!("#{}", slugify_heading(f)),
        _ => String::new(),
    };

    if raw_path.is_empty() {
        return WikiLinkTarget::Resolved {
            url: format!("{}{}", page_url(current_page), frag_suffix),
            path: current_page.to_string(),
        };
    }

    if raw_path == "/" || raw_path.eq_ignore_ascii_case("index") {
        let exists = all_pages.iter().any(|p| p.is_empty());
        let url = format!("/{frag_suffix}");
        return if exists {
            WikiLinkTarget::Resolved {
                url,
                path: String::new(),
            }
        } else {
            WikiLinkTarget::Missing {
                url,
                target_path: String::new(),
            }
        };
    }

    let current_dir = page_parent(current_page);

    if raw_path.contains('/') {
        let is_root_anchored = raw_path.starts_with('/');
        let normalized = if raw_path.starts_with("./") || raw_path.starts_with("../") {
            normalize_local_path(current_dir, raw_path)
        } else {
            raw_path.trim_matches('/').to_string()
        };

        if let Some(found) = find_exact(all_pages, &normalized) {
            return WikiLinkTarget::Resolved {
                url: format!("{}{}", page_url(found), frag_suffix),
                path: found.to_string(),
            };
        }

        if !is_root_anchored && !current_dir.is_empty() {
            let rel_candidate = format!("{current_dir}/{normalized}");
            if let Some(found) = find_exact(all_pages, &rel_candidate) {
                return WikiLinkTarget::Resolved {
                    url: format!("{}{}", page_url(found), frag_suffix),
                    path: found.to_string(),
                };
            }
        }

        if !is_root_anchored {
            let suffix = format!("/{normalized}");
            let mut exact_suffix: Vec<&String> = all_pages
                .iter()
                .filter(|p| p.ends_with(&suffix))
                .collect();
            if exact_suffix.is_empty() {
                exact_suffix = all_pages
                    .iter()
                    .filter(|p| ends_with_ignore_case(p, &suffix))
                    .collect();
            }
            if exact_suffix.len() == 1 {
                let found = exact_suffix[0];
                return WikiLinkTarget::Resolved {
                    url: format!("{}{}", page_url(found), frag_suffix),
                    path: found.clone(),
                };
            } else if exact_suffix.len() > 1 {
                return WikiLinkTarget::Ambiguous {
                    search_url: format!("/_/search?q={}", encode_query(&normalized)),
                    candidates: exact_suffix.into_iter().cloned().collect(),
                };
            }
        }

        return WikiLinkTarget::Missing {
            url: format!("{}{}", page_url(&normalized), frag_suffix),
            target_path: normalized,
        };
    }

    let mut matches: Vec<&String> = all_pages
        .iter()
        .filter(|p| stem_of(p) == raw_path)
        .collect();
    if matches.is_empty() {
        matches = all_pages
            .iter()
            .filter(|p| eq_ignore_case(stem_of(p), raw_path))
            .collect();
    }

    match matches.len() {
        1 => {
            let found = matches[0];
            WikiLinkTarget::Resolved {
                url: format!("{}{}", page_url(found), frag_suffix),
                path: found.clone(),
            }
        }
        0 => {
            let target_path = if current_dir.is_empty() {
                raw_path.to_string()
            } else {
                format!("{current_dir}/{raw_path}")
            };
            WikiLinkTarget::Missing {
                url: format!("{}{}", page_url(&target_path), frag_suffix),
                target_path,
            }
        }
        _ => WikiLinkTarget::Ambiguous {
            search_url: format!("/_/search?q={}", encode_query(raw_path)),
            candidates: matches.into_iter().cloned().collect(),
        },
    }
}

fn find_exact<'a>(all_pages: &'a [String], target: &str) -> Option<&'a str> {
    if let Some(p) = all_pages.iter().find(|p| p.as_str() == target) {
        return Some(p.as_str());
    }
    all_pages
        .iter()
        .find(|p| eq_ignore_case(p, target))
        .map(|s| s.as_str())
}

fn stem_of(page: &str) -> &str {
    page.rsplit('/').next().unwrap_or(page)
}

fn encode_query(s: &str) -> String {
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

pub fn slugify_heading(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_dash = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            last_dash = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Vec<String> {
        vec![
            "".to_string(),
            "projects/wiki/ideas".to_string(),
            "work/notes".to_string(),
            "personal/notes".to_string(),
        ]
    }

    #[test]
    fn resolves_unique_shortest_path() {
        let r = resolve(&pages(), "", "ideas");
        assert_eq!(
            r,
            WikiLinkTarget::Resolved {
                url: "/projects/wiki/ideas".to_string(),
                path: "projects/wiki/ideas".to_string(),
            }
        );
    }

    #[test]
    fn flags_ambiguous_collision() {
        let r = resolve(&pages(), "", "notes");
        assert!(matches!(r, WikiLinkTarget::Ambiguous { .. }));
    }

    #[test]
    fn resolves_disambiguated_path_and_suffix() {
        assert_eq!(
            resolve(&pages(), "", "work/notes"),
            WikiLinkTarget::Resolved {
                url: "/work/notes".to_string(),
                path: "work/notes".to_string(),
            }
        );
        assert_eq!(
            resolve(&pages(), "", "wiki/ideas"),
            WikiLinkTarget::Resolved {
                url: "/projects/wiki/ideas".to_string(),
                path: "projects/wiki/ideas".to_string(),
            }
        );
    }

    #[test]
    fn missing_target_uses_current_directory() {
        assert_eq!(
            resolve(&pages(), "projects/wiki/ideas", "todo"),
            WikiLinkTarget::Missing {
                url: "/projects/wiki/todo".to_string(),
                target_path: "projects/wiki/todo".to_string(),
            }
        );
    }
}
