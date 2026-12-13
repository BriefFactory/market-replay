//! Local-only HTTP boundary. No filesystem paths, exchange clients, or persistent jobs.
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Extension, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use market_replay::{Limits, ReplayRequest, json, run_batch};
use serde::Deserialize;
use serde_json::{Value, json as value};
use std::{
    io::{Cursor, Write},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const BODY_LIMIT: usize = 8 * 1024 * 1024;
const API_SCENARIOS: usize = 32;
const API_LIMITS: Limits = Limits {
    record_bytes: 262_144,
    books: 16,
    levels_per_side: 512,
};

#[derive(Clone)]
struct App {
    port: u16,
    jobs: Arc<Semaphore>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    tape: String,
    requests: Vec<ReplayRequest>,
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(
            value!({"error":message.chars().take(240).collect::<String>(),"live_authorized":false}),
        ),
    )
        .into_response()
}

async fn guard(State(state): State<App>, mut request: Request, next: Next) -> Response {
    let response = async {
        let host = request
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let allowed = [
            format!("127.0.0.1:{}", state.port),
            format!("localhost:{}", state.port),
        ];
        if !allowed.iter().any(|h| h == host) {
            return error(StatusCode::FORBIDDEN, "local Host required");
        }
        if let Some(origin) = request.headers().get(header::ORIGIN)
            && origin.to_str().ok() != Some(format!("http://{host}").as_str())
        {
            return error(StatusCode::FORBIDDEN, "cross-origin requests are disabled");
        }
        if request
            .headers()
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            == Some("cross-site")
        {
            return error(StatusCode::FORBIDDEN, "cross-site requests are disabled");
        }
        if request.uri().path() == "/api/batch" && request.method() == axum::http::Method::POST {
            if let Some(length) = request.headers().get(header::CONTENT_LENGTH) {
                match length.to_str().ok().and_then(|s| s.parse::<u64>().ok()) {
                    Some(n) if n > BODY_LIMIT as u64 => {
                        return error(StatusCode::PAYLOAD_TOO_LARGE, "request body exceeds8MiB");
                    }
                    None => return error(StatusCode::BAD_REQUEST, "invalid Content-Length"),
                    _ => (),
                }
            }
            let content = request
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if !content
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
            {
                return error(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "application/json required",
                );
            }
            let Ok(permit) = state.jobs.clone().try_acquire_owned() else {
                return error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "one replay is already running; no job was queued",
                );
            };
            // Lease starts before body buffering and moves into the blocking worker. A disconnected
            // client cannot release the CPU slot while its calculation is still running.
            request.extensions_mut().insert(Arc::new(permit));
        }
        match tokio::time::timeout(Duration::from_secs(15), next.run(request)).await {
            Ok(response) => response,
            Err(_) => error(
                StatusCode::GATEWAY_TIMEOUT,
                "request timed out; no automatic retry",
            ),
        }
    }
    .await;
    let mut response = response;
    for (key, value) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
        ),
    ] {
        response
            .headers_mut()
            .insert(key, axum::http::HeaderValue::from_static(value));
    }
    response
}

async fn batch(Extension(lease): Extension<Arc<OwnedSemaphorePermit>>, body: Bytes) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        let _lease = lease;
        let input: Input = json::parse(&body).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        if input.requests.is_empty() || input.requests.len() > API_SCENARIOS {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("API requires1..={API_SCENARIOS} scenarios"),
            ));
        }
        run_batch(
            Cursor::new(input.tape.as_bytes()),
            &input.requests,
            API_LIMITS,
        )
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))
    })
    .await;
    match result {
        Ok(Ok(report)) => Json(report).into_response(),
        Ok(Err((status, message))) => error(status, &message),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "replay worker failed"),
    }
}

async fn health() -> Json<Value> {
    Json(
        value!({"version":env!("CARGO_PKG_VERSION"),"scope":"local offline conditional research",
        "max_body_bytes":BODY_LIMIT,"max_scenarios":API_SCENARIOS,"max_books":API_LIMITS.books,
        "max_levels_per_side":API_LIMITS.levels_per_side,"max_record_bytes":API_LIMITS.record_bytes,
        "max_active_jobs":1,"exchange_connections":false,"orders":false}),
    )
}

async fn demo() -> Response {
    match json::parse::<Value>(include_bytes!("../examples/batch-requests.json")) {
        Ok(requests) => {
            Json(value!({"tape":include_str!("../examples/mixed.jsonl"),"requests":requests}))
                .into_response()
        }
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "embedded demo is invalid",
        ),
    }
}

pub fn serve(args: Vec<String>) -> Result<i32, String> {
    let port = match args.as_slice() {
        [] => 8765,
        [flag, value] if flag == "--port" => value.parse::<u16>().map_err(|_| "invalid port")?,
        _ => return Err("serve accepts only --port NUMBER; binds127.0.0.1 only".into()),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async move {
        let listener=tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST,port)).await.map_err(|e|e.to_string())?;
        let port=listener.local_addr().map_err(|e|e.to_string())?.port();
        let state=App{port,jobs:Arc::new(Semaphore::new(1))};
        let app=Router::new()
            .route("/",get(||async{Html(include_str!("../web/index.html"))}))
            .route("/app.js",get(||async{([(header::CONTENT_TYPE,"text/javascript; charset=utf-8")],include_str!("../web/app.js"))}))
            .route("/style.css",get(||async{([(header::CONTENT_TYPE,"text/css; charset=utf-8")],include_str!("../web/style.css"))}))
            .route("/api/health",get(health))
            .route("/api/demo",get(demo))
            .route("/api/batch",post(batch))
            .layer(DefaultBodyLimit::max(BODY_LIMIT))
            .layer(middleware::from_fn_with_state(state,guard));
        println!("{}",value!({"listening":format!("http://127.0.0.1:{port}"),"pid":std::process::id(),"local_only":true}));
        std::io::stdout().flush().map_err(|e|e.to_string())?;
        axum::serve(listener,app).with_graceful_shutdown(async{let _=tokio::signal::ctrl_c().await;}).await.map_err(|e|e.to_string())?;
        Ok(0)
    })
}
