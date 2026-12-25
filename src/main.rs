//! anlandvnc：单二进制，root 运行。带 --daemon 为守护进程，否则为 ctl 客户端。
//! 用法：
//!   anlandvnc --daemon --config_dir=/data/local/anlandvnc
//!   anlandvnc start|stop|restart|reload|enable|disable <容器名>
//!   anlandvnc reload | list
mod protocol;
mod fdpass;
mod pids;
mod config;
mod consumer;
mod dmabuf;
mod egl;
mod encoder;
mod vnc;
mod vencrypt;
mod vncauth;
mod vencrypt_session;
mod frame_loop;
mod daemon;

use std::os::unix::io::{AsRawFd, FromRawFd};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CTL_SOCK: &str = "/data/tmp/anlandvnc.sock";
const DEFAULT_CONF: &str = "/data/local/anlandvnc";

fn die(rc: i32, msg: String) -> ! { eprintln!("{}", msg); std::process::exit(rc); }

#[tokio::main(worker_threads = 4)]
async fn main() {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()
        .add_directive(tracing::Level::INFO.into())).init();
    let args: Vec<String> = std::env::args().collect();
    let mut conf = DEFAULT_CONF.to_string();
    let mut is_daemon = false;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--daemon" { is_daemon = true; }
        else if let Some(v) = args[i].strip_prefix("--config_dir=") { conf = v.to_string(); }
        else if args[i] == "--config_dir" { i += 1; if i < args.len() { conf = args[i].clone(); } }
        i += 1;
    }
    if is_daemon {
        if unsafe { libc::geteuid() } != 0 { die(2, "anlandvnc: 需要 root".into()); }
        daemonize();
        if let Err(e) = daemon::Daemon::serve(conf).await { die(1, format!("daemon 退出: {}", e)); }
        return;
    }
    // ctl 模式：收集非 flag 参数
    let pos: Vec<&str> = args.iter().skip(1).filter(|a| !a.starts_with("--")).map(|s| s.as_str()).collect();
    let cmd = match pos.first() { Some(c) => *c, None => die(2, usage().into()) };
    let mut msg = cmd.to_string();
    for a in &pos[1..] { msg.push(' '); msg.push_str(a); }
    match tokio::net::UnixStream::connect(CTL_SOCK).await {
        Ok(mut s) => {
            let _ = s.write_all(msg.as_bytes()).await;
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out).await;
            println!("{}", String::from_utf8_lossy(&out));
        }
        Err(_) => die(1, format!("无法连接 daemon {}（daemon 在跑吗？）", CTL_SOCK)),
    }
}

fn usage() -> String {
    "用法:\n  anlandvnc --daemon [--config_dir=/data/local/anlandvnc]\n  anlandvnc start|stop|restart|reload|enable|disable <容器名>\n  anlandvnc reload | list".into()
}

/// 标准双 fork 守护化：关闭 std fd、setsid、忽略 SIGHUP、写 pid 文件
fn daemonize() {
    if unsafe { libc::fork() } > 0 { unsafe { libc::exit(0); } }
    unsafe { libc::setsid(); }
    if unsafe { libc::fork() } > 0 { unsafe { libc::exit(0); } }
    unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN); }
    std::env::set_current_dir("/").ok();
    let devnull = unsafe { libc::open(b"/dev/null\0".as_ptr() as *const _, libc::O_RDWR) };
    for fd in 0..3 { unsafe { libc::close(fd); if devnull >= 0 { let _ = libc::dup2(devnull, fd); } } }
    let pid = std::process::id();
    let _ = std::fs::write("/data/tmp/anlandvnc.pid", pid.to_string());
    let _ = (AsRawFd::as_raw_fd(&devnull), FromRawFd::from_raw_fd);
}
