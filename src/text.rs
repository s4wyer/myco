use std::cmp::Ordering;

#[inline]
pub fn cmp_ignore_case(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (&ba, &bb) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
            let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
        return a.len().cmp(&b.len()).then_with(|| a.cmp(b));
    }

    let mut ia = a.chars().flat_map(char::to_lowercase);
    let mut ib = b.chars().flat_map(char::to_lowercase);
    loop {
        match (ia.next(), ib.next()) {
            (Some(ca), Some(cb)) => {
                let ord = ca.cmp(&cb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

/// Case-insensitive path comparison, segment by segment (`foo` and `foo/bar` stay adjacent
/// even when `foo-2` exists, enabling zero-allocation contiguous tree rendering).
#[inline]
pub fn cmp_path_ignore_case(a: &str, b: &str) -> Ordering {
    let mut sa = a.split('/');
    let mut sb = b.split('/');
    loop {
        match (sa.next(), sb.next()) {
            (Some(pa), Some(pb)) => {
                let ord = cmp_ignore_case(pa, pb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

#[inline]
pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(b);
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

#[inline]
pub fn ends_with_ignore_case(haystack: &str, suffix: &str) -> bool {
    if haystack.is_ascii() && suffix.is_ascii() {
        let hb = haystack.as_bytes();
        let sb = suffix.as_bytes();
        return hb.len() >= sb.len() && hb[hb.len() - sb.len()..].eq_ignore_ascii_case(sb);
    }
    haystack.to_lowercase().ends_with(&suffix.to_lowercase())
}

pub enum Needle {
    Ascii {
        lower: Vec<u8>,
        first_lo: u8,
        first_hi: u8,
    },
    Unicode(String),
}

impl Needle {
    pub fn new(query: &str) -> Self {
        if query.is_ascii() {
            let lower: Vec<u8> = query.bytes().map(|b| b.to_ascii_lowercase()).collect();
            let first_lo = lower.first().copied().unwrap_or(0);
            let first_hi = first_lo.to_ascii_uppercase();
            Self::Ascii {
                lower,
                first_lo,
                first_hi,
            }
        } else {
            Self::Unicode(query.to_lowercase())
        }
    }

    #[inline]
    pub fn find_in_bytes(&self, haystack: &[u8]) -> Option<usize> {
        match self {
            Needle::Ascii {
                lower,
                first_lo,
                first_hi,
            } => {
                let nlen = lower.len();
                if nlen == 0 {
                    return Some(0);
                }
                if haystack.len() < nlen {
                    return None;
                }
                let lo = *first_lo;
                let hi = *first_hi;
                let limit = haystack.len() - nlen;
                let mut i = 0;
                while i <= limit {
                    let slice = &haystack[i..=limit];
                    let rel = if lo == hi {
                        memchr::memchr(lo, slice)
                    } else {
                        memchr::memchr2(lo, hi, slice)
                    }?;
                    let pos = i + rel;
                    if nlen == 1 || haystack[pos..pos + nlen].eq_ignore_ascii_case(lower) {
                        return Some(pos);
                    }
                    i = pos + 1;
                }
                None
            }
            Needle::Unicode(q_lower) => {
                let text = std::str::from_utf8(haystack).ok()?;
                text.to_lowercase().find(q_lower.as_str())
            }
        }
    }

    #[inline]
    pub fn matches_str(&self, s: &str) -> bool {
        self.find_in_bytes(s.as_bytes()).is_some()
    }
}

pub fn push_escaped_html(out: &mut String, s: &str) {
    let bytes = s.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(esc);
        last = i + 1;
    }
    out.push_str(&s[last..]);
}

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_escaped_html(&mut out, s);
    out
}

pub fn push_escaped_attr(out: &mut String, s: &str) {
    let bytes = s.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'"' => "&quot;",
            b'\'' => "&#x27;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(esc);
        last = i + 1;
    }
    out.push_str(&s[last..]);
}

pub fn escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_escaped_attr(&mut out, s);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_needle_finds_mixed_case() {
        let n = Needle::new("WikiLink");
        assert_eq!(n.find_in_bytes(b"hello wikilink world"), Some(6));
        assert_eq!(n.find_in_bytes(b"WIKILINK"), Some(0));
        assert_eq!(n.find_in_bytes(b"nothing here"), None);
    }

    #[test]
    fn cmp_ignore_case_orders_without_alloc() {
        assert_eq!(cmp_ignore_case("alpha", "Beta"), Ordering::Less);
        assert_eq!(cmp_ignore_case("Beta", "alpha"), Ordering::Greater);
        assert!(eq_ignore_case("Ideas", "ideas"));
        assert!(ends_with_ignore_case("projects/Wiki/Ideas", "/wiki/ideas"));
    }

    #[test]
    fn html_and_attr_escaping_preserve_safe_text_and_escape_metachars() {
        assert_eq!(escape_html("plain text's \"ok\""), "plain text's \"ok\"");
        assert_eq!(escape_html("a < b & c > d"), "a &lt; b &amp; c &gt; d");
        assert_eq!(
            escape_attr("a < \"b\" & 'c' > d"),
            "a &lt; &quot;b&quot; &amp; &#x27;c&#x27; &gt; d"
        );
    }
}
