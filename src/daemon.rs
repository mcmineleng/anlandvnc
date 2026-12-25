//! daemon：监听 /data/tmp/anlandvnc.sock，watcher 每 2s 对齐 enable.list 与运行容器。

use std::collections::HashMap;
use std::path::Path;
use tokio::sync::watch;
use crate::config;
use crate::pids;
use crate::vnc::VncService;

const CTL_SOCK: &str = "/data/tmp/anlandvnc.sock";

pub struct Running {
    pub stop: watch::Sender<bool>,
    pub cfg_mtime: Option<std::time::SystemTime>,
    pub sock: String,
}

pub struct Daemon {
    pub conf_dir: String,
    pub services: HashMap<String, Running>,
}

impl Daemon {
    fn cf(&self, n: &str) -> String { format!("{}/{}.cfg", self.conf_dir, n) }

    /// 容器可用：在运行 + 有 asock（开了 anland）+ apid 存活
    fn available(name: &str) -> Option<String> {
        let c = pids::find_running(name).ok().flatten()?;
        let s = c.anland_sock?;
        if s.is_empty() { return None; }
        let apid = pids::read_apid(name);
        let apid_ok = apid.map(|p| pids::pid_alive(p, 0)).unwrap_or(false);
        if !apid_ok { return None; }
        Some(s)
    }

    async fn start_one(&mut self, name: &str) -> String {
        if self.services.contains_key(name) { return format!("OK {} 已在运行", name); }
        let cfg_path = self.cf(name);
        let mtime = std::fs::metadata(&cfg_path).and_then(|m| m.modified()).ok();
        let cfg = match config::Config::load(name) {
            Ok(c) => c,
            Err(e) => return format!("ERR 读取配置失败 {}: {}", name, e),
        };
        if matches!(cfg.auth, config::AuthType::VeNCrypt) {
            return format!("ERR {} VeNCrypt 不支持（rustvncserver 仅 None/VncAuth）", name);
        }
        let sock = match Self::available(name) {
            Some(s) => s,
            None => return format!("ERR {} 未运行或未开启 anland", name),
        };
        match VncService::start(&cfg).await {
            Ok(svc) => {
                let (tx, rx) = watch::channel(false);
                let fb = svc.fb.clone();
                let cn = name.to_string();
                let cfg2 = cfg.clone();
                tokio::spawn(async move { crate::frame_loop::run_container(cfg2, sock, fb, rx).await; });
                self.services.insert(name.into(), Running { stop: tx, cfg_mtime: mtime, sock: sock.clone() });
                // 保存 svc 防止 drop（abort handle）
                Box::leak(Box::new(svc));
                format!("OK {} 已启动 VNC（端口 {:?}）", cn, cfg.ports)
            }
            Err(e) => format!("ERR {} 启动 VNC 失败: {}", name, e),
        }
    }

    async fn stop_one(&mut self, name: &str) -> String {
        match self.services.remove(name) {
            Some(r) => { let _ = r.stop.send(true); tokio::time::sleep(std::time::Duration::from_millis(50)).await; format!("OK {} 已停止", name) }
            None => format!("OK {} 本就没运行", name),
        }
    }

    async fn reload_one(&mut self, name: &str) -> String {
        let cur = self.services.get(name).map(|r| r.sock.clone());
        let avail = Self::available(name);
        let _ = self.stop_one(name).await;
        match (cur, avail) {
            (_, Some(_)) => self.start_one(name).await,
            _ => format!("OK {} 已停止且不再满足启动条件", name),
        }
    }

    async fn align(&mut self) {
        let list = config::read_enable_list(&self.conf_dir).unwrap_or_default();
        // 停：不在列表 / 配置变更 / 容器或 anland 消失
        let mut to_stop: Vec<String> = Vec::new();
        for (n, r) in &self.services {
            if !list.contains(n) { to_stop.push(n.clone()); continue; }
            let m = std::fs::metadata(self.cf(n)).and_then(|m| m.modified()).ok();
            if m != r.cfg_mtime { to_stop.push(n.clone()); continue; }
            if Self::available(n).as_ref() != Some(&r.sock) { to_stop.push(n.clone()); }
        }
        for n in to_stop { let _ = self.stop_one(&n).await; }
        // 起：在列表 + 可用
        for n in list {
            if !self.services.contains_key(&n) && Self::available(&n).is_some() {
                let r = self.start_one(&n).await;
                tracing::info!("[align] {} => {}", n, r);
            }
        }
    }

    pub async fn serve(conf_dir: String) -> anyhow::Result<()> {
        let _ = std::fs::create_dir_all(&conf_dir);
        let mut d = Daemon { conf_dir: conf_dir.clone(), services: HashMap::new() };
        d.align().await;
        // watcher
        let notify = std::sync::Arc::new(tokio::sync::Notify::new());
        let n2 = notify.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
            loop { tick.tick().await; n2.notify_one(); }
        });
        // inotify 配置目录（enable.list / cfg 变化）
        let n3 = notify.clone();
        tokio::task::spawn_blocking(move || {
            use inotify::{Inotify, WatchMask};
            if let Ok(mut ino) = Inotify::init() {
                let _ = ino.watches().add(Path::new(&conf_dir), WatchMask::CLOSE_WRITE | WatchMask::DELETE | WatchMask::MOVED_TO | WatchMask::MOVED_FROM);
                let mut buf = [0u8; 4096];
                loop { if ino.read_events_blocking(&mut buf).is_ok() { n3.notify_one(); } else { break; } }
            }
        });
        let self_alive = std::sync::Arc::new(tokio::sync::Mutex::new(d));
        let sa = self_alive.clone();
        tokio::spawn(async move { loop { notify.notified().await; sa.lock().await.align().await; } });
        // ctl socket
        let _ = std::fs::remove_file(CTL_SOCK);
        let l = tokio::net::UnixListener::bind(CTL_SOCK)?;
        let _ = std::fs::chmod(CTL_SOCK, 0o600);
        tracing::info!("anlandvnc daemon 就绪，ctl={}", CTL_SOCK);
        loop {
            let (mut s, _) = l.accept().await?;
            let sa = self_alive.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = Vec::new();
                if s.read_to_end(&mut buf).await.is_err() { return; }
                let line = String::from_utf8_lossy(&buf);
                let mut it = line.split_whitespace();
                let cmd = it.next().unwrap_or("").to_string();
                let arg = it.next().map(|s| s.to_string());
                let mut d = sa.lock().await;
                let resp = match (cmd.as_str(), arg.as_deref()) {
                    ("start", Some(n)) => d.start_one(n).await,
                    ("stop", Some(n)) => d.stop_one(n).await,
                    ("restart", Some(n)) => { let a = d.stop_one(n).await; format!("{}, {}", a, d.start_one(n).await) }
                    ("reload", Some(n)) => d.reload_one(n).await,
                    ("reload", None) => { d.align().await; "OK 已对齐 enable.list".into() }
                    ("list", None) => {
                        let list = config::read_enable_list(&d.conf_dir).unwrap_or_default();
                        let run: Vec<&String> = d.services.keys().collect();
                        format!("OK enable={:?} running={:?}", list, run)
                    }
                    ("enable", Some(n)) => match config::enable_container(&d.conf_dir, n) {
                        Ok(()) => { d.align().await; format!("OK {} 已加入 enable.list", n) }
                        Err(e) => format!("ERR {}", e),
                    },
                    ("disable", Some(n)) => {
                        let r = d.stop_one(n).await;
                        match config::disable_container(&d.conf_dir, n) {
                            Ok(()) => format!("{}, 已移出 enable.list", r),
                            Err(e) => format!("{}, ERR {}", r, e),
                        }
                    }
                    ("ping", _) => "OK pong".into(),
                    _ => "ERR 用法: start|stop|restart|reload|enable|disable <容器名> | list | ping".into(),
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    }
}
