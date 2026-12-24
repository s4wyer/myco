mod crypto;
mod middleware;
mod ratelimit;

use axum::http::{HeaderMap, header};

use crate::timeutil;

pub use crypto::fill_random_bytes;
pub(crate) use crypto::{
    ct_eq, ct_eq_str, hex_decode_32, hex_encode, hmac_sha256, pbkdf2_hmac_sha256, sha256,
};
pub use middleware::{
    client_ip_from_connect_info, is_same_origin_request, require_auth, sanitize_next,
};
pub use ratelimit::RateLimiter;

pub const COOKIE_NAME: &str = "myco_auth";
pub const COOKIE_MAX_AGE_SECS: u64 = 90 * 24 * 60 * 60;

#[cfg(not(debug_assertions))]
const PBKDF2_ITERS: u32 = 100_000;
#[cfg(debug_assertions)]
const PBKDF2_ITERS: u32 = 10_000;

#[derive(Clone)]
pub struct AuthConfig {
    enabled: bool,
    password_salt: [u8; 16],
    password_hash: [u8; 32],
    signing_key: [u8; 32],
    force_secure_cookie: bool,
    inbox_token_hash: Option<[u8; 32]>,
    login_limiter: RateLimiter,
    inbox_limiter: RateLimiter,
}

impl AuthConfig {
    pub fn new(password: Option<String>, force_secure_cookie: bool) -> Self {
        let login_limiter = RateLimiter::new(10.0, 1.0 / 15.0, 30.0, 1.0 / 5.0);
        let inbox_limiter = RateLimiter::new(10.0, 1.0 / 15.0, 30.0, 1.0 / 5.0);

        match password.filter(|p| !p.is_empty()) {
            Some(pass) => {
                let mut password_salt = [0u8; 16];
                fill_random_bytes(&mut password_salt);
                let password_hash =
                    pbkdf2_hmac_sha256(pass.as_bytes(), &password_salt, PBKDF2_ITERS);
                let signing_key = pbkdf2_hmac_sha256(
                    pass.as_bytes(),
                    b"myco-cookie-v2-signing-key",
                    PBKDF2_ITERS,
                );
                Self {
                    enabled: true,
                    password_salt,
                    password_hash,
                    signing_key,
                    force_secure_cookie,
                    inbox_token_hash: None,
                    login_limiter,
                    inbox_limiter,
                }
            }
            None => Self {
                enabled: false,
                password_salt: [0u8; 16],
                password_hash: [0u8; 32],
                signing_key: [0u8; 32],
                force_secure_cookie,
                inbox_token_hash: None,
                login_limiter,
                inbox_limiter,
            },
        }
    }

    pub fn with_inbox_token(mut self, token: Option<String>) -> Self {
        self.inbox_token_hash = token
            .filter(|t| !t.is_empty())
            .map(|t| sha256(t.as_bytes()));
        self
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn has_inbox_token(&self) -> bool {
        self.inbox_token_hash.is_some()
    }

    pub fn login_limiter(&self) -> &RateLimiter {
        &self.login_limiter
    }

    pub fn inbox_limiter(&self) -> &RateLimiter {
        &self.inbox_limiter
    }

    pub fn verify_inbox_bearer(&self, headers: &HeaderMap) -> bool {
        let Some(expected) = self.inbox_token_hash else {
            return false;
        };
        let candidate = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| {
                let trimmed = v.trim();
                let (scheme, tok) = trimmed.split_once(' ')?;
                scheme
                    .eq_ignore_ascii_case("bearer")
                    .then_some(tok.trim())
            })
            .or_else(|| {
                headers
                    .get("x-inbox-token")
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
            });

        candidate.is_some_and(|tok| !tok.is_empty() && ct_eq(&sha256(tok.as_bytes()), &expected))
    }

    pub fn verify_password(&self, candidate: &str) -> bool {
        if !self.enabled {
            return true;
        }
        let candidate_hash =
            pbkdf2_hmac_sha256(candidate.as_bytes(), &self.password_salt, PBKDF2_ITERS);
        ct_eq(&candidate_hash, &self.password_hash)
    }

    pub fn issue_token(&self) -> String {
        let expiry = timeutil::now_unix().saturating_add(COOKIE_MAX_AGE_SECS);
        let payload = expiry.to_string();
        let mac = hmac_sha256(&self.signing_key, payload.as_bytes());
        format!("{payload}.{}", hex_encode(&mac))
    }

    pub fn verify_token(&self, token: &str) -> bool {
        if !self.enabled {
            return true;
        }
        let Some((expiry_str, mac_hex)) = token.split_once('.') else {
            return false;
        };
        let Ok(expiry) = expiry_str.parse::<u64>() else {
            return false;
        };
        if expiry <= timeutil::now_unix() {
            return false;
        }
        let Some(provided_mac) = hex_decode_32(mac_hex) else {
            return false;
        };
        let expected_mac = hmac_sha256(&self.signing_key, expiry_str.as_bytes());
        ct_eq(&provided_mac, &expected_mac)
    }

    pub fn is_authenticated(&self, headers: &HeaderMap) -> bool {
        if !self.enabled {
            return true;
        }
        middleware::extract_cookie(headers, COOKIE_NAME).is_some_and(|tok| self.verify_token(tok))
    }

    pub fn set_cookie_header(&self, req_headers: &HeaderMap, token: &str) -> String {
        let secure = if self.use_secure_flag(req_headers) {
            "; Secure"
        } else {
            ""
        };
        format!(
            "{COOKIE_NAME}={token}; Path=/; Max-Age={COOKIE_MAX_AGE_SECS}; HttpOnly; SameSite=Lax{secure}"
        )
    }

    pub fn clear_cookie_header(&self, req_headers: &HeaderMap) -> String {
        let secure = if self.use_secure_flag(req_headers) {
            "; Secure"
        } else {
            ""
        };
        format!("{COOKIE_NAME}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{secure}")
    }

    fn use_secure_flag(&self, req_headers: &HeaderMap) -> bool {
        if self.force_secure_cookie {
            return true;
        }
        req_headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("https"))
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use super::*;

    #[test]
    fn password_and_token_roundtrip() {
        let auth = AuthConfig::new(Some("hunter2".to_string()), false);
        assert!(auth.verify_password("hunter2"));
        assert!(!auth.verify_password("wrong"));

        let tok = auth.issue_token();
        assert!(auth.verify_token(&tok));
        assert!(!auth.verify_token(
            "0.0000000000000000000000000000000000000000000000000000000000000000"
        ));

        let rotated = AuthConfig::new(Some("newpass".to_string()), false);
        assert!(!rotated.verify_token(&tok));
    }

    #[test]
    fn csrf_blocks_cross_site_and_allows_same_origin_or_cli() {
        assert!(is_same_origin_request(&HeaderMap::new()));

        let mut h = HeaderMap::new();
        h.insert("sec-fetch-site", "same-origin".parse().unwrap());
        h.insert(header::HOST, "127.0.0.1:3000".parse().unwrap());
        h.insert(header::ORIGIN, "http://127.0.0.1:3000".parse().unwrap());
        assert!(is_same_origin_request(&h));

        let mut cross = HeaderMap::new();
        cross.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(!is_same_origin_request(&cross));

        let mut bad_origin = HeaderMap::new();
        bad_origin.insert(header::HOST, "127.0.0.1:3000".parse().unwrap());
        bad_origin.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!is_same_origin_request(&bad_origin));
    }

    #[test]
    fn sanitize_next_blocks_open_redirects_and_non_ascii() {
        assert_eq!(sanitize_next("/projects/wiki"), "/projects/wiki");
        assert_eq!(
            sanitize_next("/projects/caf%C3%A9?a=1"),
            "/projects/caf%C3%A9?a=1"
        );
        assert_eq!(sanitize_next("//evil.example"), "/");
        assert_eq!(sanitize_next("/\\evil.example"), "/");
        assert_eq!(sanitize_next("/foo\\bar"), "/");
        assert_eq!(sanitize_next("/café"), "/");
        assert_eq!(sanitize_next("https://evil.example"), "/");
    }

    #[test]
    fn rate_limiter_enforces_per_ip_and_global_buckets() {
        let rl = RateLimiter::new(2.0, 0.01, 4.0, 0.01);
        let ip1: IpAddr = "192.0.2.1".parse().unwrap();
        let ip2: IpAddr = "192.0.2.2".parse().unwrap();
        let ip3: IpAddr = "192.0.2.3".parse().unwrap();

        assert!(rl.check(ip1).is_ok());
        rl.record_failure(ip1);
        assert!(rl.check(ip1).is_ok());
        rl.record_failure(ip1);
        assert!(rl.check(ip1).is_err());
        assert!(rl.check(ip2).is_ok());

        rl.record_failure(ip2);
        rl.record_failure(ip2);
        assert!(rl.check(ip3).is_err());
    }
}
