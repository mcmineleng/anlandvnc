//! 手写 Anland Consumer（不依赖 libanland_consumer.so）。
//! 帧循环：select_buffer(写shm+eventfd) -> wait_render_done(fence通道) -> 得 dmabuf 渲染完成。

use std::io;
use std::os::unix::io::{RawFd, OwnedFd, AsRawFd};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::protocol::*;
use crate::fdpass;

pub struct Consumer {
    ctrl: OwnedFd,
    data: OwnedFd,
    fence: OwnedFd,
    buf_ready: OwnedFd,
    shm_fd: OwnedFd,
    _audio: OwnedFd,
    shm: *mut u32,
    pub bufs: Vec<DmaBuf>,
    pub screen: Option<(u32, u32, u32, u32)>,
}

unsafe impl Send for Consumer {}

impl Consumer {
    pub fn connect(sock_path: &str) -> io::Result<Consumer> {
        let stream = fdpass::connect_unix(sock_path)?;
        let ctrl = OwnedFd::from(stream);
        let buf_ready = fdpass::make_eventfd()?;
        let (f0, f1) = fdpass::socketpair_stream()?;
        let (d0, d1) = fdpass::socketpair_stream()?;
        let shm_fd = fdpass::memfd("buf_select")?;
        nix::unistd::ftruncate(shm_fd.as_raw_fd(), 4).map_err(|e| io::Error::from_raw_os_error(e as i32))?;
        let (a0, a1) = fdpass::socketpair_seqpacket()?;
        let shm = unsafe { libc::mmap(std::ptr::null_mut(), 4, libc::PROT_READ | libc::PROT_WRITE,
                                      libc::MAP_SHARED, shm_fd.as_raw_fd(), 0) };
        if shm == libc::MAP_FAILED { return Err(io::Error::last_os_error()); }
        unsafe { *(shm as *mut u32) = 0; }

        let fds = [buf_ready.as_raw_fd(), f1.as_raw_fd(), d1.as_raw_fd(), shm_fd.as_raw_fd(), a1.as_raw_fd()];
        fdpass::send_fds(ctrl.as_raw_fd(), CTRL_MSG_CONSUMER_HELLO, &[], &fds)?;

        let (ty, _, _) = fdpass::recv_hdr_fds(ctrl.as_raw_fd())?;
        if ty != CTRL_MSG_FDS_READY {
            tracing::warn!("HELLO 后首条 ctrl type={} (期望 FDS_READY={})", ty, CTRL_MSG_FDS_READY);
        }
        Ok(Consumer {
            ctrl, data: d0, fence: f0, buf_ready, shm_fd, _audio: a0,
            shm: shm as *mut u32, bufs: Vec::new(), screen: None,
        })
    }

    /// headless：自己造 dmabuf，作为 buffer 集推给 producer
    pub fn push_dmabufs(&mut self, bufs: &[DmaBuf]) -> io::Result<()> {
        let raw: Vec<RawFd> = bufs.iter().map(|b| b.fd).collect();
        let mut payload = Vec::with_capacity(bufs.len() * 28);
        for b in bufs {
            payload.extend_from_slice(&b.stride.to_le_bytes());
            payload.extend_from_slice(&b.width.to_le_bytes());
            payload.extend_from_slice(&b.height.to_le_bytes());
            payload.extend_from_slice(&b.format.to_le_bytes());
            payload.extend_from_slice(&b.modifier.to_le_bytes());
            payload.extend_from_slice(&b.offset.to_le_bytes());
        }
        fdpass::send_fds(self.data.as_raw_fd(), DATA_MSG_BUFS_READY, &payload, &raw)?;
        self.bufs = bufs.to_vec();
        Ok(())
    }

    pub fn wait_screen_info(&mut self) -> io::Result<(u32, u32, u32, u32)> {
        loop {
            let (ty, sz, _) = fdpass::recv_hdr_fds(self.ctrl.as_raw_fd())?;
            if ty == CTRL_MSG_SCREEN_INFO {
                let p = fdpass::recv_exact(self.ctrl.as_raw_fd(), sz as usize)?;
                if p.len() >= 16 {
                    let w = u32::from_le_bytes(p[0..4].try_into().unwrap());
                    let h = u32::from_le_bytes(p[4..8].try_into().unwrap());
                    let fmt = u32::from_le_bytes(p[8..12].try_into().unwrap());
                    let rf = u32::from_le_bytes(p[12..16].try_into().unwrap());
                    self.screen = Some((w, h, fmt, rf));
                    return Ok((w, h, fmt, rf));
                }
            } else if ty == CTRL_MSG_REJECT {
                return Err(io::Error::new(io::ErrorKind::ConnectionRefused, "daemon REJECT"));
            }
        }
    }

    pub fn select_buffer(&self, idx: usize) -> io::Result<()> {
        if idx >= self.bufs.len() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "idx 越界")); }
        unsafe { *self.shm = idx as u32; }
        fdpass::eventfd_write(self.buf_ready.as_raw_fd(), 1)
    }

    /// 等渲染完成，返回 (buffer 索引, 可选 fence fd 已接管)
    pub fn wait_render_done(&self) -> io::Result<(usize, Option<OwnedFd>)> {
        let mut pfd = libc::pollfd { fd: self.fence.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let r = unsafe { libc::poll(&mut pfd as *mut _, 1, 5000) };
        if r <= 0 || (pfd.revents & libc::POLLIN) == 0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "fence 超时"));
        }
        let mut b = 0u8;
        let iov = [IoVec::from_mut_slice(std::slice::from_mut(&mut b))];
        let mut space = nix::cmsg_space!([RawFd; 2]);
        let msg = recvmsg(self.fence.as_raw_fd(), &mut iov, Some(&mut space), MsgFlags::MSG_DONTWAIT)
            .map_err(|e| io::Error::from_raw_os_error(e as i32))?;
        let mut fence: Option<OwnedFd> = None;
        for c in msg.cmsgs() {
            if let ControlMessage::ScmRights(got) = c {
                if let Some(&raw) = got.first() {
                    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
                    fdpass::set_cloexec(fd.as_raw_fd());
                    fence = Some(fd);
                }
            }
        }
        let idx = unsafe { *self.shm } as usize;
        Ok((idx, fence))
    }
}

impl Drop for Consumer {
    fn drop(&mut self) {
        if !self.shm.is_null() { unsafe { libc::munmap(self.shm, 4); } }
    }
}

use nix::sys::socket::{recvmsg, ControlMessage, MsgFlags};
use nix::sys::uio::IoVec;

/// 帧环共享状态：generation 用于让编码线程感知新帧
#[derive(Default)]
pub struct FrameState {
    pub gen: AtomicU32,
}
pub type SharedFrameState = Arc<FrameState>;
