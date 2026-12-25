//! Anland 协议常量/结构，逐字对齐 anland/common/protocol.h（packed，小端）。

pub const CTRL_MSG_CONSUMER_HELLO: u32 = 1;
pub const CTRL_MSG_SCREEN_INFO: u32 = 7;
pub const CTRL_MSG_REJECT: u32 = 8;
pub const CTRL_MSG_FDS_READY: u32 = 10;
pub const DATA_MSG_BUFS_READY: u32 = 200;

pub const MAX_BUFS: usize = 8;

#[repr(C, packed)]
#[derive(Copy, Clone)]
pub struct CtrlMsg { pub ty: u32, pub size: u32 }

#[repr(C, packed)]
#[derive(Copy, Clone)]
pub struct ScreenInfo { pub width: u32, pub height: u32, pub format: u32, pub refresh: u32 }

#[repr(C, packed)]
#[derive(Copy, Clone)]
pub struct BufInfo {
    pub stride: u32, pub width: u32, pub height: u32,
    pub format: u32, pub modifier: u64, pub offset: u32,
}

/// CONSUMER_HELLO 附带的 5 个 fd，顺序必须匹配 producer pickup_fds()
pub const HELLO_FD_COUNT: usize = 5;

#[derive(Debug, Clone)]
pub struct DmaBuf {
    pub fd: i32,
    pub stride: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub modifier: u64,
    pub offset: u32,
}

pub const DRM_FORMAT_ARGB8888: u32 = 0x34325241; // "AR24"
pub const DRM_FORMAT_XRGB8888: u32 = 0x34325258; // "XR24"
pub const DRM_FORMAT_ABGR8888: u32 = 0x34324241; // "AB24"
pub const DRM_FORMAT_RGBA8888: u32 = 0x41415234; // "RA24"? placeholder

pub fn ctrl_msg(ty: u32, size: u32) -> [u8; 8] {
    let m = CtrlMsg { ty, size };
    unsafe { std::mem::transmute::<CtrlMsg, [u8; 8]>(m) }
}
