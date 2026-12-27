use crate::config::{AppConfig, Task};
use crate::logging::Logs;
use crate::scheduler::{self, Scheduler};
use crate::webhook;
use axum::{
    extract::{Json, Request, State},
    http::{header, StatusCode, Uri},
    middleware::{self, Next},
    response::{
        sse::{Event, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Router,
};
use chrono::Local;
use colored::Colorize;
use futures::stream::Stream;
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use std::net::Ipv6Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

#[derive(RustEmbed)]
#[folder = "static/"]
struct Assets;

pub struct AppState {
    pub scheduler: Mutex<Scheduler>,
    pub logs: Logs,
    client: reqwest::Client,
    config_path: PathBuf,
    saving: Mutex<()>,
}

impl AppState {
    pub fn new(config_path: PathBuf, config: AppConfig, client: reqwest::Client) -> Self {
        let logs = Logs::new(config.log_limit);
        let scheduler = Mutex::new(Scheduler::new(config, client.clone(), logs.clone()));
        Self {
            scheduler,
            logs,
            client,
            config_path,
            saving: Mutex::new(()),
        }
    }

    fn save(&self, config: AppConfig) -> anyhow::Result<()> {
        let _writer = self.saving.lock().unwrap();
        config.persist(&self.config_path)?;
        self.scheduler.lock().unwrap().configure(config);
        Ok(())
    }
}

pub async fn start_server(state: Arc<AppState>, port: u16) -> anyhow::Result<()> {
    let app = Router::new()
        .route("/events", get(sse_handler))
        .route("/api/config", get(get_config).post(update_config))
        .route("/api/test-webhook", post(test_webhook))
        .route("/api/trigger/:task_name", post(trigger_task_handler))
        .fallback(static_handler)
        .layer(middleware::from_fn(access_log_middleware))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", port)).await?;
    println!(
        "{} {} Web server listening on http://0.0.0.0:{}",
        Local::now().format("%Y-%m-%d %H:%M:%S"),
        "[Init]".green(),
        port
    );
    axum::serve(listener, app).await?;
    Ok(())
}

async fn access_log_middleware(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let start = std::time::Instant::now();

    let response = next.run(req).await;

    let duration = start.elapsed();
    let status = response.status();

    let timestamp = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let method_str = method.to_string();
    let method_colored = match method.as_str() {
        "GET" => method_str.green(),
        "POST" => method_str.yellow(),
        "PUT" => method_str.blue(),
        "PATCH" => method_str.magenta(),
        "DELETE" => method_str.red(),
        _ => method_str.normal(),
    };

    let status_str = status.as_u16().to_string();
    let status_colored = if status.is_success() {
        status_str.green()
    } else if status.is_server_error() {
        status_str.red()
    } else {
        status_str.yellow()
    };

    let tag = "[Web]".cyan();

    // Ignore SSE keepalive noise if needed, but useful to see connection
    if uri.path() != "/events" {
        println!(
            "{} {} {} {} -> {} ({:?})",
            timestamp, tag, method_colored, uri, status_colored, duration
        );
    } else {
        // Log SSE connection establishment only
        println!(
            "{} {} {} {} -> {} ({:?}) {}",
            timestamp,
            tag,
            method_colored,
            uri,
            status_colored,
            duration,
            "[SSE Connected]".magenta()
        );
    }

    response
}

async fn static_handler(uri: Uri) -> impl IntoResponse {
    let mut path = uri.path().trim_start_matches('/').to_string();

    if path.is_empty() {
        path = "index.html".to_string();
    }

    match Assets::get(&path) {
        Some(content) => {
            let mime = mime_guess::from_path(&path).first_or_octet_stream();
            ([(header::CONTENT_TYPE, mime.as_ref())], content.data).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn sse_handler(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, axum::Error>>> {
    let (history, mut rx) = state.logs.subscribe();
    let stream = async_stream::stream! {
        for log in history {
            if let Ok(event) = Event::default().json_data(log) {
                yield Ok(event);
            }
        }
        // Reconnect and replay the bounded history if the client fell behind.
        while let Ok(log) = rx.recv().await {
            if let Ok(event) = Event::default().json_data(log) {
                yield Ok(event);
            }
        }
    };
    Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default())
}

async fn get_config(State(state): State<Arc<AppState>>) -> Json<AppConfig> {
    Json(state.scheduler.lock().unwrap().config().clone())
}

async fn update_config(
    State(state): State<Arc<AppState>>,
    Json(config): Json<AppConfig>,
) -> Response {
    if let Err(e) = config.validate() {
        return (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response();
    }
    // Finish the disk commit and publication together even if HTTP disconnects.
    match tokio::task::spawn_blocking(move || state.save(config)).await {
        Ok(Ok(())) => "Config updated".into_response(),
        error => {
            eprintln!("Failed to save configuration: {error:?}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save configuration to disk",
            )
                .into_response()
        }
    }
}

#[derive(Deserialize)]
struct TestWebhookRequest {
    task: Task,
    fake_ip: Ipv6Addr,
    #[serde(default)]
    preview: bool,
}

async fn test_webhook(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TestWebhookRequest>,
) -> Response {
    if let Err(e) = webhook::validate(&req.task) {
        return (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response();
    }
    let (combined, request) = match webhook::request(&state.client, &req.task, req.fake_ip, true) {
        Ok(request) => request,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response(),
    };
    if req.preview {
        return Json(serde_json::json!({
            "method":request.method().as_str(),
            "target":request.url().origin().ascii_serialization(),
            "combined_ip":combined,
        }))
        .into_response();
    }
    let gate = state
        .scheduler
        .lock()
        .unwrap()
        .gate(&req.task.id)
        .unwrap_or_default();
    let mut last_success = gate.lock().await;
    *last_success = None;
    match webhook::send(&state.client, request).await {
        Ok(status) => format!("Webhook sent! Status: {status}").into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("Webhook failed: {}", e.message),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct TriggerRequest {
    ip: String,
}

#[derive(Serialize)]
struct ApiResponse<T> {
    status: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
}

impl<T> ApiResponse<T> {
    fn success(message: &str, data: Option<T>) -> Self {
        Self {
            status: "success".to_string(),
            message: message.to_string(),
            data,
        }
    }

    fn error(message: &str) -> Self {
        Self {
            status: "error".to_string(),
            message: message.to_string(),
            data: None,
        }
    }
}

async fn trigger_task_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(task_name): axum::extract::Path<String>,
    Json(req): Json<TriggerRequest>,
) -> Response {
    let error = |status: StatusCode, message: &str| {
        (status, Json(ApiResponse::<()>::error(message))).into_response()
    };
    let (task, gate) = {
        let scheduler = state.scheduler.lock().unwrap();
        let Some(task) = scheduler
            .config()
            .tasks
            .iter()
            .find(|t| t.name == task_name)
        else {
            return error(StatusCode::NOT_FOUND, "Task not found");
        };
        if !task.allow_api_trigger {
            return error(StatusCode::FORBIDDEN, "API trigger disabled for this task");
        }
        (task.clone(), scheduler.gate(&task.id).unwrap())
    };
    let Ok(ip) = req.ip.parse() else {
        return error(StatusCode::BAD_REQUEST, "Invalid IPv6 address");
    };

    let mut last_success = gate.lock().await;
    if !state
        .scheduler
        .lock()
        .unwrap()
        .config()
        .tasks
        .contains(&task)
    {
        return error(StatusCode::CONFLICT, "Task changed while waiting");
    }
    *last_success = None;
    match scheduler::execute(&state.client, &state.logs, &task, ip, "API", true).await {
        Ok(_) => Json(ApiResponse::<()>::success("Webhook triggered", None)).into_response(),
        Err(e) => error(
            StatusCode::BAD_GATEWAY,
            &format!("Webhook failed: {}", e.message),
        ),
    }
}

#[cfg(test)]
mod tests;
