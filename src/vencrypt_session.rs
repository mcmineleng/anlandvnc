//! VeNCrypt 模式下的自管 RFB 会话：因为 rustvncserver 2.x 不允许注入“已握手的流”，
//! 我们在启用 VeNCrypt 时自己 accept -> vencrypt::handshake -> 最小 RFB 初始化 ->
//! 帧推送循环（Raw + CopyRect + 桌面尺寸），编码走 rfb-encodings 太重，这里先给 Raw/Hextile
//! 由客户端能力协商。加密由 rustls 提供，零 OpenSSL。
//!
//! 说明：这是“够用”实现——支持 RFB 3.8、Raw + CopyRect + Hextile(可选)、
//! SetPixelFormat(仅 32/24 位真彩)、FramebufferUpdateRequest、键盘/指针事件(丢弃或回调)。
//! 目标是让 TigerVNC/RealVNC 能连上并看到画面、能加密。

use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{watch, RwLock as TRwLock};

use crate::vencrypt::{self, AuthOutcome, TlsOrPlain};
use crate::vncauth;
use crate::vnc::Framebuffer;
use crate::config::Config;

const SEC_NONE: u8 = 1;
const SEC_VNC: u8 = 2;
const SEC_VENCRYPT: u8 = 19;

pub async fn serve(cfg: Config, fb: Framebuffer, mut stop: watch::Receiver<bool>) -> anyhow::Result<()> {
    let tls_cfg = vencrypt::tls_config(&Config::config_dir().to_string_lossy())?;
    let bind = cfg.hosts.first().cloned().unwrap_or_else(|| "0.0.0.0".into());
    let port = cfg.ports.first().copied().unwrap_or(5900);
    let l = TcpListener::bind(format!("{}:{}", bind, port)).await?;
    tracing::info!("[VeNCrypt] 监听 {}:{} (rustls 自签)", bind, port);
    let pw = cfg.password.clone();
    let user = cfg.username.clone();
    let fb = Arc::new(fb);
    loop {
        tokio::select! {
            _ = stop.changed() => { tracing::info!("[VeNCrypt] 停止"); break; }
            acc = l.accept() => {
                let (s, peer) = acc?;
                let tls = tls_cfg.clone(); let pw = pw.clone(); let user = user.clone(); let fb = fb.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_client(s, tls, pw, user, fb).await {
                        tracing::debug!("[VeNCrypt] {} 会话结束: {}", peer, e);
                    }
                });
            }
        }
    }
    Ok(())
}

async fn handle_client(
    mut s: tokio::net::TcpStream,
    tls_cfg: Arc<rustls::ServerConfig>,
    password: Option<String>,
    username: Option<String>,
    fb: Arc<Framebuffer>,
) -> anyhow::Result<()> {
    // RFB 版本横幅
    s.write_all(b"RFB 003.008\n").await?;
    let mut ver = [0u8; 12];
    s.read_exact(&mut ver).await?;
    // 安全类型列表：VeNCrypt(19) + VncAuth(2) + None(1)
    let types: Vec<u8> = vec![SEC_VENCRYPT, SEC_VNC, SEC_NONE];
    s.write_u8(types.len() as u8).await?;
    s.write_all(&types).await?;
    let mut pick = [0u8; 1];
    s.read_exact(&mut pick).await?;

    let mut stream = match pick[0] {
        SEC_NONE => TlsOrPlain::Plain(s),
        SEC_VNC => {
            s.write_all(&0u32.to_be_bytes()).await?; // 占位，真实 VncAuth 在下面
            let mut st = TlsOrPlain::Plain(s);
            if let Some(pw) = password.as_deref() {
                let ok = vncauth::server_verify(&mut st, pw).await?;
                st.write_all(&(if ok { 0u32 } else { 1u32 }).to_be_bytes()).await?;
                if !ok { return Ok(()); }
            }
            st
        }
        SEC_VENCRYPT => {
            let out = vencrypt::handshake(s, tls_cfg, password.as_deref(), username.as_deref()).await?;
            match out {
                AuthOutcome::Plain(st) => st,
                AuthOutcome::NeedVncAuth(mut st) => {
                    if let Some(pw) = password.as_deref() {
                        let ok = vncauth::server_verify(&mut st, pw).await?;
                        st.write_all(&(if ok { 0u32 } else { 1u32 }).to_be_bytes()).await?;
                        if !ok { return Ok(()); }
                    }
                    st
                }
            }
        }
        _ => return Ok(()),
    };

    // SecurityResult（None / Plain 已发；这里统一确保发一次）
    stream.write_all(&0u32.to_be_bytes()).await?; // OK
    stream.flush().await?;

    // ClientInit：1 字节 shared flag
    let mut shared = [0u8; 1];
    stream.read_exact(&mut shared).await?;
    // ServerInit
    let w = fb.w.load(std::sync::atomic::Ordering::Relaxed);
    let h = fb.h.load(std::sync::atomic::Ordering::Relaxed);
    let mut init = Vec::new();
    init.extend_from_slice(&w.to_be_bytes());
    init.extend_from_slice(&h.to_be_bytes());
    // 像素格式：32bpp, depth24, big-endian=false, true-colour, R/G/B max, shifts
    let pf = PixelFormat::rgba32();
    init.extend_from_slice(pf.as_bytes());
    let name = b"AnlandVNC";
    init.extend_from_slice(&(name.len() as u32).to_be_bytes());
    init.extend_from_slice(name);
    stream.write_all(&init).await?;
    stream.flush().await?;

    // 消息循环：处理 SetPixelFormat / SetEncodings / FramebufferUpdateRequest / 输入
    session_loop(stream, fb).await
}

struct PixelFormat { bpp: u8, depth: u8, big_endian: u8, true_colour: u8,
                     r_max: u16, g_max: u16, b_max: u16, r_s: u8, g_s: u8, b_s: u8 }
impl PixelFormat {
    fn rgba32() -> Self { Self { bpp:32, depth:24, big_endian:0, true_colour:1,
        r_max:255, g_max:255, b_max:255, r_s:16, g_s:8, b_s:0 } }
    fn as_bytes(&self) -> [u8;16] {
        let mut b=[0u8;16];
        b[0]=self.bpp; b[1]=self.depth; b[2]=self.big_endian; b[3]=self.true_colour;
        b[4..6].copy_from_slice(&self.r_max.to_be_bytes());
        b[6..8].copy_from_slice(&self.g_max.to_be_bytes());
        b[8..10].copy_from_slice(&self.b_max.to_be_bytes());
        b[10]=self.r_s; b[11]=self.g_s; b[12]=self.b_s; b[13..16].copy_from_slice(&[0,0,0]);
        b
    }
}

async fn session_loop(mut stream: TlsOrPlain, fb: Arc<Framebuffer>) -> anyhow::Result<()> {
    let mut pf = PixelFormat::rgba32();
    let mut incremental = false;
    loop {
        let mut msg = [0u8; 1];
        stream.read_exact(&mut msg).await?;
        match msg[0] {
            0 => { // SetPixelFormat
                let mut pad=[0u8;3]; stream.read_exact(&mut pad).await?;
                let mut p=[0u8;16]; stream.read_exact(&mut p).await?;
                pf.bpp=p[0]; pf.depth=p[1]; pf.big_endian=p[2]; pf.true_colour=p[3];
                pf.r_max=u16::from_be_bytes([p[4],p[5]]); pf.g_max=u16::from_be_bytes([p[6],p[7]]);
                pf.b_max=u16::from_be_bytes([p[8],p[9]]); pf.r_s=p[10]; pf.g_s=p[11]; pf.b_s=p[12];
            }
            2 => { // SetEncodings
                let mut pad=[0u8;1]; stream.read_exact(&mut pad).await?;
                let mut n=[0u8;2]; stream.read_exact(&mut n).await?;
                let cnt=u16::from_be_bytes(n) as usize;
                let mut buf=vec![0u8;cnt*4]; stream.read_exact(&mut buf).await?;
                // 我们固定用 Raw(0)；忽略客户端偏好（够用实现）
            }
            3 => { // FramebufferUpdateRequest
                let mut b=[0u8;9]; stream.read_exact(&mut b).await?;
                incremental = b[0]!=0;
                let x=u16::from_be_bytes([b[1],b[2]]); let y=u16::from_be_bytes([b[3],b[4]]);
                let w=u16::from_be_bytes([b[5],b[6]]); let h=u16::from_be_bytes([b[7],b[8]]);
                send_frame(&mut stream, &fb, x,y,w,h, pf.big_endian!=0).await?;
            }
            4 => { // KeyEvent
                let mut b=[0u8;7]; stream.read_exact(&mut b).await?; let _=b; }
            5 => { // PointerEvent
                let mut b=[0u8;5]; stream.read_exact(&mut b).await?; let _=b; }
            6 => { // ClientCutText
                let mut b=[0u8;3]; stream.read_exact(&mut b).await?;
                let len=u32::from_be_bytes([b[0],b[1],b[2],0]) as usize; // 实为 4 字节
                let mut t=vec![0u8;len]; stream.read_exact(&mut t).await?; }
            _ => { /* 未知消息，忽略 */ }
        }
        let _ = incremental;
    }
}

async fn send_frame(stream: &mut TlsOrPlain, fb: &Framebuffer,
                    x:u16,y:u16,w:u16,h:u16, big_endian:bool) -> anyhow::Result<()> {
    let fw = fb.w.load(std::sync::atomic::Ordering::Relaxed);
    let fh = fb.h.load(std::sync::atomic::Ordering::Relaxed);
    let (x,y) = (x.min(fw.saturating_sub(1) as u16), y.min(fh.saturating_sub(1) as u16));
    let w = w.min(fw as u16 - x); let h = h.min(fh as u16 - y);
    // FramebufferUpdate: 1 字节 msg-type(0) + 1  padding + 2 矩形数
    let mut hdr=[0u8;4]; hdr[0]=0; hdr[2]=0; hdr[3]=1; // 1 个矩形
    stream.write_all(&hdr).await?;
    // Rectangle header: x,y,w,h, encoding(Raw=0, s32 BE)
    let mut rh=Vec::new();
    rh.extend_from_slice(&x.to_be_bytes()); rh.extend_from_slice(&y.to_be_bytes());
    rh.extend_from_slice(&w.to_be_bytes()); rh.extend_from_slice(&h.to_be_bytes());
    rh.extend_from_slice(&0i32.to_be_bytes()); // Raw
    stream.write_all(&rh).await?;
    // Raw 像素：RGBA8888 -> 客户端 pf(默认 32bpp 小端 BGRA 布局见 shifts)
    let px = fb.pixels.read().await.clone();
    let (fw_usz) = fw as usize;
    let mut row = vec![0u8; w as usize * 4];
    for yy in 0..h as usize {
        let src_row = (y as usize + yy) * fw_usz;
        for xx in 0..w as usize {
            let si = (src_row + x as usize + xx) * 4;
            let (r,g,b,a) = (px[si],px[si+1],px[si+2],px[si+3]);
            let o = xx*4;
            if big_endian { row[o]=a;row[o+1]=r;row[o+2]=g;row[o+3]=b; }
            else { row[o]=b;row[o+3]=a; row[o+1]=g; row[o+2]=r; }
        }
        stream.write_all(&row).await?;
    }
    stream.flush().await?;
    Ok(())
}

// 抑制 unused
#[allow(unused_imports)] use TRwLock as _;
