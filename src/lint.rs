use std::fs;
use std::path::Path;

pub use crate::links::{AmbiguousLink, BrokenAssetLink};
use crate::links::{GraphScanOptions, OrphanPage, WantedPage, scan_graph};
use crate::text::cmp_ignore_case;
use crate::wiki::{Wiki, action_url, format_bytes, page_url};

#[derive(Debug, Clone)]
pub struct UnusedAttachment {
    pub rel_path: String,
    pub url: String,
    pub delete_url: String,
    pub size_bytes: u64,
    pub size_human: String,
}

#[derive(Debug, Clone)]
pub struct LintReport {
    pub broken_wikilinks: Vec<WantedPage>,
    pub ambiguous_wikilinks: Vec<AmbiguousLink>,
    pub broken_assets: Vec<BrokenAssetLink>,
    pub orphans: Vec<OrphanPage>,
    pub unused_attachments: Vec<UnusedAttachment>,
    pub unused_total_human: String,
    pub total_issues: usize,
}

pub fn scan(wiki: &Wiki, all_pages: &[String], inbox_page: &str) -> LintReport {
    let graph = scan_graph(
        wiki,
        all_pages,
        GraphScanOptions {
            want_orphans: true,
            want_wanted: true,
            want_lint: true,
            exclude_orphan: Some(inbox_page),
        },
    );

    let mut all_assets: Vec<(String, u64)> = Vec::new();
    let mut prefix = String::new();
    walk_assets(wiki.root(), &mut prefix, &mut all_assets);

    let mut unused_attachments: Vec<UnusedAttachment> = all_assets
        .into_iter()
        .filter(|(rel, _)| !graph.referenced_assets.contains(rel))
        .map(|(rel_path, size_bytes)| UnusedAttachment {
            url: page_url(&rel_path),
            delete_url: action_url("/_/delete-attachment", &rel_path),
            rel_path,
            size_bytes,
            size_human: format_bytes(size_bytes),
        })
        .collect();
    unused_attachments.sort_by(|a, b| cmp_ignore_case(&a.rel_path, &b.rel_path));

    let unused_total_bytes: u64 = unused_attachments.iter().map(|a| a.size_bytes).sum();
    let total_issues = graph.wanted.len()
        + graph.ambiguous.len()
        + graph.broken_assets.len()
        + graph.orphans.len()
        + unused_attachments.len();

    LintReport {
        broken_wikilinks: graph.wanted,
        ambiguous_wikilinks: graph.ambiguous,
        broken_assets: graph.broken_assets,
        orphans: graph.orphans,
        unused_attachments,
        unused_total_human: format_bytes(unused_total_bytes),
        total_issues,
    }
}

fn walk_assets(dir: &Path, prefix: &mut String, out: &mut Vec<(String, u64)>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if prefix.is_empty() && name == "_" {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            let prev_len = prefix.len();
            if prev_len > 0 {
                prefix.push('/');
            }
            prefix.push_str(name);
            walk_assets(&entry.path(), prefix, out);
            prefix.truncate(prev_len);
        } else if ft.is_file() && !name.to_ascii_lowercase().ends_with(".myco") {
            let size = entry.metadata().map_or(0, |m| m.len());
            let rel = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            out.push((rel, size));
        }
    }
}
