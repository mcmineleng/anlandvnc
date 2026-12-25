//! Android 硬件编码（AMediaCodec，真实 NDK 签名）：
//!   AMediaCodec_createEncoderByType("video/avc")
//!   AMediaFormat / AMediaCodec_configure(c, fmt, surface /*InputSurface*/, crypto, flags=1 编码)
//!   AMediaCodec_createInputSurface(c, &ANativeWindow**)   // configure 后、start 前
//!   -> eglCreateWindowSurface(dpy, eglConfig, win, NULL)  // 当前线程 EGLSurface
//!   -> 每帧：绑外部纹理画全屏 quad -> eglSwapBuffers（GPU 零拷贝进编码器）
//!   -> AMediaCodec_dequeueOutputBuffer 取码流（本工程仅丢弃/统计；RTSP 推流不在范围内）
//! 注意：fd 不能直接喂编码器；VNC 需 CPU 像素，至少 1 次 glReadPixels。
//! 本模块为可选旁路（feature 或配置开关）；未启用时不影响 VNC 主链路。

use std::io;
use std::os::unix::io::RawFd;
use crate::egl;
use crate::protocol::DmaBuf;

#[link(name = "mediandk")]
unsafe extern "C" {
    fn AMediaCodec_createEncoderByType(mime: *const i8) -> *mut std::ffi::c_void;
    fn AMediaCodec_configure(c: *mut std::ffi::c_void, fmt: *mut std::ffi::c_void,
                             surface: *mut std::ffi::c_void, crypto: *mut std::ffi::c_void, flags: u32) -> i32;
    fn AMediaCodec_start(c: *mut std::ffi::c_void) -> i32;
    fn AMediaCodec_stop(c: *mut std::ffi::c_void) -> i32;
    fn AMediaCodec_delete(c: *mut std::ffi::c_void) -> i32;
    fn AMediaCodec_createInputSurface(c: *mut std::ffi::c_void, out: *mut *mut std::ffi::c_void) -> i32;
    fn AMediaFormat_new() -> *mut std::ffi::c_void;
    fn AMediaFormat_delete(f: *mut std::ffi::c_void) -> i32;
    fn AMediaFormat_setString(f: *mut std::ffi::c_void, k: *const i8, v: *const i8);
    fn AMediaFormat_setInt32(f: *mut std::ffi::c_void, k: *const i8, v: i32);
}
#[link(name = "android")]
unsafe extern "C" { fn ANativeWindow_release(w: *mut std::ffi::c_void); }

const AMEDIAFORMAT_KEY_MIME: &[u8] = b"mime\0";
const AMEDIAFORMAT_KEY_WIDTH: &[u8] = b"width\0";
const AMEDIAFORMAT_KEY_HEIGHT: &[u8] = b"height\0";
const AMEDIAFORMAT_KEY_BIT_RATE: &[u8] = b"bitrate\0";
const AMEDIAFORMAT_KEY_FRAME_RATE: &[u8] = b"frame-rate\0";
const AMEDIAFORMAT_KEY_I_FRAME_INTERVAL: &[u8] = b"i-frame-interval\0";
const AMEDIAFORMAT_KEY_COLOR_FORMAT: &[u8] = b"color-format\0";
const COLOR_FORMAT_SURFACE: i32 = 0x7f420888; // COLOR_FormatSurface

pub struct HwEncoder {
    codec: *mut std::ffi::c_void,
    win: *mut std::ffi::c_void,
    pub dpy: egl::EGLDisplay,
    pub surface: egl::EGLSurface,
    tex: Vec<egl::ImportedTex>,
}

unsafe impl Send for HwEncoder {}

impl HwEncoder {
    pub unsafe fn new(mime: &str, w: u32, h: u32, bitrate: u32, fps: u32) -> io::Result<Self> {
        let dpy = egl::egl_init()?;
        let c = AMediaCodec_createEncoderByType(mime.as_ptr() as *const i8);
        if c.is_null() { return Err(io::Error::new(io::ErrorKind::Other, "createEncoderByType 失败")); }
        let f = AMediaFormat_new();
        let put_s = |k: &[u8], v: &[u8]| unsafe { AMediaFormat_setString(f, k.as_ptr() as *const i8, v.as_ptr() as *const i8) };
        let put_i = |k: &[u8], v: i32| unsafe { AMediaFormat_setInt32(f, k.as_ptr() as *const i8, v) };
        put_s(AMEDIAFORMAT_KEY_MIME, mime.as_bytes());
        put_i(AMEDIAFORMAT_KEY_WIDTH, w as i32);
        put_i(AMEDIAFORMAT_KEY_HEIGHT, h as i32);
        put_i(AMEDIAFORMAT_KEY_BIT_RATE, bitrate as i32);
        put_i(AMEDIAFORMAT_KEY_FRAME_RATE, fps as i32);
        put_i(AMEDIAFORMAT_KEY_I_FRAME_INTERVAL, 1);
        put_i(AMEDIAFORMAT_KEY_COLOR_FORMAT, COLOR_FORMAT_SURFACE);
        let rc = AMediaCodec_configure(c, f, std::ptr::null_mut(), std::ptr::null_mut(), 1);
        AMediaFormat_delete(f);
        if rc != 0 { AMediaCodec_delete(c); return Err(io::Error::new(io::ErrorKind::Other, format!("configure 失败 rc={}（可能需要 secure/具体 mime）", rc))); }
        let mut win: *mut std::ffi::c_void = std::ptr::null_mut();
        if AMediaCodec_createInputSurface(c, &mut win) != 0 || win.is_null() {
            AMediaCodec_delete(c); return Err(io::Error::new(io::ErrorKind::Other, "createInputSurface 失败（需 API26+）"));
        }
        if AMediaCodec_start(c) != 0 { ANativeWindow_release(win); AMediaCodec_delete(c); return Err(io::Error::new(io::ErrorKind::Other, "start 失败")); }
        // 注：eglCreateWindowSurface(win) 需 EGLConfig（chooser 选 RGBA8888），此处占位 NULL，
        // 实际实现需 eglChooseConfig + eglCreateWindowSurface；缺则编码线程回落为“仅导入纹理”。
        let surface = std::ptr::null_mut();
        Ok(Self { codec: c, win, dpy, surface, tex: Vec::new() })
    }
    pub unsafe fn register(&mut self, b: &DmaBuf) -> io::Result<usize> {
        let t = egl::ImportedTex::import(self.dpy, b)?;
        self.tex.push(t); Ok(self.tex.len() - 1)
    }
}

impl Drop for HwEncoder {
    fn drop(&mut self) {
        unsafe {
            if !self.win.is_null() { ANativeWindow_release(self.win); }
            if !self.codec.is_null() { AMediaCodec_stop(self.codec); AMediaCodec_delete(self.codec); }
        }
    }
}
