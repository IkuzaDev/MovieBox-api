use std::time::Duration;

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tracing::{debug, warn};

use crate::client::ApiClient;
use crate::error::{ApiError, ApiResult};
use crate::routes::AppState;

const ALLOWED_SUFFIXES: &[&str] = &[
    "hakunaymatata.com",
    "aoneroom.com",
    "inmoviebox.com",
    "moviebox.co",
];

pub fn host_allowed(host: &str) -> bool {
    ALLOWED_SUFFIXES
        .iter()
        .any(|s| host == *s || host.ends_with(&format!(".{s}")))
}

pub fn encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 32);
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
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

#[derive(Deserialize)]
pub struct ProxyQ {
    pub url: String,
}

fn copy_headers(resp: &reqwest::Response, out: &mut axum::http::response::Builder) {
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::ETAG,
        header::LAST_MODIFIED,
        header::CACHE_CONTROL,
    ] {
        if let Some(v) = resp.headers().get(&name) {
            *out = std::mem::take(out).header(name, v);
        }
    }
}

async fn forward(
    c: &ApiClient,
    method: &Method,
    headers: &HeaderMap,
    url: &str,
) -> ApiResult<Response> {
    let parsed =
        reqwest::Url::parse(url).map_err(|e| ApiError::BadRequest(format!("invalid url: {e}")))?;
    if parsed.scheme() != "https" {
        return Err(ApiError::BadRequest("only https urls are proxied".into()));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ApiError::BadRequest("url has no host".into()))?
        .to_string();
    if !host_allowed(&host) {
        return Err(ApiError::BadRequest(format!(
            "host {host} is not an allowed media CDN"
        )));
    }

    let mut up = c
        .media_client()
        .request(method.clone(), parsed)
        .timeout(Duration::from_secs(600))
        .header(header::USER_AGENT, c.media_user_agent());

    if let Some(range) = headers.get(header::RANGE) {
        if let Ok(v) = HeaderValue::from_bytes(range.as_bytes()) {
            up = up.header(header::RANGE, v);
        }
    }
    if let Some(if_range) = headers.get(header::IF_RANGE) {
        if let Ok(v) = HeaderValue::from_bytes(if_range.as_bytes()) {
            up = up.header(header::IF_RANGE, v);
        }
    }

    let started = std::time::Instant::now();
    let resp = up.send().await?;
    let status = resp.status();

    debug!(
        host = %host,
        %status,
        ms = started.elapsed().as_millis() as u64,
        range = ?headers.get(header::RANGE),
        "proxy upstream"
    );

    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        warn!(
            %status, host = %host,
            body = %body.chars().take(120).collect::<String>(),
            "proxy upstream rejected"
        );
        return Err(ApiError::Upstream {
            status: status.as_u16(),
            body: body.chars().take(400).collect(),
        });
    }

    let mut out = Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "Content-Range, Content-Length, Accept-Ranges",
        );
    copy_headers(&resp, &mut out);

    if method == Method::HEAD {
        return Ok(out
            .body(Body::empty())
            .map_err(|e| ApiError::Decode(e.to_string()))?);
    }

    let stream = resp.bytes_stream();
    Ok(out
        .body(Body::from_stream(stream))
        .map_err(|e| ApiError::Decode(e.to_string()))?)
}

pub async fn stream(
    State(c): State<AppState>,
    method: Method,
    headers: HeaderMap,
    Query(q): Query<ProxyQ>,
) -> ApiResult<Response> {
    forward(&c, &method, &headers, &q.url).await
}

pub async fn subtitle(State(c): State<AppState>, Query(q): Query<ProxyQ>) -> ApiResult<Response> {
    let parsed =
        reqwest::Url::parse(&q.url).map_err(|e| ApiError::BadRequest(format!("invalid url: {e}")))?;
    if parsed.scheme() != "https" {
        return Err(ApiError::BadRequest("only https urls are proxied".into()));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ApiError::BadRequest("url has no host".into()))?
        .to_string();
    if !host_allowed(&host) {
        return Err(ApiError::BadRequest(format!(
            "host {host} is not an allowed media CDN"
        )));
    }

    let resp = c
        .media_client()
        .get(parsed)
        .timeout(Duration::from_secs(60))
        .header(header::USER_AGENT, c.media_user_agent())
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(ApiError::Upstream {
            status: status.as_u16(),
            body: String::new(),
        });
    }
    let srt = resp.text().await?;

    let mut vtt = String::with_capacity(srt.len() + 16);
    vtt.push_str("WEBVTT\n\n");
    for line in srt.lines() {
        if line.contains("-->") {
            vtt.push_str(&line.replace(',', "."));
        } else {
            vtt.push_str(line);
        }
        vtt.push('\n');
    }

    Ok((
        [
            (header::CONTENT_TYPE, "text/vtt; charset=utf-8"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        vtt,
    )
        .into_response())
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

pub async fn play(
    State(c): State<AppState>,
    method: Method,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<PlayQ>,
) -> ApiResult<Response> {
    let id = crate::routes::validate_id(&id)?;
    let se = q.se.unwrap_or(0);
    let ep = q.ep.unwrap_or(0);
    let url = c
        .signed_url(&id, se, ep, q.res)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("no stream for subject {id}")))?;
    forward(&c, &method, &headers, &url).await
}

pub async fn play_url(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PlayQ>,
) -> ApiResult<Response> {
    let id = crate::routes::validate_id(&id)?;
    let se = q.se.unwrap_or(0);
    let ep = q.ep.unwrap_or(0);
    let url = c
        .signed_url(&id, se, ep, q.res)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("no stream for subject {id}")))?;
    let body = serde_json::json!({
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
