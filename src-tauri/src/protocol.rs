//! `rfcache` custom URI-scheme protocol for serving raw media bytes.
//!
//! Serves RAW bytes for fMP4 media fragments, init segments, and GOP thumbnails, replacing
//! base64-over-invoke (~1.3x expansion + a roundtrip + `b64ToBuf` per GOP). On Windows/WebView2
//! the scheme is served from `http://rfcache.localhost/…`, which is CROSS-ORIGIN to both the dev
//! page (http://localhost:5173) and the prod page (http://tauri.localhost) — so EVERY response,
//! including every error, carries `Access-Control-Allow-Origin: *` (without it the browser
//! reports an opaque error instead of the status). Requests are plain GETs with query params, so
//! no CORS preflight ever fires — a standing constraint: the frontend must NEVER add custom
//! REQUEST headers to these fetches (that triggers an OPTIONS preflight this handler would 405
//! opaquely); add an OPTIONS arm first if that ever changes. `Cache-Control: no-store` everywhere: seqs are reused across app
//! runs for un-spooled footage and the same seq is served with different tfdt patches, so the
//! WebView2 HTTP cache must stay out of the correctness path (immutable caching needs a run nonce
//! in the URL — a documented follow-up).
//!
//! Routes (path + query only; never parse host/scheme — they differ per platform):
//!   GET /health            → 204 (state-free; the frontend probe requires 204 AND the
//!                            `x-rf-proto` header — a port-80 squatter answering the
//!                            un-intercepted rfcache.localhost must NOT pass the probe)
//!   GET /frag/v/{seq}?base={ms} → video fragment (base ABSENT = live/canonical; the backend
//!                            disk-persist heuristic keys on base presence — never default to 0)
//!   GET /frag/a/{seq}?base={ms} → audio fragment
//!   GET /init/v or /init/a  → init segment bytes; codec string in `x-rf-codec`
//!   GET /init/v/{seq}       → the same for the header that group {seq} was encoded with
//!   GET /thumb/{seq}       → JPEG bytes
//!   GET /mirror/frame      → latest camera-mirror JPEG (`x-rf-frame-seq` = frame counter;
//!                            404 = mirror not running or no frame yet — keep polling)
//!
//! Status contract (mirrors the invoke commands' semantics exactly): 200 bytes;
//! 404 = unresolvable seq OR nothing-to-mux (today's empty-string/None → the frontend skips);
//! 503 = codec header not latched yet (transient; on /init/a it is the video-only-degrade
//! signal); 500 = internal error (message in body); 400 = malformed path/params; 405 = non-GET.
//!
//! Registered on the Builder (before webview creation, a wry requirement); AppState is managed in
//! `.setup` which completes before any page loads, and state-bearing routes use `try_state` → 503
//! as belt-and-braces. The handler runs on the WebView2 UI thread, so all real work happens in
//! `spawn_blocking` (the serve helpers are sync: std mutexes, disk IO, mux CPU) with the
//! responder moved in — and every arm responds exactly once (a dropped responder hangs the fetch).

use tauri::{AppHandle, Manager, UriSchemeResponder};

/// A parsed route. Pure data so `route()` is unit-testable without Tauri.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Health,
    VideoFrag {
        seq: u64,
        base_ms: Option<u64>,
        slot_ms: Option<u64>,
    },
    AudioFrag {
        seq: u64,
        base_ms: Option<u64>,
        slot_ms: Option<u64>,
    },
    /// Without a number, the header of the first stream.
    InitVideo {
        seq: Option<u64>,
    },
    InitAudio,
    Thumb {
        seq: u64,
    },
    MirrorFrame,
    BadRequest,
    NotFound,
}

/// Parse a request path + raw query into a Route. Strict on what matters: a `base` param that is
/// present but empty/garbage is a 400 (silently dropping it would flip the backend's
/// persist-on-playback heuristic, which keys on base presence).
pub fn route(path: &str, query: Option<&str>) -> Route {
    let base_ms = match parse_u64_param(query, "base") {
        Ok(b) => b,
        Err(()) => return Route::BadRequest,
    };
    let slot_ms = match parse_u64_param(query, "slot") {
        Ok(s) => s,
        Err(()) => return Route::BadRequest,
    };
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    match segs.as_slice() {
        ["health"] => Route::Health,
        ["frag", "v", seq] => match seq.parse() {
            Ok(seq) => Route::VideoFrag {
                seq,
                base_ms,
                slot_ms,
            },
            Err(_) => Route::BadRequest,
        },
        ["frag", "a", seq] => match seq.parse() {
            Ok(seq) => Route::AudioFrag {
                seq,
                base_ms,
                slot_ms,
            },
            Err(_) => Route::BadRequest,
        },
        ["init", "v"] => Route::InitVideo { seq: None },
        ["init", "v", seq] => match seq.parse() {
            Ok(seq) => Route::InitVideo { seq: Some(seq) },
            Err(_) => Route::BadRequest,
        },
        ["init", "a"] => Route::InitAudio,
        ["thumb", seq] => match seq.parse() {
            Ok(seq) => Route::Thumb { seq },
            Err(_) => Route::BadRequest,
        },
        ["mirror", "frame"] => Route::MirrorFrame,
        _ => Route::NotFound,
    }
}

/// Extract a numeric query parameter: absent → Ok(None); `key=N` → Ok(Some(N));
/// present-but-empty or non-numeric → Err (→ 400). Other params are ignored.
fn parse_u64_param(query: Option<&str>, key: &str) -> Result<Option<u64>, ()> {
    let Some(q) = query else { return Ok(None) };
    for pair in q.split('&') {
        let mut it = pair.splitn(2, '=');
        if it.next() == Some(key) {
            return match it.next().unwrap_or("").parse() {
                Ok(v) => Ok(Some(v)),
                Err(_) => Err(()),
            };
        }
    }
    Ok(None)
}

/// Map a fragment serve result to (status, body). Empty bytes = today's "skip" contract → 404.
pub fn frag_status(res: Result<Vec<u8>, String>) -> (u16, Vec<u8>) {
    match res {
        Ok(v) if v.is_empty() => (404, Vec::new()),
        Ok(v) => (200, v),
        Err(e) => err_status(e),
    }
}

/// 503 for the transient not-latched-yet header errors (the frontend treats /init/a 503 as the
/// video-only-degrade signal, same as today's command error); 500 otherwise. Exact known
/// prefixes, not a substring — a future error merely QUOTING a header must not become a 503.
pub fn err_status(e: String) -> (u16, Vec<u8>) {
    if e.starts_with("No AVC sequence header") || e.starts_with("No AAC sequence header") {
        (503, e.into_bytes())
    } else {
        (500, e.into_bytes())
    }
}

/// Pilot routing is deliberately disjoint from `route`, including its CORS policy.
pub(crate) mod pilot {
    use super::*;
    pub(crate) use crate::delay::review::ReviewGet;
    use crate::delay::review::{MediaError, ReviewRange};
    use crate::delay::{
        live::{LiveGet, LivePart, Run},
        media::Get,
        playhead::{trusted_document, PlayheadId, VerifiedBinding, ORIGIN},
        thumb::{LiveStill, LiveStillTicket, ThumbGet, Ticket, LIVE_STILL_MAX_BYTES},
        wire::{self, Track},
    };
    use tauri::http::{header, HeaderValue, Method, Request, Response, StatusCode};

    fn counter(s: &str) -> Result<u64, u16> {
        wire::decimal::parse::<serde_json::Error>(s).map_err(|_| 400)
    }
    fn review_range(req: &Request<Vec<u8>>) -> Result<Option<ReviewRange>, u16> {
        let mut values = req.headers().get_all(header::RANGE).iter();
        let Some(value) = values.next() else {
            return Ok(None);
        };
        if values.next().is_some() {
            return Err(416);
        }
        let (start, end) = value
            .to_str()
            .ok()
            .and_then(|s| s.strip_prefix("bytes="))
            .and_then(|s| s.split_once('-'))
            .ok_or(416u16)?;
        let number = |s: &str| {
            if !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(416u16);
            }
            s.parse::<u64>().map_err(|_| 416u16)
        };
        if start.is_empty() {
            return Ok(Some(ReviewRange::Suffix(number(end)?)));
        }
        let start = number(start)?;
        let end = (!end.is_empty()).then(|| number(end)).transpose()?;
        if end.is_some_and(|end| end < start) {
            return Err(416);
        }
        Ok(Some(ReviewRange::From(start, end)))
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum PilotRoute {
        Health,
        Media(Get),
        Thumb(ThumbGet),
        LiveStill,
        Live(LiveGet),
        Review(ReviewGet),
    }
    #[cfg(test)]
    pub(crate) fn parse(label: &str, req: &Request<Vec<u8>>) -> Result<Option<Get>, u16> {
        match parse_route(label, req)? {
            PilotRoute::Health => Ok(None),
            PilotRoute::Media(get) => Ok(Some(get)),
            PilotRoute::Thumb(_)
            | PilotRoute::LiveStill
            | PilotRoute::Live(_)
            | PilotRoute::Review(_) => Err(400),
        }
    }
    pub(crate) fn parse_route(label: &str, req: &Request<Vec<u8>>) -> Result<PilotRoute, u16> {
        if label != "main" {
            return Err(403);
        }
        let mut origins = req.headers().get_all(header::ORIGIN).iter();
        // The bundled custom scheme can serialize as opaque. In that case the
        // native label and pinned, single-navigation document are mandatory too.
        if let Some(value) = origins.next() {
            if (value != ORIGIN && value != "null") || origins.next().is_some() {
                return Err(403);
            }
        }
        if req.method() != Method::GET {
            return Err(405);
        }
        if req.uri().query().is_some()
            || req.headers().contains_key(header::COOKIE)
            || !req.body().is_empty()
        {
            return Err(400);
        }
        let uri = req.uri();
        let local = uri.scheme_str() == Some("rfcache")
            && uri.authority().map(|a| a.as_str()) == Some("localhost");
        let windows = cfg!(target_os = "windows")
            && uri.scheme_str() == Some("http")
            && uri.authority().map(|a| a.as_str()) == Some("rfcache.localhost");
        if !local && !windows {
            return Err(403);
        }
        if let Some(path) = uri.path().strip_prefix("/review/v1/") {
            let (token, take_id) = path.split_once('/').ok_or(403u16)?;
            return Ok(PilotRoute::Review(ReviewGet {
                token: wire::hex::<serde_json::Error>(token).map_err(|_| 403u16)?,
                take_id: wire::hex::<serde_json::Error>(take_id)
                    .map_err(|_| 403u16)?
                    .to_hex(),
                // Authorize even malformed ranges before returning the length.
                range: review_range(req).unwrap_or(Some(ReviewRange::Invalid)),
            }));
        }
        if req.headers().contains_key(header::RANGE) {
            return Err(400);
        }
        if uri.path() == "/health" {
            return Ok(PilotRoute::Health);
        }
        if let Some(path) = uri.path().strip_prefix("/live/v1/") {
            if !req
                .headers()
                .get(header::ORIGIN)
                .is_some_and(|v| v == ORIGIN)
            {
                return Err(403);
            }
            return match path.split('/').collect::<Vec<_>>()[..] {
                ["still"] => Ok(PilotRoute::LiveStill),
                ["init"] => Ok(PilotRoute::Live(LiveGet::Init)),
                ["frames", generation, publisher, codec, after] => {
                    let run = Run {
                        generation: counter(generation)?,
                        publisher: counter(publisher)?,
                        codec: counter(codec)?,
                    };
                    let after = counter(after)?;
                    Ok(PilotRoute::Live(LiveGet::Frames { run, after }))
                }
                _ => Err(400),
            };
        }
        let mut path = uri.path().split('/');
        let root = (path.next(), path.next(), path.next());
        let thumbnail = root == (Some(""), Some("stage"), Some("v1"));
        if !thumbnail && root != (Some(""), Some("delay"), Some("v1")) {
            return Err(400);
        }
        let mut part = || path.next().ok_or(400u16);
        let (boot, serial) = part()?.split_once('-').ok_or(400u16)?;
        let reader = PlayheadId {
            boot: wire::hex::<serde_json::Error>(boot).map_err(|_| 400u16)?,
            serial: counter(serial)?,
        };
        let revision = counter(part()?)?;
        let plan_id = counter(part()?)?;
        if thumbnail {
            if !req
                .headers()
                .get(header::ORIGIN)
                .is_some_and(|v| v == ORIGIN)
            {
                return Err(403);
            }
            let generation = counter(part()?)?;
            if part()? != "thumb" {
                return Err(400);
            }
            let seq = counter(part()?)?;
            if path.next().is_some() {
                return Err(400);
            }
            return Ok(PilotRoute::Thumb(ThumbGet {
                reader,
                revision,
                plan_id,
                generation,
                seq,
            }));
        }
        let kind = part()?;
        let track = match part()? {
            "v" => Track::V,
            "a" => Track::A,
            _ => return Err(400),
        };
        let seq = match kind {
            "init" => None,
            "frag" => Some(counter(part()?)?),
            _ => return Err(400),
        };
        if path.next().is_some() {
            return Err(400);
        }
        Ok(PilotRoute::Media(Get {
            reader,
            revision,
            plan_id,
            track,
            seq,
        }))
    }
    pub(crate) fn response(
        origin: Option<&HeaderValue>,
        get: Option<Get>,
        result: Result<Vec<u8>, u16>,
    ) -> Response<Vec<u8>> {
        let (status, bytes) = match result {
            Ok(bytes) if get.is_none() => (204, bytes),
            Ok(bytes) if !bytes.is_empty() => (200, bytes),
            Ok(_) => (422, Vec::new()),
            Err(status) => (status, Vec::new()),
        };
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
        let mut response = pilot_response(origin, status, bytes);
        let headers = response.headers_mut();
        if let Some(get) = get.filter(|_| status == StatusCode::OK) {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(match get.track {
                    Track::V => "video/mp4",
                    Track::A => "audio/mp4",
                }),
            );
            headers.insert("x-rf-plan", HeaderValue::from(get.plan_id));
            if let Some(seq) = get.seq {
                headers.insert("x-rf-seq", HeaderValue::from(seq));
            }
        }
        response
    }

    fn pilot_response(
        origin: Option<&HeaderValue>,
        status: StatusCode,
        bytes: Vec<u8>,
    ) -> Response<Vec<u8>> {
        let mut response = Response::new(bytes);
        *response.status_mut() = status;
        let headers = response.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Some(origin) = origin.filter(|v| *v == ORIGIN || *v == "null") {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        }
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("x-rf-proto, x-rf-plan, x-rf-seq"),
        );
        headers.insert("x-rf-proto", HeaderValue::from_static("1"));
        response
    }
    pub(crate) fn review_response(
        origin: Option<&HeaderValue>,
        get: &ReviewGet,
        result: Result<(u64, Vec<u8>), MediaError>,
    ) -> Response<Vec<u8>> {
        let (total, bytes) = match result {
            Ok(data) => data,
            Err(MediaError::Denied) => return response(origin, None, Err(403)),
            Err(MediaError::Unsatisfiable(total)) => {
                let mut res = response(origin, None, Err(416));
                if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) {
                    res.headers_mut().insert(header::CONTENT_RANGE, value);
                }
                return res;
            }
        };
        let len = bytes.len();
        let mut res = pilot_response(origin, StatusCode::OK, bytes);
        if let Some(range) = get.range {
            let start = match range {
                ReviewRange::From(start, _) => start,
                ReviewRange::Suffix(n) => total.saturating_sub(n),
                ReviewRange::Invalid => return response(origin, None, Err(500)),
            };
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            let end = start + len as u64 - 1;
            let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) else {
                return response(origin, None, Err(500));
            };
            res.headers_mut().insert(header::CONTENT_RANGE, value);
        }
        let headers = res.headers_mut();
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
        res
    }

    pub(crate) fn thumb_response(
        origin: Option<&HeaderValue>,
        get: ThumbGet,
        result: Result<(u64, Vec<u8>), u16>,
    ) -> Response<Vec<u8>> {
        let (pts, bytes) = match result {
            Ok((pts, bytes)) if !bytes.is_empty() => (pts, bytes),
            Ok(_) => return response(origin, None, Err(422)),
            Err(code) => return response(origin, None, Err(code)),
        };
        let len = bytes.len();
        let mut res = Response::new(bytes);
        let headers = res.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static(ORIGIN),
        );
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static(
                "x-rf-proto, x-rf-plan, x-rf-seq, x-rf-generation, x-rf-pts-ms",
            ),
        );
        headers.insert("x-rf-proto", HeaderValue::from_static("1"));
        headers.insert("x-rf-plan", HeaderValue::from(get.plan_id));
        headers.insert("x-rf-seq", HeaderValue::from(get.seq));
        headers.insert("x-rf-generation", HeaderValue::from(get.generation));
        headers.insert("x-rf-pts-ms", HeaderValue::from(pts));
        res
    }
    pub(crate) fn live_still_response(
        origin: Option<&HeaderValue>,
        result: Result<LiveStill, u16>,
    ) -> Response<Vec<u8>> {
        let still = match result {
            Ok(still) if !still.jpeg.is_empty() && still.jpeg.len() <= LIVE_STILL_MAX_BYTES => {
                still
            }
            Ok(_) => return response(origin, None, Err(422)),
            Err(code) => return response(origin, None, Err(code)),
        };
        let len = still.jpeg.len();
        let mut res = Response::new(still.jpeg);
        let headers = res.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static(ORIGIN),
        );
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("x-rf-proto, x-rf-seq, x-rf-pts-ms"),
        );
        headers.insert("x-rf-proto", HeaderValue::from_static("1"));
        headers.insert("x-rf-seq", HeaderValue::from(still.seq));
        headers.insert("x-rf-pts-ms", HeaderValue::from(still.pts_ms));
        res
    }
    /// 204 means that there is no newer picture yet.
    pub(crate) fn live_response(
        origin: Option<&HeaderValue>,
        result: Result<LivePart, u16>,
    ) -> Response<Vec<u8>> {
        let part = match result {
            Ok(part) => part,
            Err(code) => return response(origin, None, Err(code)),
        };
        let status = if part.bytes.is_empty() {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::OK
        };
        let length = part.bytes.len();
        let mut res = pilot_response(origin, status, part.bytes);
        let headers = res.headers_mut();
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static(
                "content-length, x-rf-proto, x-rf-run, x-rf-after, x-rf-last, x-rf-codec",
            ),
        );
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
        let Run {
            generation,
            publisher,
            codec,
        } = part.run;
        let run = format!("{generation}/{publisher}/{codec}");
        for (name, value) in [("x-rf-run", Some(run)), ("x-rf-codec", part.codec)] {
            if let Some(value) = value.and_then(|v| HeaderValue::from_str(&v).ok()) {
                headers.insert(name, value);
            }
        }
        headers.insert("x-rf-after", HeaderValue::from(part.after));
        headers.insert("x-rf-last", HeaderValue::from(part.last));
        res
    }
    pub(crate) fn handle(
        app: AppHandle,
        label: &str,
        request: Request<Vec<u8>>,
        responder: UriSchemeResponder,
    ) {
        use tokio::sync::OwnedSemaphorePermit;
        enum Work {
            Health(OwnedSemaphorePermit),
            Media(Get, OwnedSemaphorePermit),
            Thumb(ThumbGet, Ticket),
            LiveStill(LiveStillTicket),
            Live(LiveGet, OwnedSemaphorePermit),
            Review(ReviewGet, OwnedSemaphorePermit),
            ReviewError(u16, OwnedSemaphorePermit),
        }
        let origin = request.headers().get(header::ORIGIN).cloned();
        let prepare = || {
            let state = app.try_state::<crate::AppState>().ok_or(503u16)?;
            let pilot = state.pilot.as_ref().ok_or(403u16)?;
            let route = match parse_route(label, &request) {
                Err(status) if request.uri().path().starts_with("/review/v1/") => {
                    return Ok(Work::ReviewError(status, pilot.reserve_review()?));
                }
                other => other?,
            };
            Ok(match route {
                PilotRoute::Health => Work::Health(
                    pilot
                        .health_permit
                        .clone()
                        .try_acquire_owned()
                        .map_err(|_| 503u16)?,
                ),
                PilotRoute::Media(get) => Work::Media(get, pilot.reserve()?),
                PilotRoute::Review(get) => Work::Review(get, pilot.reserve_review()?),
                PilotRoute::Thumb(get) => Work::Thumb(get, pilot.reserve_thumb()?),
                PilotRoute::LiveStill => Work::LiveStill(pilot.reserve_live_still()?),
                PilotRoute::Live(get) => Work::Live(get, pilot.reserve_live()?),
            })
        };
        let work = match prepare() {
            Ok(v) => v,
            Err(code) => {
                responder.respond(response(origin.as_ref(), None, Err(code)));
                return;
            }
        };
        // Reserve before dispatch: even slow or repeated requests cannot build a queue.
        tauri::async_runtime::spawn_blocking(move || {
            let caller = || VerifiedBinding::verify(&app.get_webview_window("main")?);
            let private_caller = || {
                VerifiedBinding::verify_review(&app.get_webview_window("main")?)
                    .filter(VerifiedBinding::private_review_allowed)
            };
            let origin = origin.as_ref();
            let dispatch = || {
                let state = app.try_state::<crate::AppState>().ok_or(503u16)?;
                let pilot = state.pilot.as_ref().ok_or(403u16)?;
                Ok(match work {
                    Work::Health(_permit) => response(
                        origin,
                        None,
                        pilot.health(&caller().ok_or(403u16)?).map(|_| Vec::new()),
                    ),
                    Work::Media(get, permit) => {
                        response(origin, Some(get), pilot.serve(get, permit, caller, || {}))
                    }
                    Work::ReviewError(status, _permit) => response(
                        origin,
                        None,
                        Err(pilot.review_error(private_caller(), status)),
                    ),
                    Work::Review(get, _permit) => {
                        review_response(origin, &get, pilot.serve_review(&get, private_caller))
                    }
                    Work::Thumb(get, ticket) => {
                        let document = || {
                            app.get_webview_window("main")
                                .and_then(|w| w.url().ok())
                                .is_some_and(|url| trusted_document(&url))
                        };
                        thumb_response(origin, get, pilot.serve_thumb(get, ticket, document, || {}))
                    }
                    Work::Live(get, permit) => {
                        live_response(origin, pilot.serve_live(get, permit, private_caller))
                    }
                    Work::LiveStill(ticket) => live_still_response(
                        origin,
                        pilot.serve_live_still(ticket, private_caller, || {}),
                    ),
                })
            };
            responder.respond(dispatch().unwrap_or_else(|code| response(origin, None, Err(code))));
        });
    }
}

/// The protocol entry point — registered in main.rs on the Builder.
pub fn handle(
    app: AppHandle,
    request: tauri::http::Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    // Cheap, state-free work only on this (UI) thread.
    if request.method() != tauri::http::Method::GET {
        responder.respond(build_response(405, "text/plain", None, Vec::new()));
        return;
    }
    let path = request.uri().path().to_string();
    let query = request.uri().query().map(|q| q.to_string());
    let r = route(&path, query.as_deref());
    if r == Route::Health {
        // State-free by design: the probe must work even before setup managed AppState.
        responder.respond(build_response(204, "text/plain", None, Vec::new()));
        return;
    }

    // Everything else does locks + disk IO + mux CPU — off the UI thread.
    tauri::async_runtime::spawn_blocking(move || {
        let started = std::time::Instant::now();
        let (status, content_type, codec, body): (u16, &str, Option<String>, Vec<u8>) = {
            let Some(state) = app.try_state::<crate::AppState>() else {
                // Managed in setup before any page loads; this arm is belt-and-braces.
                responder.respond(build_response(
                    503,
                    "text/plain",
                    None,
                    b"state not ready".to_vec(),
                ));
                return;
            };
            match r {
                Route::VideoFrag {
                    seq,
                    base_ms,
                    slot_ms,
                } => {
                    let (s, b) = frag_status(crate::commands::serve_video_fragment(
                        &state, seq, base_ms, slot_ms,
                    ));
                    (s, "video/mp4", None, b)
                }
                Route::AudioFrag {
                    seq,
                    base_ms,
                    slot_ms,
                } => {
                    let (s, b) = frag_status(crate::commands::serve_audio_fragment(
                        &state, seq, base_ms, slot_ms,
                    ));
                    (s, "video/mp4", None, b)
                }
                Route::InitVideo { seq } => {
                    match crate::commands::init_segment_parts(&state, seq) {
                        Ok((bytes, codec)) => (200, "video/mp4", Some(codec), bytes),
                        Err(e) => {
                            let (s, b) = err_status(e);
                            (s, "text/plain", None, b)
                        }
                    }
                }
                Route::InitAudio => match crate::commands::audio_init_segment_parts(&state) {
                    Ok((bytes, codec)) => (200, "video/mp4", Some(codec), bytes),
                    Err(e) => {
                        let (s, b) = err_status(e);
                        (s, "text/plain", None, b)
                    }
                },
                Route::Thumb { seq } => {
                    match crate::commands::seq_thumbnail_jpeg_blocking(&state, seq) {
                        Ok(Some(bytes)) => (200, "image/jpeg", None, bytes),
                        Ok(None) => (404, "text/plain", None, Vec::new()),
                        Err(e) => {
                            let (s, b) = err_status(e);
                            (s, "text/plain", None, b)
                        }
                    }
                }
                Route::MirrorFrame => {
                    // Responds directly: it needs the extra x-rf-frame-seq header.
                    match crate::commands::mirror_frame_jpeg_blocking(&state) {
                        Ok(Some((frame_seq, jpeg))) => {
                            let mut resp = build_response(200, "image/jpeg", None, jpeg);
                            resp.headers_mut().insert(
                                "x-rf-frame-seq",
                                frame_seq.to_string().parse().expect("u64 header"),
                            );
                            responder.respond(resp);
                        }
                        Ok(None) => {
                            responder.respond(build_response(404, "text/plain", None, Vec::new()))
                        }
                        Err(e) => {
                            let (s, b) = err_status(e);
                            responder.respond(build_response(s, "text/plain", None, b));
                        }
                    }
                    return;
                }
                Route::BadRequest => (400, "text/plain", None, Vec::new()),
                Route::NotFound => (404, "text/plain", None, Vec::new()),
                Route::Health => unreachable!("handled on the UI thread"),
            }
        };
        let ms = started.elapsed().as_millis();
        if status >= 500 {
            tracing::warn!(target: "retakeforge::protocol", "GET {path} -> {status} ({}B, {ms}ms)", body.len());
        } else {
            tracing::debug!(target: "retakeforge::protocol", "GET {path} -> {status} ({}B, {ms}ms)", body.len());
        }
        responder.respond(build_response(status, content_type, codec.as_deref(), body));
    });
}

/// Every response — success or error — carries the CORS + probe + no-store headers.
fn build_response(
    status: u16,
    content_type: &str,
    codec: Option<&str>,
    body: Vec<u8>,
) -> tauri::http::Response<Vec<u8>> {
    let mut b = tauri::http::Response::builder()
        .status(status)
        .header("Access-Control-Allow-Origin", "*")
        .header(
            "Access-Control-Expose-Headers",
            "x-rf-codec, x-rf-proto, x-rf-frame-seq",
        )
        .header("Cache-Control", "no-store")
        .header("x-rf-proto", "1")
        .header("Content-Type", content_type);
    if let Some(c) = codec {
        b = b.header("x-rf-codec", c);
    }
    b.body(body).expect("static header set is always valid")
}

// ───────────────────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_parse() {
        assert_eq!(route("/health", None), Route::Health);
        assert_eq!(
            route("/frag/v/42", None),
            Route::VideoFrag {
                seq: 42,
                base_ms: None,
                slot_ms: None,
            }
        );
        assert_eq!(
            route("/frag/v/42", Some("base=1000")),
            Route::VideoFrag {
                seq: 42,
                base_ms: Some(1000),
                slot_ms: None,
            }
        );
        assert_eq!(
            route("/frag/a/7", Some("base=0&slot=1000")),
            Route::AudioFrag {
                seq: 7,
                base_ms: Some(0),
                slot_ms: Some(1000),
            }
        );
        assert_eq!(route("/init/v", None), Route::InitVideo { seq: None });
        assert_eq!(route("/init/v/7", None), Route::InitVideo { seq: Some(7) });
        assert_eq!(route("/init/v/x", None), Route::BadRequest);
        assert_eq!(route("/init/a", None), Route::InitAudio);
        assert_eq!(route("/thumb/9", None), Route::Thumb { seq: 9 });
        assert_eq!(route("/mirror/frame", None), Route::MirrorFrame);
        assert_eq!(route("/mirror/frame/extra", None), Route::NotFound);
        assert_eq!(route("/mirror", None), Route::NotFound);
        assert_eq!(route("/nope", None), Route::NotFound);
        assert_eq!(route("/", None), Route::NotFound);
        assert_eq!(route("/frag/v/42/extra", None), Route::NotFound);
    }

    #[test]
    fn base_param_absent_vs_present_is_strict() {
        // Absent = live/canonical; present must be a number. Present-but-empty or garbage is a
        // 400, NOT silently-None: the backend's persist heuristic keys on base presence.
        assert_eq!(
            route("/frag/v/1", Some("other=x")),
            Route::VideoFrag {
                seq: 1,
                base_ms: None,
                slot_ms: None,
            }
        );
        assert_eq!(route("/frag/v/1", Some("base=")), Route::BadRequest);
        assert_eq!(route("/frag/v/1", Some("base=abc")), Route::BadRequest);
        assert_eq!(route("/frag/v/1", Some("base=0&slot=")), Route::BadRequest);
        assert_eq!(route("/frag/v/1", Some("slot=abc")), Route::BadRequest);
        assert_eq!(route("/frag/v/notanum", None), Route::BadRequest);
        assert_eq!(route("/thumb/notanum", None), Route::BadRequest);
    }

    #[test]
    fn status_mapping_preserves_the_skip_contract() {
        assert_eq!(frag_status(Ok(Vec::new())).0, 404); // empty = skip, like today's ""
        assert_eq!(frag_status(Ok(vec![1, 2, 3])).0, 200);
        assert_eq!(
            frag_status(Err("No AVC sequence header available yet".into())).0,
            503
        );
        assert_eq!(frag_status(Err("No AAC sequence header".into())).0, 503);
        assert_eq!(frag_status(Err("boom".into())).0, 500);
    }

    #[test]
    fn responses_always_carry_cors_probe_and_no_store_headers() {
        let r = build_response(404, "text/plain", None, Vec::new());
        assert_eq!(r.headers().get("Access-Control-Allow-Origin").unwrap(), "*");
        assert_eq!(r.headers().get("x-rf-proto").unwrap(), "1");
        assert_eq!(r.headers().get("Cache-Control").unwrap(), "no-store");
        let r2 = build_response(200, "video/mp4", Some("avc1.64001F"), vec![1]);
        assert_eq!(r2.headers().get("x-rf-codec").unwrap(), "avc1.64001F");
    }
}
