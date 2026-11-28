# MovieBox API

**Self-hosted REST gateway for the MovieBox mobile backend — search, browse, metadata, streams, subtitles, and a built-in browser player.**

[Quick start](#1-quick-start) · [Configuration](#2-configuration) · [Endpoints](#6-endpoint-reference) · [Deployment](#13-deployment) · [Troubleshooting](#15-troubleshooting)

---

MovieBox API is a single Rust binary that signs requests the same way the official Android client does, logs in as a guest, and re-exposes the MovieBox mobile BFF (backend-for-frontend) as a clean, unauthenticated REST API on a port you control.

It also ships a byte-streaming media proxy (Range-aware, so seeking works), an SRT→WebVTT subtitle converter, and a zero-dependency browser player.

> **Unofficial project.** Not affiliated with, endorsed by, or connected to MovieBox or its owners. See [Disclaimer](#18-disclaimer).

```
┌──────────────┐   signed HTTPS    ┌──────────────────┐   plain HTTP    ┌──────────┐
│ MovieBox BFF │ ◄──────────────── │   moviebox-api   │ ◄────────────── │  client  │
│ api.inmovie… │  HMAC-MD5 headers │  (this service)  │   no auth       │  browser │
└──────────────┘                   └──────────────────┘                 └──────────┘
        ▲                                   │
        │  signed CDN urls                  │  byte passthrough
        ▼                                   ▼
┌──────────────┐                   ┌──────────────────┐
│ bcdn.hakuna… │ ◄──────────────── │  /api/stream/{id}│
│ (real media) │   Range-aware     └──────────────────┘
└──────────────┘
```

## Features

- **Full signed-request client** — HMAC-MD5 gateway signature, guest token bootstrap, automatic re-login on expiry.
- **Discovery** — bottom tabs, home layout, trending, top recommendations, rankings, search and search suggestions.
- **Browse and filter** — genre, country, year, classification, sort, pay type; movie / series / anime.
- **Detail** — metadata, seasons and episodes, dubs, full resource catalogue.
- **Playable streams only** — decoy renditions are filtered out; each result carries a ready-to-use proxy path.
- **Series support** — walks the UGC collection to the exact `season` / `episode`.
- **Byte proxy** — streams 1.5 GB files with constant memory, forwards `Range` / `If-Range`, `HEAD` supported.
- **Subtitles** — per-language track list, raw SubRip, or WebVTT ready for a `<track>` tag.
- **Built-in player** — server-rendered HTML page with resolution chips and subtitle tracks, no JS framework.
- **Egress control** — optional `socks5h` / `socks5` / `http` proxy for the API pool and the media pool independently, with automatic direct fallback for API calls.
- **Version gating** — `?vc=<version_code>` selects the server-side config bucket for feed endpoints.
- **Typed errors** — every failure is a JSON envelope with a stable `kind`.
- **Hardened proxy** — HTTPS only, host allowlist, so it cannot be used as an open relay.

---

## Table of contents

1. [Quick start](#1-quick-start)
2. [Configuration](#2-configuration)
3. [Architecture](#3-architecture)
4. [How the upstream auth works](#4-how-the-upstream-auth-works)
5. [Version gating](#5-version-gating)
6. [Endpoint reference](#6-endpoint-reference)
7. [Streams: the decoy and the real source](#7-streams-the-decoy-and-the-real-source)
8. [Subtitles](#8-subtitles)
9. [Player](#9-player)
10. [Proxy and egress](#10-proxy-and-egress)
11. [Error model](#11-error-model)
12. [Using the API from code](#12-using-the-api-from-code)
13. [Deployment](#13-deployment)
14. [Security notes](#14-security-notes)
15. [Troubleshooting](#15-troubleshooting)
16. [Limitations](#16-limitations)
17. [Development and project layout](#17-development-and-project-layout)
18. [Disclaimer](#18-disclaimer)

---

## 1. Quick start

### Requirements

- Stable Rust toolchain with Cargo (built and tested with Rust 1.97)
- Any OS Rust supports (the systemd unit in this document is Linux)
- Outbound HTTPS to `api.inmoviebox.com` and the media CDNs

### Build

```bash
git clone https://github.com/IkuzaDev/MovieBox-api.git
cd MovieBox-api
cargo build --release
cargo test
```

A cold release build takes one to two minutes and produces a ~4.8 MB binary (`opt-level = 3`, `lto`, `strip`).
`cargo test` runs 3 unit tests: canonical string layout, client token shape, signature format.

### Run

```bash
PORT=9119 ./target/release/moviebox-api
```

```
INFO moviebox_api: bootstrap: guest token upstream="https://api.inmoviebox.com" device=…
INFO moviebox_api: guest token acquired token_prefix="eyJhbGciOiJIUzI1NiIs"
INFO moviebox_api: listening addr=0.0.0.0:9119
```

If the guest login fails at boot (network down, proxy down) the service still starts, logs a warning, and retries on the first request.

Open `http://127.0.0.1:9119/` for the player form, or call the API directly:

```bash
curl -s 'localhost:9119/api/search?q=avatar' | jq '.data.results[0].subjects[0].title'

curl -s 'localhost:9119/api/movie/113424938232595952/stream?resolution=1080' | jq '{resolution, proxy}'
```

Play something in the browser:

```
http://127.0.0.1:9119/player/113424938232595952?res=1080
```

---

## 2. Configuration

All configuration is environment variables. Nothing is read from disk.

| Variable | Default | Meaning |
|---|---|---|
| `PORT` | `9119` | Listen port. Always binds `0.0.0.0` (see [Security notes](#14-security-notes)). |
| `MOVIEBOX_BASE` | `https://api.inmoviebox.com` | Upstream BFF host. `https://api.aoneroom.com`, `api5/6.aoneroom.com` and `api3.aoneroom.com` also answer. |
| `MOVIEBOX_PROXY` | *(none)* | Egress proxy for the **API pool**. Accepts `socks5h://host:port`, `socks5://host:port`, `http://host:port`. `socks5h` resolves DNS at the exit node. Credentials in the URL are redacted in logs and in `/api/health`. |
| `MOVIEBOX_MEDIA_PROXY` | follows `MOVIEBOX_PROXY` | Egress for the **media pool**. Set to `direct` (or `none`, or empty) to bypass the proxy for raw throughput. |
| `RUST_LOG` | `info,tower_http=warn` | `tracing` filter. `debug` logs every upstream call with latency. |

### HTTP pools

Four reqwest clients are built at startup:

| Pool | Timeout | Proxy | Used for |
|---|---|---|---|
| `http` | 25 s | `MOVIEBOX_PROXY` | signed JSON calls |
| `direct` | 25 s | none | automatic fallback for signed JSON calls |
| `media` | 600 s | `MOVIEBOX_MEDIA_PROXY` | CDN byte passthrough, subtitle fetch, egress probe |
| `media_direct` | 600 s | none | built, but not wired into any code path yet |

All pools use a 15 s connect timeout and keep up to 32 idle connections per host.

A configured proxy that fails at the transport layer is retried once over `direct` for **API calls**, with a `warn!` line, so the API does not go down because a tunnel did. The **media pool has no automatic fallback**: if its proxy is down, streams fail until you fix the proxy or set `MOVIEBOX_MEDIA_PROXY=direct`.

---

## 3. Architecture

```
src/
├── main.rs      bootstrap: tracing, client, guest login, listener
├── sign.rs      HMAC-MD5 canonical string + x-client-token       (3 unit tests)
├── client.rs    ApiClient: identity, pools, signed calls, token refresh, captions
├── routes.rs    axum router + handlers
├── proxy.rs     byte passthrough (Range-aware) + SRT→VTT converter
├── player.rs    browser player (HTML shell, no JS framework)
└── error.rs     typed ApiError → HTTP status + JSON envelope
```

**Identity.** One randomised device profile per process: `device_id`, `gaid`, and a random pick from three Android versions and three device models (Pixel 6, Pixel 7, SM-G991B). It is stable for the life of the process because the guest bearer is bound to it. The default build identity is package `com.community.oneroom`, `version_name` `4.0.02`, `version_code` `50020126`. `Identity::rebrand(vc)` re-emits the UA and `x-client-info` with a different `version_code` while keeping every other field, which is how `?vc=` works.

**Token lifecycle.** `visitor_login()` at boot; `ensure_token()` returns the cached bearer; any gateway `441` / `401` triggers one re-login and one retry. Tokens are HS256 JWTs with a long (~90 day) expiry, so this is rare in practice.

**Retries.**

| Condition | Behaviour |
|---|---|
| Upstream HTTP `5xx` | one retry after 400 ms (the BFF sheds load with transient 500s under burst) |
| Transport error on the proxied API pool | one retry over the direct pool |
| Gateway code `441` / `401` | one re-login, one retry |

Every upstream call in this service is a read or an idempotent login, so retrying is safe.

**Routing.** 27 routes on an axum router with permissive CORS and HTTP tracing. Unknown routes return a JSON `404`.

---

## 4. How the upstream auth works

Three independent things must be right. Get any one wrong and the gateway answers `407 Signature invalid` (or `441 miss token`) instead of data.

### 4.1 Gateway HMAC key

```
base64decode("76iRl07s0xSN9jqmEWAt79EBJZulIQIsV64FZr2O") → 32 raw bytes
```

**Decode it.** Signing with the ASCII of the constant looks identical in review and returns 407 every time.

### 4.2 Canonical string — seven newline-joined fields

```
METHOD\n
Accept\n                  → application/json
Content-Type\n            → application/json
Content-Length\n          → decimal byte length of the body, "" for GET
TIMESTAMP\n               → epoch milliseconds
BODY_MD5\n                → md5 hex of body[:102400], "" for GET
/path?sorted_query        → query keys sorted by name, values NOT re-encoded
```

Signature = `base64(HMAC-MD5(key, canonical))`, sent as `x-tr-signature: <ts>|2|<sig>`.

Traps that cost real time:

- The signed `Content-Type` is exactly `application/json`, even if the wire header carries `; charset=utf-8`. Mixed values break the signature.
- Never let the HTTP client append a second `Content-Type`. A duplicate arrives as `application/json,application/json` and is rejected with `400 CODEC`.
- Query params in the canonical are the **decoded** form, sorted by key. Re-encoding (`%20` vs `+`) changes the digest.
- The body is hashed over `body[:102400]` while `Content-Length` is the full length. This service rejects bodies above 100 KiB instead of signing a prefix.

### 4.3 Guest token

`x-client-token: <ts>,<md5(strrev(ts))>` — pure timestamp, no secret. It is enough for some metadata, not for everything. For a bearer:

```
POST /wefeed-mobile-bff/user-api/visitor-login      body: {}
→ {"code":0,"data":{"token":"eyJhbGciOiJIUzI1NiJ9…","userId":"…","userType":0,"reg":false}}
```

Sent afterwards as `Authorization: Bearer <jwt>`.

### 4.4 Device blob

`x-client-info` is a JSON object:

```
package_name  version_name  version_code  os  os_version  install_ch  install_store
device_id     gaid          brand         model  system_language  net
region        timezone      sp_code       X-Play-Mode
```

The gateway does **not** validate it against a device registry — a synthetic identity is accepted — but it must stay stable for the life of the token.

Full request header set emitted by the client: `User-Agent`, `Accept`, `Content-Type`, `x-client-token`, `x-tr-signature`, `x-client-info`, `x-client-status: 0`, and `Authorization` once a bearer exists.

---

## 5. Version gating

The gateway selects a **server-side config bucket per `version_code`**, read from exactly one place: `version_code` inside `x-client-info`.

| Field | Effect on server |
|---|---|
| `version_code` (in `x-client-info`) | **the only thing that matters** — selects the bucket |
| `version_name` (in `x-client-info`) | ignored (tested `""`, `"xyz"`, `"9.9.9.9.9"` → identical) |
| version segment in `User-Agent` | ignored (UA `…/26` + body `50020126` → body wins) |
| `X-M-Version` / `X-Client-Version` headers | ignored entirely |
| `region`, `sp_code`, `X-Play-Mode` | no effect on tab config or stream resolution |

Measured bucket boundaries (`bottom-tab` → `data.version`, plus the Home sub-tab count):

```
vc <  2046        cfg 6be2f60   5 sub-tabs   (Live, Trending, Movie, Music, Education)
vc >= 2046        cfg e0b7530  10
vc >= 50020005    cfg 9a08a80  10
vc >= 50020010    cfg a621400  11
vc >= 50020013    cfg a40bec0  10
vc >= 50020014    cfg baaac40  10
vc >= 50020015    cfg 8230e60  10
vc >= 50020016    cfg 8e3a000  10
vc >= 50020018    cfg 5a49f10  10
vc >= 50020019    cfg 24c8970  10
vc >= 50020029    cfg d8e51a0  16
vc >= 50020046    cfg 96960b0  16
vc >= 50020064    cfg da19200  16
vc >= 50020065    cfg 096ef60  16
vc >= 50020106    cfg d6a6da0  17
vc >= 50020122    cfg d8e2c00  16   ← default identity (50020126) lands here
vc >= 50020129    cfg 2412140  15
vc >= 50020133    cfg 94bc1a0  15   (NoelHub tab dropped)
```

`tab-operating` is gated the same way but changes *content*, not just counts:

```
vc=26       → 23 rows: BANNER, SUBJECTS_MOVIE ×12
vc=50020126 → 29 rows: BANNER, ECOMMERCE, SINGLE_IMAGE, RANKING_LIST_MULTI_TAB ×2,
                        APPOINTMENT_LIST, FILTER, SUBJECTS_MOVIE…
```

`check-update` compares against the published `installPkgVersionCode` (`50020139`, `4.0.04.1127.03`): `vc < 50020139` → `hasUpdate: true`.

`package_name` matters only **below** `vc=2046`: `com.community.oneroom` gets `6be2f60`, any other package gets `e0b7530`. Above the boundary it is irrelevant.

Routes that accept `?vc=`: `/api/tabs`, `/api/home`, `/api/search`, `/api/browse`.
`/api/trending`, `/api/top`, `/api/search/suggest`, `/api/search/rank`, `/api/filters` and all detail / stream routes use the default identity.

```bash
curl -s 'localhost:9119/api/tabs?vc=26'
curl -s 'localhost:9119/api/browse?genre=Horror&vc=50020150'
```

---

## 6. Endpoint reference

Base URL: `http://<host>:9119`. Every response is JSON unless noted. Responses from upstream-backed routes are the upstream envelope passed through unchanged (`{"code":0,"message":"ok","data":…}`); routes built by this service (`stream`, `download`, `subtitles`, `egress`, `health`, proxy URLs) return `{"ok":true,…}`.

`{id}` is a **subjectId**: 10–21 digits (a 19-digit snowflake in practice), anything else is `400`.
`subjectType` values seen: `1` movie, `2` series, `8` anime, `9` UGC / shorts.

### 6.1 Overview

| Method | Path | Purpose |
|---|---|---|
| GET | `/` | Player landing form (HTML) |
| GET | `/player/{id}` | Browser player (HTML) |
| GET | `/api/health` | Service info, identity, egress summary, endpoint list |
| GET | `/api/egress` | Live public IP of both HTTP pools |
| GET | `/api/tabs` | Bottom navigation tabs |
| GET | `/api/home` | Operational layout of a tab |
| GET | `/api/search` | Search titles |
| GET | `/api/search/suggest` | Search suggestions |
| GET | `/api/search/rank` | Ranking lists |
| GET | `/api/trending` | Trending titles |
| GET | `/api/top` | Top recommendations |
| GET | `/api/browse` | Filtered catalogue listing |
| GET | `/api/filters` | Available filter values |
| GET | `/api/movie/{id}` | Title detail |
| GET | `/api/movie/{id}/seasons` | Seasons and episode counts |
| GET | `/api/movie/{id}/dubs` | Dub variants |
| GET | `/api/movie/{id}/resources` | Raw resource catalogue |
| GET | `/api/movie/{id}/stream` | **Playable** renditions with proxy paths |
| GET | `/api/movie/{id}/download` | Flat list of signed CDN URLs |
| GET | `/api/movie/{id}/subtitles` | Caption tracks / subtitle file |
| GET | `/api/movie/{id}/captions` | Alias of `/subtitles` |
| GET | `/api/collection/{cid}/episodes` | Episodes of a UGC collection |
| GET, HEAD | `/api/stream/{id}` | Resolve and stream the bytes |
| GET | `/api/stream/{id}/url` | Fresh signed URL plus proxy path |
| GET, HEAD | `/api/proxy/stream` | Raw byte passthrough for a CDN URL |
| GET | `/api/proxy/subtitle` | SRT→VTT passthrough for a subtitle URL |
| GET | `/api/image` | Redirect to a cover image on the CDN |

### 6.2 Discovery

| Path | Query | Default | Notes |
|---|---|---|---|
| `/api/health` | — | | `service`, `version`, `upstream`, `identity`, `egress`, `endpoints[]` |
| `/api/egress` | — | | Calls `api.ipify.org` through both pools; `same_egress` is `false` if either lookup fails |
| `/api/tabs` | `vc` | | upstream `subject-api/bottom-tab` |

```bash
curl -s localhost:9119/api/health | jq '{service, version, upstream, egress}'
```

### 6.3 Feeds

| Path | Query | Default / range | Upstream |
|---|---|---|---|
| `/api/home` | `tab_id` | `1` | `tab-operating` |
| | `page` | `1` (min 1) | |
| | `page_size` | `24` (1–60) | |
| | `host` | `api.inmoviebox.com` | |
| | `vc` | identity default | |
| `/api/trending` | `page`, `per_page` | `1`, `20` (1–40) | `subject-api/trending/v2` (POST) |
| `/api/top` | `page`, `per_page` | `1`, `20` (1–40) | `subject-api/top-rec` (POST) |

`/api/home` returns the operational layout: banners, ranking rows, filter chips and `items[]` of `{type, subjects}`. `tab_id=1` is Home; other ids come from `/api/tabs`.

### 6.4 Search

| Path | Query | Default / range | Notes |
|---|---|---|---|
| `/api/search` | `q` | **required**, non-empty | keyword |
| | `type` | `0` | `0` all, `1` movie, `2` series, `9` UGC |
| | `page`, `per_page` | `1`, `20` (1–40) | |
| | `vc` | | |
| `/api/search/suggest` | `q` | **required**, non-empty | returns `movie[]`, `tv[]`, `everyoneSearch[]` |
| `/api/search/rank` | `category_type` | *(omitted)* | |
| | `tab_id` | `0` | |
| | `page`, `per_page` | `1`, `20` (1–50) | |

```bash
curl -s 'localhost:9119/api/search?q=avatar&per_page=2' | jq -r '
  .data.results[].subjects[] | "\(.subjectId)  \(.title)  \(.releaseDate)"'
```

### 6.5 Browse and filters

| Path | Query | Default / range |
|---|---|---|
| `/api/browse` | `genre`, `country`, `year`, `classify`, `sort`, `pay_type` | omitted when empty or `All` |
| | `subject_type` | `1` (`1` movie, `2` series, `8` anime) |
| | `page`, `per_page` | `1`, `20` (1–50) |
| | `vc` | |
| `/api/filters` | `tab_id` | `2` |
| | `subject_type` | *(omitted)* |

**Filters are top-level body keys, not nested.** Sending `{"filterType":{"genre":"Horror"}}` upstream returns HTTP 200 with the *unfiltered* default feed — no error, no warning. This service builds the correct body:

```json
{"page":1,"perPage":20,"subjectType":1,"genre":"Horror","country":"Japan","sort":"Rating"}
```

Facet values are exact strings from `/api/filters` (`"United States"`, not `"US"`; `"Sci-Fi"`, not `"SciFi"`).
`sort` ∈ `ForYou | Hottest | Latest | Rating`.

```bash
curl -s 'localhost:9119/api/browse?genre=Horror&sort=Rating&per_page=4' | jq -r '
  .data.items[] | "\(.title)  [\(.genre)]"'
```

### 6.6 Detail

| Path | Query | Returns | Upstream |
|---|---|---|---|
| `/api/movie/{id}` | — | metadata, staff, `resourceDetectors` | `subject-api/get` |
| `/api/movie/{id}/seasons` | — | `seasons[]` with `se`, `maxEp`, `resolutions[]`, `vipInfo` | `subject-api/season-info` |
| `/api/movie/{id}/dubs` | — | per-language subject ids | `subject-api/dub-info` |
| `/api/movie/{id}/resources` | `se`, `ep`, `page`, `per_page` | every rendition with resolution, codec, size, `resourceLink`, `sourceUrl` | `subject-api/resource` or `resource/v2` |

`/resources` switches to the series route (`resource/v2`) only when **both** `se` and `ep` are present; otherwise it uses the movie route. `per_page` defaults to `20` and is clamped to 1–50.

> `resourceLink` on this route is **not** a playable URL for guest identities. See [section 7](#7-streams-the-decoy-and-the-real-source). Use `/stream` instead.

### 6.7 Streams

| Path | Query | Returns |
|---|---|---|
| `/api/movie/{id}/stream` | `se`, `ep`, `resolution` | **playable renditions only**, with proxy paths |
| `/api/movie/{id}/download` | `se`, `ep` | flat list of signed CDN URLs, highest resolution first |
| `/api/collection/{cid}/episodes` | `page`, `per_page` | per-episode items of a UGC collection (`per_page` 1–30, default 20; `cid` numeric, at least 10 digits) |
| `/api/stream/{id}` | `res`, `se`, `ep` | **the bytes**, Range-aware (GET and HEAD) |
| `/api/stream/{id}/url` | `res`, `se`, `ep` | fresh signed URL plus its proxy path, no bytes |
| `/api/proxy/stream` | `url` | raw byte passthrough (GET and HEAD) |

For a series, pass **both** `se` and `ep` on `/api/stream/{id}` and `/api/stream/{id}/url`; the collection walk only runs when both are greater than zero. `/stream` and `/download` walk the collection whenever `se > 0` (`ep` defaults to 1).

```bash
curl -s 'localhost:9119/api/movie/5210915267466904360/stream?se=1&ep=5' | jq '{resolution, proxy}'

curl -s -o ep5.mp4 'localhost:9119/api/stream/5210915267466904360?res=720&se=1&ep=5'
```

### 6.8 Subtitles

| Path | Query | Returns |
|---|---|---|
| `/api/movie/{id}/subtitles` | `se`, `ep` | track list, deduped by language, English first |
| | `lang=en` | the raw SubRip file (`application/x-subrip`) |
| | `lang=en&format=vtt` | WebVTT (`text/vtt`) |
| `/api/movie/{id}/captions` | same | alias |
| `/api/proxy/subtitle` | `url` | SRT→VTT converter for an allowlisted CDN URL |

`lang` matches the language code (`en`, `in_id`, …) or the display name, case-insensitively. An unknown language is a `404` that lists the available codes.

### 6.9 Images

| Path | Query | Returns |
|---|---|---|
| `/api/image` | `url` | `307` redirect to the CDN image |

The CDN sends no CORS headers, so a redirect keeps the browser request on your origin while the bytes still come from the CDN. Only `https://*.aoneroom.com` is accepted; anything else is a **plain-text** `400` (this one route does not use the JSON error envelope).

---

## 7. Streams: the decoy and the real source

### 7.1 The trap

`play-info/v2` and `resource` both return a `resourceLink`, and for guest identities that link is a decoy:

- `play-info/v2?subjectId=…` returns one rendition with `duration: 23`, pointing at `macdn.aoneroom.com/other/…/<hash>.mp4` — an 824,720-byte, 22.7 s, 960×538 H.264 clip. **Every title returns the same file.**
- `resource?subjectId=…` returns the real catalogue — 360 / 480 / 720 / 1080 with true `duration`, `size`, `codecName`, `sourceUrl` — but its `resourceLink` is populated with the *same* decoy URL.

The decoy's content is the vendor's message. Frames at t=2 s read `SERVICE UPDATE / OLD VERSION · SUPPORT ENDING / This version will be discontinued soon`; at t=8 s, `LATEST VERSION · BENEFIT / Update to Enjoy more movies & shows`. So the "app outdated" screen a naive player shows is **the video itself**, not a JSON error — the response is `200 OK` with a real MP4 that happens to be an upgrade notice.

Bumping `version_code` does not change this (tested 26 → 60,000,000, byte-identical).

### 7.2 The real source

The app's offline-download path is not gated the same way:

```
GET /wefeed-mobile-bff/ugc/video/first-by-subject?subjectId=<id>
    → { ugcVideoId, belongToCollection: { collectionId, videoNum, position } }

GET /wefeed-mobile-bff/ugc/video/download?ugcVideoId=<ugcId>
    → items[].resources[] { url, resolutions, size, duration, codecName }

GET /wefeed-mobile-bff/ugc/collection/download-list?collectionId=<cid>&page=N&perPage=20
    → per-episode items with epTitle "S1EP1"
```

Those return `bcdn.hakunaymatata.com` MP4s with honest sizes and durations. Example measurements:

```
Never Surrender (113424938232595952)
  360  hevc   243.7 MB   dur 8352
  480  hevc   463.0 MB   dur 8352
  1080 h264  1531.0 MB   dur 8352

Breaking Bad S1E1 → S1EP1 480p 319.2 MB dur 3486
Breaking Bad S1E5 → S1EP5 720p 551.8 MB dur 2891
Breaking Bad S2E3 → S2EP3 480p 328.1 MB dur 2819
```

Signed URLs carry `?sign=…&t=<epoch>` and expire in roughly an hour — re-request, never cache. Range requests work (`206`, correct `Content-Length`), so players seek fine.

Series need the collection walk: `first-by-subject` returns only one episode. The service pages `download-list` (up to 8 pages of 20) and matches on `epTitle` (`S1EP1`, and zero-padded `S01EP01`). If the exact episode is missing it falls back to the first episode of the collection.

### 7.3 `/api/movie/{id}/stream`

Returns only renditions that play. Filters applied server-side:

- host `macdn.aoneroom.com` → dropped (that is where the decoy lives)
- host outside the media allowlist → dropped
- `duration` between 1 and 119 seconds → dropped
- duplicates (same resolution and URL) → collapsed

Nothing playable → `404`, not an empty list. An unknown subject is also a `404`: upstream may answer `200` with `ugcVideoId: "0"` or fail with `400 … ugcVideoId`; both are normalised to `404 subject … has no playable source`.

```json
{
  "ok": true,
  "subject_id": "113424938232595952",
  "season": 0,
  "episode": 0,
  "requested_resolution": 1080,
  "resolution": 1080,
  "url": "https://bcdn.hakunaymatata.com/cms/…mp4?sign=…&t=…",
  "proxy": "/api/proxy/stream?url=https%3A%2F%2Fbcdn…",
  "player": "/player/113424938232595952?res=1080",
  "count": 3,
  "streams": [
    {
      "resolution": 1080,
      "codec": "h264",
      "format": "mp4",
      "size_bytes": "1530991246",
      "duration_seconds": 8352,
      "episode_title": "",
      "ugc_video_id": "4989258678089008032",
      "url": "https://bcdn…",
      "proxy": "/api/proxy/stream?url=…"
    }
  ],
  "note": "signed urls carry ?t=<epoch> and expire in about an hour; `proxy` re-mints on every request"
}
```

Top-level `resolution` / `url` / `proxy` mirror the chosen rendition, so a client reads one field pair and plays. `streams[]` lists all playable alternatives, highest resolution first. Omit `resolution` to get the highest; ask for one that does not exist and you silently get the highest.

> The `proxy` path wraps the **already signed** URL, so it stops working when that signature expires. For a link that never goes stale, use `/api/stream/{id}` — it mints a fresh URL on every request.

`/api/movie/{id}/download` returns the same data unfiltered (no decoy or duration filter, no proxy paths) as `streams[]` with `url`, `resolution`, `codec`, `format`, `size_bytes`, `duration_seconds`, `episode_title`, `ugc_video_id`.

---

## 8. Subtitles

Upstream endpoint:

```
GET /wefeed-mobile-bff/subject-api/get-ext-captions?subjectId=<id>&resourceId=<rid>
→ {"data":{"extCaptions":[{"id","lan","lanName","url","size","delay"}]}}
```

Hard requirement: **`resourceId` must be present**. `subjectId` alone returns `400 PARAMS_ERROR "invalid resource id"`. Captions are per-resource, so the service walks the resource catalogue first, asks for each resource's captions, merges and dedupes by language code, and sorts English first.

```
resource?subjectId=<id>                        (movie)  → list[].resourceId
resource/v2?subjectId=<id>&se=&epFrom=&epTo=   (series, when se or ep > 0)
```

Track list shape:

```json
{
  "ok": true,
  "subject_id": "113424938232595952",
  "season": 0,
  "episode": 0,
  "count": 12,
  "tracks": [
    {
      "lan": "en",
      "lan_name": "English",
      "size_bytes": 58567,
      "delay_ms": 0,
      "id": "…",
      "resource_id": "…",
      "url": "https://…/en.srt",
      "proxied": "/api/proxy/subtitle?url=https%3A%2F%2F…"
    }
  ],
  "note": "captions are per-resource; series often ship none. Add &lang=<code> to fetch a file."
}
```

A title with zero tracks is `count: 0` with a note — not an error, because the resource itself is fine.

The CDN serves `application/x-subrip`, which a browser `<track>` refuses to render. The VTT path adds the `WEBVTT` header, converts `00:00:43,541` → `00:00:43.541` on cue-timing lines, and sets `text/vtt`. Getting that wrong makes the browser drop the track silently.

```bash
curl -s 'localhost:9119/api/movie/113424938232595952/subtitles' | jq -r '
  .tracks[] | "\(.lan)\t\(.lan_name)\t\(.size_bytes)B"'

curl -s 'localhost:9119/api/movie/113424938232595952/subtitles?lang=en&format=vtt' | head -6
```

```
WEBVTT

1
00:00:43.541 --> 00:00:45.291
<i>Four Weasels down.</i>
```

`delay` is exposed as `delay_ms` for players that support a subtitle offset.

---

## 9. Player

`GET /player/{subjectId}?res=1080&se=1&ep=5`

A single server-rendered page, no framework, no build step.

| Query | Meaning |
|---|---|
| `res` | initial resolution (defaults to the highest the catalogue offers, `1080` if it cannot be determined) |
| `se`, `ep` | season and episode for series |
| `title` | override the title shown in the header |

The `<video>` element only ever talks to this origin: `/api/stream/{id}` re-mints the signed URL per request and streams the bytes, so the CDN never sees the viewer's IP and the signature never reaches the client.

Features:

- resolution chips built from the real catalogue (not hardcoded)
- one `<track>` tag per available subtitle language, English set as `default`
- title and `S{se}E{ep}` / `film` badge taken from the API
- download link and raw-URL link
- an error handler that says "re-request the page; signed urls expire hourly"
- all upstream text is HTML-escaped before it is placed in the page

`GET /` serves a small form (subject id, season, episode, resolution) that redirects to the player.

---

## 10. Proxy and egress

### 10.1 Why a byte proxy exists

Signed links carry a ~1 h `t=` epoch and are minted for the requesting side. A player fetching the CDN directly binds playback to *its own* address and exposes the signed URL. Streaming through this service keeps every byte on the server's egress, and the CDN URL never reaches the client, so a leaked response cannot be replayed from another network before expiry.

```
GET /api/stream/{id}?res=1080&se=1&ep=5    resolve + stream in one hop
GET /api/stream/{id}/url?res=1080          signed url + proxied path
GET /api/proxy/stream?url=<signed cdn>     raw passthrough
GET /api/proxy/subtitle?url=<srt>          SRT→VTT
```

`Range` and `If-Range` are forwarded verbatim: a `Range:` request gets the upstream `206` and its `Content-Range`, and `Accept-Ranges` is preserved so players seek without re-downloading. Headers passed back to the client: `Content-Type`, `Content-Length`, `Content-Range`, `Accept-Ranges`, `ETag`, `Last-Modified`, `Cache-Control`. The body is streamed (`Body::from_stream`), so a 1.5 GB file costs one socket, not 1.5 GB of RAM. The upstream request uses the app's own User-Agent.

Only allowlisted hosts are proxied — `hakunaymatata.com`, `aoneroom.com`, `inmoviebox.com`, `moviebox.co` and their subdomains — and only over `https`, so the service cannot be repurposed as an open relay:

```bash
curl -s 'localhost:9119/api/proxy/stream?url=https://evil.example.com/a.mp4'
```

```json
{"error":{"kind":"bad_request","message":"invalid request: host evil.example.com is not an allowed media CDN"},"ok":false}
```

```bash
curl -s 'localhost:9119/api/proxy/stream?url=http://bcdn.hakunaymatata.com/a.mp4'
```

```json
{"error":{"kind":"bad_request","message":"invalid request: only https urls are proxied"},"ok":false}
```

### 10.2 Egress masking

`GET /api/egress` reports the live IP of both HTTP pools:

```json
{
  "ok": true,
  "api_pool": "203.0.113.10",
  "media_pool": "203.0.113.10",
  "same_egress": true,
  "configured_proxy": "socks5h://127.0.0.1",
  "note": "api and media leave from the same IP; signed CDN urls will validate"
}
```

If the pools disagree the note tells you to set `MOVIEBOX_PROXY` so both use the same egress.

Measured by the author on one host:

| Egress | Signed API | CDN bytes | Throughput |
|---|---|---|---|
| direct | 200 | 206 | 29 MB/s |
| Cloudflare WARP socks `127.0.0.1:40000` | 12/12 200 | 206 | 7 MB/s |
| Tor `127.0.0.1:9050` | 403/407 (gateway blocks exit nodes) | 206 | 0.14 MB/s |

Cloudflare WARP in **proxy mode** changes only the tunnel egress — the host's public IP stays put, so it is safe to leave running. Full-tunnel mode (`warp-cli mode warp`) rewrites the host IP and breaks inbound reachability on the listen port. Do not use it on the server that hosts this API.

The CDN has been observed not to bind the signature to the minting IP — a URL minted through one exit fetched fine from another. The proxy is still the right design: it keeps the signature server-side and gives one stable egress.

---

## 11. Error model

Every error is a typed `ApiError` rendered as:

```json
{
  "ok": false,
  "error": {
    "kind": "bad_request",
    "message": "invalid request: subjectId must be 10-21 digits, got \"abc\""
  }
}
```

| `kind` | HTTP | Cause |
|---|---|---|
| `bad_request` | 400 | bad `subjectId` / `collectionId`, empty `q`, body over the 100 KiB signing window, non-allowlisted or non-HTTPS proxy URL |
| `not_found` | 404 | unknown route, no caption track for `lang`, no playable rendition, no stream for subject |
| `gateway_auth` | 401 | upstream envelope `code != 0` (e.g. `441 miss token`) after one re-login |
| `upstream` | upstream status | non-2xx from the BFF or the CDN, passed through |
| `transport` | 502 | DNS / TLS / connection failure |
| `decode` | 502 | upstream returned non-JSON or an unexpected shape |

Upstream gateway failures arrive as **HTTP 200 with a non-zero `code`** — the client checks the envelope, not just the HTTP status.

Verified locally without upstream access:

```
GET /api/movie/abc                         → 400 bad_request
GET /api/nope                              → 404 not_found
GET /api/search?q=                         → 400 bad_request
GET /api/collection/12/episodes            → 400 bad_request
GET /api/proxy/stream?url=https://evil…    → 400 bad_request
GET /api/search?q=avatar  (no upstream)    → 502 transport
```

---

## 12. Using the API from code

### JavaScript

```js
const BASE = 'http://127.0.0.1:9119'

const search = await fetch(`${BASE}/api/search?q=avatar`).then(r => r.json())
const subject = search.data.results[0].subjects[0]

const stream = await fetch(`${BASE}/api/movie/${subject.subjectId}/stream?resolution=1080`).then(r => r.json())
const video = document.querySelector('video')
video.src = BASE + stream.proxy
```

### Python

```python
import requests

BASE = "http://127.0.0.1:9119"

subject = requests.get(f"{BASE}/api/search", params={"q": "avatar"}).json()["data"]["results"][0]["subjects"][0]
info = requests.get(f"{BASE}/api/movie/{subject['subjectId']}/stream", params={"resolution": 720}).json()

with requests.get(BASE + info["proxy"], stream=True) as r, open("movie.mp4", "wb") as f:
    for chunk in r.iter_content(1 << 20):
        f.write(chunk)
```

### HTML with subtitles

```html
<video controls crossorigin="anonymous" src="http://127.0.0.1:9119/api/stream/113424938232595952?res=720">
  <track kind="subtitles" srclang="en" label="English" default
         src="http://127.0.0.1:9119/api/movie/113424938232595952/subtitles?lang=en&format=vtt">
</video>
```

### mpv / VLC

```bash
mpv 'http://127.0.0.1:9119/api/stream/113424938232595952?res=1080'
```

---

## 13. Deployment

### 13.1 systemd

Create `/etc/systemd/system/moviebox-api.service`:

```ini
[Unit]
Description=MovieBox API
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
Environment=PORT=9119
Environment=RUST_LOG=info,tower_http=warn
ExecStart=/opt/moviebox-api/moviebox-api
Restart=always
RestartSec=3
DynamicUser=yes
NoNewPrivileges=yes
LimitNOFILE=65535

[Install]
WantedBy=multi-user.target
```

```bash
sudo install -D -m 0755 target/release/moviebox-api /opt/moviebox-api/moviebox-api
sudo systemctl daemon-reload
sudo systemctl enable --now moviebox-api
systemctl status moviebox-api
```

### 13.2 Optional proxy drop-in

Create `/etc/systemd/system/moviebox-api.service.d/proxy.conf`:

```ini
[Unit]
After=network-online.target warp-svc.service
Wants=network-online.target warp-svc.service

[Service]
Environment=MOVIEBOX_PROXY=socks5h://127.0.0.1:40000
```

```bash
sudo systemctl daemon-reload && sudo systemctl restart moviebox-api
```

### 13.3 Update procedure

The unit owns the port, and a running binary cannot be overwritten in place (`Text file busy`).

```bash
git pull
cargo build --release
sudo systemctl stop moviebox-api
sudo install -m 0755 target/release/moviebox-api /opt/moviebox-api/moviebox-api
sudo systemctl start moviebox-api
systemctl is-active moviebox-api
```

If a stray foreground process holds the port, `AddrInUse` in the journal is the tell — stop that process first (`pkill -f 'target/release/moviebox-api'`).

### 13.4 Reverse proxy with authentication

The service has no authentication of its own. To expose it beyond localhost, put a reverse proxy in front. Example for nginx, with buffering off so large streams and `Range` requests behave:

```nginx
server {
    listen 443 ssl;
    server_name moviebox.example.com;

    location / {
        proxy_pass http://127.0.0.1:9119;
        proxy_http_version 1.1;
        proxy_buffering off;
        proxy_request_buffering off;
        proxy_read_timeout 600s;
        proxy_set_header Range $http_range;
        proxy_set_header If-Range $http_if_range;
        auth_basic "moviebox";
        auth_basic_user_file /etc/nginx/.htpasswd;
    }
}
```

---

## 14. Security notes

- **No authentication.** Anyone who can reach the port can use every route and stream through your server's IP and bandwidth.
- **Binds `0.0.0.0`.** The bind address is not configurable. Restrict it with a firewall (allow only localhost or your reverse proxy), a private network, or a reverse proxy with auth as shown above.
- **Permissive CORS.** Any web page in any browser that can reach the service can call it.
- **Proxy is allowlisted.** `/api/proxy/*` only fetches `https` URLs on `hakunaymatata.com`, `aoneroom.com`, `inmoviebox.com`, `moviebox.co`; `/api/image` only redirects to `https://*.aoneroom.com`.
- **Proxy credentials are redacted** in logs and in `/api/health`.
- **Body size is capped** at 100 KiB for signed POSTs (the service only ever sends small JSON bodies).
- The gateway HMAC key is a constant of the official client, not a secret of yours; do not treat it as one.

---

## 15. Troubleshooting

| Symptom | Cause and fix |
|---|---|
| `502 transport` on everything, boot log shows `guest login failed` | The host cannot reach `api.inmoviebox.com`. Check outbound HTTPS, DNS, or your `MOVIEBOX_PROXY`. Try another `MOVIEBOX_BASE` (`https://api.aoneroom.com`). |
| `407 Signature invalid` from upstream | The HMAC key was used as ASCII instead of base64-decoded, or the canonical string is off (see [4.2](#42-canonical-string--seven-newline-joined-fields)). Only relevant if you modify `sign.rs`. |
| `441 miss token` | Bearer missing or expired. The service re-logs-in once automatically. If it persists, restart so a fresh identity and token are created. |
| `400 CODEC` from upstream | A duplicate `Content-Type` header was sent. Only relevant if you change header handling in `client.rs`. |
| `403` on CDN bytes | The signed URL expired. Re-request via `/api/stream/{id}`; never store `url` or `proxy` values. |
| `/api/browse` returns the same feed whatever the filter | Filter values must be exact strings from `/api/filters`. Verify the first item's `genre` actually matches. |
| `404 … has no playable source` | The subject has no UGC download entry, or only decoy-length renditions. |
| `count: 0` on subtitles | The upstream ships no captions for that title (common for series). Not an error. |
| Subtitle track does not show in `<video>` | Use `format=vtt` or the `proxied` path. Browsers drop `application/x-subrip` silently. |
| Player shows a 23 s "update your app" clip | You are playing `resourceLink` / `play-info` directly. Use `/api/stream/{id}` or `/api/movie/{id}/stream`. |
| Series episode returns the wrong episode | Pass both `se` and `ep`. Without both, `/api/stream/{id}` skips the collection walk. |
| Streams fail while JSON works with a proxy configured | Media pool proxy is down and has no fallback. Fix the proxy or set `MOVIEBOX_MEDIA_PROXY=direct`. |
| `AddrInUse` on start | Another process owns the port. Stop it or change `PORT`. |
| `Text file busy` when updating the binary | Stop the service first, then install the new binary. |
| Inbound connections stop after enabling WARP | You enabled full-tunnel mode. Use `warp-cli mode proxy`. |

Enable full request tracing with `RUST_LOG=debug`.

---

## 16. Limitations

- **Stream URLs are signed and short-lived.** Anything cached for more than an hour fails.
- **The decoy is filtered, not defeated.** `play-info` remains poisoned for guest identities; this service routes around it through the UGC download path.
- **Guest identity only.** The service calls `visitor-login` and nothing else. There is no user login, no VIP / entitlement handling, no watch history, no favourites.
- **`version_code` changes layout, not content.** Only `bottom-tab`, `tab-operating` and `check-update` differ; stream lists are identical across versions.
- **Endpoint coverage is the subset that answered live.** The client binary references roughly 40 more endpoints (`post/*`, `music/*`, `vip/*`, `sport/*`, `message/*`) that are not implemented here.
- **The player is a viewer, not a library.** No resume, queue or history.
- **Throughput is capped by egress.** The service adds almost no overhead; the proxy you choose sets the ceiling.
- **Upstream can change at any time.** This is built on a private, undocumented API. Expect breakage when the vendor rotates keys, versions or routes.
- **Known gaps in the code:** the `media_direct` pool is built but unused, so media streams have no direct fallback; the bind address is fixed at `0.0.0.0`.

---

## 17. Development and project layout

```bash
cargo run
RUST_LOG=debug PORT=9119 cargo run
cargo test
cargo build --release
```

```
MovieBox-api/
├── Cargo.toml           edition 2021, release: opt-level 3, lto, codegen-units 1, strip
├── Cargo.lock
├── README.md
└── src/
    ├── main.rs      (52)   bootstrap, tracing, listener
    ├── sign.rs     (167)   HMAC-MD5 canonical + client token, 3 tests
    ├── client.rs   (684)   identity, pools, signed calls, token refresh, captions, signed_url
    ├── routes.rs   (802)   router + handlers
    ├── proxy.rs    (307)   byte passthrough, SRT→VTT, allowlist
    ├── player.rs   (304)   HTML player and landing page
    └── error.rs     (65)   typed errors → status + envelope
```

Dependencies:

| Crate | Use |
|---|---|
| `axum` 0.7, `tokio`, `tower-http` (cors, trace) | HTTP server |
| `reqwest` 0.12 (rustls, gzip, stream, socks, json) | upstream client and proxy support |
| `hmac`, `md-5`, `base64` | request signing |
| `serde`, `serde_json` | JSON |
| `rand` | device identity |
| `url` | canonical query handling |
| `tracing`, `tracing-subscriber` | logging |
| `thiserror`, `futures-util` | errors, streaming |

### Where to change what

| Goal | File |
|---|---|
| Add a new upstream route | `routes.rs` — add a handler and a `.route(...)` line; use `get_json` / `post_json` |
| Change the device identity or default `version_code` | `client.rs` — `Identity::random` |
| Change allowed media hosts | `proxy.rs` — `ALLOWED_SUFFIXES` |
| Change signing rules | `sign.rs` |
| Change player look | `player.rs` |

---

## 18. Disclaimer

This is an **unofficial, independent** project. It is not affiliated with, authorised by, or endorsed by MovieBox or any of its owners, and all product names and trademarks belong to their respective owners.

It was built by analysing a public Android client so a person can use the service on infrastructure they control. It talks to the vendor's public BFF with the same client-side credentials the shipped app uses and logs in as a guest only.

Media and metadata served through it belong to their respective rights holders. You are solely responsible for how you use this software and for complying with applicable law and the upstream service's terms. The software is provided as is, without warranty of any kind.

---

Built by **Ikuza** — [IkuzaDev](https://github.com/IkuzaDev) · [ikuza.dev](https://ikuza.dev)
