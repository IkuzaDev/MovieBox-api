use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::Rng;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT,
};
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

const HDR_CLIENT_TOKEN: HeaderName = HeaderName::from_static("x-client-token");
const HDR_SIGNATURE: HeaderName = HeaderName::from_static("x-tr-signature");
const HDR_CLIENT_INFO: HeaderName = HeaderName::from_static("x-client-info");
const HDR_CLIENT_STATUS: HeaderName = HeaderName::from_static("x-client-status");

const ANDROID: [(&str, &str); 3] = [
    ("13", "TQ2A.230405.003"),
    ("14", "UP1A.231005.007"),
    ("12", "S1B.220414.015"),
];
const DEVICES: [(&str, &str); 3] = [
    ("Pixel 6", "Google"),
    ("Pixel 7", "Google"),
    ("SM-G991B", "samsung"),
];

pub struct Identity {
    pub package_name: String,
    pub version_name: String,
    pub version_code: u32,
    pub user_agent: String,
    pub client_info: String,
    pub device_id: String,
    os_version: String,
    build: String,
    brand: String,
    model: String,
    gaid: String,
}

impl Identity {
    pub fn random() -> Self {
        let mut rng = rand::thread_rng();
        let (os_version, build) = ANDROID[rng.gen_range(0..ANDROID.len())];
        let (model, brand) = DEVICES[rng.gen_range(0..DEVICES.len())];
        let version_code = 50_020_126;
        let version_name = String::from("4.0.02");
        let package_name = String::from("com.community.oneroom");
        let device_id = hex(&mut rng, 32);
        let gaid = format!(
            "{}-{}-{}-{}-{}",
            hex(&mut rng, 8),
            hex(&mut rng, 4),
            hex(&mut rng, 4),
            hex(&mut rng, 4),
            hex(&mut rng, 12)
        );

        let client_info = render_client_info(
            &package_name,
            &version_name,
            version_code,
            os_version,
            &device_id,
            &gaid,
            brand,
            model,
        );
        let user_agent = render_user_agent(&package_name, version_code, os_version, model, build);

        Self {
            package_name,
            version_name,
            version_code,
            user_agent,
            client_info,
            device_id,
            os_version: os_version.to_string(),
            build: build.to_string(),
            brand: brand.to_string(),
            model: model.to_string(),
            gaid,
        }
    }

    fn rebrand(&self, version_code: u32) -> (String, String) {
        (
            render_user_agent(
                &self.package_name,
                version_code,
                &self.os_version,
                &self.model,
                &self.build,
            ),
            render_client_info(
                &self.package_name,
                &self.version_name,
                version_code,
                &self.os_version,
                &self.device_id,
                &self.gaid,
                &self.brand,
                &self.model,
            ),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn render_client_info(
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

fn render_user_agent(
    package_name: &str,
    version_code: u32,
    os_version: &str,
    model: &str,
    build: &str,
) -> String {
    format!(
        "{package_name}/{version_code} (Linux; U; Android {os_version}; en_US; {model}; Build/{build}; Cronet/135.0.7012.3)"
    )
}

fn hex(rng: &mut impl Rng, len: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    (0..len)
        .map(|_| HEX[rng.gen_range(0..16usize)] as char)
        .collect()
}

fn build_pool(timeout: Duration, proxy: Option<&str>) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(15))
        .pool_max_idle_per_host(32)
        .user_agent("moviebox-api/1.0");

    if let Some(raw) = proxy {
        match reqwest::Proxy::all(raw) {
            Ok(p) => {
                tracing::info!(proxy = %redact_proxy(raw), "upstream egress via proxy");
                builder = builder.proxy(p);
            }
            Err(e) => {
                tracing::warn!(proxy = %redact_proxy(raw), error = %e, "proxy rejected, using direct")
            }
        }
    }

    builder.build().expect("reqwest client builds")
}

fn redact_proxy(raw: &str) -> String {
    match reqwest::Url::parse(raw) {
        Ok(u) if u.username().is_empty() => {
            format!("{}://{}", u.scheme(), u.host_str().unwrap_or("?"))
        }
        Ok(u) => format!("{}://***@{}", u.scheme(), u.host_str().unwrap_or("?")),
        Err(_) => "invalid".to_string(),
    }
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

async fn probe_egress(client: &reqwest::Client) -> Option<String> {
    client
        .get("https://api.ipify.org")
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()
        .map(|t| t.trim().to_string())
}

pub struct ApiClient {
    http: reqwest::Client,
    direct: reqwest::Client,
    media: reqwest::Client,
    proxied: bool,
    media_proxied: bool,
    base: String,
    identity: Identity,
    token: RwLock<Option<String>>,
}

impl ApiClient {
    pub fn new(base: Option<String>) -> Arc<Self> {
        let proxy = env_non_empty("MOVIEBOX_PROXY");
        let media_proxy = match env_non_empty("MOVIEBOX_MEDIA_PROXY").as_deref() {
            Some("direct") | Some("none") => None,
            Some(other) => Some(other.to_string()),
            None => proxy.clone(),
        };

        let http = build_pool(Duration::from_secs(25), proxy.as_deref());
        let direct = build_pool(Duration::from_secs(25), None);
        let media = build_pool(Duration::from_secs(600), media_proxy.as_deref());

        Arc::new(Self {
            http,
            direct,
            media,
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

    pub fn media_user_agent(&self) -> &str {
        &self.identity.user_agent
    }

    pub fn media_proxied(&self) -> bool {
        self.media_proxied
    }

    pub fn proxy_mode(&self) -> String {
        env_non_empty("MOVIEBOX_PROXY")
            .map(|p| redact_proxy(&p))
            .unwrap_or_else(|| "direct".to_string())
    }

    pub async fn egress_ips(&self) -> (Option<String>, Option<String>) {
        tokio::join!(probe_egress(&self.http), probe_egress(&self.media))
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
    ) -> HeaderMap {
        let signed = sign::sign(
            method,
            url,
            body,
            Self::now_ms(),
            ACCEPT_VALUE,
            CONTENT_TYPE_VALUE,
        );

        let (ua, ci) = match version_code {
            Some(vc) if vc != self.identity.version_code => self.identity.rebrand(vc),
            _ => (self.identity.user_agent.clone(), self.identity.client_info.clone()),
        };

        let mut headers = HeaderMap::with_capacity(7);
        insert(&mut headers, USER_AGENT, &ua);
        insert(&mut headers, ACCEPT, ACCEPT_VALUE);
        insert(&mut headers, CONTENT_TYPE, CONTENT_TYPE_VALUE);
        insert(&mut headers, HDR_CLIENT_TOKEN, &signed.x_client_token);
        insert(&mut headers, HDR_SIGNATURE, &signed.x_tr_signature);
        insert(&mut headers, HDR_CLIENT_INFO, &ci);
        insert(&mut headers, HDR_CLIENT_STATUS, "0");
        if let Some(t) = token {
            insert(&mut headers, AUTHORIZATION, &format!("Bearer {t}"));
        }
        headers
    }

    async fn send(
        &self,
        method: &str,
        path_query: &str,
        body: Option<Value>,
        token: Option<&str>,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        let mut attempt = 0;
        loop {
            match self
                .send_once(method, path_query, body.clone(), token, version_code)
                .await
            {
                Err(ApiError::Upstream { status, .. }) if status >= 500 && attempt == 0 => {
                    warn!(status, path = path_query, "upstream 5xx, retrying once");
                    attempt = 1;
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
                other => return other,
            }
        }
    }

    async fn send_once(
        &self,
        method: &str,
        path_query: &str,
        body: Option<Value>,
        token: Option<&str>,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        match self
            .send_via(&self.http, method, path_query, body.clone(), token, version_code)
            .await
        {
            Err(ApiError::Transport(e)) if self.proxied => {
                warn!(error = %e, path = path_query, "proxy transport failed, retrying direct");
                self.send_via(&self.direct, method, path_query, body, token, version_code)
                    .await
            }
            other => other,
        }
    }

    async fn send_via(
        &self,
        client: &reqwest::Client,
        method: &str,
        path_query: &str,
        body: Option<Value>,
        token: Option<&str>,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        let url = format!("{}{}", self.base, path_query);
        let body_str = body.as_ref().map(Value::to_string);
        let headers = self.headers(method, &url, body_str.as_deref(), token, version_code);

        let request = match method {
            "POST" => client
                .post(&url)
                .headers(headers)
                .body(body_str.unwrap_or_default()),
            _ => client.get(&url).headers(headers),
        };

        let started = std::time::Instant::now();
        let response = request.send().await?;
        let status = response.status();
        let text = response.text().await?;
        debug!(
            %status,
            path = path_query,
            ms = started.elapsed().as_millis() as u64,
            "upstream call"
        );

        if !status.is_success() {
            return Err(ApiError::Upstream {
                status: status.as_u16(),
                body: text.chars().take(400).collect(),
            });
        }

        let parsed: Value = serde_json::from_str(&text).map_err(|e| {
            ApiError::Decode(format!(
                "{e}; first 200 bytes: {}",
                text.chars().take(200).collect::<String>()
            ))
        })?;

        match parsed.get("code").and_then(Value::as_i64) {
            Some(0) => Ok(parsed),
            Some(code) => Err(ApiError::Gateway(format!(
                "code {code}: {}",
                parsed
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            ))),
            None => Ok(parsed),
        }
    }

    pub async fn visitor_login(&self) -> ApiResult<String> {
        let envelope = self
            .send(
                "POST",
                "/wefeed-mobile-bff/user-api/visitor-login",
                Some(json!({})),
                None,
                None,
            )
            .await?;
        let token = envelope
            .pointer("/data/token")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::Decode("visitor-login response has no data.token".into()))?
            .to_string();
        *self.token.write().await = Some(token.clone());
        Ok(token)
    }

    async fn ensure_token(&self) -> ApiResult<String> {
        if let Some(t) = self.token.read().await.clone() {
            return Ok(t);
        }
        self.visitor_login().await
    }

    fn expired(err: &ApiError) -> bool {
        match err {
            ApiError::Gateway(msg) => msg.contains("441") || msg.contains("401"),
            _ => false,
        }
    }

    pub async fn get_json(&self, path_query: &str) -> ApiResult<Value> {
        self.get_json_vc(path_query, None).await
    }

    pub async fn get_json_vc(
        &self,
        path_query: &str,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        let token = self.ensure_token().await?;
        let first = self
            .send("GET", path_query, None, Some(&token), version_code)
            .await;
        match first {
            Err(e) if Self::expired(&e) => {
                let fresh = self.visitor_login().await?;
                self.send("GET", path_query, None, Some(&fresh), version_code)
                    .await
            }
            other => other,
        }
    }

    pub async fn post_json(&self, path_query: &str, body: Value) -> ApiResult<Value> {
        self.post_json_vc(path_query, body, None).await
    }

    pub async fn post_json_vc(
        &self,
        path_query: &str,
        body: Value,
        version_code: Option<u32>,
    ) -> ApiResult<Value> {
        let serialized = body.to_string();
        if serialized.len() > MAX_BODY_FOR_SIGNATURE {
            return Err(ApiError::BadRequest(format!(
                "request body {} bytes exceeds the 100 KiB signing window",
                serialized.len()
            )));
        }

        let token = self.ensure_token().await?;
        let first = self
            .send("POST", path_query, Some(body.clone()), Some(&token), version_code)
            .await;
        match first {
            Err(e) if Self::expired(&e) => {
                let fresh = self.visitor_login().await?;
                self.send("POST", path_query, Some(body), Some(&fresh), version_code)
                    .await
            }
            other => other,
        }
    }

    pub async fn get_bytes(&self, url: &str) -> ApiResult<Vec<u8>> {
        let response = self.media.get(url).send().await?;
        if !response.status().is_success() {
            return Err(ApiError::Upstream {
                status: response.status().as_u16(),
                body: String::new(),
            });
        }
        Ok(response.bytes().await?.to_vec())
    }

    pub async fn captions(&self, subject_id: &str, se: i64, ep: i64) -> ApiResult<Vec<Value>> {
        let catalogue = if se > 0 || ep > 0 {
            format!(
                "{BFF}/subject-api/resource/v2?subjectId={subject_id}&se={se}&epFrom={ep}&epTo={ep}&page=1&perPage=20"
            )
        } else {
            format!("{BFF}/subject-api/resource?subjectId={subject_id}&page=1&perPage=20")
        };
        let listed = self.get_json(&catalogue).await?;

        let mut seen: Vec<String> = Vec::new();
        let mut resource_ids: Vec<String> = Vec::new();
        for item in listed
            .pointer("/data/list")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(rid) = item.get("resourceId").and_then(Value::as_str) {
                if !seen.iter().any(|x| x == rid) {
                    seen.push(rid.to_string());
                    resource_ids.push(rid.to_string());
                }
            }
        }

        let mut languages: Vec<String> = Vec::new();
        let mut tracks: Vec<Value> = Vec::new();
        for rid in resource_ids {
            let path = format!(
                "{BFF}/subject-api/get-ext-captions?subjectId={subject_id}&resourceId={rid}"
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
                let lan = cap
                    .get("lan")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string();
                if languages.iter().any(|l| l == &lan) {
                    continue;
                }
                languages.push(lan.clone());
                let url = cap.get("url").and_then(Value::as_str).unwrap_or("");
                tracks.push(json!({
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

        tracks.sort_by_key(|t| {
            u8::from(t.get("lan").and_then(Value::as_str) != Some("en"))
        });
        Ok(tracks)
    }

    pub async fn signed_url(
        &self,
        subject_id: &str,
        se: i64,
        ep: i64,
        want_res: Option<i64>,
    ) -> ApiResult<Option<String>> {
        let first = self
            .get_json(&format!(
                "{BFF}/ugc/video/first-by-subject?subjectId={subject_id}"
            ))
            .await?;
        let data = first.get("data").cloned().unwrap_or_else(|| json!({}));
        let Some(ugc_id) = data
            .get("ugcVideoId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && *s != "0")
        else {
            return Ok(None);
        };

        let mut items: Vec<Value> = Vec::new();
        if se > 0 && ep > 0 {
            if let Some(cid) = data
                .pointer("/belongToCollection/collectionId")
                .and_then(Value::as_str)
            {
                items = self.collect_episodes(cid, se, ep).await?;
            }
        }

        if items.is_empty() {
            let download = self
                .get_json(&format!("{BFF}/ugc/video/download?ugcVideoId={ugc_id}"))
                .await?;
            items = download
                .pointer("/data/items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
        }

        Ok(pick_best(&items, want_res))
    }

    async fn collect_episodes(&self, cid: &str, se: i64, ep: i64) -> ApiResult<Vec<Value>> {
        let mut found: Vec<Value> = Vec::new();
        for page in 1..=8 {
            let listed = self
                .get_json(&format!(
                    "{BFF}/ugc/collection/download-list?collectionId={cid}&page={page}&perPage=20"
                ))
                .await?;
            if let Some(items) = listed.pointer("/data/items").and_then(Value::as_array) {
                for item in items {
                    let title = item.get("epTitle").and_then(Value::as_str).unwrap_or("");
                    if crate::routes::ep_matches(title, se, ep) {
                        found.push(item.clone());
                    }
                }
            }
            if !found.is_empty() {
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
        Ok(found)
    }
}

fn pick_best(items: &[Value], want_res: Option<i64>) -> Option<String> {
    let mut best: Option<(i64, &str)> = None;
    for item in items {
        for resource in item
            .get("resources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let resolution = resource
                .get("resolutions")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let Some(url) = resource.get("url").and_then(Value::as_str) else {
                continue;
            };
            let score = match want_res {
                Some(w) if resolution == w => i64::MAX,
                _ => resolution,
            };
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, url));
            }
        }
    }
    best.map(|(_, url)| url.to_string())
}

fn insert(headers: &mut HeaderMap, name: HeaderName, value: &str) {
    match HeaderValue::from_str(value) {
        Ok(v) => {
            headers.insert(name, v);
        }
        Err(_) => warn!(header = %name, "skipping unencodable header value"),
    }
}
