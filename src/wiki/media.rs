use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::text::cmp_ignore_case;
use crate::timeutil;

use super::path::{
    action_url, format_bytes, page_parent, page_title, page_url, sanitize_filename, sanitize_slug,
    split_stem_ext, validate_segment,
};
use super::{Wiki, WikiError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Audio,
    Video,
    Pdf,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Audio => "audio",
            MediaKind::Video => "video",
            MediaKind::Pdf => "pdf",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PageMedia {
    pub name: String,
    pub url: String,
    pub kind: &'static str,
    pub size_human: String,
}

#[derive(Debug, Clone)]
pub struct AttachmentEntry {
    pub name: String,
    pub rel_path: String,
    pub url: String,
    pub delete_url: String,
    pub size_human: String,
}

impl Wiki {
    pub fn resolve_asset(&self, raw_rel: &str) -> Option<PathBuf> {
        let trimmed = raw_rel.trim().trim_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        for (idx, seg) in trimmed.split('/').enumerate() {
            if validate_segment(seg, idx == 0).is_err() {
                return None;
            }
        }
        if trimmed.to_ascii_lowercase().ends_with(".myco") {
            return None;
        }
        let candidate = self.root.join(trimmed);
        // Fast 1-syscall exit on ENOENT or direct symlink before walking components / canonicalizing.
        if fs::symlink_metadata(&candidate)
            .map_or(true, |m| m.file_type().is_symlink() || !m.is_file())
        {
            return None;
        }
        if self.ensure_no_symlinks_under_root(trimmed).is_err() {
            return None;
        }

        let canonical = fs::canonicalize(&candidate).ok()?;
        if !canonical.starts_with(&self.root) || !canonical.is_file() {
            return None;
        }

        // Re-validate every canonical relative component to prevent symlink/alias disclosure
        // of dotfiles (`.git/config`, `.myco-shares`, `.myco-secret`) or `.myco` pages.
        let rel_canonical = canonical.strip_prefix(&self.root).ok()?;
        let mut has_any = false;
        for (idx, comp) in rel_canonical.components().enumerate() {
            let std::path::Component::Normal(os_seg) = comp else {
                return None;
            };
            let seg = os_seg.to_str()?;
            if validate_segment(seg, idx == 0).is_err() {
                return None;
            }
            has_any = true;
        }
        if !has_any {
            return None;
        }
        if canonical
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("myco"))
        {
            return None;
        }

        Some(canonical)
    }

    pub fn asset_rel_path(&self, canonical_path: &Path) -> Option<String> {
        canonical_path
            .strip_prefix(&self.root)
            .ok()
            .and_then(|p| p.to_str())
            .map(|s| s.replace('\\', "/"))
    }

    pub fn resolve_asset_rel(&self, raw_rel: &str) -> Option<String> {
        let canonical = self.resolve_asset(raw_rel)?;
        self.asset_rel_path(&canonical)
    }

    pub fn find_page_media(&self, page: &str) -> Option<PageMedia> {
        let dir = self.asset_dir_for_page(page);
        let stem = if page.is_empty() {
            "index"
        } else {
            page.rsplit('/').next().unwrap_or(page)
        };
        let parent_prefix = page_parent(page);
        let rd = fs::read_dir(&dir).ok()?;

        for entry in rd.flatten() {
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let Some((file_stem, ext)) = name.rsplit_once('.') else {
                continue;
            };
            if !file_stem.eq_ignore_ascii_case(stem) {
                continue;
            }
            let Some(kind) = media_kind_for_ext(ext) else {
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_file() {
                continue;
            }
            let size = entry.metadata().map_or(0, |m| m.len());
            let rel_path = if parent_prefix.is_empty() {
                name.to_string()
            } else {
                format!("{parent_prefix}/{name}")
            };
            return Some(PageMedia {
                url: page_url(&rel_path),
                name: name.to_string(),
                kind: kind.as_str(),
                size_human: format_bytes(size),
            });
        }
        None
    }

    pub fn find_page_media_rel(&self, page: &str) -> Option<String> {
        let media = self.find_page_media(page)?;
        let parent = page_parent(page);
        Some(if parent.is_empty() {
            media.name
        } else {
            format!("{parent}/{}", media.name)
        })
    }

    pub fn list_dir_non_myco_files(&self, dir: &Path) -> Vec<(String, u64)> {
        let Ok(rd) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut files = Vec::new();
        for entry in rd.flatten() {
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if name.starts_with('.') || name.to_ascii_lowercase().ends_with(".myco") {
                continue;
            }
            if entry.file_type().is_ok_and(|ft| ft.is_file()) {
                let size = entry.metadata().map_or(0, |m| m.len());
                files.push((name.to_string(), size));
            }
        }
        files
    }

    pub fn media_and_attachments_from_files(
        page: &str,
        files: &[(String, u64)],
    ) -> (Option<PageMedia>, Vec<AttachmentEntry>) {
        if files.is_empty() {
            return (None, Vec::new());
        }
        let stem = if page.is_empty() {
            "index"
        } else {
            page.rsplit('/').next().unwrap_or(page)
        };
        let parent_prefix = page_parent(page);
        let mut media = None;
        let mut attachments = Vec::with_capacity(files.len());
        for (name, size) in files {
            let rel_path = if parent_prefix.is_empty() {
                name.clone()
            } else {
                format!("{parent_prefix}/{name}")
            };
            let url = page_url(&rel_path);
            let size_human = format_bytes(*size);
            if media.is_none()
                && let Some((file_stem, ext)) = name.rsplit_once('.')
                && file_stem.eq_ignore_ascii_case(stem)
                && let Some(kind) = media_kind_for_ext(ext)
            {
                media = Some(PageMedia {
                    url: url.clone(),
                    name: name.clone(),
                    kind: kind.as_str(),
                    size_human: size_human.clone(),
                });
            }
            attachments.push(AttachmentEntry {
                delete_url: action_url("/_/delete-attachment", &rel_path),
                url,
                name: name.clone(),
                rel_path,
                size_human,
            });
        }
        attachments.sort_by(|a, b| cmp_ignore_case(&a.name, &b.name));
        (media, attachments)
    }

    pub fn delete_attachment(&self, raw_rel: &str) -> Result<Option<String>, WikiError> {
        let Some(canonical) = self.resolve_asset(raw_rel) else {
            return Ok(None);
        };
        let rel = self
            .asset_rel_path(&canonical)
            .unwrap_or_else(|| raw_rel.trim_matches('/').to_string());

        fs::remove_file(&canonical)?;
        if let Some(parent) = canonical.parent() {
            self.prune_empty_parents(parent);
        }
        Ok(Some(rel))
    }

    fn resolve_upload_target(
        &self,
        page: &str,
        original_name: Option<&str>,
        content_type: Option<&str>,
    ) -> Result<(PathBuf, String, String, bool), WikiError> {
        if let Some((parent_rel, _)) = page.rsplit_once('/') {
            self.ensure_no_symlinks_under_root(parent_rel)?;
        }
        let dir = self.asset_dir_for_page(page);
        fs::create_dir_all(&dir)?;
        let canonical_dir = fs::canonicalize(&dir)?;
        if !canonical_dir.starts_with(&self.root) {
            return Err(WikiError::InvalidPath("upload directory escapes wiki root"));
        }

        let (base_stem, ext, is_embed) =
            if let Some(raw_name) = original_name.filter(|s| !s.trim().is_empty()) {
                let leaf = raw_name.rsplit(['/', '\\']).next().unwrap_or("").trim();
                let clean = sanitize_filename(leaf);
                if clean.is_empty() {
                    return Err(WikiError::InvalidPath("invalid attachment filename"));
                }
                let (stem, ext) = split_stem_ext(&clean);
                if ext.eq_ignore_ascii_case("myco") {
                    return Err(WikiError::InvalidPath(
                        "cannot attach .myco files; create a wiki page instead",
                    ));
                }
                let embeddable = media_kind_for_ext(&ext).is_some()
                    || content_type.is_some_and(|ct| {
                        let l = ct.to_ascii_lowercase();
                        l.starts_with("image/")
                            || l.starts_with("audio/")
                            || l.starts_with("video/")
                            || l == "application/pdf"
                    });
                (stem, ext, embeddable)
            } else {
                let ext = ext_from_image_mime(content_type.unwrap_or("image/png"))
                    .ok_or(WikiError::InvalidPath("unsupported image content type"))?;
                let slug = sanitize_slug(page_title(page));
                let ts = timeutil::format_compact_utc(timeutil::now_unix());
                (format!("{slug}-{ts}"), ext.to_string(), true)
            };

        Ok((dir, base_stem, ext, is_embed))
    }

    fn candidate_upload_name(base_stem: &str, ext: &str, attempt: u32) -> String {
        match (attempt, ext.is_empty()) {
            (1, true) => base_stem.to_string(),
            (1, false) => format!("{base_stem}.{ext}"),
            (n, true) => format!("{base_stem}-{n}"),
            (n, false) => format!("{base_stem}-{n}.{ext}"),
        }
    }

    // Uses `create_new(true)` to eliminate TOCTOU overwrite races under concurrent uploads.
    pub fn create_upload_file(
        &self,
        page: &str,
        original_name: Option<&str>,
        content_type: Option<&str>,
    ) -> Result<(File, PathBuf, String, bool), WikiError> {
        let (dir, base_stem, ext, is_embed) =
            self.resolve_upload_target(page, original_name, content_type)?;

        let mut attempt = 1u32;
        loop {
            let candidate_name = Self::candidate_upload_name(&base_stem, &ext, attempt);
            let candidate_path = dir.join(&candidate_name);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate_path)
            {
                Ok(file) => return Ok((file, candidate_path, candidate_name, is_embed)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    attempt += 1;
                    if attempt > 10_000 {
                        return Err(WikiError::Io(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "too many filename collisions",
                        )));
                    }
                }
                Err(e) => return Err(WikiError::Io(e)),
            }
        }
    }
}

pub fn media_kind_for_ext(ext: &str) -> Option<MediaKind> {
    match ext.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "bmp" | "ico" => {
            Some(MediaKind::Image)
        }
        "mp3" | "ogg" | "wav" | "flac" | "m4a" | "opus" | "aac" => Some(MediaKind::Audio),
        "mp4" | "webm" | "ogv" | "mov" => Some(MediaKind::Video),
        "pdf" => Some(MediaKind::Pdf),
        _ => None,
    }
}

pub fn media_kind_for_url(url: &str) -> Option<MediaKind> {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    let (_, ext) = clean.rsplit_once('.')?;
    media_kind_for_ext(ext)
}

fn ext_from_image_mime(mime: &str) -> Option<&'static str> {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" => Some("png"),
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/svg+xml" => Some("svg"),
        "image/avif" => Some("avif"),
        "image/bmp" => Some("bmp"),
        _ => None,
    }
}

// HTML/JS are served as `text/plain` (and SVG non-inline) to prevent stored XSS on uploaded files.
pub fn content_type_for_path(path: &Path) -> (&'static str, bool) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => ("image/png", true),
        "jpg" | "jpeg" => ("image/jpeg", true),
        "gif" => ("image/gif", true),
        "webp" => ("image/webp", true),
        "avif" => ("image/avif", true),
        "bmp" => ("image/bmp", true),
        "ico" => ("image/x-icon", true),
        "svg" => ("image/svg+xml", false),
        "pdf" => ("application/pdf", true),
        "txt" | "log" | "csv" | "toml" | "yaml" | "yml" | "rs" | "py" | "sh" | "c" | "h" => {
            ("text/plain; charset=utf-8", true)
        }
        "html" | "htm" | "js" | "mjs" => ("text/plain; charset=utf-8", false),
        "json" => ("application/json; charset=utf-8", true),
        "mp4" => ("video/mp4", true),
        "webm" => ("video/webm", true),
        "ogv" => ("video/ogg", true),
        "mov" => ("video/quicktime", true),
        "mp3" => ("audio/mpeg", true),
        "ogg" => ("audio/ogg", true),
        "opus" => ("audio/opus", true),
        "wav" => ("audio/wav", true),
        "flac" => ("audio/flac", true),
        "m4a" => ("audio/mp4", true),
        "aac" => ("audio/aac", true),
        "zip" => ("application/zip", false),
        "gz" | "tgz" => ("application/gzip", false),
        "tar" => ("application/x-tar", false),
        "7z" => ("application/x-7z-compressed", false),
        _ => ("application/octet-stream", false),
    }
}
