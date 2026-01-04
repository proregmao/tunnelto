mod db;
mod tls;

use axum::extract::ws as ax_ws;
use ar_lib::ar_proto::{self, ar_message, RegisterResponse, ArMessage, FileRequest, file_request};
use axum::{extract::{State, Path, Query}, Json, response::Response, body::Bytes};
use prost::Message;
use serde::Serialize;
use sqlx::SqlitePool;
use std::{net::SocketAddr, sync::Arc};
use tokio::{net::TcpListener, sync::{mpsc, oneshot}};
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tracing::{error, info};
use dashmap::DashMap;
use futures::{sink::SinkExt, stream::StreamExt};
use tokio_rustls::TlsAcceptor;
use ed25519_dalek::{Signature, VerifyingKey, Verifier};

struct DeviceSession {
    to_client: mpsc::UnboundedSender<ArMessage>,
    to_web: Option<mpsc::UnboundedSender<ArMessage>>,
    pending_requests: Arc<DashMap<String, oneshot::Sender<ArMessage>>>,
}

type Broker = Arc<DashMap<String, DeviceSession>>;

struct AppState {
    pool: SqlitePool,
    broker: Broker,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let _ = rustls::crypto::ring::default_provider().install_default();

    let pool: SqlitePool = db::init_db("sqlite:ar_server.db").await?;
    let broker: Broker = Arc::new(DashMap::new());
    let state = Arc::new(AppState { pool, broker });

    let tls_config = tls::generate_self_signed()?;
    let acceptor = TlsAcceptor::from(Arc::new(tls_config));

    info!("Antigravity Remote Server 启动中...");

    let tunnel_addr = "0.0.0.0:58090".parse::<SocketAddr>()?;
    let tunnel_listener = TcpListener::bind(tunnel_addr).await?;
    info!("隧道监听在: {}", tunnel_addr);

    let serve_dir = ServeDir::new("dist")
        .not_found_service(ServeFile::new("dist/index.html"));

    let app = axum::Router::new()
        .route("/api/devices", axum::routing::get(get_devices))
        .route("/api/devices/:id/files", axum::routing::get(list_files))
        .route("/api/devices/:id/files/upload", axum::routing::post(upload_file))
        .route("/ws/terminal/:id", axum::routing::get(terminal_handler))
        .fallback_service(serve_dir)
        .layer(CorsLayer::permissive())
        .with_state(state.clone());
    
    let api_addr = "0.0.0.0:58091".parse::<SocketAddr>()?;
    info!("API 与 Web 服务启动在: {}", api_addr);

    let tunnel_task = async {
        loop {
            let (socket, addr) = tunnel_listener.accept().await?;
            let acceptor = acceptor.clone();
            let state_cloned = state.clone();
            tokio::spawn(async move {
                match acceptor.accept(socket).await {
                    Ok(tls_stream) => {
                        if let Err(e) = handle_tunnel_connection(tls_stream, addr, state_cloned).await {
                             error!("来自 {} 的连接关闭: {}", addr, e);
                        }
                    }
                    Err(e) => error!("TLS 握手失败 (来自 {}): {}", addr, e),
                }
            });
        }
    };

    let server_task = axum::serve(tokio::net::TcpListener::bind(api_addr).await?, app);

    tokio::select! {
        res = tunnel_task => res,
        res = server_task => res.map_err(anyhow::Error::from),
    }?;

    Ok(())
}

#[derive(Serialize, sqlx::FromRow, Clone)]
struct Device {
    id: String,
    hostname: String,
    public_key: Option<String>,
    last_online: String,
}

async fn get_devices(State(state): State<Arc<AppState>>) -> Result<Json<Vec<Device>>, String> {
    let devices = sqlx::query_as::<_, Device>("SELECT * FROM devices ORDER BY last_online DESC")
        .fetch_all(&state.pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Json(devices))
}

#[derive(Serialize)]
struct FileStatDto {
    name: String,
    is_dir: bool,
    size: u64,
    mtime: u64,
}

#[derive(Serialize)]
struct FileResponseDto {
    success: bool,
    error_msg: String,
    files: Vec<FileStatDto>,
}

#[derive(serde::Deserialize)]
struct FileListQuery {
    path: String,
}

async fn list_files(
    Path(id): Path<String>,
    Query(query): Query<FileListQuery>,
    State(state): State<Arc<AppState>>,
) -> Result<Json<FileResponseDto>, String> {
    let session = state.broker.get(&id).ok_or("设备离线")?;
    let stream_id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    session.pending_requests.insert(stream_id.clone(), tx);
    
    let req = ArMessage {
        msg: Some(ar_message::Msg::FileReq(FileRequest {
            stream_id: stream_id.clone(),
            r#type: file_request::Type::List.into(),
            path: query.path,
            data: vec![].into(),
        })),
    };
    
    session.to_client.send(req).map_err(|e| e.to_string())?;
    
    let res = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .map_err(|_| "请求超时".to_string())?
        .map_err(|_| "请求被取消".to_string())?;
        
    if let Some(ar_message::Msg::FileRes(file_res)) = res.msg {
        let files = file_res.files.into_iter().map(|f| FileStatDto {
            name: f.name,
            is_dir: f.is_dir,
            size: f.size,
            mtime: f.mtime,
        }).collect();
        Ok(Json(FileResponseDto { success: file_res.success, error_msg: file_res.error_msg, files }))
    } else {
        Err("无效响应".to_string())
    }
}

async fn upload_file(
    Path(id): Path<String>,
    Query(query): Query<FileListQuery>,
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> Result<Json<FileResponseDto>, String> {
    let session = state.broker.get(&id).ok_or("设备离线")?;
    let stream_id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    session.pending_requests.insert(stream_id.clone(), tx);
    
    let req = ArMessage {
        msg: Some(ar_message::Msg::FileReq(FileRequest {
            stream_id: stream_id.clone(),
            r#type: file_request::Type::Write.into(),
            path: query.path,
            data: body.to_vec().into(),
        })),
    };
    
    session.to_client.send(req).map_err(|e| e.to_string())?;
    let res = tokio::time::timeout(std::time::Duration::from_secs(60), rx)
        .await
        .map_err(|_| "上传超时".to_string())?
        .map_err(|_| "请求被取消".to_string())?;
        
    if let Some(ar_message::Msg::FileRes(file_res)) = res.msg {
        Ok(Json(FileResponseDto { success: file_res.success, error_msg: file_res.error_msg, files: vec![] }))
    } else {
        Err("无效响应".to_string())
    }
}

async fn terminal_handler(
    ws: ax_ws::WebSocketUpgrade,
    Path(id): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_ws_terminal(socket, id, state))
}

async fn handle_ws_terminal(ws: ax_ws::WebSocket, id: String, state: Arc<AppState>) {
    let (to_web_tx, mut from_device_rx) = mpsc::unbounded_channel::<ArMessage>();
    let to_client_tx = if let Some(mut session) = state.broker.get_mut(&id) {
        session.to_web = Some(to_web_tx);
        session.to_client.clone()
    } else {
        error!("设备 {} 不在线", id);
        return;
    };

    let (mut ws_sink, mut ws_stream) = ws.split();

    let ws_tx = async move {
        while let Some(Ok(msg)) = ws_stream.next().await {
            if let ax_ws::Message::Text(t) = msg {
                 if let Ok(json) = serde_json::from_str::<serde_json::Value>(&t) {
                    if json["type"] == "resize" {
                        let ar_msg = ArMessage {
                            msg: Some(ar_message::Msg::TtyResize(ar_proto::TtyResize {
                                stream_id: "web".to_string(),
                                cols: json["cols"].as_u64().unwrap_or(80) as u32,
                                rows: json["rows"].as_u64().unwrap_or(24) as u32,
                            })),
                        };
                        to_client_tx.send(ar_msg).ok();
                        continue;
                    }
                }
                to_client_tx.send(ArMessage {
                    msg: Some(ar_message::Msg::TtyData(ar_proto::TtyData {
                        stream_id: "web".to_string(),
                        data: t.into_bytes().into(),
                    })),
                }).ok();
            }
        }
    };

    let ws_rx = async move {
        while let Some(msg) = from_device_rx.recv().await {
            if let Some(ar_message::Msg::TtyData(tty)) = msg.msg {
                let text = String::from_utf8_lossy(&tty.data).to_string();
                if ws_sink.send(ax_ws::Message::Text(text)).await.is_err() { break; }
            }
        }
    };

    tokio::select! {
        _ = ws_tx => {},
        _ = ws_rx => {},
    }
    if let Some(mut session) = state.broker.get_mut(&id) { session.to_web = None; }
}

async fn handle_tunnel_connection<S>(mut socket: S, addr: SocketAddr, state: Arc<AppState>) -> anyhow::Result<()> 
where S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut header = [0u8; 11];
    socket.read_exact(&mut header).await?;
    let payload_len = u16::from_be_bytes([header[9], header[10]]) as usize;
    let mut payload = vec![0u8; payload_len];
    socket.read_exact(&mut payload).await?;

    let ar_msg = ar_proto::ArMessage::decode(&payload[..])?;
    if let Some(ar_message::Msg::RegisterReq(req)) = ar_msg.msg {
        let device_id = req.device_id.clone();
        
        let pub_key_bytes = hex::decode(&req.public_key)?;
        let verifier_key = VerifyingKey::from_bytes(&pub_key_bytes.try_into().map_err(|_| anyhow::anyhow!("公钥长度错误"))?)?;
        let signature = Signature::from_bytes(&req.signature.try_into().map_err(|_| anyhow::anyhow!("签名长度错误"))?);
        verifier_key.verify(device_id.as_bytes(), &signature)?;
        
        sqlx::query("INSERT INTO devices (id, hostname, public_key) VALUES (?, ?, ?) ON CONFLICT(id) DO UPDATE SET last_online = CURRENT_TIMESTAMP")
            .bind(&device_id).bind(&req.hostname).bind(&req.public_key)
            .execute(&state.pool).await?;

        let (to_client_tx, mut from_broker_rx) = mpsc::unbounded_channel::<ArMessage>();
        let pending_requests = Arc::new(DashMap::new());
        state.broker.insert(device_id.clone(), DeviceSession { to_client: to_client_tx, to_web: None, pending_requests: pending_requests.clone() });

        let mut res_buf = Vec::new();
        ArMessage { msg: Some(ar_message::Msg::RegisterRes(RegisterResponse { success: true, error_msg: "".to_string() })) }.encode(&mut res_buf)?;
        socket.write_u8(0x02).await?;
        socket.write_u64(0).await?;
        socket.write_u16(res_buf.len() as u16).await?;
        socket.write_all(&res_buf).await?;

        info!("设备 {} 已连接", device_id);

        let (mut tcp_read, mut tcp_write) = tokio::io::split(socket);
        
        let client_id = device_id.clone();
        let broker_read = state.broker.clone();
        let read_task = async move {
            loop {
                let mut header = [0u8; 11];
                if tcp_read.read_exact(&mut header).await.is_err() { break; }
                let payload_len = u16::from_be_bytes([header[9], header[10]]) as usize;
                let mut payload = vec![0u8; payload_len];
                if tcp_read.read_exact(&mut payload).await.is_err() { break; }
                let ar_msg = match ArMessage::decode(&payload[..]) { Ok(m) => m, Err(_) => break };
                
                if let Some(session) = broker_read.get(&client_id) {
                    if let Some(ar_message::Msg::FileRes(ref fr)) = ar_msg.msg {
                        if let Some((_, tx)) = session.pending_requests.remove(&fr.stream_id) { tx.send(ar_msg).ok(); }
                    } else if let Some(web_tx) = &session.to_web {
                        web_tx.send(ar_msg).ok();
                    }
                }
            }
        };

        let write_task = async move {
            while let Some(msg) = from_broker_rx.recv().await {
                let mut b = Vec::new();
                if msg.encode(&mut b).is_err() { break; }
                if tcp_write.write_u8(0x02).await.is_err() { break; }
                if tcp_write.write_u64(0).await.is_err() { break; }
                if tcp_write.write_u16(b.len() as u16).await.is_err() { break; }
                if tcp_write.write_all(&b).await.is_err() { break; }
            }
        };

        tokio::select! {
            _ = read_task => {},
            _ = write_task => {},
        }
        state.broker.remove(&device_id);
        info!("设备 {} 断开连接", device_id);
    }
    Ok(())
}
