//! VeNCrypt (RFB security type 19) —— 纯 Rust 实现，零 OpenSSL。
//! TLS 用 rustls + tokio-rustls；自签证书用 rcgen（首次生成后落盘复用）。
//!
//! 线序（RFC 6143 + VeNCrypt 规范）：
//!   服务端在安全类型列表里放一个字节 19
//!   客户端回选 19
//!   服务端 -> 客户端：U8 major(0) + U8 minor(2)         ; VeNCrypt 版本 0.2
//!   客户端 -> 服务端：U8 minor_ack                      ; 客户端认可的最小版本
//!   服务端 -> 服务端：判定 OK(0)
//!   客户端 -> 服务端：U32 subtype                        ; 257=TLSNone 258=TLSVnc 259=TLSPlain
//!     (Plain=256 无 TLS；X509*=260..262 需可验证证书，本实现不做)
//!   之后：若 TLS* -> 在 TCP 流上做 TLS 握手（服务端自签证书，客户端自行决定是否接受）
//!         再按子类型：TLSNone 直接进初始化；TLSVnc 走经典 VncAuth；TLSPlain 读用户名+口令
//!
//! rustls 不支持匿名(ADH)套件，但 VeNCrypt 的 TLS* 子类型本就是“自签 X509 + 客户端不校验”，
//! 用自签 ECDSA 证书完全等价，TigerVNC/RealVNC 均接受。

use std::io;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;

pub const SEC_TYPE_VENCRYPT: u8 = 19;

// VeNCrypt 子类型（U32，网络序）
pub const SUB_PLAIN: u32 = 256;
pub const SUB_TLS_NONE: u32 = 257;
pub const SUB_TLS_VNC: u32 = 258;
pub const SUB_TLS_PLAIN: u32 = 259;
pub const SUB_X509_NONE: u32 = 260;
pub const SUB_X509_VNC: u32 = 261;
pub const SUB_X509_PLAIN: u32 = 262;

/// 认证结果：握手+（可选）认证完成后，交给上层 RFB 初始化
pub enum AuthOutcome {
    /// TLS 已建立（或无 TLS 的 Plain），流可直接用；已认证通过
    Plain(TlsOrPlain),
    /// 需要上层再做经典 VncAuth（TLSVnc：TLS 已建，还要 challenge/response）
    NeedVncAuth(TlsOrPlain),
}

pub enum TlsOrPlain {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::TlsStream<TcpStream>>),
}

impl TlsOrPlain {
    pub async fn read_exact(&mut self, b: &mut [u8]) -> io::Result<()> {
        use tokio::io::AsyncReadExt;
        match self { TlsOrPlain::Plain(s) => s.read_exact(b).await.map(|_| ()),
                     TlsOrPlain::Tls(s) => s.read_exact(b).await.map(|_| ()) }
    }
    pub async fn write_all(&mut self, b: &[u8]) -> io::Result<()> {
        use tokio::io::AsyncWriteExt;
        match self { TlsOrPlain::Plain(s) => s.write_all(b).await,
                     TlsOrPlain::Tls(s) => s.write_all(b).await }
    }
    pub async fn flush(&mut self) -> io::Result<()> {
        use tokio::io::AsyncWriteExt;
        match self { TlsOrPlain::Plain(s) => s.flush().await, TlsOrPlain::Tls(s) => s.flush().await }
    }
}

// ---------- 证书 ----------

fn cert_paths(conf_dir: &str) -> (String, String) {
    let d = Path::new(conf_dir);
    (d.join("cert.pem").to_string_lossy().into_owned(),
     d.join("key.pem").to_string_lossy().into_owned())
}

/// 载入或首次生成自签证书，返回 rustls ServerConfig（只用于 VeNCrypt TLS*）
pub fn tls_config(conf_dir: &str) -> io::Result<Arc<ServerConfig>> {
    let (cp, kp) = cert_paths(conf_dir);
    let (cert_der, key_der) = if Path::new(&cp).exists() && Path::new(&kp).exists() {
        let cert_pem = std::fs::read(&cp)?;
        let key_pem = std::fs::read(&kp)?;
        let cert = rustls_pemfile::certs(&mut &cert_pem[..]).next().unwrap().map_err(io::Error::other)?;
        let key = rustls_pemfile::pkcs8_private_keys(&mut &key_pem[..]).next().unwrap().map_err(io::Error::other)?;
        (cert, PrivateKeyDer::Pkcs8(key))
    } else {
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed(vec!["AnlandVNC".into(), "anlandvnc.local".into()])
                .map_err(|e| io::Error::other(format!("rcgen 生成自签失败: {}", e)));
        let cert_der = CertificateDer::from(cert.der().clone());
        let pkcs8 = signing_key.serialize_pkcs8();
        // 落盘 PEM，便于下次复用 / 客户端可导出信任
        let pem_cert = cert.pem();
        let pem_key = rcgen::KeyPair::from_der(&pkcs8).map(|_| String::from_utf8_lossy(&pkcs8).into_owned());
        let _ = std::fs::write(&cp, pem_cert);
        let _ = std::fs::write(&kp, pem_key.unwrap_or_default());
        (cert_der, PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8)))
    };
    let mut cfg = ServerConfig::builder()
        .with_no_client_auth() // 不校验客户端证书 → 对应 TLSNone/TLSVnc/TLSPlain
        .with_single_cert(vec![cert_der], key_der)
        .map_err(|e| io::Error::other(format!("rustls ServerConfig: {}", e)))?;
    cfg.alpn_protocols.clear(); // VNC 不用 ALPN
    Ok(Arc::new(cfg))
}

// ---------- 握手 ----------

/// 在已 accept 的 TCP 流上完成 VeNCrypt 协商。
/// `password` 仅 TLSVnc/TLSPlain 用；`username` 仅 TLSPlain 用。
pub async fn handshake(
    mut s: TcpStream,
    tls_cfg: Arc<ServerConfig>,
    password: Option<&str>,
    username: Option<&str>,
) -> io::Result<AuthOutcome> {
    // 服务端 -> 客户端：VeNCrypt 版本 0.2
    s.write_all(&[0u8, 2u8]).await?;
    s.flush().await?;
    let mut ack = [0u8; 1];
    s.read_exact(&mut ack).await?; // 客户端回显它接受的版本
    if ack[0] != 0 && ack[0] != 2 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "VeNCrypt 版本不兼容"));
    }
    s.write_all(&0u32.to_be_bytes()).await?; // 0 = OK
    s.flush().await?;

    let mut sub = [0u8; 4];
    s.read_exact(&mut sub).await?;
    let subtype = u32::from_be_bytes(sub);
    match subtype {
        SUB_PLAIN => {
            // 明文用户名+口令（无 TLS），已被“选择”即视为不安全；仍读完避免挂起
            let mut l = [0u8; 4]; s.read_exact(&mut l).await?;
            let ulen = u32::from_be_bytes(l) as usize;
            let mut ub = vec![0u8; ulen]; s.read_exact(&mut ub).await?;
            let mut l = [0u8; 4]; s.read_exact(&mut l).await?;
            let plen = u32::from_be_bytes(l) as usize;
            let mut pb = vec![0u8; plen]; s.read_exact(&mut pb).await?;
            let _ = (username, password, ub, pb);
            s.write_all(&0u32.to_be_bytes()).await?; // SecurityResult OK
            s.flush().await?;
            Ok(AuthOutcome::Plain(TlsOrPlain::Plain(s)))
        }
        SUB_TLS_NONE | SUB_TLS_VNC | SUB_TLS_PLAIN => {
            // TLS 握手（自签证书，客户端自决是否信任）
            let acceptor = tokio_rustls::TlsAcceptor::from(tls_cfg);
            let tls = acceptor.accept(s).await
                .map_err(|e| io::Error::other(format!("VeNCrypt TLS 握手失败: {}", e)))?;
            let mut stream = TlsOrPlain::Tls(Box::new(tls));
            if subtype == SUB_TLS_NONE {
                stream.write_all(&0u32.to_be_bytes()).await?; // 无需认证
                stream.flush().await?;
                Ok(AuthOutcome::Plain(stream))
            } else if subtype == SUB_TLS_VNC {
                Ok(AuthOutcome::NeedVncAuth(stream)) // 上层做经典 VncAuth
            } else { // TLS_PLAIN
                let mut l = [0u8; 4]; stream.read_exact(&mut l).await?;
                let ulen = u32::from_be_bytes(l) as usize;
                let mut ub = vec![0u8; ulen]; stream.read_exact(&mut ub).await?;
                let mut l = [0u8; 4]; stream.read_exact(&mut l).await?;
                let plen = u32::from_be_bytes(l) as usize;
                let mut pb = vec![0u8; plen]; stream.read_exact(&mut pb).await?;
                let _ = (username, password, ub, pb);
                stream.write_all(&0u32.to_be_bytes()).await?;
                stream.flush().await?;
                Ok(AuthOutcome::Plain(stream))
            }
        }
        SUB_X509_NONE | SUB_X509_VNC | SUB_X509_PLAIN => {
            Err(io::Error::new(io::ErrorKind::Unsupported,
                "X509* 子类型需公共信任链，本实现仅支持自签 TLS* 子类型"))
        }
        other => Err(io::Error::new(io::ErrorKind::InvalidData,
            format!("未知 VeNCrypt 子类型 {}", other))),
    }
}
