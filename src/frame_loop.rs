//! 每容器帧任务：Consumer 连接 -> 造 buffer 集 -> 等 SCREEN_INFO -> 循环取帧推 VNC。
//! 掉线自动重连（指数退避）。按 VncMaxFrameRate 限速。

use std::io;
use std::time::{Duration, Instant};
use crate::consumer::Consumer;
use crate::dmabuf;
use crate::vnc::Framebuffer;
use crate::config::Config;

pub async fn run_container(cfg: Config, sock: String, fb: Framebuffer, stop: tokio::sync::watch::Receiver<bool>) {
    let mut backoff = 1u64;
    loop {
        if *stop.borrow() { break; }
        let r = tokio::task::spawn_blocking({
            let cfg = cfg.clone(); let sock = sock.clone(); let fb = fb.clone();
            move || frame_session_blocking(&cfg, &sock, &fb)
        }).await;
        match r {
            Ok(Ok(())) => { tracing::info!("[{}] 帧会话正常结束", cfg.name); }
            Ok(Err(e)) => tracing::warn!("[{}] 帧会话断开: {}（{}s 后重连）", cfg.name, e, backoff),
            Err(e) => tracing::error!("[{}] 帧任务 panic: {}", cfg.name, e),
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
            _ = stop.clone().changed() => break,
        }
        backoff = (backoff * 2).min(10);
    }
}

/// 同步帧循环（spawn_blocking 中运行；fence 等待是阻塞的）
fn frame_session_blocking(cfg: &Config, sock: &str, fb: &Framebuffer) -> io::Result<()> {
    let mut c = Consumer::connect(sock)?;
    let (w, h, fmt, rf) = c.wait_screen_info()?;
    tracing::info!("[{}] SCREEN_INFO {}x{} fmt=0x{:08x} refresh={}mHz", cfg.name, w, h, fmt, rf);
    let bufs = dmabuf::create_buffer_set(w, h, 3);
    c.push_dmabufs(&bufs)?;
    fb.resize_blocking(w, h);
    let interval = Duration::from_nanos(cfg.frame_interval_ns());
    let mut idx = 0usize;
    let mut rgb = vec![0u8; (w * h * 4) as usize];
    loop {
        let t0 = Instant::now();
        c.select_buffer(idx % c.bufs.len())?;
        let (done, _fence) = c.wait_render_done()?;
        let b = &c.bufs[done.min(c.bufs.len() - 1)];
        if dmabuf::readback_rgba(b, &mut rgb).is_ok() {
            fb.push_blocking(&rgb, w, h);
        }
        idx += 1;
        let el = t0.elapsed();
        if el < interval { std::thread::sleep(interval - el); }
    }
}
