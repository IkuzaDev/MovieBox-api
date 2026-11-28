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

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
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
        .route(
            "/api/proxy/stream",
            get(crate::proxy::stream).head(crate::proxy::stream),
        )
        .route("/api/proxy/subtitle", get(crate::proxy::subtitle))
        .route(
            "/api/stream/:id",
            get(crate::proxy::play).head(crate::proxy::play),
        )
        .route("/api/stream/:id/url", get(crate::proxy::play_url))
        .route("/api/egress", get(egress))
        .route("/", get(crate::player::index))
        .route("/player/:id", get(crate::player::page))
        .route("/api/image", get(image_proxy))
        .fallback(not_found)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn not_found() -> ApiError {
    ApiError::NotFound("no such route".into())
}

// ---------------------------------------------------------------- meta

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

// ---------------------------------------------------------------- feeds

async fn egress(State(c): State<AppState>) -> Json<Value> {
    let (api, media) = c.egress_ips().await;
    let agree = match (&api, &media) {
        (Some(a), Some(m)) => a == m,
        _ => false,
    };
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
    let v = c
        .get_json_vc(&format!("{BFF}/subject-api/bottom-tab"), q.vc)
        .await?;
    Ok(Json(v))
}

/// `?vc=` selects a server-side config bucket. Only `version_code` inside
/// `x-client-info` matters — `version_name` and the UA's version segment are
/// ignored by the gateway.
#[derive(Deserialize)]
struct VcQ {
    #[serde(default)]
    vc: Option<u32>,
}

#[derive(Deserialize)]
struct HomeQ {
    #[serde(default = "one")]
    tab_id: i64,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "d24")]
    page_size: i64,
    #[serde(default)]
    host: Option<String>,
}
fn one() -> i64 {
    1
}
fn d24() -> i64 {
    24
}

async fn home(State(c): State<AppState>, Query(q): Query<HomeQ>, Query(v): Query<VcQ>) -> ApiResult<Json<Value>> {
    let host = q.host.unwrap_or_else(|| "api.inmoviebox.com".to_string());
    let path = format!(
        "{BFF}/tab-operating?host={host}&page={}&pageSize={}&tabId={}",
        q.page.max(1),
        q.page_size.clamp(1, 60),
        q.tab_id
    );
    Ok(Json(c.get_json_vc(&path, v.vc).await?))
}

#[derive(Deserialize)]
struct SearchQ {
    q: String,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "d20")]
    per_page: i64,
    /// 0 = all, 1 = movie, 2 = series, 9 = ugc/shorts
    #[serde(default)]
    r#type: i64,
}
fn d20() -> i64 {
    20
}

async fn search(State(c): State<AppState>, Query(q): Query<SearchQ>, Query(v): Query<VcQ>) -> ApiResult<Json<Value>> {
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
    Ok(Json(c.post_json_vc(&format!("{BFF}/subject-api/search/v2"), body, v.vc).await?))
}

#[derive(Deserialize)]
struct SuggestQ {
    q: String,
}

async fn suggest(State(c): State<AppState>, Query(q): Query<SuggestQ>) -> ApiResult<Json<Value>> {
    if q.q.trim().is_empty() {
        return Err(ApiError::BadRequest("q must not be empty".into()));
    }
    let path = format!("{BFF}/subject-api/search-rank?keyword={}", urlencode(q.q.trim()));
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
    #[serde(default = "d20")]
    per_page: i64,
}

async fn rankings(State(c): State<AppState>, Query(q): Query<RankQ>) -> ApiResult<Json<Value>> {
    let mut path = format!(
        "{BFF}/tab/ranking-list?tabId={}&page={}&perPage={}",
        q.tab_id.unwrap_or(0),
        q.page.max(1),
        q.per_page.clamp(1, 50)
    );
    if let Some(ct) = q.category_type {
        path.push_str(&format!("&categoryType={}", urlencode(&ct)));
    }
    Ok(Json(c.get_json(&path).await?))
}

#[derive(Deserialize)]
struct PageQ {
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "d20")]
    per_page: i64,
}

async fn trending(State(c): State<AppState>, Query(q): Query<PageQ>) -> ApiResult<Json<Value>> {
    let body = json!({ "page": q.page.max(1), "perPage": q.per_page.clamp(1, 40) });
    Ok(Json(c.post_json(&format!("{BFF}/subject-api/trending/v2"), body).await?))
}

async fn top_rec(State(c): State<AppState>, Query(q): Query<PageQ>) -> ApiResult<Json<Value>> {
    let body = json!({ "page": q.page.max(1), "perPage": q.per_page.clamp(1, 40) });
    Ok(Json(c.post_json(&format!("{BFF}/subject-api/top-rec"), body).await?))
}

// ---------------------------------------------------------------- filter / browse

#[derive(Deserialize)]
struct FilterQ {
    #[serde(default = "two")]
    tab_id: i64,
    #[serde(default)]
    subject_type: Option<i64>,
}
fn two() -> i64 {
    2
}

async fn filters(State(c): State<AppState>, Query(q): Query<FilterQ>) -> ApiResult<Json<Value>> {
    let mut path = format!("{BFF}/subject-api/filter-items?tabId={}", q.tab_id);
    if let Some(st) = q.subject_type {
        path.push_str(&format!("&subjectType={st}"));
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
    /// 1 = movie, 2 = series, 8 = anime
    #[serde(default = "one")]
    subject_type: i64,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "d20")]
    per_page: i64,
}

async fn browse(State(c): State<AppState>, Query(q): Query<BrowseQ>, Query(v): Query<VcQ>) -> ApiResult<Json<Value>> {
    // The gateway reads filter values as top-level body keys, not nested under
    // `filterType` — a nested object is silently ignored and every call returns
    // the unfiltered default feed.
    let mut body = json!({
        "page": q.page.max(1),
        "perPage": q.per_page.clamp(1, 50),
        "subjectType": q.subject_type,
    });
    let map = body.as_object_mut().expect("object literal");
    let mut set = |key: &str, val: Option<String>| {
        if let Some(v) = val {
            if !v.is_empty() && v != "All" {
                map.insert(key.to_string(), Value::String(v));
            }
        }
    };
    set("genre", q.genre);
    set("country", q.country);
    set("year", q.year);
    set("classify", q.classify);
    set("sort", q.sort);
    set("payType", q.pay_type);

    Ok(Json(c.post_json_vc(&format!("{BFF}/subject-api/list"), body, v.vc).await?))
}

// ---------------------------------------------------------------- detail

async fn detail(State(c): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let path = format!("{BFF}/subject-api/get?subjectId={id}");
    Ok(Json(c.get_json(&path).await?))
}

async fn seasons(State(c): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let path = format!("{BFF}/subject-api/season-info?subjectId={id}");
    Ok(Json(c.get_json(&path).await?))
}

async fn dubs(State(c): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let path = format!("{BFF}/subject-api/dub-info?subjectId={id}");
    Ok(Json(c.get_json(&path).await?))
}

#[derive(Deserialize)]
struct ResourceQ {
    #[serde(default)]
    se: Option<i64>,
    #[serde(default)]
    ep: Option<i64>,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "d20")]
    per_page: i64,
}

async fn resources(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<ResourceQ>,
) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let path = match (q.se, q.ep) {
        (Some(se), Some(ep)) => format!(
            "{BFF}/subject-api/resource/v2?subjectId={id}&se={se}&epFrom={ep}&epTo={ep}&page={}&perPage={}",
            q.page.max(1),
            q.per_page.clamp(1, 50)
        ),
        _ => format!(
            "{BFF}/subject-api/resource?subjectId={id}&page={}&perPage={}",
            q.page.max(1),
            q.per_page.clamp(1, 50)
        ),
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

/// Resolve playable streams only.
///
/// `GET /api/movie/{id}/stream?resolution=1080&se=&ep=`
///
/// Every rendition returned here plays, and each carries a ready-to-use proxy path.
/// The vendor's decoys are filtered out rather than surfaced: `play-info` and
/// `resource.resourceLink` hand every title the same 23-second upgrade notice living
/// on `macdn.aoneroom.com`, so that host is excluded, as is any rendition whose
/// runtime is under two minutes. Nothing playable means 404, not an empty list.
async fn stream(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<StreamQ>,
) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let se = q.se.unwrap_or(0);
    let ep = q.ep.unwrap_or(0);

    let items = real_streams(&c, &id, se, ep).await?;

    let mut streams: Vec<Value> = Vec::new();
    for item in items.as_array().into_iter().flatten() {
        let episode_title = item.get("epTitle").and_then(Value::as_str).unwrap_or("");
        for r in item
            .get("resources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(url) = r.get("url").and_then(Value::as_str) else {
                continue;
            };
            let Ok(parsed) = reqwest::Url::parse(url) else {
                continue;
            };
            let host = parsed.host_str().unwrap_or("");
            // Decoy guard: the upgrade-notice clip lives on macdn and is always short.
            if host.contains("macdn.aoneroom.com") {
                continue;
            }
            if !crate::proxy::host_allowed(host) {
                continue;
            }
            let duration = r.get("duration").and_then(Value::as_i64).unwrap_or(0);
            if duration > 0 && duration < 120 {
                continue;
            }
            let resolution = r
                .get("resolutions")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);

            streams.push(json!({
                "resolution": resolution,
                "codec": r.get("codecName"),
                "format": r.get("format"),
                "size_bytes": r.get("size"),
                "duration_seconds": r.get("duration"),
                "episode_title": episode_title,
                "ugc_video_id": item.get("ugcVideoId"),
                "url": url,
                "proxy": crate::proxy::proxied(url),
            }));
        }
    }

    // Highest first, so `chosen` without a `resolution` hint is the best available.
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

    // Top-level `url`/`proxy` mirror the chosen rendition so a client can read one
    // field pair and play; `streams` lists the alternatives, all playable.
    Ok(Json(json!({
        "ok": true,
        "subject_id": id,
        "season": se,
        "episode": ep,
        "requested_resolution": wanted,
        "resolution": chosen.get("resolution"),
        "url": chosen.get("url"),
        "proxy": chosen.get("proxy"),
        "player": format!("/player/{id}?res={}", chosen.get("resolution").and_then(Value::as_i64).unwrap_or(0)),
        "count": streams.len(),
        "streams": streams,
        "note": "signed urls carry ?t=<epoch> and expire in about an hour; `proxy` re-mints on every request"
    })))
}

/// Real playable renditions via the app's own download route.
///
/// `ugc/video/first-by-subject` maps a `subjectId` to the UGC video that carries
/// it; `ugc/video/download` then returns signed `bcdn.hakunaymatata.com` MP4s with
/// true sizes and runtimes. For series the first-by-subject result is one episode
/// inside a collection, so `ugc/collection/download-list` is paged to the wanted
/// episode. Signed URLs carry a `t=` epoch and expire in about an hour.
async fn real_streams(c: &ApiClient, id: &str, se: i64, ep: i64) -> ApiResult<Value> {
    let first_path = format!("{BFF}/ugc/video/first-by-subject?subjectId={id}");
    // A subject the UGC layer does not know answers `400 PARAMS_ERROR empty ugcVideoId`.
    // That is a missing title, not a broken upstream, so surface it as 404.
    let first = match c.get_json(&first_path).await {
        Ok(v) => v,
        // `400 PARAMS_ERROR empty ugcVideoId` arrives as an upstream HTTP 400.
        // That is a missing title, not a broken gateway, so surface it as 404.
        Err(ApiError::Upstream { body, .. }) if body.contains("ugcVideoId") => {
            return Err(ApiError::NotFound(format!(
                "subject {id} has no playable source"
            )))
        }
        Err(ApiError::Gateway(msg)) if msg.contains("ugcVideoId") => {
            return Err(ApiError::NotFound(format!(
                "subject {id} has no playable source"
            )))
        }
        Err(e) => return Err(e),
    };
    let data = first.get("data").cloned().unwrap_or_else(|| json!({}));
    // An unknown subject answers `200` with `ugcVideoId: "0"` and an empty title —
    // the real 400 only fires on the *next* call. Catch the sentinel here.
    let ugc_id = data
        .get("ugcVideoId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "0")
        .ok_or_else(|| ApiError::NotFound(format!("subject {id} has no playable source")))?;

    // Series: walk the collection until the requested season/episode shows up.
    let collection = data.get("belongToCollection").filter(|v| !v.is_null());
    let want_ep = ep.max(1);
    if let Some(coll) = collection {
        if se > 0 && want_ep > 0 {
            if let Some(cid) = coll.get("collectionId").and_then(Value::as_str) {
                for page in 1..=8 {
                    let list_path = format!(
                        "{BFF}/ugc/collection/download-list?collectionId={cid}&page={page}&perPage=20"
                    );
                    let listed = c.get_json(&list_path).await?;
                    if let Some(items) = listed.pointer("/data/items").and_then(Value::as_array) {
                        for item in items {
                            let title = item.get("epTitle").and_then(Value::as_str).unwrap_or("");
                            if ep_matches(title, se, want_ep) {
                                return Ok(json!([item.clone()]));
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
            }
        }
    }

    let dl_path = format!("{BFF}/ugc/video/download?ugcVideoId={ugc_id}");
    let dl = c.get_json(&dl_path).await?;
    let items = dl.pointer("/data/items").cloned().unwrap_or_else(|| json!([]));

    // Fall back to the first episode of the collection when the exact one is missing.
    if items.as_array().map(|a| a.is_empty()).unwrap_or(true) {
        if let Some(cid) = collection.and_then(|c| c.get("collectionId")).and_then(Value::as_str) {
            let list_path = format!("{BFF}/ugc/collection/download-list?collectionId={cid}&page=1&perPage=1");
            if let Ok(listed) = c.get_json(&list_path).await {
                if let Some(first_item) = listed.pointer("/data/items/0") {
                    return Ok(json!([first_item.clone()]));
                }
            }
        }
    }
    Ok(items)
}

/// `epTitle` is formatted like `S1EP1`, `S2EP13`, sometimes with a suffix.
pub fn ep_matches(title: &str, se: i64, ep: i64) -> bool {
    let upper = title.to_uppercase();
    let needle = format!("S{se}EP{ep}");
    if upper.contains(&needle) {
        return true;
    }
    // Tolerate `S01EP01` zero-padding.
    let padded = format!("S{:02}EP{:02}", se, ep);
    upper.contains(&padded)
}

/// Direct signed CDN urls for a title/episode — no play-info detour.
async fn download(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<StreamQ>,
) -> ApiResult<Json<Value>> {
    let id = validate_id(&id)?;
    let se = q.se.unwrap_or(0);
    let ep = q.ep.unwrap_or(0);
    let items = real_streams(&c, &id, se, ep).await?;

    let mut out: Vec<Value> = Vec::new();
    for item in items.as_array().into_iter().flatten() {
        for r in item.get("resources").and_then(Value::as_array).into_iter().flatten() {
            out.push(json!({
                "resolution": r.get("resolutions").and_then(Value::as_str)
                    .and_then(|s| s.parse::<i64>().ok()).unwrap_or(0),
                "codec": r.get("codecName"),
                "format": r.get("format"),
                "size_bytes": r.get("size"),
                "duration_seconds": r.get("duration"),
                "url": r.get("url"),
                "episode_title": item.get("epTitle"),
                "ugc_video_id": item.get("ugcVideoId"),
            }));
        }
    }
    out.sort_by_key(|v| -v.get("resolution").and_then(Value::as_i64).unwrap_or(0));

    Ok(Json(json!({
        "ok": true,
        "subject_id": id,
        "season": se,
        "episode": ep,
        "count": out.len(),
        "streams": out,
        "note": "signed urls carry ?t=<epoch> and expire in about an hour; re-request to refresh"
    })))
}

#[derive(Deserialize)]
struct CollQ {
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "d20")]
    per_page: i64,
}

/// Every downloadable episode of a UGC collection, one page at a time.
async fn collection_episodes(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<CollQ>,
) -> ApiResult<Json<Value>> {
    let cid = id.trim();
    if !cid.chars().all(|ch| ch.is_ascii_digit()) || cid.len() < 10 {
        return Err(ApiError::BadRequest("collectionId must be numeric".into()));
    }
    let path = format!(
        "{BFF}/ugc/collection/download-list?collectionId={cid}&page={}&perPage={}",
        q.page.max(1),
        q.per_page.clamp(1, 30)
    );
    Ok(Json(c.get_json(&path).await?))
}

#[derive(Deserialize)]
struct CaptionQ {
    #[serde(default)]
    se: Option<i64>,
    #[serde(default)]
    ep: Option<i64>,
    /// `srt` (default) returns the original SubRip, `vtt` converts for `<track>`.
    #[serde(default)]
    format: Option<String>,
    /// When set, stream that language's file instead of listing.
    #[serde(default)]
    lang: Option<String>,
}

/// `GET /api/movie/{id}/subtitles?se=1&ep=5` — list available caption tracks.
/// `GET /api/movie/{id}/subtitles?se=1&ep=5&lang=en&format=vtt` — the file itself.
async fn subtitles(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<CaptionQ>,
) -> ApiResult<Response> {
    let id = validate_id(&id)?;
    let se = q.se.unwrap_or(0);
    let ep = q.ep.unwrap_or(0);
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

    let want = lang.to_ascii_lowercase();
    let track = tracks
        .iter()
        .find(|t| {
            t.get("lan")
                .and_then(Value::as_str)
                .map(|l| l.eq_ignore_ascii_case(&want))
                .unwrap_or(false)
        })
        .or_else(|| {
            tracks.iter().find(|t| {
                t.get("lan_name")
                    .and_then(Value::as_str)
                    .map(|l| l.eq_ignore_ascii_case(&want))
                    .unwrap_or(false)
            })
        })
        .ok_or_else(|| {
            let have: Vec<&str> = tracks
                .iter()
                .filter_map(|t| t.get("lan").and_then(Value::as_str))
                .collect();
            ApiError::NotFound(format!(
                "no caption track {lang:?}; available: {}",
                have.join(", ")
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
        .map(|f| f.eq_ignore_ascii_case("vtt"))
        .unwrap_or(false);
    if as_vtt {
        crate::proxy::subtitle(State(c), Query(crate::proxy::ProxyQ { url })).await
    } else {
        // Hand back the raw SubRip bytes with a type a player will accept.
        let body = c.get_bytes(&url).await?;
        Ok((
            [(header::CONTENT_TYPE, "application/x-subrip; charset=utf-8")],
            body,
        )
            .into_response())
    }
}

// ---------------------------------------------------------------- helpers

pub fn validate_id(raw: &str) -> ApiResult<String> {
    let id = raw.trim();
    let ok = (10..=21).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit());
    if ok {
        Ok(id.to_string())
    } else {
        Err(ApiError::BadRequest(format!(
            "subjectId must be 10-21 digits, got {id:?}"
        )))
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[derive(Deserialize)]
struct ImageQ {
    url: String,
}

/// Cover images live on `pbcdn.aoneroom.com`, which sends no CORS headers; a 307
/// keeps the browser on our origin for the request while the bytes still come
/// from the CDN.
async fn image_proxy(Query(q): Query<ImageQ>) -> Response {
    match reqwest::Url::parse(&q.url) {
        Ok(u) if u.scheme() == "https" && u.host_str().map(|h| h.ends_with("aoneroom.com")).unwrap_or(false) => {
            Redirect::temporary(&q.url).into_response()
        }
        _ => (StatusCode::BAD_REQUEST, "only https://*.aoneroom.com images are proxied").into_response(),
    }
}
