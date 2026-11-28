use axum::{
    extract::{Path, Query, State},
    http::header,
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::Value;

use crate::error::ApiResult;
use crate::routes::{validate_id, AppState, BFF};

const STYLE: &str = "\
:root{color-scheme:dark}\
*{box-sizing:border-box}\
body{margin:0;background:#0b0b0d;color:#e8e8ea;font:15px/1.5 -apple-system,Segoe UI,Roboto,sans-serif}\
header{padding:14px 18px;border-bottom:1px solid #1e1e22;display:flex;gap:14px;align-items:center;flex-wrap:wrap}\
h1{font-size:16px;margin:0;font-weight:600;letter-spacing:.2px}\
.meta{color:#8a8a93;font-size:12px;text-transform:uppercase;letter-spacing:.6px}\
.chips{margin-left:auto;display:flex;gap:6px;flex-wrap:wrap}\
.chip{padding:5px 11px;border:1px solid #2a2a30;border-radius:999px;color:#9a9aa4;text-decoration:none;font-size:12px}\
.chip.on{background:#1f6feb;border-color:#1f6feb;color:#fff}\
.chip.off{border-style:dashed;color:#5a5a64;cursor:default}\
.chip:hover{border-color:#3a3a44;color:#e8e8ea}\
main{padding:18px}\
video{width:100%;max-height:calc(100vh - 150px);background:#000;border-radius:10px;outline:none}\
.foot{margin-top:10px;color:#6c6c76;font-size:12px;display:flex;gap:16px;flex-wrap:wrap}\
code{background:#17171b;padding:2px 6px;border-radius:4px;font-size:11px;color:#9ecbff}\
a{color:#6ea8fe}";

#[derive(Deserialize)]
pub struct PlayerQ {
    #[serde(default)]
    res: Option<i64>,
    #[serde(default)]
    se: Option<i64>,
    #[serde(default)]
    ep: Option<i64>,
    #[serde(default)]
    title: Option<String>,
}

fn esc(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn resolutions(stream: &Value) -> Vec<i64> {
    let mut list: Vec<i64> = stream
        .pointer("/data/items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|item| {
            item.get("resources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter_map(|r| {
            r.get("resolutions")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<i64>().ok())
        })
        .collect();
    list.sort_unstable();
    list.dedup();
    list
}

pub async fn page(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PlayerQ>,
) -> ApiResult<Response> {
    let id = validate_id(&id)?;
    let (se, ep) = (q.se.unwrap_or(0), q.ep.unwrap_or(0));

    let title = match q.title.filter(|t| !t.trim().is_empty()) {
        Some(t) => t,
        None => c
            .get_json(&format!("{BFF}/subject-api/get?subjectId={id}"))
            .await
            .ok()
            .and_then(|v| {
                v.pointer("/data/title")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| format!("Subject {id}")),
    };

    let available = match c
        .get_json(&format!("{BFF}/ugc/video/first-by-subject?subjectId={id}"))
        .await
    {
        Ok(first) => match first.pointer("/data/ugcVideoId").and_then(Value::as_str) {
            Some(ugc) => c
                .get_json(&format!("{BFF}/ugc/video/download?ugcVideoId={ugc}"))
                .await
                .map(|dl| resolutions(&dl))
                .unwrap_or_default(),
            None => Vec::new(),
        },
        Err(_) => Vec::new(),
    };

    let active = q.res.or_else(|| available.last().copied()).unwrap_or(1080);
    let suffix = if se > 0 || ep > 0 {
        format!("&se={se}&ep={ep}")
    } else {
        String::new()
    };
    let source = format!("/api/stream/{id}?res={active}{suffix}");

    let chips = if available.is_empty() {
        String::from("<span class=\"chip on\">auto</span>")
    } else {
        available
            .iter()
            .map(|r| {
                let state = if *r == active { " on" } else { "" };
                format!("<a class=\"chip{state}\" href=\"/player/{id}?res={r}{suffix}\">{r}p</a>")
            })
            .collect::<Vec<_>>()
            .join("")
    };

    let captions = c.captions(&id, se, ep).await.unwrap_or_default();

    let tracks = captions
        .iter()
        .filter_map(|t| {
            let lan = t.get("lan").and_then(Value::as_str)?;
            let name = t.get("lan_name").and_then(Value::as_str).unwrap_or(lan);
            let src = t.get("proxied").and_then(Value::as_str)?;
            let default = if lan == "en" { " default" } else { "" };
            Some(format!(
                "<track kind=\"subtitles\" src=\"{}\" srclang=\"{}\" label=\"{}\"{}>",
                esc(src),
                esc(lan),
                esc(name),
                default
            ))
        })
        .collect::<Vec<_>>()
        .join("\n    ");

    let subtitle_chip = if captions.is_empty() {
        String::from("<span class=\"chip off\">no subs</span>")
    } else {
        format!(
            "<a class=\"chip\" href=\"/api/movie/{id}/subtitles{suffix}\" target=\"_blank\">{} subs</a>",
            captions.len()
        )
    };

    let episode_note = if se > 0 || ep > 0 {
        format!("S{se}E{ep}")
    } else {
        String::from("film")
    };

    let html = format!(
        r#"<!doctype html>
<html lang="id"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} — player</title>
<style>{style}</style>
</head><body>
<header>
  <div>
    <h1>{title}</h1>
    <div class="meta">{episode_note} · id {id}</div>
  </div>
  <nav class="chips">{chips}{subtitle_chip}</nav>
</header>
<main>
  <video id="v" controls autoplay playsinline preload="metadata" src="{source}" crossorigin="anonymous">
    {tracks}
  </video>
  <div class="foot">
    <span>src <code>{source}</code></span>
    <span>bytes via <code>/api/stream/{id}</code> — CDN signature stays server-side</span>
    <a href="{source}" download>download</a>
    <a href="/api/stream/{id}/url?res={active}{suffix}" target="_blank">raw url</a>
  </div>
</main>
<script>
document.getElementById('v').addEventListener('error', function () {{
  var code = this.error ? this.error.code : '?';
  document.querySelector('.foot').insertAdjacentHTML('afterbegin',
    '<span style="color:#ff6b6b">player error code ' + code +
    ' — re-request the page; signed urls expire hourly</span>');
}});
</script>
</body></html>"#,
        title = esc(&title),
        style = STYLE,
        id = esc(&id),
        episode_note = esc(&episode_note),
        chips = chips,
        subtitle_chip = subtitle_chip,
        tracks = tracks,
        source = esc(&source),
        active = active,
        suffix = esc(&suffix),
    );

    Ok((
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        Html(html),
    )
        .into_response())
}

pub async fn index() -> Response {
    const PAGE: &str = r#"<!doctype html>
<html lang="id"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>moviebox player</title>
<style>
:root{color-scheme:dark}*{box-sizing:border-box}
body{margin:0;background:#0b0b0d;color:#e8e8ea;font:15px/1.6 -apple-system,Segoe UI,Roboto,sans-serif;
     display:grid;place-items:center;min-height:100vh;padding:24px}
.card{width:min(560px,100%);background:#131317;border:1px solid #1f1f24;border-radius:14px;padding:22px}
h1{margin:0 0 4px;font-size:18px}
p{margin:0 0 18px;color:#8a8a93;font-size:13px}
label{display:block;font-size:12px;color:#8a8a93;margin:12px 0 6px;text-transform:uppercase;letter-spacing:.6px}
input,select{width:100%;padding:10px 12px;background:#0b0b0d;border:1px solid #2a2a30;border-radius:8px;
             color:#e8e8ea;font-size:14px;outline:none}
input:focus,select:focus{border-color:#1f6feb}
.row{display:flex;gap:10px}.row>div{flex:1}
button{margin-top:16px;width:100%;padding:11px;background:#1f6feb;border:0;border-radius:8px;
       color:#fff;font-size:14px;font-weight:600;cursor:pointer}
button:hover{background:#2d7bf4}
code{background:#0b0b0d;padding:2px 5px;border-radius:4px;font-size:11px;color:#9ecbff}
ul{margin:16px 0 0;padding:0;list-style:none;font-size:12px;color:#6c6c76;line-height:1.9}
</style></head><body>
<form class="card" id="f">
  <h1>moviebox player</h1>
  <p>Stream diputar lewat server ini — IP penonton tidak pernah menyentuh CDN.</p>
  <label>subject id</label>
  <input name="id" value="113424938232595952" required pattern="[0-9]{10,21}">
  <div class="row">
    <div><label>season</label><input name="se" type="number" min="0" value="0"></div>
    <div><label>episode</label><input name="ep" type="number" min="0" value="0"></div>
    <div><label>res</label>
      <select name="res"><option>1080</option><option>720</option><option>480</option><option>360</option></select>
    </div>
  </div>
  <button>play</button>
  <ul>
    <li><code>/api/stream/{id}?res=1080</code> — bytes, Range-aware</li>
    <li><code>/api/stream/{id}/url</code> — signed url + proxy path</li>
    <li><code>/api/movie/{id}/stream</code> — playable renditions + proxy</li>
    <li><code>/api/movie/{id}/subtitles</code> — caption tracks</li>
    <li><code>/api/egress</code> — IP keluar kedua pool</li>
  </ul>
</form>
<script>
document.getElementById('f').addEventListener('submit', function (event) {
  event.preventDefault();
  var data = new FormData(this);
  var se = data.get('se') || 0;
  var ep = data.get('ep') || 0;
  var url = '/player/' + encodeURIComponent(data.get('id').trim()) + '?res=' + data.get('res');
  if (se > 0 || ep > 0) url += '&se=' + se + '&ep=' + ep;
  location.href = url;
});
</script>
</body></html>"#;

    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        Html(PAGE.to_string()),
    )
        .into_response()
}
