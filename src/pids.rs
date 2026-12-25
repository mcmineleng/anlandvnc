//! 扫描 Droidspaces Pids 目录：列出运行容器、读 .asock 拿 anland socket 路径。
//! 规则（anland.c）：<name>.pid 视为容器 name（name 不含 '.'）；daemon pidfile 用
//! <name>.anland.pid 等避免误判；.apid=broker pid；.asock=socket 绝对路径。

use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Container {
    pub name: String,
    pub pid: i32,
    pub starttime: u64,
    pub anland_sock: Option<String>,
    pub anland_alive: bool,
}

pub fn workspace_dir() -> PathBuf {
    std::env::var("DROIDSPACES_HOME").map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/data/local/Droidspaces"))
}
pub fn pids_dir() -> PathBuf { workspace_dir().join("Pids") }

fn parse_pidfile(s: &str) -> Option<(i32, u64)> {
    let line = s.lines().next()?;
    let mut it = line.split_whitespace();
    let pid = it.next()?.parse::<i32>().ok()?;
    let st = it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
    Some((pid, st))
}

fn proc_starttime(pid: i32) -> Option<u64> {
    let s = fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
    let after = s.rfind(')')?;
    s[after + 2..].split_whitespace().nth(19)?.parse::<u64>().ok()
}

fn alive(pid: i32, st: u64) -> bool {
    if unsafe { libc::kill(pid, 0) } != 0 { return false; }
    if st == 0 { return true; }
    proc_starttime(pid).map_or(false, |t| t == st)
}

pub fn list_running() -> anyhow::Result<Vec<Container>> {
    let dir = pids_dir();
    let mut out = Vec::new();
    let rd = match fs::read_dir(&dir) {
        Ok(r) => r,
        Err(e) => { tracing::debug!("打开 {:?} 失败: {}", dir, e); return Ok(out); }
    };
    for ent in rd.flatten() {
        let fname = ent.file_name().to_string_lossy().into_owned();
        let name = match fname.strip_suffix(".pid") {
            Some(n) if !n.contains('.') => n.to_string(),
            _ => continue,
        };
        let (pid, st) = match fs::read_to_string(ent.path()).ok().and_then(|s| parse_pidfile(&s)) {
            Some(v) => v, None => continue,
        };
        if !alive(pid, st) { continue; }
        let sock = read_asock(&name);
        let anland_alive = read_apid(&name).map_or(false, |p| unsafe { libc::kill(p, 0) } == 0);
        out.push(Container { name, pid, starttime: st, anland_sock: sock, anland_alive });
    }
    Ok(out)
}

pub fn read_asock(name: &str) -> Option<String> {
    fs::read_to_string(pids_dir().join(format!("{}.asock", name)))
        .ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn read_apid(name: &str) -> Option<i32> {
    fs::read_to_string(pids_dir().join(format!("{}.apid", name))).ok()
        .and_then(|s| s.split_whitespace().next().and_then(|x| x.parse().ok()))
}
