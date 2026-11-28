use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::{cors::CorsLayer, trace::TraceLayer};

use crate::client::ApiClient;
use crate::error::{ApiError, ApiResult};

pub type AppState = Arc<ApiClient>;

pub const BFF: &str = "/wefeed-mobile-bff";

const DEFAULT_HOST: &str = "api.inmoviebox.com";
const SUBRIP: &str = "application/x-subrip; charset=utf-8";

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/egress", get(egress))
        .route("/api/tabs", get(tabs))
        .route("/api/home", get(home))
        .route("/api/search", get(search))
        .route("/api/search/suggest", get(suggest))
        .route("/api/search/rank", get(rankings))
        .route("/api/trending", get(trending))
        .route("/api/top", get(top_rec))
        .route("/api/browse", get(browse))
        .route("/api/filters", get(filters))
        .route("/api/movie/:id", get(detail))
        .route("/api/movie/:id/seasons", get(seasons))
        .route("/api/movie/:id/dubs", get(dubs))
        .route("/api/movie/:id/subtitles", get(subtitles))
        .route("/api/movie/:id/captions", get(subtitles))
        .route("/api/movie/:id/resources", get(resources))
        .route("/api/movie/:id/stream", get(stream))
        .route("/api/movie/:id/download", get(download))
        .route("/api/collection/:id/episodes", get(collection_episodes))
        .route("/api/proxy/stream", get(crate::proxy::stream).head(crate::proxy::stream))
        .route("/api/proxy/subtitle", get(crate::proxy::subtitle))
        .route("/api/stream/:id", get(crate::proxy::play).head(crate::proxy::play))
        .route("/api/stream/:id/url", get(crate::proxy::play_url))
        .route("/api/image", get(image_proxy))
        .route("/", get(crate::player::index))
        .route("/player/:id", get(crate::player::page))
        .fallback(not_found)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn not_found() -> ApiError {
    ApiError::NotFound("no such route".into())
}

mod defaults {
    pub fn one() -> i64 {
        1
    }

    pub fn two() -> i64 {
        2
    }

    pub fn twenty() -> i64 {
        20
    }

    pub fn twenty_four() -> i64 {
        24
    }
}

use defaults::{one, twenty, twenty_four, two};

#[derive(Deserialize)]
struct VcQ {
    #[serde(default)]
    vc: Option<u32>,
}

async fn health(State(c): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "service": "moviebox-api",
        "version": env!("CARGO_PKG_VERSION"),
        "upstream": c.base(),
        "identity": {
            "package": c.identity().package_name,
            "version_name": c.identity().version_name,
            "version_code": c.identity().version_code,
            "device_id": c.identity().device_id,
        },
        "egress": {
            "api": c.proxy_mode(),
            "media_proxied": c.media_proxied(),
            "media_proxy": true,
            "detail": "GET /api/egress for live IP comparison of both pools",
        },
        "endpoints": [
            "GET  /api/tabs",
            "GET  /api/home?tab_id=1&page=1&page_size=24",
            "GET  /api/search?q=avatar&page=1&per_page=20",
            "GET  /api/search/suggest?q=ava",
            "GET  /api/search/rank?category_type=&page=1",
            "GET  /api/trending?page=1&per_page=20",
            "GET  /api/top?page=1&per_page=20",
            "GET  /api/browse?genre=Action&country=India&year=2026&sort=Rating&page=1&per_page=20",
            "GET  /api/filters?tab_id=2",
            "GET  /api/movie/{subjectId}",
            "GET  /api/movie/{subjectId}/seasons",
            "GET  /api/movie/{subjectId}/dubs",
            "GET  /api/movie/{subjectId}/resources?se=0&ep=0&page=1&per_page=20",
            "GET  /api/movie/{subjectId}/stream?se=0&ep=0&resolution=1080",
            "GET  /api/movie/{subjectId}/download?se=0&ep=0",
            "GET  /api/collection/{collectionId}/episodes?page=1&per_page=20",
            "GET  /api/stream/{subjectId}?res=1080&se=1&ep=5   (proxied bytes, Range-aware)",
            "GET  /api/stream/{subjectId}/url?res=1080          (signed url + proxied path)",
            "GET  /api/proxy/stream?url=<signed cdn url>        (raw passthrough)",
            "GET  /api/image?url=https://pbcdn.aoneroom.com/..."
        ]
    }))
}

async fn egress(State(c): State<AppState>) -> Json<Value> {
    let (api, media) = c.egress_ips().await;
    let agree = matches!((&api, &media), (Some(a), Some(m)) if a == m);

    Json(json!({
        "ok": true,
        "api_pool": api,
        "media_pool": media,
        "same_egress": agree,
        "configured_proxy": c.proxy_mode(),
        "note": if agree {
            "api and media leave from the same IP; signed CDN urls will validate"
        } else {
            "pools disagree — set MOVIEBOX_PROXY so both use the same egress"
        }
    }))
}

async fn tabs(State(c): State<AppState>, Query(q): Query<VcQ>) -> ApiResult<Json<Value>> {
    let path = format!("{BFF}/subject-api/bottom-tab");
    Ok(Json(c.get_json_vc(&path, q.vc).await?))
}

#[derive(Deserialize)]
struct HomeQ {
    #[serde(default = "one")]
    tab_id: i64,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty_four")]
    page_size: i64,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    vc: Option<u32>,
}

async fn home(State(c): State<AppState>, Query(q): Query<HomeQ>) -> ApiResult<Json<Value>> {
    let path = format!(
        "{BFF}/tab-operating?host={}&page={}&pageSize={}&tabId={}",
        q.host.as_deref().unwrap_or(DEFAULT_HOST),
        q.page.max(1),
        q.page_size.clamp(1, 60),
        q.tab_id
    );
    Ok(Json(c.get_json_vc(&path, q.vc).await?))
}

#[derive(Deserialize)]
struct SearchQ {
    q: String,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    per_page: i64,
    #[serde(default)]
    r#type: i64,
    #[serde(default)]
    vc: Option<u32>,
}

async fn search(State(c): State<AppState>, Query(q): Query<SearchQ>) -> ApiResult<Json<Value>> {
    let keyword = q.q.trim();
    if keyword.is_empty() {
        return Err(ApiError::BadRequest("q must not be empty".into()));
    }
    let body = json!({
        "page": q.page.max(1),
        "perPage": q.per_page.clamp(1, 40),
        "keyword": keyword,
        "type": q.r#type,
    });
    let path = format!("{BFF}/subject-api/search/v2");
    Ok(Json(c.post_json_vc(&path, body, q.vc).await?))
}

#[derive(Deserialize)]
struct SuggestQ {
    q: String,
}

async fn suggest(State(c): State<AppState>, Query(q): Query<SuggestQ>) -> ApiResult<Json<Value>> {
    let keyword = q.q.trim();
    if keyword.is_empty() {
        return Err(ApiError::BadRequest("q must not be empty".into()));
    }
    let path = format!("{BFF}/subject-api/search-rank?keyword={}", urlencode(keyword));
    Ok(Json(c.get_json(&path).await?))
}

#[derive(Deserialize)]
struct RankQ {
    #[serde(default)]
    category_type: Option<String>,
    #[serde(default)]
    tab_id: Option<i64>,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    per_page: i64,
}

async fn rankings(State(c): State<AppState>, Query(q): Query<RankQ>) -> ApiResult<Json<Value>> {
    let mut path = format!(
        "{BFF}/tab/ranking-list?tabId={}&page={}&perPage={}",
        q.tab_id.unwrap_or(0),
        q.page.max(1),
        q.per_page.clamp(1, 50)
    );
    if let Some(category) = q.category_type.as_deref() {
        path.push_str(&format!("&categoryType={}", urlencode(category)));
    }
    Ok(Json(c.get_json(&path).await?))
}

#[derive(Deserialize)]
struct PageQ {
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    per_page: i64,
}

async fn trending(State(c): State<AppState>, Query(q): Query<PageQ>) -> ApiResult<Json<Value>> {
    let body = json!({ "page": q.page.max(1), "perPage": q.per_page.clamp(1, 40) });
    let path = format!("{BFF}/subject-api/trending/v2");
    Ok(Json(c.post_json(&path, body).await?))
}

async fn top_rec(State(c): State<AppState>, Query(q): Query<PageQ>) -> ApiResult<Json<Value>> {
    let body = json!({ "page": q.page.max(1), "perPage": q.per_page.clamp(1, 40) });
    let path = format!("{BFF}/subject-api/top-rec");
    Ok(Json(c.post_json(&path, body).await?))
}

#[derive(Deserialize)]
struct FilterQ {
    #[serde(default = "two")]
    tab_id: i64,
    #[serde(default)]
    subject_type: Option<i64>,
}

async fn filters(State(c): State<AppState>, Query(q): Query<FilterQ>) -> ApiResult<Json<Value>> {
    let mut path = format!("{BFF}/subject-api/filter-items?tabId={}", q.tab_id);
    if let Some(subject_type) = q.subject_type {
        path.push_str(&format!("&subjectType={subject_type}"));
    }
    Ok(Json(c.get_json(&path).await?))
}

#[derive(Deserialize)]
struct BrowseQ {
    #[serde(default)]
    genre: Option<String>,
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    year: Option<String>,
    #[serde(default)]
    classify: Option<String>,
    #[serde(default)]
    sort: Option<String>,
    #[serde(default)]
    pay_type: Option<String>,
    #[serde(default = "one")]
    subject_type: i64,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    per_page: i64,
    #[serde(default)]
    vc: Option<u32>,
}

async fn browse(State(c): State<AppState>, Query(q): Query<BrowseQ>) -> ApiResult<Json<Value>> {
    let mut body = json!({
        "page": q.page.max(1),
        "perPage": q.per_page.clamp(1, 50),
        "subjectType": q.subject_type,
    });

    let filter = body.as_object_mut().expect("object literal");
    let mut put = |key: &str, value: Option<String>| {
        if let Some(v) = value {
            if !v.is_empty() && v != "All" {
                filter.insert(key.to_string(), Value::String(v));
            }
        }
    };
    put("genre", q.genre);
    put("country", q.country);
    put("year", q.year);
    put("classify", q.classify);
    put("sort", q.sort);
    put("payType", q.pay_type);

    let path = format!("{BFF}/subject-api/list");
    Ok(Json(c.post_json_vc(&path, body, q.vc).await?))
}

async fn detail(State(c): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    Ok(Json(
        c.get_json(&format!("{BFF}/subject-api/get?subjectId={id}"))
            .await?,
    ))
}

async fn seasons(State(c): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    Ok(Json(
        c.get_json(&format!("{BFF}/subject-api/season-info?subjectId={id}"))
            .await?,
    ))
}

async fn dubs(State(c): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    Ok(Json(
        c.get_json(&format!("{BFF}/subject-api/dub-info?subjectId={id}"))
            .await?,
    ))
}

#[derive(Deserialize)]
struct ResourceQ {
    #[serde(default)]
    se: Option<i64>,
    #[serde(default)]
    ep: Option<i64>,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    per_page: i64,
}

async fn resources(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<ResourceQ>,
) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let (page, per_page) = (q.page.max(1), q.per_page.clamp(1, 50));

    let path = match (q.se, q.ep) {
        (Some(se), Some(ep)) => format!(
            "{BFF}/subject-api/resource/v2?subjectId={id}&se={se}&epFrom={ep}&epTo={ep}&page={page}&perPage={per_page}"
        ),
        _ => format!("{BFF}/subject-api/resource?subjectId={id}&page={page}&perPage={per_page}"),
    };
    Ok(Json(c.get_json(&path).await?))
}

#[derive(Deserialize)]
struct StreamQ {
    #[serde(default)]
    se: Option<i64>,
    #[serde(default)]
    ep: Option<i64>,
    #[serde(default)]
    resolution: Option<i64>,
}

#[derive(Deserialize)]
struct CollQ {
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    per_page: i64,
}

#[derive(Deserialize)]
struct CaptionQ {
    #[serde(default)]
    se: Option<i64>,
    #[serde(default)]
    ep: Option<i64>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    lang: Option<String>,
}

#[derive(Deserialize)]
struct ImageQ {
    url: String,
}

async fn stream(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<StreamQ>,
) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let (se, ep) = (q.se.unwrap_or(0), q.ep.unwrap_or(0));
    let items = real_streams(&c, &id, se, ep).await?;

    let mut streams = collect_renditions(&items, true);
    streams.sort_by_key(|v| -v.get("resolution").and_then(Value::as_i64).unwrap_or(0));
    streams.dedup_by(|a, b| {
        a.get("resolution") == b.get("resolution") && a.get("url") == b.get("url")
    });

    if streams.is_empty() {
        return Err(ApiError::NotFound(format!(
            "no playable rendition for subject {id} (se={se} ep={ep})"
        )));
    }

    let wanted = q.resolution;
    let chosen = wanted
        .and_then(|w| {
            streams
                .iter()
                .find(|s| s.get("resolution").and_then(Value::as_i64) == Some(w))
                .cloned()
        })
        .unwrap_or_else(|| streams[0].clone());

    Ok(Json(json!({
        "ok": true,
        "subject_id": id,
        "season": se,
        "episode": ep,
        "requested_resolution": wanted,
        "resolution": chosen.get("resolution"),
        "url": chosen.get("url"),
        "proxy": chosen.get("proxy"),
        "player": format!(
            "/player/{id}?res={}",
            chosen.get("resolution").and_then(Value::as_i64).unwrap_or(0)
        ),
        "count": streams.len(),
        "streams": streams,
        "note": "signed urls carry ?t=<epoch> and expire in about an hour; `proxy` re-mints on every request"
    })))
}

async fn download(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<StreamQ>,
) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let (se, ep) = (q.se.unwrap_or(0), q.ep.unwrap_or(0));
    let items = real_streams(&c, &id, se, ep).await?;

    let mut streams = collect_renditions(&items, false);
    streams.sort_by_key(|v| -v.get("resolution").and_then(Value::as_i64).unwrap_or(0));

    Ok(Json(json!({
        "ok": true,
        "subject_id": id,
        "season": se,
        "episode": ep,
        "count": streams.len(),
        "streams": streams,
        "note": "signed urls carry ?t=<epoch> and expire in about an hour; re-request to refresh"
    })))
}

async fn collection_episodes(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<CollQ>,
) -> ApiResult<Json<Value>> {
    let cid = id.trim();
    if cid.len() < 10 || !cid.chars().all(|c| c.is_ascii_digit()) {
        return Err(ApiError::BadRequest("collectionId must be numeric".into()));
    }
    let path = format!(
        "{BFF}/ugc/collection/download-list?collectionId={cid}&page={}&perPage={}",
        q.page.max(1),
        q.per_page.clamp(1, 30)
    );
    Ok(Json(c.get_json(&path).await?))
}

async fn subtitles(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<CaptionQ>,
) -> ApiResult<Response> {
    let id = validate_id(&id)?;
    let (se, ep) = (q.se.unwrap_or(0), q.ep.unwrap_or(0));
    let tracks = c.captions(&id, se, ep).await?;

    let Some(lang) = q.lang.filter(|l| !l.trim().is_empty()) else {
        return Ok(Json(json!({
            "ok": true,
            "subject_id": id,
            "season": se,
            "episode": ep,
            "count": tracks.len(),
            "tracks": tracks,
            "note": "captions are per-resource; series often ship none. Add &lang=<code> to fetch a file."
        }))
        .into_response());
    };

    let wanted = lang.to_ascii_lowercase();
    let track = tracks
        .iter()
        .find(|t| matches_field(t, "lan", &wanted))
        .or_else(|| tracks.iter().find(|t| matches_field(t, "lan_name", &wanted)))
        .ok_or_else(|| {
            let available: Vec<&str> = tracks
                .iter()
                .filter_map(|t| t.get("lan").and_then(Value::as_str))
                .collect();
            ApiError::NotFound(format!(
                "no caption track {lang:?}; available: {}",
                available.join(", ")
            ))
        })?;

    let url = track
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::NotFound("track has no url".into()))?
        .to_string();

    let as_vtt = q
        .format
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("vtt"));

    if as_vtt {
        return crate::proxy::subtitle(State(c), Query(crate::proxy::ProxyQ { url })).await;
    }

    Ok((
        [(header::CONTENT_TYPE, SUBRIP)],
        c.get_bytes(&url).await?,
    )
        .into_response())
}

async fn image_proxy(Query(q): Query<ImageQ>) -> Response {
    match reqwest::Url::parse(&q.url) {
        Ok(u) if u.scheme() == "https" && host_is_aoneroom(&u) => {
            Redirect::temporary(&q.url).into_response()
        }
        _ => (
            StatusCode::BAD_REQUEST,
            "only https://*.aoneroom.com images are proxied",
        )
            .into_response(),
    }
}

fn host_is_aoneroom(url: &reqwest::Url) -> bool {
    url.host_str()
        .is_some_and(|h| h == "aoneroom.com" || h.ends_with(".aoneroom.com"))
}

fn matches_field(track: &Value, field: &str, wanted: &str) -> bool {
    track
        .get(field)
        .and_then(Value::as_str)
        .is_some_and(|v| v.eq_ignore_ascii_case(wanted))
}

async fn real_streams(c: &ApiClient, id: &str, se: i64, ep: i64) -> ApiResult<Value> {
    let first = c
        .get_json(&format!("{BFF}/ugc/video/first-by-subject?subjectId={id}"))
        .await
        .map_err(|e| match e {
            ApiError::Upstream { body, .. } if body.contains("ugcVideoId") => {
                ApiError::NotFound(format!("subject {id} has no playable source"))
            }
            ApiError::Gateway(msg) if msg.contains("ugcVideoId") => {
                ApiError::NotFound(format!("subject {id} has no playable source"))
            }
            other => other,
        })?;

    let data = first.get("data").cloned().unwrap_or_else(|| json!({}));
    let ugc_id = data
        .get("ugcVideoId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "0")
        .ok_or_else(|| ApiError::NotFound(format!("subject {id} has no playable source")))?;

    let collection = data
        .get("belongToCollection")
        .filter(|v| !v.is_null())
        .and_then(|v| v.get("collectionId"))
        .and_then(Value::as_str);

    if se > 0 && ep > 0 {
        if let Some(cid) = collection {
            if let Some(item) = find_episode(c, cid, se, ep.max(1)).await? {
                return Ok(json!([item]));
            }
        }
    }

    let download = c
        .get_json(&format!("{BFF}/ugc/video/download?ugcVideoId={ugc_id}"))
        .await?;
    let items = download
        .pointer("/data/items")
        .cloned()
        .unwrap_or_else(|| json!([]));

    if items.as_array().is_some_and(|a| a.is_empty()) {
        if let Some(cid) = collection {
            if let Some(item) = first_episode(c, cid).await? {
                return Ok(json!([item]));
            }
        }
    }

    Ok(items)
}

async fn find_episode(
    c: &ApiClient,
    cid: &str,
    se: i64,
    ep: i64,
) -> ApiResult<Option<Value>> {
    for page in 1..=8 {
        let listed = c
            .get_json(&format!(
                "{BFF}/ugc/collection/download-list?collectionId={cid}&page={page}&perPage=20"
            ))
            .await?;

        if let Some(items) = listed.pointer("/data/items").and_then(Value::as_array) {
            for item in items {
                let title = item.get("epTitle").and_then(Value::as_str).unwrap_or("");
                if ep_matches(title, se, ep) {
                    return Ok(Some(item.clone()));
                }
            }
        }

        let more = listed
            .pointer("/data/pager/hasMore")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !more {
            break;
        }
    }
    Ok(None)
}

async fn first_episode(c: &ApiClient, cid: &str) -> ApiResult<Option<Value>> {
    let listed = c
        .get_json(&format!(
            "{BFF}/ugc/collection/download-list?collectionId={cid}&page=1&perPage=1"
        ))
        .await?;
    Ok(listed.pointer("/data/items/0").cloned())
}

fn collect_renditions(items: &Value, with_proxy: bool) -> Vec<Value> {
    let mut out = Vec::new();

    for item in items.as_array().into_iter().flatten() {
        let episode_title = item.get("epTitle").and_then(Value::as_str).unwrap_or("");
        let ugc_video_id = item.get("ugcVideoId").cloned();

        for resource in item
            .get("resources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(url) = resource.get("url").and_then(Value::as_str) else {
                continue;
            };

            if with_proxy && !is_playable(url, resource) {
                continue;
            }

            let resolution = resource
                .get("resolutions")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);

            let mut entry = json!({
                "resolution": resolution,
                "codec": resource.get("codecName"),
                "format": resource.get("format"),
                "size_bytes": resource.get("size"),
                "duration_seconds": resource.get("duration"),
                "episode_title": episode_title,
                "ugc_video_id": ugc_video_id,
                "url": url,
            });

            if with_proxy {
                entry
                    .as_object_mut()
                    .expect("object literal")
                    .insert("proxy".into(), json!(crate::proxy::proxied(url)));
            }

            out.push(entry);
        }
    }

    out
}

fn is_playable(url: &str, resource: &Value) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("");

    if host.contains("macdn.aoneroom.com") || !crate::proxy::host_allowed(host) {
        return false;
    }

    match resource.get("duration").and_then(Value::as_i64) {
        Some(duration) if duration > 0 && duration < 120 => false,
        _ => true,
    }
}

pub fn ep_matches(title: &str, se: i64, ep: i64) -> bool {
    let upper = title.to_uppercase();
    upper.contains(&format!("S{se}EP{ep}")) || upper.contains(&format!("S{se:02}EP{ep:02}"))
}

pub fn validate_id(raw: &str) -> ApiResult<String> {
    let id = raw.trim();
    let valid = (10..=21).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
    if valid {
        Ok(id.to_string())
    } else {
        Err(ApiError::BadRequest(format!(
            "subjectId must be 10-21 digits, got {id:?}"
        )))
    }
}

fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
