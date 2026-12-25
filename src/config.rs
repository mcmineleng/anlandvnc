//! 配置目录 /data/local/anlandvnc/：
//!   <name>.cfg   k=v 格式
//!   enable.list  一行一个容器名，# 注释
//! 支持键：VncPort(逗号) VncHost(逗号) VncPassword VncUsername VncAuthType
//!        VncColorDepth VncBitsPerPixel VncMaxFrameRate

use std::fs;
use std::path::PathBuf;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthType { None, VncAuth, VeNCrypt }

#[derive(Debug, Clone)]
pub struct Config {
    pub name: String,
    pub hosts: Vec<String>,
    pub ports: Vec<u16>,
    pub password: Option<String>,
    pub username: Option<String>,
    pub auth: AuthType,
    pub color_depth: u32,
    pub bits_per_pixel: u32,
    pub max_frame_rate: u32,
}

impl Config {
    pub fn config_dir() -> PathBuf {
        std::env::var("ANLAND_VNC_CONF_DIR").map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/data/local/anlandvnc"))
    }
    pub fn path_for(name: &str) -> PathBuf { Self::config_dir().join(format!("{}.cfg", name)) }
    pub fn enable_list_path() -> PathBuf { Self::config_dir().join("enable.list") }

    pub fn load(name: &str) -> anyhow::Result<Config> {
        let mut cfg = Config::default_named(name);
        let p = Self::path_for(name);
        let txt = match fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(cfg),
            Err(e) => return Err(e.into()),
        };
        let mut kv: HashMap<String, String> = HashMap::new();
        for line in txt.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') { continue; }
            if let Some((k, v)) = l.split_once('=') {
                kv.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        if let Some(v) = kv.get("vnchost") { cfg.hosts = csv(v); }
        if let Some(v) = kv.get("vncport") { cfg.ports = csv(v).iter().filter_map(|s| s.parse().ok()).collect(); }
        cfg.password = kv.get("vncpassword").filter(|s| !s.is_empty()).cloned();
        cfg.username = kv.get("vncusername").filter(|s| !s.is_empty()).cloned();
        if let Some(v) = kv.get("vncauthtype") {
            cfg.auth = match v.to_ascii_lowercase().as_str() {
                "vncauth" => AuthType::VncAuth,
                "vencrypt" => AuthType::VeNCrypt,
                _ => AuthType::None,
            };
        }
        if let Some(v) = kv.get("vnccolordepth") { cfg.color_depth = v.parse().unwrap_or(24); }
        if let Some(v) = kv.get("vncbitsperspixel").or_else(|| kv.get("vncbitspixel")) {
            cfg.bits_per_pixel = v.parse().unwrap_or(32);
        }
        if let Some(v) = kv.get("vncmaxframerate") { cfg.max_frame_rate = v.parse().unwrap_or(120); }
        if cfg.ports.is_empty() { cfg.ports = vec![5900]; }
        if cfg.hosts.is_empty() { cfg.hosts = vec!["0.0.0.0".into()]; }
        Ok(cfg)
    }

    fn default_named(name: &str) -> Config {
        Config {
            name: name.into(), hosts: vec!["0.0.0.0".into()], ports: vec![5900],
            password: None, username: None, auth: AuthType::None,
            color_depth: 24, bits_per_pixel: 32, max_frame_rate: 120,
        }
    }

    pub fn frame_interval_ns(&self) -> u64 {
        if self.max_frame_rate == 0 { 0 } else { 1_000_000_000u64 / self.max_frame_rate as u64 }
    }
}

fn csv(s: &str) -> Vec<String> {
    s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

// ---- enable.list ----

pub fn read_enable_list() -> anyhow::Result<Vec<String>> {
    let p = Config::enable_list_path();
    match fs::read_to_string(&p) {
        Ok(t) => Ok(t.lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

pub fn enable_container(name: &str) -> anyhow::Result<()> {
    let mut list = read_enable_list()?;
    if !list.iter().any(|x| x == name) {
        list.push(name.to_string());
        write_enable_list(&list)?;
    }
    Ok(())
}

pub fn disable_container(name: &str) -> anyhow::Result<()> {
    let list = read_enable_list()?;
    let kept: Vec<String> = list.into_iter().filter(|x| x != name).collect();
    write_enable_list(&kept)
}

fn write_enable_list(list: &[String]) -> anyhow::Result<()> {
    let dir = Config::config_dir();
    fs::create_dir_all(&dir)?;
    let mut s = String::from("# anlandvnc enable.list —— 一行一个容器名\n");
    for n in list { s.push_str(n); s.push('\n'); }
    fs::write(Config::enable_list_path(), s)?;
    Ok(())
}
