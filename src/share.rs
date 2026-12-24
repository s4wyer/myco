//! Share tokens are signed with an independent 256-bit key in `.myco-secret` (excluded
//! from git, `0600` on Unix) rather than `MYCO_PASSWORD` so read-only links cannot be used
//! to brute-force the admin password offline and survive password rotation.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use percent_encoding::percent_decode_str;

use crate::auth;
use crate::mycomarkup::{self, RefKind, html::has_url_scheme};
use crate::timeutil;
use crate::wiki::{
    Wiki, atomic_write_file, normalize_local_path, page_display_path, page_parent, page_url,
    remove_file_if_exists, validate_page_path,
};
use crate::wikilink::{self, WikiLinkTarget};

pub const SHARES_FILENAME: &str = ".myco-shares";
pub const SECRET_FILENAME: &str = ".myco-secret";

static SHARE_FILE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct ShareRecord {
    pub token: String,
    pub page: String,
    pub page_title: String,
    pub page_url: String,
    pub share_path: String,
    pub created_unix: u64,
    pub created_utc: String,
    pub created_rel: String,
    pub expires_unix: u64, // 0 = never
    pub expires_label: String,
}

#[derive(Debug, Clone)]
struct RawShare {
    id: String,
    page: String,
    created_unix: u64,
    expires_unix: u64,
}

fn shares_path(wiki: &Wiki) -> PathBuf {
    wiki.root().join(SHARES_FILENAME)
}

fn secret_path(wiki: &Wiki) -> PathBuf {
    wiki.root().join(SECRET_FILENAME)
}

fn read_secret_unlocked(wiki: &Wiki) -> Option<[u8; 32]> {
    let raw = fs::read_to_string(secret_path(wiki)).ok()?;
    auth::hex_decode_32(raw.trim())
}

fn load_or_init_secret_unlocked(wiki: &Wiki) -> io::Result<[u8; 32]> {
    if let Some(existing) = read_secret_unlocked(wiki) {
        return Ok(existing);
    }
    let mut key = [0u8; 32];
    auth::fill_random_bytes(&mut key);
    let hex = format!("{}\n", auth::hex_encode(&key));
    atomic_write_file(
        &secret_path(wiki),
        hex.as_bytes(),
        ".myco-secret-tmp",
        true,
    )?;
    Ok(key)
}

fn sign_share_token(secret: &[u8; 32], id: &str, page: &str, expires_unix: u64) -> String {
    let msg = format!("myco-share-v2:{id}:{page}:{expires_unix}");
    let mac = auth::hmac_sha256(secret, msg.as_bytes());
    format!("{id}.{}", auth::hex_encode(&mac[..16]))
}

fn verify_share_token(
    secret: &[u8; 32],
    token: &str,
    id: &str,
    page: &str,
    expires_unix: u64,
) -> bool {
    let expected = sign_share_token(secret, id, page, expires_unix);
    auth::ct_eq_str(token, &expected)
}

fn encode_page(page: &str) -> &str {
    if page.is_empty() { "/" } else { page }
}

fn decode_page(raw: &str) -> Option<String> {
    if raw == "/" {
        Some(String::new())
    } else {
        validate_page_path(raw).ok()
    }
}

fn load_raw(wiki: &Wiki) -> Vec<RawShare> {
    let Ok(content) = fs::read_to_string(shares_path(wiki)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split('|').map(str::trim);
        let Some(id) = parts.next() else { continue };
        let Some(page_raw) = parts.next() else {
            continue;
        };
        let Some(created_s) = parts.next() else {
            continue;
        };
        let Some(expires_s) = parts.next() else {
            continue;
        };
        if id.len() < 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Some(page) = decode_page(page_raw) else {
            continue;
        };
        let Ok(created_unix) = created_s.parse::<u64>() else {
            continue;
        };
        let Ok(expires_unix) = expires_s.parse::<u64>() else {
            continue;
        };
        out.push(RawShare {
            id: id.to_ascii_lowercase(),
            page,
            created_unix,
            expires_unix,
        });
    }
    out
}

fn save_raw_unlocked(wiki: &Wiki, items: &[RawShare]) -> io::Result<()> {
    let path = shares_path(wiki);
    if items.is_empty() {
        return remove_file_if_exists(&path);
    }
    let mut out = String::new();
    for item in items {
        out.push_str(&item.id);
        out.push_str(" | ");
        out.push_str(encode_page(&item.page));
        out.push_str(" | ");
        out.push_str(&item.created_unix.to_string());
        out.push_str(" | ");
        out.push_str(&item.expires_unix.to_string());
        out.push('\n');
    }
    atomic_write_file(&path, out.as_bytes(), ".myco-shares-tmp", true)
}

fn to_record(raw: &RawShare, secret: &[u8; 32], now: u64) -> ShareRecord {
    let token = sign_share_token(secret, &raw.id, &raw.page, raw.expires_unix);
    let expires_label = if raw.expires_unix == 0 {
        "Never".to_string()
    } else {
        timeutil::format_utc(raw.expires_unix)
    };
    ShareRecord {
        share_path: format!("/_/share/{token}"),
        token,
        page_title: page_display_path(&raw.page).to_string(),
        page_url: page_url(&raw.page),
        page: raw.page.clone(),
        created_unix: raw.created_unix,
        created_utc: timeutil::format_utc(raw.created_unix),
        created_rel: timeutil::format_relative(raw.created_unix, now),
        expires_unix: raw.expires_unix,
        expires_label,
    }
}

fn is_active(raw: &RawShare, now: u64) -> bool {
    raw.expires_unix == 0 || raw.expires_unix > now
}

pub fn create(wiki: &Wiki, page: &str, ttl_secs: Option<u64>) -> io::Result<ShareRecord> {
    let _guard = SHARE_FILE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let secret = load_or_init_secret_unlocked(wiki)?;
    let now = timeutil::now_unix();
    let expires_unix = ttl_secs.map_or(0, |d| now.saturating_add(d));
    let id = generate_random_hex_16();
    let mut items: Vec<RawShare> = load_raw(wiki)
        .into_iter()
        .filter(|r| is_active(r, now))
        .collect();
    let raw = RawShare {
        id,
        page: page.to_string(),
        created_unix: now,
        expires_unix,
    };
    let record = to_record(&raw, &secret, now);
    items.push(raw);
    save_raw_unlocked(wiki, &items)?;
    Ok(record)
}

pub fn list_active(wiki: &Wiki) -> Vec<ShareRecord> {
    let Some(secret) = read_secret_unlocked(wiki) else {
        return Vec::new();
    };
    let now = timeutil::now_unix();
    let mut out: Vec<ShareRecord> = load_raw(wiki)
        .into_iter()
        .filter(|r| is_active(r, now))
        .map(|r| to_record(&r, &secret, now))
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.created_unix));
    out
}

pub fn verify(wiki: &Wiki, token: &str) -> Option<ShareRecord> {
    let (id, _) = token.split_once('.')?;
    let secret = read_secret_unlocked(wiki)?;
    let now = timeutil::now_unix();
    for raw in load_raw(wiki) {
        if !is_active(&raw, now) {
            continue;
        }
        if auth::ct_eq_str(&raw.id, id)
            && verify_share_token(&secret, token, &raw.id, &raw.page, raw.expires_unix)
        {
            return Some(to_record(&raw, &secret, now));
        }
    }
    None
}

pub fn revoke(wiki: &Wiki, token_or_id: &str) -> io::Result<bool> {
    let _guard = SHARE_FILE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let id = token_or_id.split('.').next().unwrap_or(token_or_id);
    let now = timeutil::now_unix();
    let all = load_raw(wiki);
    let before = all.len();
    let kept: Vec<RawShare> = all
        .into_iter()
        .filter(|r| is_active(r, now) && r.id != id)
        .collect();
    let removed = kept.len() != before;
    if removed {
        save_raw_unlocked(wiki, &kept)?;
    }
    Ok(removed)
}

pub fn revoke_for_page(wiki: &Wiki, page: &str) -> io::Result<()> {
    revoke_for_page_tree(wiki, page, false)
}

pub fn revoke_for_page_tree(wiki: &Wiki, page: &str, include_children: bool) -> io::Result<()> {
    let _guard = SHARE_FILE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let now = timeutil::now_unix();
    let all = load_raw(wiki);
    let before = all.len();
    let child_prefix = if include_children && !page.is_empty() {
        Some(format!("{page}/"))
    } else {
        None
    };
    let kept: Vec<RawShare> = all
        .into_iter()
        .filter(|r| {
            if !is_active(r, now) {
                return false;
            }
            if r.page == page {
                return false;
            }
            if let Some(ref prefix) = child_prefix
                && r.page.starts_with(prefix)
            {
                return false;
            }
            true
        })
        .collect();
    if kept.len() != before {
        save_raw_unlocked(wiki, &kept)?;
    }
    Ok(())
}

/// Allowlist only assets referenced by the shared page (and transclusions) so a share token
/// cannot read unrelated private files.
pub fn allowed_assets_for_page(
    wiki: &Wiki,
    all_pages: &[String],
    page: &str,
) -> BTreeSet<String> {
    let mut allowed = BTreeSet::new();
    let mut visited = BTreeSet::new();
    collect_page_assets(wiki, all_pages, page, 0, &mut visited, &mut allowed);
    allowed
}

fn collect_page_assets(
    wiki: &Wiki,
    all_pages: &[String],
    page: &str,
    depth: usize,
    visited: &mut BTreeSet<String>,
    allowed: &mut BTreeSet<String>,
) {
    if depth > 5 || !visited.insert(page.to_string()) {
        return;
    }

    if let Some(rel) = wiki.find_page_media_rel(page) {
        allowed.insert(rel);
    }

    let Ok(Some(src)) = wiki.read_page(page) else {
        return;
    };
    let page_dir = page_parent(page);

    for r in mycomarkup::extract_refs(&src) {
        let target = r.target.trim();
        if target.is_empty() || has_url_scheme(target) || target.starts_with("/_/") {
            continue;
        }
        let insert_asset = |target_path: &str, allowed: &mut BTreeSet<String>| {
            if let Some(rel) = wiki
                .resolve_asset_rel(target_path)
                .or_else(|| wiki.find_page_media_rel(target_path))
            {
                allowed.insert(rel);
            }
        };

        match r.kind {
            RefKind::Transclusion => {
                let target_no_frag = target.split('#').next().unwrap_or(target);
                match wikilink::resolve(all_pages, page, target_no_frag) {
                    WikiLinkTarget::Resolved { path, .. } => {
                        collect_page_assets(wiki, all_pages, &path, depth + 1, visited, allowed);
                    }
                    WikiLinkTarget::Missing { target_path, .. } => {
                        insert_asset(&target_path, allowed);
                    }
                    WikiLinkTarget::Ambiguous { .. } => {}
                }
            }
            RefKind::ImgEntry | RefKind::InlineLink | RefKind::RocketLink => {
                let path_only = target.split(['?', '#']).next().unwrap_or("");
                let decoded = percent_decode_str(path_only).decode_utf8_lossy();
                let local_rel = normalize_local_path(page_dir, &decoded);
                if let Some(rel) = wiki.resolve_asset_rel(&local_rel) {
                    allowed.insert(rel);
                    continue;
                }
                match wikilink::resolve(all_pages, page, path_only) {
                    WikiLinkTarget::Resolved { path, .. } => {
                        if let Some(rel) = wiki.find_page_media_rel(&path) {
                            allowed.insert(rel);
                        }
                    }
                    WikiLinkTarget::Missing { target_path, .. } => {
                        insert_asset(&target_path, allowed);
                    }
                    WikiLinkTarget::Ambiguous { .. } => {}
                }
            }
        }
    }
}

fn generate_random_hex_16() -> String {
    let mut bytes = [0u8; 16];
    auth::fill_random_bytes(&mut bytes);
    auth::hex_encode(&bytes)
}
