use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::UNIX_EPOCH;

use axum::body::{Body, Bytes};
use axum::extract::Path;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::templates::{
    APP_JS_ASSET, APPLE_TOUCH_ICON_PNG, FAVICON_SVG, MANIFEST_WEBMANIFEST, STYLE_CSS_ASSET,
    StaticAsset, protocol_icon_svg,
};
use crate::wiki::content_type_for_path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContentEncoding {
    Identity,
    Gzip,
    Brotli,
}

fn negotiate_encoding(headers: &HeaderMap) -> ContentEncoding {
    let mut br_q: f32 = 0.0;
    let mut gzip_q: f32 = 0.0;

    for val in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(s) = val.to_str() else { continue };
        for part in s.split(',') {
            let mut segs = part.split(';');
            let Some(raw_name) = segs.next() else {
                continue;
            };
            let name = raw_name.trim();
            if name.is_empty() {
                continue;
            }
            let mut q: f32 = 1.0;
            let mut valid = true;
            for param in segs {
                let Some((k, v)) = param.split_once('=') else {
                    continue;
                };
                if k.trim().eq_ignore_ascii_case("q") {
                    match v.trim().parse::<f32>() {
                        Ok(parsed) if parsed.is_finite() && (0.0..=1.0).contains(&parsed) => {
                            q = parsed;
                        }
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
            }
            if !valid {
                continue;
            }
            if name.eq_ignore_ascii_case("br") {
                br_q = q;
            } else if name.eq_ignore_ascii_case("gzip") || name.eq_ignore_ascii_case("x-gzip") {
                gzip_q = gzip_q.max(q);
            }
        }
    }

    if br_q > 0.0 && br_q >= gzip_q {
        ContentEncoding::Brotli
    } else if gzip_q > 0.0 {
        ContentEncoding::Gzip
    } else {
        ContentEncoding::Identity
    }
}

fn serve_static_asset(
    headers: &HeaderMap,
    content_type: &'static str,
    asset: &StaticAsset,
) -> Response {
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));

    let body: &'static [u8] = match negotiate_encoding(headers) {
        ContentEncoding::Brotli => {
            resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
            asset.brotli
        }
        ContentEncoding::Gzip => {
            resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            asset.gzip
        }
        ContentEncoding::Identity => asset.raw,
    };

    (resp_headers, body).into_response()
}

pub async fn static_css(headers: HeaderMap) -> Response {
    serve_static_asset(&headers, "text/css; charset=utf-8", &STYLE_CSS_ASSET)
}

pub async fn static_js(headers: HeaderMap) -> Response {
    serve_static_asset(
        &headers,
        "application/javascript; charset=utf-8",
        &APP_JS_ASSET,
    )
}

pub async fn static_favicon() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        FAVICON_SVG,
    )
        .into_response()
}

pub async fn static_apple_touch_icon() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        APPLE_TOUCH_ICON_PNG,
    )
        .into_response()
}

pub async fn static_manifest() -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/manifest+json; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        MANIFEST_WEBMANIFEST,
    )
        .into_response()
}

pub async fn static_icon(Path(name): Path<String>) -> Response {
    match protocol_icon_svg(&name) {
        Some(svg) => (
            [
                (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            ],
            svg,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

struct FileBody {
    file: File,
    remaining: u64,
}

impl http_body::Body for FileBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let chunk_size = (32 * 1024).min(self.remaining as usize);
        let mut buf = vec![0u8; chunk_size];
        match self.file.read(&mut buf) {
            Ok(0) => {
                self.remaining = 0;
                Poll::Ready(None)
            }
            Ok(n) => {
                self.remaining = self.remaining.saturating_sub(n as u64);
                buf.truncate(n);
                Poll::Ready(Some(Ok(http_body::Frame::data(Bytes::from(buf)))))
            }
            Err(e) => Poll::Ready(Some(Err(e))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteRange {
    Satisfiable(u64, u64),
    Unsatisfiable,
    Ignore,
}

fn compute_etag(meta: &Metadata) -> String {
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("W/\"{nanos:x}-{:x}\"", meta.len())
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    fn norm(s: &str) -> &str {
        let t = s.trim();
        t.strip_prefix("W/")
            .or_else(|| t.strip_prefix("w/"))
            .unwrap_or(t)
    }
    let target = norm(etag);
    for val in headers.get_all(header::IF_NONE_MATCH) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for candidate in raw.split(',') {
            let trimmed = candidate.trim();
            if trimmed == "*" || norm(trimmed) == target {
                return true;
            }
        }
    }
    false
}

fn parse_single_range(range_header: &str, total_len: u64) -> ByteRange {
    let trimmed = range_header.trim();
    let Some((unit, spec)) = trimmed.split_once('=') else {
        return ByteRange::Ignore;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return ByteRange::Ignore;
    }
    let spec = spec.trim();
    // Multi-range requests fall back to full 200 OK per RFC 7233 §4.1.
    if spec.is_empty() || spec.contains(',') {
        return ByteRange::Ignore;
    }
    let Some((start_str, end_str)) = spec.split_once('-') else {
        return ByteRange::Ignore;
    };
    let start_str = start_str.trim();
    let end_str = end_str.trim();

    if start_str.is_empty() {
        let Ok(suffix) = end_str.parse::<u64>() else {
            return ByteRange::Ignore;
        };
        if suffix == 0 || total_len == 0 {
            return ByteRange::Unsatisfiable;
        }
        let start = total_len.saturating_sub(suffix);
        return ByteRange::Satisfiable(start, total_len - 1);
    }

    let Ok(start) = start_str.parse::<u64>() else {
        return ByteRange::Ignore;
    };
    if total_len == 0 || start >= total_len {
        return ByteRange::Unsatisfiable;
    }

    if end_str.is_empty() {
        return ByteRange::Satisfiable(start, total_len - 1);
    }

    let Ok(end) = end_str.parse::<u64>() else {
        return ByteRange::Ignore;
    };
    if end < start {
        return ByteRange::Ignore;
    }
    ByteRange::Satisfiable(start, end.min(total_len - 1))
}

pub(super) fn serve_file_stream(path: &std::path::Path, req_headers: &HeaderMap) -> Response {
    let Ok(mut file) = File::open(path) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    let meta = file.metadata().ok();
    let total_len = meta.as_ref().map(Metadata::len);
    let etag = meta.as_ref().map(compute_etag);

    if let Some(ref tag) = etag
        && if_none_match_matches(req_headers, tag)
    {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        let headers = resp.headers_mut();
        if let Ok(val) = HeaderValue::from_str(tag) {
            headers.insert(header::ETAG, val);
        }
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=300"),
        );
        headers.insert(
            header::HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        return resp;
    }

    let (content_type, inline) = content_type_for_path(path);
    let raw_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");

    // Build a strictly ASCII fallback filename so `HeaderValue::from_str` never fails
    // and `Content-Disposition: attachment` can never be silently dropped on non-ASCII names.
    let mut ascii_fallback = String::with_capacity(raw_name.len());
    for ch in raw_name.chars() {
        if ch.is_ascii() && !ch.is_ascii_control() && !matches!(ch, '"' | '\\' | ';') {
            ascii_fallback.push(ch);
        } else {
            ascii_fallback.push('_');
        }
    }
    let ascii_fallback = ascii_fallback.trim_matches('.').trim();
    let ascii_fallback = if ascii_fallback.is_empty() {
        "file"
    } else {
        ascii_fallback
    };

    let disp_kind = if inline { "inline" } else { "attachment" };
    let disposition = if raw_name == ascii_fallback {
        format!("{disp_kind}; filename=\"{ascii_fallback}\"")
    } else {
        let encoded = utf8_percent_encode(raw_name, NON_ALPHANUMERIC);
        format!("{disp_kind}; filename=\"{ascii_fallback}\"; filename*=UTF-8''{encoded}")
    };

    let range_decision = match (
        total_len,
        req_headers.get(header::RANGE).and_then(|v| v.to_str().ok()),
    ) {
        (Some(len), Some(raw_range)) => parse_single_range(raw_range, len),
        _ => ByteRange::Ignore,
    };

    if matches!(range_decision, ByteRange::Unsatisfiable)
        && let Some(len) = total_len
    {
        let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        let headers = resp.headers_mut();
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        if let Ok(val) = HeaderValue::from_str(&format!("bytes */{len}")) {
            headers.insert(header::CONTENT_RANGE, val);
        }
        return resp;
    }

    let (status, content_range, body_len) = match (total_len, range_decision) {
        (Some(len), ByteRange::Satisfiable(start, end)) => {
            if file.seek(SeekFrom::Start(start)).is_err() {
                return (StatusCode::INTERNAL_SERVER_ERROR, "Seek failed").into_response();
            }
            let slice_len = end - start + 1;
            (
                StatusCode::PARTIAL_CONTENT,
                Some(format!("bytes {start}-{end}/{len}")),
                slice_len,
            )
        }
        (Some(len), _) => (StatusCode::OK, None, len),
        (None, _) => (StatusCode::OK, None, u64::MAX),
    };

    let mut resp = Response::new(Body::new(FileBody {
        file,
        remaining: body_len,
    }));
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let disp_val = HeaderValue::from_str(&disposition)
        .unwrap_or_else(|_| HeaderValue::from_static(disp_kind));
    headers.insert(header::CONTENT_DISPOSITION, disp_val);
    if let Some(ref tag) = etag
        && let Ok(val) = HeaderValue::from_str(tag)
    {
        headers.insert(header::ETAG, val);
    }
    if let Some(ref cr) = content_range
        && let Ok(val) = HeaderValue::from_str(cr)
    {
        headers.insert(header::CONTENT_RANGE, val);
    }
    if total_len.is_some()
        && let Ok(val) = HeaderValue::from_str(&body_len.to_string())
    {
        headers.insert(header::CONTENT_LENGTH, val);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    let csp = if inline {
        "default-src 'none'; frame-ancestors 'self'"
    } else {
        "default-src 'none'; sandbox"
    };
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(csp),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_byte_ranges() {
        assert_eq!(
            parse_single_range("bytes=0-9", 100),
            ByteRange::Satisfiable(0, 9)
        );
        assert_eq!(
            parse_single_range("bytes=50-", 100),
            ByteRange::Satisfiable(50, 99)
        );
        assert_eq!(
            parse_single_range("bytes=-20", 100),
            ByteRange::Satisfiable(80, 99)
        );
        assert_eq!(
            parse_single_range("bytes=-500", 100),
            ByteRange::Satisfiable(0, 99)
        );
        assert_eq!(
            parse_single_range("bytes=50-999", 100),
            ByteRange::Satisfiable(50, 99)
        );
        assert_eq!(
            parse_single_range("bytes=100-110", 100),
            ByteRange::Unsatisfiable
        );
        assert_eq!(
            parse_single_range("bytes=-0", 100),
            ByteRange::Unsatisfiable
        );
        assert_eq!(parse_single_range("bytes=0-0", 0), ByteRange::Unsatisfiable);
        assert_eq!(parse_single_range("bytes=0-5, 10-15", 100), ByteRange::Ignore);
        assert_eq!(parse_single_range("items=0-5", 100), ByteRange::Ignore);
        assert_eq!(parse_single_range("bytes=10-5", 100), ByteRange::Ignore);
    }

    #[test]
    fn matches_if_none_match_weak_and_strong_etags() {
        let mut h = HeaderMap::new();
        h.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"other\", W/\"abc-10\""),
        );
        assert!(if_none_match_matches(&h, "W/\"abc-10\""));
        assert!(if_none_match_matches(&h, "\"abc-10\""));
        assert!(!if_none_match_matches(&h, "W/\"def-10\""));

        let mut star = HeaderMap::new();
        star.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(if_none_match_matches(&star, "W/\"anything\""));
    }
}
