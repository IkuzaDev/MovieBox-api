use std::time::Duration;

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use tracing::{debug, warn};

use crate::client::ApiClient;
use crate::error::{ApiError, ApiResult};
use crate::routes::AppState;

const ALLOWED_SUFFIXES: [&str; 4] = [
    "hakunaymatata.com",
    "aoneroom.com",
    "inmoviebox.com",
    "moviebox.co",
];

const PASSTHROUGH: [header::HeaderName; 7] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::CONTENT_RANGE,
    header::ACCEPT_RANGES,
    header::ETAG,
    header::LAST_MODIFIED,
    header::CACHE_CONTROL,
];

#[derive(Deserialize)]
pub struct ProxyQ {
    pub url: String,
}

#[derive(Deserialize)]
pub struct PlayQ {
    #[serde(default)]
    res: Option<i64>,
    #[serde(default)]
    se: Option<i64>,
    #[serde(default)]
    ep: Option<i64>,
}

pub fn host_allowed(host: &str) -> bool {
    ALLOWED_SUFFIXES.iter().any(|suffix| {
        host == *suffix || host.ends_with(&format!(".{suffix}"))
    })
}

pub fn encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 32);
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn proxied(raw: &str) -> String {
    format!("/api/proxy/stream?url={}", encode_query_value(raw))
}

pub fn proxied_subtitle(raw: &str) -> String {
    format!("/api/proxy/subtitle?url={}", encode_query_value(raw))
}

fn media_target(raw: &str) -> ApiResult<reqwest::Url> {
    let parsed = reqwest::Url::parse(raw)
        .map_err(|e| ApiError::BadRequest(format!("invalid url: {e}")))?;
    if parsed.scheme() != "https" {
        return Err(ApiError::BadRequest("only https urls are proxied".into()));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ApiError::BadRequest("url has no host".into()))?;
    if !host_allowed(host) {
        return Err(ApiError::BadRequest(format!(
            "host {host} is not an allowed media CDN"
        )));
    }
    Ok(parsed)
}

fn apply_forwarded_headers(request: reqwest::RequestBuilder, headers: &HeaderMap) -> reqwest::RequestBuilder {
    let mut request = request;
    for name in [header::RANGE, header::IF_RANGE] {
        if let Some(value) = headers.get(&name) {
            if let Ok(parsed) = HeaderValue::from_bytes(value.as_bytes()) {
                request = request.header(name, parsed);
            }
        }
    }
    request
}

async fn forward(
    client: &ApiClient,
    method: &Method,
    headers: &HeaderMap,
    url: &str,
) -> ApiResult<Response> {
    let target = media_target(url)?;
    let host = target.host_str().unwrap_or("").to_string();

    let request = apply_forwarded_headers(
        client
            .media_client()
            .request(method.clone(), target)
            .timeout(Duration::from_secs(600))
            .header(header::USER_AGENT, client.media_user_agent()),
        headers,
    );

    let started = std::time::Instant::now();
    let upstream = request.send().await?;
    let status = upstream.status();

    debug!(
        host = %host,
        %status,
        ms = started.elapsed().as_millis() as u64,
        range = ?headers.get(header::RANGE),
        "proxy upstream"
    );

    if !status.is_success() {
        let body = upstream.text().await.unwrap_or_default();
        warn!(
            %status,
            host = %host,
            body = %body.chars().take(120).collect::<String>(),
            "proxy upstream rejected"
        );
        return Err(ApiError::Upstream {
            status: status.as_u16(),
            body: body.chars().take(400).collect(),
        });
    }

    let mut passthrough = HeaderMap::with_capacity(PASSTHROUGH.len());
    for name in PASSTHROUGH {
        if let Some(value) = upstream.headers().get(&name) {
            passthrough.insert(name, value.clone());
        }
    }

    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(upstream.bytes_stream())
    };

    let mut response = Response::builder().status(status);
    if let Some(headers) = response.headers_mut() {
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("Content-Range, Content-Length, Accept-Ranges"),
        );
        headers.extend(passthrough);
    }

    response
        .body(body)
        .map_err(|e| ApiError::Decode(e.to_string()))
}

fn srt_to_vtt(srt: &str) -> String {
    let mut out = String::with_capacity(srt.len() + 16);
    out.push_str("WEBVTT\n\n");
    for line in srt.lines() {
        if line.contains("-->") {
            out.push_str(&line.replace(',', "."));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

pub async fn stream(
    State(client): State<AppState>,
    method: Method,
    headers: HeaderMap,
    Query(q): Query<ProxyQ>,
) -> ApiResult<Response> {
    forward(&client, &method, &headers, &q.url).await
}

pub async fn subtitle(
    State(client): State<AppState>,
    Query(q): Query<ProxyQ>,
) -> ApiResult<Response> {
    let target = media_target(&q.url)?;

    let upstream = client
        .media_client()
        .get(target)
        .timeout(Duration::from_secs(60))
        .header(header::USER_AGENT, client.media_user_agent())
        .send()
        .await?;

    let status = upstream.status();
    if !status.is_success() {
        return Err(ApiError::Upstream {
            status: status.as_u16(),
            body: String::new(),
        });
    }

    Ok((
        [
            (header::CONTENT_TYPE, "text/vtt; charset=utf-8"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        srt_to_vtt(&upstream.text().await?),
    )
        .into_response())
}

pub async fn play(
    State(client): State<AppState>,
    method: Method,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<PlayQ>,
) -> ApiResult<Response> {
    let id = crate::routes::validate_id(&id)?;
    let (se, ep) = (q.se.unwrap_or(0), q.ep.unwrap_or(0));
    let url = client
        .signed_url(&id, se, ep, q.res)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("no stream for subject {id}")))?;
    forward(&client, &method, &headers, &url).await
}

pub async fn play_url(
    State(client): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PlayQ>,
) -> ApiResult<Response> {
    let id = crate::routes::validate_id(&id)?;
    let (se, ep) = (q.se.unwrap_or(0), q.ep.unwrap_or(0));
    let url = client
        .signed_url(&id, se, ep, q.res)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("no stream for subject {id}")))?;

    let body = json!({
        "ok": true,
        "subject_id": id,
        "season": se,
        "episode": ep,
        "url": url,
        "proxied": proxied(&url),
        "note": "signed url expires in about an hour; the /api/stream/{id} form re-mints per request"
    });

    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response())
}
