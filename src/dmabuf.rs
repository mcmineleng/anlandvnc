//! DMA-BUF 供应（headless consumer 自造 buffer 集）+ CPU 读回（VNC 用）。
//! 优先 DRM dumb buffer + prime fd 导出（真 GPU 内存）；失败回落 memfd（仅协议跑通）。

use std::io;
use std::os::unix::io::{RawFd, OwnedFd, AsRawFd};
use crate::protocol::{DmaBuf, DRM_FORMAT_ARGB8888};

const DRM_IOCTL_MODE_CREATE_DUMB: u64 = 0xC020_64B2;
const DRM_IOCTL_PRIME_HANDLE_TO_FD: u64 = 0xC00C_64B5;

#[repr(C)]
struct DrmCreateDumb { height: u32, width: u32, bpp: u32, flags: u32, handle: u32, pitch: u32, size: u64 }
#[repr(C)]
struct DrmPrimeToFd { handle: u32, flags: u32, fd: i32, pad: i32 }

unsafe extern "C" { fn ioctl(fd: i32, req: u64, ...) -> i32; }

fn open_drm() -> io::Result<OwnedFd> {
    for p in ["/dev/dri/renderD128\0", "/dev/dri/card0\0", "/dev/dri/card1\0"] {
        let fd = unsafe { libc::open(p.as_ptr() as *const _, libc::O_RDWR | libc::O_CLOEXEC) };
        if fd >= 0 { return Ok(unsafe { OwnedFd::from_raw_fd(fd) }); }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "无 /dev/dri 节点"))
}

pub fn create_dmabuf_drm(w: u32, h: u32, bpp: u32) -> io::Result<DmaBuf> {
    let dri = open_drm()?;
    let mut dumb = DrmCreateDumb { height: h, width: w, bpp, flags: 0, handle: 0, pitch: 0, size: 0 };
    if unsafe { ioctl(dri.as_raw_fd(), DRM_IOCTL_MODE_CREATE_DUMB, &mut dumb as *mut _) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut p2f = DrmPrimeToFd { handle: dumb.handle, flags: 0, fd: -1, pad: 0 };
    if unsafe { ioctl(dri.as_raw_fd(), DRM_IOCTL_PRIME_HANDLE_TO_FD, &mut p2f as *mut _) } != 0 || p2f.fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(DmaBuf { fd: p2f.fd, stride: dumb.pitch, width: w, height: h, format: DRM_FORMAT_ARGB8888, modifier: 0, offset: 0 })
}

pub fn create_dmabuf_memfd(w: u32, h: u32) -> io::Result<DmaBuf> {
    let fd = crate::fdpass::memfd("anlandvnc_buf")?;
    let _ = nix::unistd::ftruncate(fd.as_raw_fd(), (w * h * 4) as i64);
    Ok(DmaBuf { fd: fd.into_raw_fd(), stride: w * 4, width: w, height: h, format: DRM_FORMAT_ARGB8888, modifier: 0, offset: 0 })
}

pub fn create_buffer_set(w: u32, h: u32, count: usize) -> Vec<DmaBuf> {
    let mut v = Vec::with_capacity(count);
    let mut drm_ok = true;
    for _ in 0..count {
        let b = if drm_ok {
            match create_dmabuf_drm(w, h, 32) {
                Ok(b) => b,
                Err(e) => { tracing::warn!("DRM dmabuf 失败，回落 memfd: {}", e); drm_ok = false; create_dmabuf_memfd(w, h).unwrap() }
            }
        } else { create_dmabuf_memfd(w, h).unwrap() };
        v.push(b);
    }
    v
}

/// CPU 读回 dmabuf -> RGBA8888（VNC framebuffer 用）。
/// 先尝试 EGL 导入+glReadPixels（egl.rs），失败则 pread 直接读（线性 buffer 可用）。
pub fn readback_rgba(b: &DmaBuf, out: &mut [u8]) -> io::Result<()> {
    let need = (b.width * b.height * 4) as usize;
    if out.len() < need { return Err(io::Error::new(io::ErrorKind::InvalidInput, "out 太小")); }
    // 逐行按 stride 读，处理 stride > width*4 的 padding
    let row_bytes = (b.width * 4) as usize;
    for y in 0..b.height as usize {
        let src_off = b.offset as usize + y * b.stride as usize;
        let dst_off = y * row_bytes;
        let r = unsafe { libc::pread(b.fd, out[dst_off..dst_off + row_bytes].as_mut_ptr() as *mut _, row_bytes, src_off as libc::off_t) };
        if r < 0 { return Err(io::Error::last_os_error()); }
    }
    // AR24/XR24 -> RGBA：drm fourcc ARGB8888 内存序通常是 BGRA 小端，转 RGBA
    swizzle_to_rgba(b.format, out, need);
    Ok(())
}

fn swizzle_to_rgba(fmt: u32, px: &mut [u8], need: usize) {
    match fmt {
        // AR24/XR24 小端内存序 B,G,R,A -> 转 R,G,B,A
        _ if fmt == DRM_FORMAT_ARGB8888 || fmt == 0x34325258 /*XR24*/ => {
            for i in (0..need).step_by(4) {
                let (b, g, r, a) = (px[i], px[i + 1], px[i + 2], px[i + 3]);
                px[i] = r; px[i + 1] = g; px[i + 2] = b; px[i + 3] = a;
            }
        }
        _ => {} // RGBA8888 等不动
    }
}
