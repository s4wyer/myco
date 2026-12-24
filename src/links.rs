use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::Read;

use percent_encoding::percent_decode_str;

use crate::interwiki;
use crate::mycomarkup::{self, RefKind, html::has_url_scheme};
use crate::text::cmp_path_ignore_case;
use crate::wiki::{
    Wiki, media_kind_for_ext, normalize_local_path, page_display_path, page_parent, page_url,
};
use crate::wikilink::{self, WikiLinkTarget};

#[derive(Debug, Clone)]
pub struct Backlink {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct OrphanPage {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct WantedPage {
    pub target_path: String,
    pub url: String,
    pub sources: Vec<Backlink>,
}

#[derive(Debug, Clone)]
pub struct AmbiguousLink {
    pub raw_target: String,
    pub candidates: Vec<String>,
    pub source_title: String,
    pub source_url: String,
}

#[derive(Debug, Clone)]
pub struct BrokenAssetLink {
    pub raw_target: String,
    pub source_title: String,
    pub source_url: String,
}

pub(crate) struct GraphScanOptions<'a> {
    pub want_orphans: bool,
    pub want_wanted: bool,
    pub want_lint: bool,
    pub exclude_orphan: Option<&'a str>,
}

pub(crate) struct GraphScan {
    pub orphans: Vec<OrphanPage>,
    pub wanted: Vec<WantedPage>,
    pub ambiguous: Vec<AmbiguousLink>,
    pub broken_assets: Vec<BrokenAssetLink>,
    pub referenced_assets: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub struct BacklinkGraph {
    existing: Vec<Vec<u32>>,
    missing: HashMap<String, Vec<u32>>,
}

impl BacklinkGraph {
    pub fn build(wiki: &Wiki, all_pages: &[String]) -> Self {
        let mut existing = vec![Vec::new(); all_pages.len()];
        let mut missing: HashMap<String, Vec<u32>> = HashMap::new();
        let page_ids: HashMap<&str, usize> = all_pages
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_str(), i))
            .collect();
        let mut buf = Vec::with_capacity(16 * 1024);

        for (src_idx, page) in all_pages.iter().enumerate() {
            buf.clear();
            let Ok(mut file) = File::open(wiki.page_file(page)) else {
                continue;
            };
            if file.read_to_end(&mut buf).is_err() || !might_have_links(&buf) {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&buf) else {
                continue;
            };
            let src_id = src_idx as u32;
            for r in mycomarkup::extract_refs(text) {
                if is_non_wiki_target(&r.target) {
                    continue;
                }
                let clean = r.target.strip_prefix('>').unwrap_or(&r.target);
                match wikilink::resolve(all_pages, page, clean) {
                    WikiLinkTarget::Resolved { path, .. } if path != *page => {
                        if let Some(&dst_idx) = page_ids.get(path.as_str()) {
                            let list = &mut existing[dst_idx];
                            if list.last().copied() != Some(src_id) {
                                list.push(src_id);
                            }
                        }
                    }
                    WikiLinkTarget::Missing { target_path, .. } if target_path != *page => {
                        let list = missing.entry(target_path).or_default();
                        if list.last().copied() != Some(src_id) {
                            list.push(src_id);
                        }
                    }
                    _ => {}
                }
            }
        }

        Self { existing, missing }
    }

    pub fn backlinks_for(&self, all_pages: &[String], target_page: &str) -> Vec<Backlink> {
        let ids: &[u32] = match all_pages
            .binary_search_by(|p| cmp_path_ignore_case(p, target_page))
            .ok()
            .filter(|&i| all_pages[i] == target_page)
            .or_else(|| all_pages.iter().position(|p| p == target_page))
        {
            Some(idx) => self.existing.get(idx).map_or(&[], Vec::as_slice),
            None => self.missing.get(target_page).map_or(&[], Vec::as_slice),
        };
        ids.iter()
            .filter_map(|&i| all_pages.get(i as usize))
            .map(|page| Backlink {
                title: page_display_path(page).to_string(),
                url: page_url(page),
            })
            .collect()
    }
}

pub fn wanted_only(wiki: &Wiki, all_pages: &[String]) -> Vec<WantedPage> {
    scan_graph(
        wiki,
        all_pages,
        GraphScanOptions {
            want_orphans: false,
            want_wanted: true,
            want_lint: false,
            exclude_orphan: None,
        },
    )
    .wanted
}

/// Skips asset/media syscalls needed only for wanted pages.
pub fn orphans_only(wiki: &Wiki, all_pages: &[String]) -> Vec<OrphanPage> {
    scan_graph(
        wiki,
        all_pages,
        GraphScanOptions {
            want_orphans: true,
            want_wanted: false,
            want_lint: false,
            exclude_orphan: None,
        },
    )
    .orphans
}

pub(crate) fn scan_graph(
    wiki: &Wiki,
    all_pages: &[String],
    opts: GraphScanOptions<'_>,
) -> GraphScan {
    let mut incoming: BTreeSet<String> = BTreeSet::new();
    let mut wanted_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut ambiguous: Vec<AmbiguousLink> = Vec::new();
    let mut broken_assets: Vec<BrokenAssetLink> = Vec::new();
    let mut referenced_assets: BTreeSet<String> = BTreeSet::new();

    if opts.want_lint {
        // Pre-mark any stem-matching media file attached to an existing `.myco` page as used.
        for page in all_pages {
            if let Some(rel) = wiki.find_page_media_rel(page) {
                referenced_assets.insert(rel);
            }
        }
    }

    let mut buf = Vec::with_capacity(16 * 1024);

    for page in all_pages {
        buf.clear();
        let Ok(mut file) = File::open(wiki.page_file(page)) else {
            continue;
        };
        if file.read_to_end(&mut buf).is_err() {
            continue;
        }
        let has_candidate = if opts.want_lint {
            memchr::memchr3(b'[', b'=', b'{', &buf).is_some()
        } else {
            might_have_links(&buf)
        };
        if !has_candidate {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&buf) else {
            continue;
        };

        let source_title = if opts.want_lint {
            page_display_path(page).to_string()
        } else {
            String::new()
        };
        let source_url = if opts.want_lint {
            page_url(page)
        } else {
            String::new()
        };
        let page_dir = page_parent(page);
        let mut seen_missing: BTreeSet<String> = BTreeSet::new();

        for r in mycomarkup::extract_refs(text) {
            let raw_target = r.target.trim();
            if is_non_wiki_target(raw_target) {
                continue;
            }
            let target = raw_target.strip_prefix('>').unwrap_or(raw_target);

            if r.kind == RefKind::ImgEntry {
                if opts.want_lint {
                    check_img_ref(
                        wiki,
                        all_pages,
                        page,
                        page_dir,
                        &source_title,
                        &source_url,
                        target,
                        &mut incoming,
                        &mut referenced_assets,
                        &mut broken_assets,
                    );
                }
                continue;
            }

            match wikilink::resolve(all_pages, page, target) {
                WikiLinkTarget::Resolved { path, .. } => {
                    if opts.want_orphans && path != *page {
                        incoming.insert(path);
                    }
                }
                WikiLinkTarget::Missing { target_path, .. } => {
                    if !(opts.want_wanted || opts.want_lint) {
                        continue;
                    }
                    if let Some(rel_asset) = wiki.resolve_asset_rel(&target_path) {
                        if opts.want_lint {
                            referenced_assets.insert(rel_asset);
                        }
                    } else if let Some(rel) = wiki.find_page_media_rel(&target_path) {
                        if opts.want_lint {
                            referenced_assets.insert(rel);
                        }
                    } else if opts.want_lint && looks_like_asset_filename(&target_path) {
                        broken_assets.push(BrokenAssetLink {
                            raw_target: target.to_string(),
                            source_title: source_title.clone(),
                            source_url: source_url.clone(),
                        });
                    } else if seen_missing.insert(target_path.clone()) {
                        wanted_map
                            .entry(target_path)
                            .or_default()
                            .push(page.clone());
                    }
                }
                WikiLinkTarget::Ambiguous { candidates, .. } => {
                    if opts.want_orphans {
                        for c in &candidates {
                            if c != page {
                                incoming.insert(c.clone());
                            }
                        }
                    }
                    if opts.want_lint {
                        ambiguous.push(AmbiguousLink {
                            raw_target: target.to_string(),
                            candidates,
                            source_title: source_title.clone(),
                            source_url: source_url.clone(),
                        });
                    }
                }
            }
        }
    }

    let orphans = if opts.want_orphans {
        let mut list: Vec<OrphanPage> = all_pages
            .iter()
            .filter(|p| {
                !p.is_empty()
                    && opts.exclude_orphan != Some(p.as_str())
                    && !incoming.contains(p.as_str())
            })
            .map(|p| OrphanPage {
                title: p.clone(),
                url: page_url(p),
            })
            .collect();
        list.sort_by(|a, b| cmp_path_ignore_case(&a.title, &b.title));
        list
    } else {
        Vec::new()
    };

    let wanted = if opts.want_wanted || opts.want_lint {
        let mut list: Vec<WantedPage> = wanted_map
            .into_iter()
            .map(|(target_path, sources)| {
                let links = sources
                    .into_iter()
                    .map(|src| Backlink {
                        title: page_display_path(&src).to_string(),
                        url: page_url(&src),
                    })
                    .collect();
                WantedPage {
                    url: page_url(&target_path),
                    target_path,
                    sources: links,
                }
            })
            .collect();
        list.sort_by(|a, b| {
            b.sources
                .len()
                .cmp(&a.sources.len())
                .then_with(|| cmp_path_ignore_case(&a.target_path, &b.target_path))
        });
        list
    } else {
        Vec::new()
    };

    GraphScan {
        orphans,
        wanted,
        ambiguous,
        broken_assets,
        referenced_assets,
    }
}

#[allow(clippy::too_many_arguments)]
fn check_img_ref(
    wiki: &Wiki,
    all_pages: &[String],
    current_page: &str,
    page_dir: &str,
    source_title: &str,
    source_url: &str,
    raw_target: &str,
    incoming: &mut BTreeSet<String>,
    referenced_assets: &mut BTreeSet<String>,
    broken_assets: &mut Vec<BrokenAssetLink>,
) {
    let path_only = raw_target.split(['?', '#']).next().unwrap_or("");
    let decoded = percent_decode_str(path_only).decode_utf8_lossy();
    let rel = normalize_local_path(page_dir, &decoded);

    if let Some(canonical_rel) = wiki.resolve_asset_rel(&rel) {
        referenced_assets.insert(canonical_rel);
        return;
    }

    match wikilink::resolve(all_pages, current_page, raw_target) {
        WikiLinkTarget::Resolved { path, .. } => {
            if path != current_page {
                incoming.insert(path.clone());
            }
            if let Some(mrel) = wiki.find_page_media_rel(&path) {
                referenced_assets.insert(mrel);
            }
        }
        WikiLinkTarget::Missing { target_path, .. } => {
            if let Some(canonical_rel) = wiki.resolve_asset_rel(&target_path) {
                referenced_assets.insert(canonical_rel);
            } else if let Some(mrel) = wiki.find_page_media_rel(&target_path) {
                referenced_assets.insert(mrel);
            } else {
                broken_assets.push(BrokenAssetLink {
                    raw_target: raw_target.to_string(),
                    source_title: source_title.to_string(),
                    source_url: source_url.to_string(),
                });
            }
        }
        WikiLinkTarget::Ambiguous { .. } => {
            broken_assets.push(BrokenAssetLink {
                raw_target: raw_target.to_string(),
                source_title: source_title.to_string(),
                source_url: source_url.to_string(),
            });
        }
    }
}

fn looks_like_asset_filename(path: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    let Some((_, ext)) = leaf.rsplit_once('.') else {
        return false;
    };
    media_kind_for_ext(ext).is_some()
        || matches!(
            ext.to_ascii_lowercase().as_str(),
            "zip" | "gz" | "tar" | "7z"
        )
}

fn might_have_links(bytes: &[u8]) -> bool {
    memchr::memchr2(b'[', b'=', bytes).is_some()
}

fn is_non_wiki_target(target: &str) -> bool {
    target.is_empty()
        || target.starts_with('#')
        || target.starts_with("//")
        || has_url_scheme(target)
        || interwiki::split_interwiki(target).is_some()
        || target.starts_with("/_/")
}

pub fn rewrite_moved_links(
    wiki: &Wiki,
    old_pages: &[String],
    new_pages: &[String],
    from: &str,
    to: &str,
    moved_children: bool,
) -> usize {
    let mut updated_files = 0usize;
    let mut buf = Vec::with_capacity(16 * 1024);

    for new_page in new_pages {
        buf.clear();
        let disk_path = wiki.page_file(new_page);
        let Ok(mut file) = File::open(&disk_path) else {
            continue;
        };
        if file.read_to_end(&mut buf).is_err() {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&buf) else {
            continue;
        };

        let old_referrer = map_new_to_old(new_page, from, to, moved_children);
        if let Some(rewritten) = rewrite_mycomarkup_links(
            text,
            old_pages,
            new_pages,
            &old_referrer,
            new_page,
            from,
            to,
            moved_children,
        ) && wiki.write_page(new_page, &rewritten).is_ok()
        {
            updated_files += 1;
        }
    }

    updated_files
}

fn map_old_to_new(path: &str, from: &str, to: &str, moved_children: bool) -> Option<String> {
    if path == from {
        return Some(to.to_string());
    }
    if moved_children
        && let Some(rest) = path.strip_prefix(&format!("{from}/"))
    {
        return Some(format!("{to}/{rest}"));
    }
    None
}

fn map_new_to_old(path: &str, from: &str, to: &str, moved_children: bool) -> String {
    if path == to {
        return from.to_string();
    }
    if moved_children
        && let Some(rest) = path.strip_prefix(&format!("{to}/"))
    {
        return format!("{from}/{rest}");
    }
    path.to_string()
}

#[allow(clippy::too_many_arguments)]
fn rewrite_mycomarkup_links(
    src: &str,
    old_pages: &[String],
    new_pages: &[String],
    old_referrer: &str,
    new_referrer: &str,
    from: &str,
    to: &str,
    moved_children: bool,
) -> Option<String> {
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    for r in mycomarkup::extract_refs(src) {
        if is_non_wiki_target(&r.target) {
            continue;
        }
        let (path_part, frag_opt) = match r.target.split_once('#') {
            Some((p, f)) => (p.trim(), Some(f)),
            None => (r.target.trim(), None),
        };
        if path_part.is_empty() {
            continue;
        }

        let WikiLinkTarget::Resolved {
            path: resolved_old, ..
        } = wikilink::resolve(old_pages, old_referrer, path_part)
        else {
            continue;
        };

        let Some(new_target) = map_old_to_new(&resolved_old, from, to, moved_children) else {
            continue;
        };

        let was_bare = !path_part.contains('/');
        let new_stem = new_target.rsplit('/').next().unwrap_or(&new_target);
        let chosen_path = if was_bare
            && matches!(
                wikilink::resolve(new_pages, new_referrer, new_stem),
                WikiLinkTarget::Resolved { ref path, .. } if path == &new_target
            ) {
            new_stem.to_string()
        } else {
            new_target
        };

        let replacement = match frag_opt {
            Some(frag) => format!("{chosen_path}#{frag}"),
            None => chosen_path,
        };

        if replacement != src[r.target_span.clone()] {
            edits.push((r.target_span.start, r.target_span.end, replacement));
        }
    }

    if edits.is_empty() {
        return None;
    }

    edits.sort_by_key(|(s, _, _)| *s);
    let mut out = String::with_capacity(src.len() + 32);
    let mut cursor = 0usize;
    for (start, end, repl) in edits {
        if start < cursor {
            continue;
        }
        out.push_str(&src[cursor..start]);
        out.push_str(&repl);
        cursor = end;
    }
    out.push_str(&src[cursor..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_moved_links_and_preserves_code_and_shortest_path() {
        let old_pages = vec![
            "".to_string(),
            "projects/wiki/ideas".to_string(),
            "projects/wiki/ideas/sub".to_string(),
        ];
        let new_pages = vec![
            "".to_string(),
            "archive/concepts".to_string(),
            "archive/concepts/sub".to_string(),
        ];
        let src = concat!(
            "Bare [[ideas]], qualified [[projects/wiki/ideas#plan|The Plan]], ",
            "child [[projects/wiki/ideas/sub]], and code `[[projects/wiki/ideas]]`.\n\n",
            "=> projects/wiki/ideas | Rocket\n",
            "<= projects/wiki/ideas | full\n"
        );
        let out = rewrite_mycomarkup_links(
            src,
            &old_pages,
            &new_pages,
            "",
            "",
            "projects/wiki/ideas",
            "archive/concepts",
            true,
        )
        .expect("should rewrite");

        assert_eq!(
            out,
            concat!(
                "Bare [[concepts]], qualified [[archive/concepts#plan|The Plan]], ",
                "child [[archive/concepts/sub]], and code `[[projects/wiki/ideas]]`.\n\n",
                "=> archive/concepts | Rocket\n",
                "<= archive/concepts | full\n"
            )
        );
    }

    #[test]
    fn keeps_bare_link_when_moved_with_same_unique_stem() {
        let old_pages = vec!["".to_string(), "projects/ideas".to_string()];
        let new_pages = vec!["".to_string(), "archive/ideas".to_string()];
        let src = "Keep [[ideas]] short, update [[projects/ideas]].";
        let out = rewrite_mycomarkup_links(
            src,
            &old_pages,
            &new_pages,
            "",
            "",
            "projects/ideas",
            "archive/ideas",
            true,
        )
        .expect("should rewrite qualified link");
        assert_eq!(out, "Keep [[ideas]] short, update [[archive/ideas]].");
    }
}
