//! Browser player for the proxied stream.
//!
//! The point of this page is that the `<video>` element only ever talks to this
//! origin: `/api/stream/{id}` re-mints the signed CDN url per request and streams
//! the bytes, so the CDN never sees the viewer's IP and the signature never
//! reaches the client. No HLS library is needed because every rendition the UGC
//! route returns is a progressive MP4.

use axum::{
    extract::{Path, Query, State},
    http::header,
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;

use crate::error::ApiResult;
use crate::routes::AppState;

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

/// Escape everything interpolated into the HTML shell. Titles come from the
/// upstream API and can contain quotes, angle brackets, and emoji.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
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

pub async fn page(
    State(c): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PlayerQ>,
) -> ApiResult<Response> {
    let id = crate::routes::validate_id(&id)?;
    let se = q.se.unwrap_or(0);
    let ep = q.ep.unwrap_or(0);

    // Metadata is best-effort: a player that still works with an empty title beats
    // a 502 because the metadata call blipped.
    let title = match q.title {
        Some(t) if !t.trim().is_empty() => t,
        _ => c
            .get_json(&format!(
                "{}/subject-api/get?subjectId={id}",
                crate::routes::BFF
            ))
            .await
            .ok()
            .and_then(|v| v.pointer("/data/title").and_then(|t| t.as_str()).map(str::to_string))
            .unwrap_or_else(|| format!("Subject {id}")),
    };

    // Ask what renditions exist so the switcher is real, not guessed.
    let mut res_list: Vec<i64> = Vec::new();
    if let Ok(stream) = c
        .get_json(&format!(
            "{}/ugc/video/first-by-subject?subjectId={id}",
            crate::routes::BFF
        ))
        .await
    {
        if let Some(ugc) = stream
            .pointer("/data/ugcVideoId")
            .and_then(|v| v.as_str())
        {
            if let Ok(dl) = c
                .get_json(&format!(
                    "{}/ugc/video/download?ugcVideoId={ugc}",
                    crate::routes::BFF
                ))
                .await
            {
                for item in dl
                    .pointer("/data/items")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    for r in item
                        .get("resources")
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                    {
                        if let Some(res) = r
                            .get("resolutions")
                            .and_then(|v| v.as_str())
                            .and_then(|s| s.parse::<i64>().ok())
                        {
                            if !res_list.contains(&res) {
                                res_list.push(res);
                            }
                        }
                    }
                }
            }
        }
    }
    res_list.sort_unstable();
    res_list.dedup();

    let active = q.res.or_else(|| res_list.last().copied()).unwrap_or(1080);
    let base = format!("/api/stream/{id}");
    let query_suffix = if se > 0 || ep > 0 {
        format!("&se={se}&ep={ep}")
    } else {
        String::new()
    };
    let src = format!("{base}?res={active}{query_suffix}");

    let chips: String = if res_list.is_empty() {
        String::from("<span class=\"chip on\">auto</span>")
    } else {
        res_list
            .iter()
            .map(|r| {
                let on = if *r == active { " on" } else { "" };
                format!(
                    "<a class=\"chip{on}\" href=\"{base}?res={r}{suffix}\">{r}p</a>",
                    base = base,
                    r = r,
                    suffix = query_suffix
                )
            })
            .collect::<Vec<_>>()
            .join("")
    };

    let ep_note = if se > 0 || ep > 0 {
        format!("S{se}E{ep}")
    } else {
        "film".to_string()
    };

    // Real caption tracks, so the switcher and the <track> tags are honest. A series
    // with no captions simply renders no tracks — no fake menu.
    let captions = c.captions(&id, se, ep).await.unwrap_or_default();
    let tracks_html: String = captions
        .iter()
        .filter_map(|t| {
            let lan = t.get("lan").and_then(|v| v.as_str())?;
            let name = t.get("lan_name").and_then(|v| v.as_str()).unwrap_or(lan);
            let src = t.get("proxied").and_then(|v| v.as_str())?;
            let default = if lan == "en" { " default" } else { "" };
            Some(format!(
                "<track kind=\"subtitles\" src=\"{src}\" srclang=\"{lan}\" label=\"{name}\"{default}>",
                src = esc(src),
                lan = esc(lan),
                name = esc(name),
                default = default
            ))
        })
        .collect::<Vec<_>>()
        .join("\n    ");
    let sub_badge = if captions.is_empty() {
        String::from("<span class=\"chip off\">no subs</span>")
    } else {
        format!(
            "<a class=\"chip\" href=\"/api/movie/{id}/subtitles{suffix}\" target=\"_blank\">{n} subs</a>",
            id = esc(&id),
            suffix = esc(&query_suffix),
            n = captions.len()
        )
    };

    let html = format!(
        r#"<!doctype html>
<html lang="id"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} — player</title>
<style>
:root{{color-scheme:dark}}
*{{box-sizing:border-box}}
body{{margin:0;background:#0b0b0d;color:#e8e8ea;font:15px/1.5 -apple-system,Segoe UI,Roboto,sans-serif}}
header{{padding:14px 18px;border-bottom:1px solid #1e1e22;display:flex;gap:14px;align-items:center;flex-wrap:wrap}}
h1{{font-size:16px;margin:0;font-weight:600;letter-spacing:.2px}}
.meta{{color:#8a8a93;font-size:12px;text-transform:uppercase;letter-spacing:.6px}}
.chips{{margin-left:auto;display:flex;gap:6px;flex-wrap:wrap}}
.chip{{padding:5px 11px;border:1px solid #2a2a30;border-radius:999px;color:#9a9aa4;text-decoration:none;font-size:12px}}
.chip.on{{background:#1f6feb;border-color:#1f6feb;color:#fff}}
.chip.off{{border-style:dashed;color:#5a5a64;cursor:default}}
.chip:hover{{border-color:#3a3a44;color:#e8e8ea}}
main{{padding:18px}}
video{{width:100%;max-height:calc(100vh - 150px);background:#000;border-radius:10px;outline:none}}
.foot{{margin-top:10px;color:#6c6c76;font-size:12px;display:flex;gap:16px;flex-wrap:wrap}}
code{{background:#17171b;padding:2px 6px;border-radius:4px;font-size:11px;color:#9ecbff}}
a{{color:#6ea8fe}}
</style>
</head><body>
<header>
  <div>
    <h1>{title}</h1>
    <div class="meta">{ep_note} · id {id}</div>
  </div>
  <nav class="chips">{chips}{sub_badge}</nav>
</header>
<main>
  <video id="v" controls autoplay playsinline preload="metadata" src="{src}" crossorigin="anonymous">
    {tracks_html}
  </video>
  <div class="foot">
    <span>src <code>{src}</code></span>
    <span>bytes via <code>/api/stream/{id}</code> — CDN signature stays server-side</span>
    <a href="{src}" download>download</a>
    <a href="/api/stream/{id}/url?res={active}{query_suffix}" target="_blank">raw url</a>
  </div>
</main>
<script>
const v = document.getElementById('v');
v.addEventListener('error', () => {{
  const e = v.error;
  document.querySelector('.foot').insertAdjacentHTML('afterbegin',
    '<span style="color:#ff6b6b">player error code ' + (e ? e.code : '?') +
    ' — re-request the page; signed urls expire hourly</span>');
}});
</script>
</body></html>"#,
        title = esc(&title),
        id = esc(&id),
        ep_note = esc(&ep_note),
        chips = chips,
        sub_badge = sub_badge,
        tracks_html = tracks_html,
        src = esc(&src),
        active = active,
        query_suffix = esc(&query_suffix),
    );

    Ok((
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        Html(html),
    )
        .into_response())
}

/// Landing page: paste an id, get a player. Also lists the proxy routes so the
/// surface is discoverable without reading the README.
pub async fn index() -> Response {
    let html = r#"<!doctype html>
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
<form class="card" onsubmit="event.preventDefault();const f=this;const id=f.id.value.trim();
  const se=f.se.value||0, ep=f.ep.value||0, res=f.res.value;
  location.href='/player/'+encodeURIComponent(id)+'?res='+res+(se>0||ep>0?'&se='+se+'&ep='+ep:'');">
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
    <li><code>/api/movie/{id}/stream</code> — metadata + renditions</li>
    <li><code>/api/egress</code> — IP keluar kedua pool</li>
  </ul>
</form></body></html>"#;
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], Html(html.to_string())).into_response()
}
