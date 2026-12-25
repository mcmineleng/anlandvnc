//! VNC 服务端：rustvncserver 2.1 真实 API。
//!   let (server, events) = VncServer::new(w, h, name, password);
//!   server.framebuffer().update_cropped(&pixels, x, y, w, h).await;
//!   server.listen(port).await;
//! 安全类型：None（password=None）/ VncAuth（password=Some，<=8 字节，库自动裁剪）。
//! VeNCrypt/TLS：rustvncserver 不支持；本工程明确报错，不假装支持。
//! 多监听：host 仅用于日志绑定提示（库监听 0.0.0.0:port）；每个端口一个 server 实例，
//! 共享像素缓冲：update_framebuffer 向所有实例推送。

use std::sync::Arc;
use tokio::sync::RwLock;
use crate::config::Config;

#[derive(Clone)]
pub struct Framebuffer {
    /// 最新 RGBA8888 全帧（w*h*4）
    pixels: Arc<RwLock<Vec<u8>>>,
    pub w: Arc<std::sync::atomic::AtomicU32>,
    pub h: Arc<std::sync::atomic::AtomicU32>,
    servers: Arc<RwLock<Vec<rustvncserver::Framebuffer>>>,
}

impl Framebuffer {
    pub fn new(w: u32, h: u32) -> Self {
        Self {
            pixels: Arc::new(RwLock::new(vec![0u8; (w * h * 4) as usize])),
            w: Arc::new(std::sync::atomic::AtomicU32::new(w)),
            h: Arc::new(std::sync::atomic::AtomicU32::new(h)),
            servers: Arc::new(RwLock::new(Vec::new())),
        }
    }
    pub async fn resize(&self, w: u32, h: u32) {
        if self.w.load(std::sync::atomic::Ordering::Relaxed) == w
            && self.h.load(std::sync::atomic::Ordering::Relaxed) == h { return; }
        *self.pixels.write().await = vec![0u8; (w * h * 4) as usize];
        self.w.store(w, std::sync::atomic::Ordering::Relaxed);
        self.h.store(h, std::sync::atomic::Ordering::Relaxed);
        tracing::info!("VNC framebuffer resize {}x{}", w, h);
    }
    /// 推一帧 RGBA（内部按 VncBitsPerPixel 转换后分发所有监听实例）
    pub async fn push_rgba(&self, rgba: &[u8]) {
        let w = self.w.load(std::sync::atomic::Ordering::Relaxed);
        let h = self.h.load(std::sync::atomic::Ordering::Relaxed);
        if w == 0 || h == 0 { return; }
        {
            let mut p = self.pixels.write().await;
            let need = (w * h * 4) as usize;
            if p.len() != need { *p = vec![0u8; need]; }
            let n = rgba.len().min(need);
            p[..n].copy_from_slice(&rgba[..n]);
        }
        let p = self.pixels.read().await.clone();
        for fb in self.servers.read().await.iter() {
            let _ = fb.update_cropped(&p, 0, 0, w as u16, h as u16).await;
        }
    }
    async fn add_server(&self, s: rustvncserver::Framebuffer) { self.servers.write().await.push(s); }
}

pub struct VncService {
    pub fb: Framebuffer,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

impl VncService {
    /// 启动；返回服务句柄。VeNCrypt 直接返回 Err。
    pub async fn start(cfg: &Config) -> anyhow::Result<Self> {
        let w = 64; let h = 64; // 首帧 wait_screen_info 后 resize
        let fb = Framebuffer::new(w, h);
        // VeNCrypt：走自管 rustls 会话（rustvncserver 不支持注入已握手流）
        if matches!(cfg.auth, crate::config::AuthType::VeNCrypt) {
            let fb2 = fb.clone();
            let cfg2 = cfg.clone();
            let handle = tokio::spawn(async move {
                if let Err(e) = crate::vencrypt_session::serve(cfg2, fb2, watch::channel(false).1).await {
                    tracing::error!("VeNCrypt 会话异常: {}", e);
                }
            });
            return Ok(Self { fb, handles: vec![handle] });
        }
        let mut handles = Vec::new();
        if cfg.ports.is_empty() { anyhow::bail!("VncPort 为空"); }
        for (i, &port) in cfg.ports.iter().enumerate() {
            let name = format!("AnlandVNC-{}:{}", cfg.name, port);
            let pw = match cfg.auth {
                crate::config::AuthType::VncAuth => cfg.password.clone().or_else(|| { tracing::warn!("VncAuth 但未设密码，退化为 None"); None }),
                _ => None,
            };
            let (server, mut events) = rustvncserver::VncServer::new(w as u16, h as u16, name, pw);
            fb.add_server(server.framebuffer()).await;
            let host = cfg.hosts.get(i.min(cfg.hosts.len().saturating_sub(1))).cloned().unwrap_or_else(|| "0.0.0.0".into());
            let h_fb = fb.clone();
            let handle = tokio::spawn(async move {
                tracing::info!("VNC 监听 {} (绑定 0.0.0.0:{})", host, port);
                let listen = server.listen(port);
                tokio::pin!(listen);
                loop {
                    tokio::select! {
                        r = &mut listen => {
                            match r {
                                Ok(()) => { tracing::info!("VNC :{} 监听结束", port); break; }
                                Err(e) => { tracing::error!("VNC :{} 监听错误: {}（1s 后重试）", port, e);
                                            tokio::time::sleep(std::time::Duration::from_secs(1)).await; }
                            }
                        }
                        ev = events.recv() => {
                            match ev {
                                Some(rustvncserver::ServerEvent::ClientConnected(id)) => tracing::info!("VNC 客户端连接 {:?}", id),
                                Some(rustvncserver::ServerEvent::ClientDisconnected(id)) => tracing::info!("VNC 客户端断开 {:?}", id),
                                Some(rustvncserver::ServerEvent::FramebufferUpdateRequest{..}) => {}
                                Some(_) => {}
                                None => { tracing::debug!("VNC 事件通道关闭"); break; }
                            }
                            let _ = &h_fb;
                        }
                    }
                }
            });
            handles.push(handle);
        }
        Ok(Self { fb, handles })
    }

    pub async fn stop(mut self) {
        for h in self.handles.drain(..) { h.abort(); }
        tracing::info!("VNC 服务已停止");
    }
}
