//! Signed HTTP client for the MovieBox BFF.
//!
//! Identity: the app presents a randomised device profile in `x-client-info` and
//! a spoofed package in the UA. The gateway does not verify either against a
//! registered device list, so a synthetic identity is accepted — but it must stay
//! *stable for the life of a token*, otherwise a bearer issued to one device_id
//! gets rejected by the next request.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::Rng;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use serde_json::{json, Value};
use tokio::sync::RwLock;
use tracing::{debug, warn};

use crate::error::{ApiError, ApiResult};
use crate::routes::BFF;
use crate::sign;

pub const DEFAULT_BASE: &str = "https://api.inmoviebox.com";
const ACCEPT_VALUE: &str = "application/json";
const CONTENT_TYPE_VALUE: &str = "application/json";
const MAX_BODY_FOR_SIGNATURE: usize = sign::SIGNATURE_BODY_MAX_BYTES;

#[derive(Debug, Clone)]
pub struct Identity {
    pub package_name: String,
    pub version_name: String,
    pub version_code: u32,
    pub user_agent: String,
    pub client_info: String,
    pub device_id: String,
    pub os_version: String,
    pub build: String,
    pub brand: String,
    pub model: String,
    pub gaid: String,
}

impl Identity {
    pub fn random() -> Self {
        let mut rng = rand::thread_rng();
        let android = [("13", "TQ2A.230405.003"), ("14", "UP1A.231005.007"), ("12", "S1B.220414.015")];
        let devices = [("Pixel 6", "Google"), ("Pixel 7", "Google"), ("SM-G991B", "samsung")];
        let (os_ver, build) = android[rng.gen_range(0..android.len())];
        let (model, brand) = devices[rng.gen_range(0..devices.len())];
        let version_code: u32 = 50_020_126;
        let version_name = "4.0.02".to_string();
        let package_name = "com.community.oneroom".to_string();

        let device_id: String = (0..32)
            .map(|_| format!("{:x}", rng.gen_range(0..16u8)))
            .collect();
        let gaid = format!(
            "{}-{}-{}-{}-{}",
            hex(&mut rng, 8),
            hex(&mut rng, 4),
            hex(&mut rng, 4),
            hex(&mut rng, 4),
            hex(&mut rng, 12)
        );

        let client_info = build_client_info(
            &package_name, &version_name, version_code, os_ver, &device_id, &gaid, brand, model,
        );
        let user_agent = build_user_agent(&package_name, version_code, os_ver, model, build);

        Identity {
            package_name,
            version_name,
            version_code,
            user_agent,
            client_info,
            device_id,
            os_version: os_ver.to_string(),
            build: build.to_string(),
            brand: brand.to_string(),
            model: model.to_string(),
            gaid,
        }
    }

    /// Re-emit UA + client_info with a different `version_code`, keeping every other
    /// device field stable so the bearer stays bound to one identity.
    pub fn rebrand(&self, version_code: u32) -> (String, String) {
        let ci = build_client_info(
            &self.package_name,
            &self.version_name,
            version_code,
            &self.os_version,
            &self.device_id,
            &self.gaid,
            &self.brand,
            &self.model,
        );
        let ua = build_user_agent(&self.package_name, version_code, &self.os_version, &self.model, &self.build);
        (ua, ci)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_client_info(
    package_name: &str,
    version_name: &str,
    version_code: u32,
    os_version: &str,
    device_id: &str,
    gaid: &str,
    brand: &str,
    model: &str,
) -> String {
    json!({
        "package_name": package_name,
        "version_name": version_name,
        "version_code": version_code,
        "os": "android",
        "os_version": os_version,
        "install_ch": "ps",
        "device_id": device_id,
        "install_store": "ps",
        "gaid": gaid,
        "brand": brand,
        "model": model,
        "system_language": "en",
        "net": "NETWORK_WIFI",
        "region": "US",
        "timezone": "Asia/Kolkata",
        "sp_code": "40401",
        "X-Play-Mode": "2"
    })
    .to_string()
}

fn build_user_agent(package_name: &str, version_code: u32, os_version: &str, model: &str, build: &str) -> String {
    format!(
        "{package_name}/{version_code} (Linux; U; Android {os_version}; en_US; {model}; Build/{build}; Cronet/135.0.7012.3)"
    )
}

fn hex(rng: &mut impl Rng, len: usize) -> String {
    (0..len).map(|_| format!("{:x}", rng.gen_range(0..16u8))).collect()
}

/// One builder for both pools. `proxy` accepts `socks5h://host:port`,
/// `socks5://host:port`, `http://host:port` — `socks5h` resolves DNS at the exit
/// node, which is what keeps the real resolver from leaking the target hostname.
fn build_http_client(timeout: Duration, proxy: Option<String>) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(15))
        .pool_max_idle_per_host(32)
        .user_agent("moviebox-api/1.0");
    if let Some(p) = proxy {
        match reqwest::Proxy::all(&p) {
            Ok(px) => {
                tracing::info!(proxy = %redact_proxy(&p), "upstream egress via proxy");
                b = b.proxy(px);
            }
            Err(e) => tracing::warn!(proxy = %redact_proxy(&p), error = %e, "proxy rejected, falling back to direct"),
        }
    }
    b.build().expect("reqwest client builds")
}

/// Never log credentials embedded in a proxy URL.
fn redact_proxy(p: &str) -> String {
    match reqwest::Url::parse(p) {
        Ok(u) => match (u.username(), u.password()) {
            ("", _) => format!("{}://{}", u.scheme(), u.host_str().unwrap_or("?")),
            _ => format!("{}://***@{}", u.scheme(), u.host_str().unwrap_or("?")),
        },
        Err(_) => "invalid".to_string(),
    }
}

/// GET a plain-text URL through a specific pool, returning the trimmed body.
async fn probe_via(client: &reqwest::Client, url: &str) -> Option<String> {
    let resp = client
        .get(url)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .ok()?;
    resp.text().await.ok().map(|t| t.trim().to_string())
}

pub struct ApiClient {
    /// Signed API pool — proxied when MOVIEBOX_PROXY is set.
    http: reqwest::Client,
    /// Direct pool, always unproxied. Fallback when the proxy is down.
    direct: reqwest::Client,
    /// Media pool: 600 s ceiling, follows the same egress as `http` so the CDN
    /// sees the same IP that minted the signature.
    media: reqwest::Client,
    /// Direct media pool, 600 s ceiling. Fallback when the media proxy is down.
    media_direct: reqwest::Client,
    /// True when `http` goes through a proxy.
    proxied: bool,
    /// True when the media pool goes through a proxy (may differ from `proxied`).
    media_proxied: bool,
    base: String,
    identity: Identity,
    token: RwLock<Option<String>>,
}

impl ApiClient {
    pub fn new(base: Option<String>) -> Arc<Self> {
        let proxy = std::env::var("MOVIEBOX_PROXY")
            .ok()
            .filter(|s| !s.is_empty());
        // Media egress is separately configurable because a proxy that is fine for
        // JSON (low bandwidth, latency-sensitive) can be wrong for a 1.5 GB stream.
        // Default follows the API proxy so the CDN sees the address that minted the
        // signature; set MOVIEBOX_MEDIA_PROXY=direct to bypass for raw throughput.
        let media_proxy = match std::env::var("MOVIEBOX_MEDIA_PROXY").ok().as_deref() {
            Some("direct") | Some("none") | Some("") => None,
            Some(other) => Some(other.to_string()),
            None => proxy.clone(),
        };

        let http = build_http_client(Duration::from_secs(25), proxy.clone());
        let direct = build_http_client(Duration::from_secs(25), None);
        let media = build_http_client(Duration::from_secs(600), media_proxy.clone());
        let media_direct = build_http_client(Duration::from_secs(600), None);

        Arc::new(ApiClient {
            http,
            direct,
            media,
            media_direct,
            proxied: proxy.is_some(),
            media_proxied: media_proxy.is_some(),
            base: base.unwrap_or_else(|| DEFAULT_BASE.to_string()),
            identity: Identity::random(),
            token: RwLock::new(None),
        })
    }

    pub fn media_client(&self) -> &reqwest::Client {
        &self.media
    }

    /// Media CDN expects the same mobile identity the API does; presenting the
    /// app UA keeps the CDN from treating the proxy as a hotlink.
    pub fn media_user_agent(&self) -> String {
        self.identity.user_agent.clone()
    }

    /// Which egress the API pool is using, for `/api/health`.
    pub fn proxy_mode(&self) -> String {
        std::env::var("MOVIEBOX_PROXY")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|p| redact_proxy(&p))
            .unwrap_or_else(|| "direct".to_string())
    }

    /// Ask a neutral echo service what IP the API pool leaves from, and what the
    /// media pool leaves from. Proves the two agree, which is the whole point of
    /// proxying playback.
    pub async fn egress_ips(&self) -> (Option<String>, Option<String>) {
        let (api, media) = tokio::join!(
            probe_via(&self.http, "https://api.ipify.org"),
            probe_via(&self.media, "https://api.ipify.org"),
        );
        (api, media)
    }

    pub fn media_proxied(&self) -> bool {
        self.media_proxied
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    fn headers(
        &self,
        method: &str,
        url: &str,
        body: Option<&str>,
        token: Option<&str>,
        version_code: Option<u32>,
    ) -> ApiResult<HeaderMap> {
        let signed = sign::sign(method, url, body, Self::now_ms(), ACCEPT_VALUE, CONTENT_TYPE_VALUE);
        let mut h = HeaderMap::new();
        let mut put = |name: HeaderName, value: &str| {
            match HeaderValue::from_str(value) {
                Ok(v) => {
                    h.insert(name, v);
                }
                Err(_) => warn!(header = %name, "skipping unencodable header value"),
            }
        };
        // `version_code` inside x-client-info is the only field the gateway uses to
        // select a server-side config bucket. `version_name` is ignored entirely and
        // the UA's version segment is cosmetic, so overriding it here is enough.
        let (ua, ci) = match version_code {
            Some(vc) if vc != self.identity.version_code => self.identity.rebrand(vc),
            _ => (self.identity.user_agent.clone(), self.identity.client_info.clone()),
        };
        put(USER_AGENT, &ua);
        put(ACCEPT, ACCEPT_VALUE);
        put(CONTENT_TYPE, CONTENT_TYPE_VALUE);
        put(HeaderName::from_static("x-client-token"), &signed.x_client_token);
        put(HeaderName::from_static("x-tr-signature"), &signed.x_tr_signature);
        put(HeaderName::from_static("x-client-info"), &ci);
        put(HeaderName::from_static("x-client-status"), "0");
        if let Some(t) = token {
            put(AUTHORIZATION, &format!("Bearer {t}"));
        }
        Ok(h)
    }

    /// Raw signed call. Returns the parsed JSON envelope.
    async fn call(
        &self,
        method: &str,
        path_query: &str,
        body: Option<Value>,
        token: Option<&str>,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        // One retry on a 5xx: the BFF cluster sheds load with transient 500/503s
        // that clear within a second. Retrying is safe because every call here is
        // a read or an idempotent guest login.
        let mut attempt = 0;
        loop {
            match self.call_once(method, path_query, body.clone(), token, version_code).await {
                Err(ApiError::Upstream { status, body: b }) if status >= 500 && attempt < 1 => {
                    warn!(status, path = path_query, "upstream 5xx, retrying once");
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    let _ = b;
                }
                other => return other,
            }
        }
    }

    async fn call_once(
        &self,
        method: &str,
        path_query: &str,
        body: Option<Value>,
        token: Option<&str>,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        match self
            .call_via(&self.http, method, path_query, body.clone(), token, version_code)
            .await
        {
            // A configured proxy that is down must not take the whole API with it:
            // retry once over the direct pool and say so loudly.
            Err(ApiError::Transport(e)) if self.proxied => {
                warn!(error = %e, path = path_query, "proxy transport failed, retrying direct");
                self.call_via(&self.direct, method, path_query, body, token, version_code)
                    .await
            }
            other => other,
        }
    }

    async fn call_via(
        &self,
        client: &reqwest::Client,
        method: &str,
        path_query: &str,
        body: Option<Value>,
        token: Option<&str>,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        let url = format!("{}{}", self.base, path_query);
        let body_str = body.as_ref().map(|b| b.to_string());
        let headers = self.headers(method, &url, body_str.as_deref(), token, version_code)?;

        let req = match method {
            "POST" => client.post(&url).headers(headers).body(body_str.unwrap_or_default()),
            _ => client.get(&url).headers(headers),
        };

        let started = std::time::Instant::now();
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        debug!(%status, path = path_query, ms = started.elapsed().as_millis() as u64, "upstream call");

        if !status.is_success() {
            return Err(ApiError::Upstream {
                status: status.as_u16(),
                body: text.chars().take(400).collect(),
            });
        }

        let parsed: Value = serde_json::from_str(&text)
            .map_err(|e| ApiError::Decode(format!("{e}; first 200 bytes: {}", &text.chars().take(200).collect::<String>())))?;

        // Gateway-level auth failures arrive as HTTP 200 with a non-zero code.
        match parsed.get("code").and_then(Value::as_i64) {
            Some(0) => Ok(parsed),
            Some(code) => Err(ApiError::Gateway(format!(
                "code {code}: {}",
                parsed.get("message").and_then(Value::as_str).unwrap_or("unknown")
            ))),
            None => Ok(parsed),
        }
    }

    /// Guest login — yields a JWT accepted as `Authorization: Bearer`.
    pub async fn visitor_login(&self) -> ApiResult<String> {
        let envelope = self
            .call("POST", "/wefeed-mobile-bff/user-api/visitor-login", Some(json!({})), None, None)
            .await?;
        let token = envelope
            .pointer("/data/token")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::Decode("visitor-login response has no data.token".into()))?
            .to_string();
        *self.token.write().await = Some(token.clone());
        Ok(token)
    }

    pub async fn ensure_token(&self) -> ApiResult<String> {
        if let Some(t) = self.token.read().await.clone() {
            return Ok(t);
        }
        self.visitor_login().await
    }

    /// Captions for one subject/episode.
    ///
    /// `get-ext-captions` requires a `resourceId` — a `subjectId` alone is rejected
    /// with `400 invalid resource id`. Captions are per-resource, so the resource
    /// catalogue is walked first and the lists merged, deduped by language code.
    /// Series often ship zero captions; that is reported as an empty list, not an
    /// error, because the resource itself is fine.
    pub async fn captions(
        &self,
        subject_id: &str,
        se: i64,
        ep: i64,
    ) -> ApiResult<Vec<Value>> {
        let res_path = if se > 0 || ep > 0 {
            format!(
                "{BFF}/subject-api/resource/v2?subjectId={subject_id}&se={se}&epFrom={ep}&epTo={ep}&page=1&perPage=20",
                BFF = BFF
            )
        } else {
            format!(
                "{BFF}/subject-api/resource?subjectId={subject_id}&page=1&perPage=20",
                BFF = BFF
            )
        };
        let listed = self.get_json(&res_path).await?;
        let mut resource_ids: Vec<String> = Vec::new();
        for item in listed
            .pointer("/data/list")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(rid) = item.get("resourceId").and_then(Value::as_str) {
                if !resource_ids.iter().any(|x| x == rid) {
                    resource_ids.push(rid.to_string());
                }
            }
        }

        let mut seen: Vec<String> = Vec::new();
        let mut out: Vec<Value> = Vec::new();
        for rid in resource_ids {
            let path = format!(
                "{BFF}/subject-api/get-ext-captions?subjectId={subject_id}&resourceId={rid}",
                BFF = BFF
            );
            let Ok(payload) = self.get_json(&path).await else {
                continue;
            };
            for cap in payload
                .pointer("/data/extCaptions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let lan = cap.get("lan").and_then(Value::as_str).unwrap_or("?").to_string();
                if seen.iter().any(|s| s == &lan) {
                    continue;
                }
                seen.push(lan.clone());
                let url = cap.get("url").and_then(Value::as_str).unwrap_or("");
                out.push(json!({
                    "lan": lan,
                    "lan_name": cap.get("lanName"),
                    "size_bytes": cap.get("size"),
                    "delay_ms": cap.get("delay"),
                    "id": cap.get("id"),
                    "resource_id": rid,
                    "url": url,
                    "proxied": crate::proxy::proxied_subtitle(url),
                }));
            }
        }
        out.sort_by(|a, b| {
            let rank = |v: &Value| match v.get("lan").and_then(Value::as_str) {
                Some("en") => 0,
                _ => 1,
            };
            rank(a).cmp(&rank(b))
        });
        Ok(out)
    }

    /// Authenticated call with one automatic re-bootstrap if the bearer expired.
    /// `version_code` selects a server-side config bucket; `None` uses the identity default.
    pub async fn get_json(&self, path_query: &str) -> ApiResult<Value> {
        self.get_json_vc(path_query, None).await
    }

    /// Plain GET that returns bytes — used by the media proxy for small side
    /// channels (subtitle files) where JSON parsing is wrong.
    #[allow(dead_code)]
    pub async fn get_bytes(&self, url: &str) -> ApiResult<Vec<u8>> {
        let resp = self.media.get(url).send().await?;
        if !resp.status().is_success() {
            return Err(ApiError::Upstream {
                status: resp.status().as_u16(),
                body: String::new(),
            });
        }
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn get_json_vc(&self, path_query: &str, version_code: Option<u32>) -> ApiResult<Value> {
        let token = self.ensure_token().await?;
        match self.call("GET", path_query, None, Some(&token), version_code).await {
            Ok(v) => Ok(v),
            Err(ApiError::Gateway(msg)) if msg.contains("441") || msg.contains("401") => {
                let fresh = self.visitor_login().await?;
                self.call("GET", path_query, None, Some(&fresh), version_code).await
            }
            Err(e) => Err(e),
        }
    }

    pub async fn post_json(&self, path_query: &str, body: Value) -> ApiResult<Value> {
        self.post_json_vc(path_query, body, None).await
    }

    /// Resolve one signed media URL for a subject/episode at a preferred
    /// resolution. Returns `Ok(None)` when the UGC route knows nothing about it.
    pub async fn signed_url(
        &self,
        subject_id: &str,
        se: i64,
        ep: i64,
        want_res: Option<i64>,
    ) -> ApiResult<Option<String>> {
        let first = self
            .get_json(&format!(
                "{BFF}/ugc/video/first-by-subject?subjectId={subject_id}",
                BFF = crate::routes::BFF
            ))
            .await?;
        let data = first.get("data").cloned().unwrap_or_else(|| json!({}));
        let Some(ugc_id) = data.get("ugcVideoId").and_then(Value::as_str) else {
            return Ok(None);
        };

        let mut items = Vec::new();
        // Series: walk the collection to the requested episode before falling back.
        if se > 0 && ep > 0 {
            if let Some(cid) = data
                .pointer("/belongToCollection/collectionId")
                .and_then(Value::as_str)
            {
                for page in 1..=8 {
                    let listed = self
                        .get_json(&format!(
                            "{BFF}/ugc/collection/download-list?collectionId={cid}&page={page}&perPage=20",
                            BFF = crate::routes::BFF
                        ))
                        .await?;
                    if let Some(arr) = listed.pointer("/data/items").and_then(Value::as_array) {
                        for item in arr {
                            let title = item.get("epTitle").and_then(Value::as_str).unwrap_or("");
                            if crate::routes::ep_matches(title, se, ep) {
                                items.push(item.clone());
                            }
                        }
                    }
                    if !items.is_empty() {
                        break;
                    }
                    if !listed
                        .pointer("/data/pager/hasMore")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        break;
                    }
                }
            }
        }

        if items.is_empty() {
            let dl = self
                .get_json(&format!(
                    "{BFF}/ugc/video/download?ugcVideoId={ugc_id}",
                    BFF = crate::routes::BFF
                ))
                .await?;
            items = dl
                .pointer("/data/items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
        }

        let mut best: Option<(i64, String)> = None;
        for item in &items {
            for r in item
                .get("resources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let res = r
                    .get("resolutions")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                if let Some(u) = r.get("url").and_then(Value::as_str) {
                    // Prefer an exact resolution match; otherwise keep the highest.
                    let score = match want_res {
                        Some(w) if res == w => i64::MAX,
                        _ => res,
                    };
                    if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                        best = Some((score, u.to_string()));
                    }
                }
            }
        }
        Ok(best.map(|(_, u)| u))
    }

    pub async fn post_json_vc(
        &self,
        path_query: &str,
        body: Value,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        // Reject bodies the signer would truncate: the gateway hashes only the
        // first 100 KiB, so a larger body signs a prefix it never receives whole.
        let body_len = body.to_string().len();
        if body_len > MAX_BODY_FOR_SIGNATURE {
            return Err(ApiError::BadRequest(format!(
                "request body {body_len} bytes exceeds the 100 KiB signing window"
            )));
        }
        let token = self.ensure_token().await?;
        match self.call("POST", path_query, Some(body.clone()), Some(&token), version_code).await {
            Ok(v) => Ok(v),
            Err(ApiError::Gateway(msg)) if msg.contains("441") || msg.contains("401") => {
                let fresh = self.visitor_login().await?;
                self.call("POST", path_query, Some(body), Some(&fresh), version_code).await
            }
            Err(e) => Err(e),
        }
    }
}
