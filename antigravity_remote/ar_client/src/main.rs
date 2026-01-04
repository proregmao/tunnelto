use ar_lib::ar_proto::{self, ar_message, ArMessage, RegisterRequest, Heartbeat};
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{info, error};
use uuid::Uuid;
use std::os::unix::io::{FromRawFd, IntoRawFd};
use nix::pty::{openpty, Winsize};
use nix::unistd::{dup2, execvp, setsid};
use std::ffi::CString;
use tokio::fs::{File, read_dir};
use std::sync::Arc;
use tokio_rustls::{rustls::{ClientConfig, pki_types::ServerName, SignatureScheme}, TlsConnector};
use ed25519_dalek::{SigningKey, Signer};
use rand::RngCore;
use rand::rngs::OsRng;
use std::path::Path;
use std::time::Duration;

#[derive(Debug)]
struct NoCertificateVerification;
impl tokio_rustls::rustls::client::danger::ServerCertVerifier for NoCertificateVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &tokio_rustls::rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[tokio_rustls::rustls::pki_types::CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: tokio_rustls::rustls::pki_types::UnixTime,
    ) -> Result<tokio_rustls::rustls::client::danger::ServerCertVerified, tokio_rustls::rustls::Error> {
        Ok(tokio_rustls::rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &tokio_rustls::rustls::pki_types::CertificateDer<'_>,
        _dss: &tokio_rustls::rustls::DigitallySignedStruct,
    ) -> Result<tokio_rustls::rustls::client::danger::HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        Ok(tokio_rustls::rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &tokio_rustls::rustls::pki_types::CertificateDer<'_>,
        _dss: &tokio_rustls::rustls::DigitallySignedStruct,
    ) -> Result<tokio_rustls::rustls::client::danger::HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        Ok(tokio_rustls::rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ED25519,
        ]
    }
}

async fn get_identity() -> anyhow::Result<(String, SigningKey)> {
    let id_path = "device.id";
    let key_path = "device.ptr";
    
    if Path::new(id_path).exists() && Path::new(key_path).exists() {
        let device_id = tokio::fs::read_to_string(id_path).await?;
        let secret_bytes = tokio::fs::read(key_path).await?;
        if secret_bytes.len() == 32 {
            let secret_array: [u8; 32] = secret_bytes.try_into().unwrap();
            let signing_key = SigningKey::from_bytes(&secret_array);
            return Ok((device_id.trim().to_string(), signing_key));
        }
    }
    
    let device_id = Uuid::new_v4().to_string();
    let mut secret_bytes = [0u8; 32];
    OsRng.fill_bytes(&mut secret_bytes);
    let signing_key = SigningKey::from_bytes(&secret_bytes);
    
    tokio::fs::write(id_path, &device_id).await?;
    tokio::fs::write(key_path, &secret_bytes).await?;
    
    Ok((device_id, signing_key))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();

    let (device_id, signing_key) = get_identity().await?;
    info!("设备 ID: {}", device_id);

    loop {
        if let Err(e) = run_client(&device_id, &signing_key).await {
            error!("客户端连接断开: {}. 5秒后重试...", e);
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }
}

async fn run_client(device_id: &str, signing_key: &SigningKey) -> anyhow::Result<()> {
    let server_addr = "whyyhl.com:58090";
    info!("正在连接到远程服务端: {}", server_addr);
    
    let tcp_stream = TcpStream::connect(server_addr).await?;
    let rustls_config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoCertificateVerification))
        .with_no_client_auth();
    
    let connector = TlsConnector::from(Arc::new(rustls_config));
    let server_name = ServerName::try_from("localhost")?.to_owned();
    let stream = connector.connect(server_name, tcp_stream).await?;
    info!("TLS 连接成功！");

    let public_key_bytes = signing_key.verifying_key().to_bytes();
    let hostname = hostname::get()?.to_string_lossy().to_string();
    let signature = signing_key.sign(device_id.as_bytes());
    
    let reg_req = RegisterRequest {
        device_id: device_id.to_string(),
        hostname,
        public_key: hex::encode(public_key_bytes),
        signature: signature.to_bytes().to_vec().into(),
    };
    
    let (mut tcp_read, mut tcp_write) = tokio::io::split(stream);

    // 1. 发送注册请求
    let mut buf_reg = Vec::new();
    ArMessage { msg: Some(ar_message::Msg::RegisterReq(reg_req)) }.encode(&mut buf_reg)?;
    tcp_write.write_u8(0x01).await?;
    tcp_write.write_u64(0).await?; 
    tcp_write.write_u16(buf_reg.len() as u16).await?;
    tcp_write.write_all(&buf_reg).await?;
    
    let mut header = [0u8; 11];
    tcp_read.read_exact(&mut header).await?;
    let payload_len = u16::from_be_bytes([header[9], header[10]]) as usize;
    let mut payload = vec![0u8; payload_len];
    tcp_read.read_exact(&mut payload).await?;
    info!("服务端注册成功。");

    // 2. 初始化 PTY
    let pty = openpty(None, None)?;
    let master_fd = pty.master.into_raw_fd();
    let slave_fd = pty.slave.into_raw_fd();

    unsafe {
        let flags = libc::fcntl(master_fd, libc::F_GETFL, 0);
        libc::fcntl(master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }

    let mut master_file_rx = unsafe { File::from_raw_fd(master_fd) };
    let mut master_file_tx = unsafe { File::from_raw_fd(libc::dup(master_fd)) };

    if unsafe { nix::unistd::fork()? }.is_child() {
        setsid()?;
        dup2(slave_fd, libc::STDIN_FILENO)?;
        dup2(slave_fd, libc::STDOUT_FILENO)?;
        dup2(slave_fd, libc::STDERR_FILENO)?;
        let _ = nix::unistd::close(master_fd);
        let shell = CString::new("/bin/bash")?;
        execvp(&shell, &[shell.clone()])?;
        unreachable!();
    }

    info!("全双工 PTY 转发已启动...");

    let (to_server_tx, mut to_server_rx) = tokio::sync::mpsc::unbounded_channel::<ArMessage>();
    
    // Task A: 接收服务端数据
    let to_server_tx_for_read = to_server_tx.clone();
    let read_task = async move {
        loop {
            let mut header = [0u8; 11];
            if tcp_read.read_exact(&mut header).await.is_err() { break; }
            let payload_len = u16::from_be_bytes([header[9], header[10]]) as usize;
            let mut payload = vec![0u8; payload_len];
            if tcp_read.read_exact(&mut payload).await.is_err() { break; }
            let ar_msg = match ArMessage::decode(&payload[..]) { Ok(m) => m, Err(_) => break };

            match ar_msg.msg {
                Some(ar_message::Msg::TtyData(tty)) => {
                    let _ = master_file_tx.write_all(&tty.data).await;
                    let _ = master_file_tx.flush().await;
                }
                Some(ar_message::Msg::TtyResize(resize)) => {
                    let ws = Winsize {
                        ws_row: resize.rows as u16,
                        ws_col: resize.cols as u16,
                        ws_xpixel: 0,
                        ws_ypixel: 0,
                    };
                    unsafe { libc::ioctl(master_fd, libc::TIOCSWINSZ, &ws); }
                }
                Some(ar_message::Msg::FileReq(req)) => {
                    let res = handle_file_request(req).await;
                    to_server_tx_for_read.send(ArMessage { msg: Some(ar_message::Msg::FileRes(res)) }).ok();
                }
                _ => {}
            }
        }
        anyhow::Result::<()>::Ok(())
    };

    // Task B: PTY 读取
    let to_server_tx_for_pty = to_server_tx.clone();
    let pty_read_task = async move {
        let mut buf = [0u8; 4096];
        loop {
            let n = match master_file_rx.read(&mut buf).await {
                Ok(n) if n > 0 => n,
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                Err(_) => break,
            };
            to_server_tx_for_pty.send(ArMessage {
                msg: Some(ar_message::Msg::TtyData(ar_proto::TtyData {
                    stream_id: "client".to_string(),
                    data: buf[..n].to_vec().into(),
                })),
            }).ok();
        }
        anyhow::Result::<()>::Ok(())
    };

    // Task C: TCP 写入
    let write_task = async move {
        while let Some(msg) = to_server_rx.recv().await {
            let mut b = Vec::new();
            if msg.encode(&mut b).is_err() { break; }
            if tcp_write.write_u8(0x02).await.is_err() { break; }
            if tcp_write.write_u64(0).await.is_err() { break; }
            if tcp_write.write_u16(b.len() as u16).await.is_err() { break; }
            if tcp_write.write_all(&b).await.is_err() { break; }
        }
        anyhow::Result::<()>::Ok(())
    };

    // Task D: 心跳
    let heartbeat_tx = to_server_tx.clone();
    let heartbeat_task = async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            heartbeat_tx.send(ArMessage {
                msg: Some(ar_message::Msg::Heartbeat(Heartbeat { uptime: 0 }))
            }).ok();
        }
    };

    tokio::select! {
        _ = read_task => info!("读取任务结束"),
        _ = pty_read_task => info!("PTY任务结束"),
        _ = write_task => info!("写入任务结束"),
        _ = heartbeat_task => {},
    }

    Ok(())
}

async fn handle_file_request(req: ar_proto::FileRequest) -> ar_proto::FileResponse {
    use ar_proto::{FileResponse, FileStat, file_request};
    let stream_id = req.stream_id.clone();
    let path = req.path.clone();

    match req.r#type() {
        file_request::Type::List => {
            let mut files = Vec::new();
            match read_dir(&path).await {
                Ok(mut entries) => {
                    while let Ok(Some(entry)) = entries.next_entry().await {
                        let metadata = entry.metadata().await.ok();
                        files.push(FileStat {
                            name: entry.file_name().to_string_lossy().to_string(),
                            is_dir: metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false),
                            size: metadata.as_ref().map(|m| m.len()).unwrap_or(0),
                            mtime: metadata.as_ref().and_then(|m| m.modified().ok())
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map(|d| d.as_secs()).unwrap_or(0),
                        });
                    }
                    FileResponse { stream_id, success: true, error_msg: "".to_string(), files, data: vec![].into() }
                }
                Err(e) => FileResponse { stream_id, success: false, error_msg: e.to_string(), files: vec![], data: vec![].into() },
            }
        }
        file_request::Type::Read => {
             match tokio::fs::read(&path).await {
                Ok(data) => FileResponse { stream_id, success: true, error_msg: "".to_string(), files: vec![], data: data.into() },
                Err(e) => FileResponse { stream_id, success: false, error_msg: e.to_string(), files: vec![], data: vec![].into() },
            }
        }
        file_request::Type::Write => {
             match tokio::fs::write(&path, &req.data).await {
                Ok(_) => FileResponse { stream_id, success: true, error_msg: "".to_string(), files: vec![], data: vec![].into() },
                Err(e) => FileResponse { stream_id, success: false, error_msg: e.to_string(), files: vec![], data: vec![].into() },
            }
        }
        _ => FileResponse { stream_id, success: false, error_msg: "未实现".to_string(), files: vec![], data: vec![].into() },
    }
}
