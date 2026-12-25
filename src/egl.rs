//! DMA-BUF -> EGLImage -> GL 纹理（零拷贝导入）。真实 API：
//!   eglCreateImageKHR(dpy, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT=0x3270, NULL,
//!                     {EGL_WIDTH,EGL_HEIGHT,EGL_LINUX_DRM_FOURCC_EXT,
//!                      EGL_DMA_BUF_PLANE0_FD_EXT/_OFFSET_EXT/_PITCH_EXT,
//!                      [MODIFIER_LO/HI_EXT,] EGL_NONE})
//!   glEGLImageTargetTexture2DOES — 线性/无 modifier 可用 GL_TEXTURE_2D；
//!   带 modifier（tiling/压缩）必须用 GL_TEXTURE_EXTERNAL_OES(0x8D65)。
//! 硬编：纹理 -> MediaCodec InputSurface(ANativeWindow) -> eglSwapBuffers，GPU 零拷贝。

use std::io;
use std::os::unix::io::RawFd;
use crate::protocol::DmaBuf;

pub type EGLDisplay = *mut std::ffi::c_void;
pub type EGLImageKHR = *mut std::ffi::c_void;
pub type EGLSurface = *mut std::ffi::c_void;
pub type EGLContext = *mut std::ffi::c_void;

pub const EGL_LINUX_DMA_BUF_EXT: i32 = 0x3270;
pub const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
pub const EGL_DMA_BUF_PLANE0_FD_EXT: i32 = 0x3272;
pub const EGL_DMA_BUF_PLANE0_OFFSET_EXT: i32 = 0x3273;
pub const EGL_DMA_BUF_PLANE0_PITCH_EXT: i32 = 0x3274;
pub const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: i32 = 0x3443;
pub const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: i32 = 0x3444;
pub const EGL_WIDTH: i32 = 0x3057;
pub const EGL_HEIGHT: i32 = 0x3056;
pub const EGL_NONE: i32 = 0x3038;
pub const EGL_NO_CONTEXT: EGLContext = std::ptr::null_mut();
pub const GL_TEXTURE_2D: u32 = 0x0DE1;
pub const GL_TEXTURE_EXTERNAL_OES: u32 = 0x8D65;

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetDisplay(d: *mut std::ffi::c_void) -> EGLDisplay;
    fn eglInitialize(d: EGLDisplay, maj: *mut i32, min: *mut i32) -> i32;
    fn eglCreateImageKHR(d: EGLDisplay, ctx: EGLContext, target: i32, buf: *mut std::ffi::c_void, attrs: *const i32) -> EGLImageKHR;
    fn eglDestroyImageKHR(d: EGLDisplay, img: EGLImageKHR) -> i32;
    fn eglGetError() -> i32;
}
#[link(name = "GLESv3")]
unsafe extern "C" {
    fn glGenTextures(n: i32, t: *mut u32);
    fn glDeleteTextures(n: i32, t: *const u32);
    fn glBindTexture(target: u32, t: u32);
    fn glEGLImageTargetTexture2DOES(target: u32, img: EGLImageKHR);
    fn glReadPixels(x: i32, y: i32, w: i32, h: i32, fmt: u32, ty: u32, px: *mut u8);
}
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;

pub unsafe fn egl_init() -> io::Result<EGLDisplay> {
    let d = eglGetDisplay(std::ptr::null_mut());
    if d.is_null() { return Err(io::Error::new(io::ErrorKind::Other, "eglGetDisplay 失败")); }
    let mut maj = 0; let mut min = 0;
    if eglInitialize(d, &mut maj, &mut min) != 1 {
        return Err(io::Error::new(io::ErrorKind::Other, format!("eglInitialize 失败 err=0x{:x}", eglGetError())));
    }
    Ok(d)
}

pub struct ImportedTex { pub img: EGLImageKHR, pub tex: u32, pub target: u32, dpy: EGLDisplay }

impl ImportedTex {
    pub unsafe fn import(dpy: EGLDisplay, b: &DmaBuf) -> io::Result<ImportedTex> {
        let m = b.modifier.to_le_bytes();
        let mut attrs: Vec<i32> = vec![
            EGL_WIDTH, b.width as i32, EGL_HEIGHT, b.height as i32,
            EGL_LINUX_DRM_FOURCC_EXT, b.format as i32,
            EGL_DMA_BUF_PLANE0_FD_EXT, b.fd,
            EGL_DMA_BUF_PLANE0_OFFSET_EXT, b.offset as i32,
            EGL_DMA_BUF_PLANE0_PITCH_EXT, b.stride as i32,
        ];
        if b.modifier != 0 /*DRM_FORMAT_MOD_LINEAR*/ {
            attrs.push(EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT); attrs.push(m[0] as i32);
            attrs.push(EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT); attrs.push(m[1] as i32);
        }
        attrs.push(EGL_NONE);
        let target = if b.modifier == 0 { GL_TEXTURE_2D } else { GL_TEXTURE_EXTERNAL_OES };
        let img = eglCreateImageKHR(dpy, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, std::ptr::null_mut(), attrs.as_ptr());
        if img.is_null() {
            return Err(io::Error::new(io::ErrorKind::Other, format!("eglCreateImageKHR 失败 err=0x{:x}", eglGetError())));
        }
        let mut tex = 0;
        glGenTextures(1, &mut tex);
        glBindTexture(target, tex);
        glEGLImageTargetTexture2DOES(target, img);
        Ok(ImportedTex { img, tex, target, dpy })
    }
    pub unsafe fn read_pixels(&self, w: u32, h: u32, out: &mut [u8]) {
        glBindTexture(self.target, self.tex);
        glReadPixels(0, 0, w as i32, h as i32, GL_RGBA, GL_UNSIGNED_BYTE, out.as_mut_ptr());
    }
}

impl Drop for ImportedTex {
    fn drop(&mut self) {
        unsafe {
            if self.tex != 0 { glDeleteTextures(1, &self.tex); }
            if !self.img.is_null() { eglDestroyImageKHR(self.dpy, self.img); }
        }
    }
}
unsafe impl Send for ImportedTex {}

/// 全屏 quad 顶点（编码/展示用）
pub const QUAD_VERTS: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0];
pub type FnOnceBox = Box<dyn FnOnce() + Send>;
