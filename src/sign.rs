use std::sync::OnceLock;

use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use url::Url;

pub const GATEWAY_SECRET_B64: &str = "76iRl07s0xSN9jqmEWAt79EBJZulIQIsV64FZr2O";
pub const SIGNATURE_BODY_MAX_BYTES: usize = 102_400;

type HmacMd5 = Hmac<Md5>;

static GATEWAY_KEY: OnceLock<Vec<u8>> = OnceLock::new();

fn gateway_key() -> &'static [u8] {
    GATEWAY_KEY.get_or_init(|| {
        STANDARD
            .decode(GATEWAY_SECRET_B64)
            .expect("gateway secret is valid base64")
    })
}

pub struct SignedHeaders {
    pub x_client_token: String,
    pub x_tr_signature: String,
}

pub fn md5_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Md5::digest(bytes);
    let mut out = String::with_capacity(32);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn client_token(timestamp_ms: u64) -> String {
    let ts = timestamp_ms.to_string();
    let reversed: String = ts.chars().rev().collect();
    format!("{ts},{}", md5_hex(reversed.as_bytes()))
}

fn sorted_query(url: &Url) -> String {
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut out = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out
}

pub fn canonical_string(
    method: &str,
    accept: &str,
    content_type: &str,
    url: &str,
    body: Option<&str>,
    timestamp_ms: u64,
) -> String {
    let resource = match Url::parse(url) {
        Ok(parsed) => {
            let path = parsed.path();
            let query = sorted_query(&parsed);
            if query.is_empty() {
                path.to_string()
            } else {
                format!("{path}?{query}")
            }
        }
        Err(_) => url.to_string(),
    };

    let (body_hash, body_len) = match body {
        Some(b) if !b.is_empty() => {
            let raw = b.as_bytes();
            let truncated = &raw[..raw.len().min(SIGNATURE_BODY_MAX_BYTES)];
            (md5_hex(truncated), raw.len().to_string())
        }
        _ => (String::new(), String::new()),
    };

    let mut canonical = String::with_capacity(
        method.len() + accept.len() + content_type.len() + body_len.len() + 20 + body_hash.len() + resource.len() + 6,
    );
    canonical.push_str(&method.to_uppercase());
    canonical.push('\n');
    canonical.push_str(accept);
    canonical.push('\n');
    canonical.push_str(content_type);
    canonical.push('\n');
    canonical.push_str(&body_len);
    canonical.push('\n');
    canonical.push_str(&timestamp_ms.to_string());
    canonical.push('\n');
    canonical.push_str(&body_hash);
    canonical.push('\n');
    canonical.push_str(&resource);
    canonical
}

pub fn sign(
    method: &str,
    url: &str,
    body: Option<&str>,
    timestamp_ms: u64,
    accept: &str,
    content_type: &str,
) -> SignedHeaders {
    let canonical = canonical_string(method, accept, content_type, url, body, timestamp_ms);
    let mut mac = HmacMd5::new_from_slice(gateway_key()).expect("hmac accepts any key length");
    mac.update(canonical.as_bytes());
    let sig = STANDARD.encode(mac.finalize().into_bytes());

    SignedHeaders {
        x_client_token: client_token(timestamp_ms),
        x_tr_signature: format!("{timestamp_ms}|2|{sig}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_token_shape() {
        let t = client_token(1_700_000_000_000);
        let parts: Vec<&str> = t.split(',').collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0], "1700000000000");
        assert_eq!(parts[1].len(), 32);
    }

    #[test]
    fn canonical_has_seven_fields() {
        let c = canonical_string(
            "GET",
            "application/json",
            "application/json",
            "https://api.inmoviebox.com/wefeed-mobile-bff/x?b=2&a=1",
            None,
            1_700_000_000_000,
        );
        let fields: Vec<&str> = c.split('\n').collect();
        assert_eq!(fields.len(), 7);
        assert_eq!(fields[0], "GET");
        assert_eq!(fields[6], "/wefeed-mobile-bff/x?a=1&b=2");
    }

    #[test]
    fn signature_has_three_parts() {
        let s = sign(
            "GET",
            "https://api.inmoviebox.com/wefeed-mobile-bff/subject-api/bottom-tab",
            None,
            1_700_000_000_000,
            "application/json",
            "application/json",
        );
        let parts: Vec<&str> = s.x_tr_signature.split('|').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1], "2");
    }
}
