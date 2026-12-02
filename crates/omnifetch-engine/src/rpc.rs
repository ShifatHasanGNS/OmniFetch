use std::net::SocketAddr;
use std::path::PathBuf;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Path, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use omnifetch_core::{ContentFilter, DownloadRequest, OmniError, PageScanMode, TaskId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::engine::OmniFetchEngine;

#[derive(Clone)]
struct RpcState {
    engine: OmniFetchEngine,
    bearer_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ScanRpcRequest {
    pub url: String,
    pub mode: PageScanMode,
    pub filter: ContentFilter,
    pub output_dir: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct EnqueueRpcResponse {
    pub task_id: TaskId,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ScanRpcResponse {
    pub scan_task_id: TaskId,
    pub queued_task_ids: Vec<TaskId>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TaskStateResponse {
    pub task_id: TaskId,
    pub state: String,
}

/// Builds the localhost Axum router for HTTP JSON + WebSocket `EngineEvent` streaming.
pub fn build_rpc_router(engine: OmniFetchEngine, bearer_token: Option<String>) -> Router {
    let state = RpcState {
        engine,
        bearer_token,
    };

    Router::new()
        .route("/api/v1/health", get(health_handler))
        .route("/api/v1/enqueue", post(enqueue_handler))
        .route("/api/v1/scan", post(scan_handler))
        .route("/api/v1/tasks/{id}", get(get_task_handler))
        .route("/api/v1/tasks/{id}/cancel", post(cancel_task_handler))
        .route("/api/v1/events", get(ws_events_handler))
        .with_state(state)
}

/// Binds and serves the localhost RPC server, returning the bound address and join handle.
pub async fn start_rpc_server(
    engine: OmniFetchEngine,
    bind_addr: SocketAddr,
    bearer_token: Option<String>,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), OmniError> {
    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let router = build_rpc_router(engine, bearer_token);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok((local_addr, handle))
}

fn check_auth(state: &RpcState, headers: &HeaderMap) -> Result<(), StatusCode> {
    let Some(expected) = &state.bearer_token else {
        return Ok(());
    };
    let provided = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if provided == Some(expected.as_str()) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn health_handler() -> &'static str {
    "ok"
}

async fn enqueue_handler(
    State(state): State<RpcState>,
    headers: HeaderMap,
    Json(req): Json<DownloadRequest>,
) -> Result<Json<EnqueueRpcResponse>, (StatusCode, String)> {
    check_auth(&state, &headers).map_err(|s| (s, "unauthorized".into()))?;
    let task_id = state
        .engine
        .enqueue(req)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(EnqueueRpcResponse { task_id }))
}

async fn scan_handler(
    State(state): State<RpcState>,
    headers: HeaderMap,
    Json(req): Json<ScanRpcRequest>,
) -> Result<Json<ScanRpcResponse>, (StatusCode, String)> {
    check_auth(&state, &headers).map_err(|s| (s, "unauthorized".into()))?;
    let (scan_task_id, queued_task_ids) = state
        .engine
        .scan_and_enqueue(&req.url, req.mode, req.filter, req.output_dir)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(ScanRpcResponse {
        scan_task_id,
        queued_task_ids,
    }))
}

async fn get_task_handler(
    State(state): State<RpcState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<TaskStateResponse>, StatusCode> {
    check_auth(&state, &headers)?;
    let task_id = TaskId(id);
    let task_state = state
        .engine
        .task_state(task_id)
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(TaskStateResponse {
        task_id,
        state: task_state.to_string(),
    }))
}

async fn cancel_task_handler(
    State(state): State<RpcState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, StatusCode> {
    check_auth(&state, &headers)?;
    state
        .engine
        .cancel(TaskId(id))
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(StatusCode::OK)
}

async fn ws_events_handler(
    State(state): State<RpcState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, StatusCode> {
    check_auth(&state, &headers)?;
    let rx = state.engine.subscribe();
    Ok(ws.on_upgrade(move |socket| stream_ws_events(socket, rx)))
}

async fn stream_ws_events(mut socket: WebSocket, rx: flume::Receiver<omnifetch_core::EngineEvent>) {
    while let Ok(event) = rx.recv_async().await {
        let Ok(json) = serde_json::to_string(&event) else {
            continue;
        };
        if socket.send(Message::Text(json.into())).await.is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use axum::Router;
    use axum::routing::get;
    use omnifetch_core::DownloadRequest;
    use reqwest::Client;

    use super::{EnqueueRpcResponse, TaskStateResponse, start_rpc_server};
    use crate::{EngineConfig, OmniFetchEngine};

    #[tokio::test]
    async fn rpc_enforces_bearer_token_and_enqueues_download() {
        let file_app = Router::new().route("/hello.txt", get(|| async { "rpc-payload" }));
        let file_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let file_addr = file_listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(file_listener, file_app).await.expect("serve");
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let engine = OmniFetchEngine::new(EngineConfig {
            default_output_dir: dir.path().to_path_buf(),
            prevent_sleep_while_active: false,
            ..Default::default()
        })
        .expect("engine");

        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let (rpc_addr, rpc_handle) = start_rpc_server(engine, bind_addr, Some("secret-tok".into()))
            .await
            .expect("start rpc");

        let client = Client::new();
        let req = DownloadRequest {
            url: format!("http://{file_addr}/hello.txt"),
            output_dir: dir.path().to_path_buf(),
            filename_override: None,
            kind_hint: None,
            headers: BTreeMap::new(),
            proxy_url: None,
            connections_max: 2,
            speed_limit_bytes_per_second: None,
            post_process: Vec::new(),
            content_filter: None,
        };

        // Unauthorized request must be rejected with 401.
        let unauth = client
            .post(format!("http://{rpc_addr}/api/v1/enqueue"))
            .json(&req)
            .send()
            .await
            .expect("send unauth");
        assert_eq!(unauth.status().as_u16(), 401);

        // Authorized request succeeds and returns a valid TaskId.
        let ok_resp = client
            .post(format!("http://{rpc_addr}/api/v1/enqueue"))
            .bearer_auth("secret-tok")
            .json(&req)
            .send()
            .await
            .expect("send auth");
        assert_eq!(ok_resp.status().as_u16(), 200);
        let parsed: EnqueueRpcResponse = ok_resp.json().await.expect("json");

        let status_resp = client
            .get(format!("http://{rpc_addr}/api/v1/tasks/{}", parsed.task_id))
            .bearer_auth("secret-tok")
            .send()
            .await
            .expect("get status");
        assert_eq!(status_resp.status().as_u16(), 200);
        let state_body: TaskStateResponse = status_resp.json().await.expect("state json");
        assert_eq!(state_body.task_id, parsed.task_id);

        rpc_handle.abort();
    }
}
