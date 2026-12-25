//! 测试用的本地 HTTPS 服务器与发布包夹具。
//!
//! 服务器用 rcgen 生成的一次性自签证书（只在测试的客户端中信任），按 `Host` 头与路径应答；
//! 客户端把 GitHub 的主机名解析到这台服务器，因此正式的主机允许列表原样参与测试。
//! 发布签名使用每次随机生成的一次性私钥。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use deskrawl_updater::release::sign_release;
use deskrawl_updater::semver::Version;
use deskrawl_updater::sums::hex;
use deskrawl_updater::{Network, ReleaseKey, TlsRoots, Updater, UpdaterConfig};
use ed25519_dalek::SigningKey;
use reqwest::Url;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use zip::write::SimpleFileOptions;

/// 服务器证书覆盖的主机名。
pub const HOSTS: [&str; 5] = [
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "evil.example",
];

/// 一个应答。
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// 覆盖 `Content-Length`（声明的长度可以大于实际发送的字节）。
    pub declared_length: Option<u64>,
}

impl Reply {
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
            declared_length: None,
        }
    }

    pub fn redirect(location: &str) -> Self {
        Self {
            status: 302,
            headers: vec![("Location".to_owned(), location.to_owned())],
            body: Vec::new(),
            declared_length: None,
        }
    }

    pub fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            declared_length: None,
        }
    }
}

/// 服务器收到的一个请求。
#[derive(Debug, Clone)]
pub struct Request {
    pub host: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

type Routes = Arc<Mutex<HashMap<(String, String), Reply>>>;

pub struct TestServer {
    pub addr: SocketAddr,
    root: CertificateDer<'static>,
    routes: Routes,
    requests: Arc<Mutex<Vec<Request>>>,
    connections: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    pub async fn start() -> Self {
        let names: Vec<String> = HOSTS.iter().map(|h| (*h).to_owned()).collect();
        let certified = rcgen::generate_simple_self_signed(names).unwrap();
        let root = certified.cert.der().clone();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            certified.signing_key.serialize_der(),
        ));
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![root.clone()], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: Routes = Arc::default();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(AtomicUsize::new(0));
        let task = {
            let routes = Arc::clone(&routes);
            let requests = Arc::clone(&requests);
            let connections = Arc::clone(&connections);
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        return;
                    };
                    connections.fetch_add(1, Ordering::SeqCst);
                    let acceptor = acceptor.clone();
                    let routes = Arc::clone(&routes);
                    let requests = Arc::clone(&requests);
                    tokio::spawn(async move {
                        if let Ok(tls) = acceptor.accept(stream).await {
                            serve(tls, routes, requests).await;
                        }
                    });
                }
            })
        };
        Self {
            addr,
            root,
            routes,
            requests,
            connections,
            task,
        }
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// `https://<host>:<port><path>`。
    pub fn url(&self, host: &str, path: &str) -> String {
        format!("https://{host}:{}{path}", self.port())
    }

    pub fn route(&self, host: &str, path: &str, reply: Reply) {
        self.routes
            .lock()
            .unwrap()
            .insert((host.to_owned(), path.to_owned()), reply);
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    /// 指向本服务器、信任本服务器证书、用 `key` 验证发布签名的网络参数。
    pub fn network(&self, key: &ReleaseKey) -> Network {
        Network {
            api_base: Url::parse(&self.url("api.github.com", "/")).unwrap(),
            release_key: *key,
            roots: TlsRoots::Only(vec![self.root.clone()]),
            resolve: HOSTS.iter().map(|h| ((*h).to_owned(), self.addr)).collect(),
        }
    }

    pub fn updater(&self, key: &ReleaseKey, update_dir: &Path) -> Updater {
        Updater::new(UpdaterConfig {
            current: Version::new(0, 1, 0),
            update_dir: update_dir.to_path_buf(),
            network: self.network(key),
        })
    }
}

async fn serve<S>(mut stream: S, routes: Routes, requests: Arc<Mutex<Vec<Request>>>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
        if buffer.len() > 64 * 1024 {
            return;
        }
    }
    let text = String::from_utf8_lossy(&buffer).into_owned();
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let path = request_line.split(' ').nth(1).unwrap_or("/").to_owned();
    let headers: Vec<(String, String)> = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let host_header = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let host = host_header
        .rsplit_once(':')
        .map_or(host_header.as_str(), |(h, _)| h)
        .to_owned();
    requests.lock().unwrap().push(Request {
        host: host.clone(),
        path: path.clone(),
        headers,
    });
    let reply = routes
        .lock()
        .unwrap()
        .get(&(host, path))
        .cloned()
        .unwrap_or_else(|| Reply::status(404));
    let length = reply.declared_length.unwrap_or(reply.body.len() as u64);
    let mut head = format!(
        "HTTP/1.1 {} X\r\nContent-Length: {length}\r\nConnection: close\r\n",
        reply.status
    );
    for (k, v) in &reply.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&reply.body).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

/// 一次性的随机签名私钥。
pub fn throwaway_key() -> SigningKey {
    let mut seed = [0u8; 32];
    for chunk in seed.chunks_mut(8) {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(0x6465_736b);
        chunk.copy_from_slice(&hasher.finish().to_le_bytes());
    }
    SigningKey::from_bytes(&seed)
}

pub fn release_key(key: &SigningKey) -> ReleaseKey {
    ReleaseKey::from_bytes(key.verifying_key().as_bytes()).unwrap()
}

pub const BUNDLE: &str = "deskrawl_auto-0.2.0-windows-x64";
pub const ZIP_NAME: &str = "deskrawl_auto-0.2.0-windows-x64.zip";

/// 打一个 zip，条目名原样使用。
pub fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for (name, bytes) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// 标准的 0.2.0 发布包内容。
pub fn bundle_entries(exe: &[u8]) -> Vec<(String, Vec<u8>)> {
    vec![
        (format!("{BUNDLE}/deskrawl_auto.exe"), exe.to_vec()),
        (
            format!("{BUNDLE}/deskrawl-adapt.exe"),
            b"new adapt".to_vec(),
        ),
        (format!("{BUNDLE}/README.md"), b"new readme".to_vec()),
        (format!("{BUNDLE}/CHANGELOG.md"), b"new changelog".to_vec()),
        (format!("{BUNDLE}/LICENSE-MIT"), b"mit".to_vec()),
    ]
}

pub fn zip_entries(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    zip_of(&refs)
}

pub fn sums_for(zip: &[u8]) -> String {
    format!("{}  {ZIP_NAME}\n", hex(&Sha256::digest(zip)))
}

/// 发布到测试服务器的一组资产。
pub struct Published {
    pub zip: Vec<u8>,
    pub sums: Vec<u8>,
    pub signature: Vec<u8>,
    /// API 中省略的资产名。
    pub omit: Vec<&'static str>,
    /// 覆盖 API 中报告的大小。
    pub sizes: HashMap<&'static str, u64>,
}

impl Published {
    /// 正确签名的发布：zip、对应的 SHA256SUMS 与签名。
    pub fn signed(zip: Vec<u8>, key: &SigningKey) -> Self {
        let sums = sums_for(&zip).into_bytes();
        let signature = sign_release(key, &sums).into_bytes();
        Self {
            zip,
            sums,
            signature,
            omit: Vec::new(),
            sizes: HashMap::new(),
        }
    }

    /// 把 API 响应与资产（经 github.com 302 到 release-assets）挂到服务器上。
    pub fn publish(&self, server: &TestServer) {
        let assets = [
            (ZIP_NAME, &self.zip),
            ("SHA256SUMS", &self.sums),
            ("SHA256SUMS.sig", &self.signature),
        ];
        let mut listed = Vec::new();
        for (name, bytes) in assets {
            let download = format!("/o/r/releases/download/v0.2.0/{name}");
            let storage = format!("/assets/{name}");
            server.route(
                "github.com",
                &download,
                Reply::redirect(&server.url("release-assets.githubusercontent.com", &storage)),
            );
            server.route(
                "release-assets.githubusercontent.com",
                &storage,
                Reply::ok(bytes.clone()),
            );
            if !self.omit.contains(&name) {
                listed.push(serde_json::json!({
                    "name": name,
                    "size": self.sizes.get(name).copied().unwrap_or(bytes.len() as u64),
                    "browser_download_url": server.url("github.com", &download),
                }));
            }
        }
        let release = serde_json::json!({
            "tag_name": "v0.2.0",
            "name": "0.2.0",
            "body": "新版本说明",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-12-25T00:00:00Z",
            "assets": listed,
        });
        server.route(
            "api.github.com",
            "/repos/owner/name/releases/latest",
            Reply::ok(serde_json::to_vec(&release).unwrap()),
        );
    }
}

/// 自动删除的临时目录。
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write(tag.as_bytes());
        let path = std::env::temp_dir().join(format!(
            "deskrawl-updater-{tag}-{}-{:x}",
            std::process::id(),
            hasher.finish()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
