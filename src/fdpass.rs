//! SCM_RIGHTS fd 收发 + eventfd/memfd/socketpair。fd 用 OwnedFd 管理，杜绝泄漏。

use std::io;
use std::os::unix::io::{RawFd, OwnedFd, AsRawFd};
use std::os::unix::net::UnixStream;

use nix::sys::socket::{sendmsg, recvmsg, ControlMessage, MsgFlags};
use nix::sys::uio::IoVec;

pub fn send_fds(fd: RawFd, ty: u32, payload: &[u8], fds: &[RawFd]) -> io::Result<()> {
    let hdr = crate::protocol::ctrl_msg(ty, payload.len() as u32);
    let iov = [IoVec::from_slice(&hdr), IoVec::from_slice(payload)];
    let cmsgs = [ControlMessage::ScmRights(fds)];
    sendmsg(fd, &iov, &cmsgs, MsgFlags::empty(), None::<&nix::sys::socket::SockaddrUnix>)
        .map_err(|e| io::Error::from_raw_os_error(e as i32))?;
    Ok(())
}

pub fn send_hdr(fd: RawFd, ty: u32, payload: &[u8]) -> io::Result<()> {
    send_fds(fd, ty, payload, &[])
}

/// 收消息头，返回 (ty, size, 附带的 fd 列表)
pub fn recv_hdr_fds(fd: RawFd) -> io::Result<(u32, u32, Vec<OwnedFd>)> {
    let mut buf = [0u8; 8];
    let mut iov = [IoVec::from_mut_slice(&mut buf)];
    let mut space = nix::cmsg_space!([RawFd; 8]);
    let msg = recvmsg(fd, &mut iov, Some(&mut space), MsgFlags::empty())
        .map_err(|e| io::Error::from_raw_os_error(e as i32))?;
    if msg.bytes < 8 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "短头")); }
    let ty = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    let size = u32::from_le_bytes(buf[4..8].try_into().unwrap());
    let mut fds = Vec::new();
    for c in msg.cmsgs() {
        if let ControlMessage::ScmRights(got) = c {
            for &raw in got {
                let fd = unsafe { OwnedFd::from_raw_fd(raw) };
                set_cloexec(fd.as_raw_fd());
                fds.push(fd);
            }
        }
    }
    Ok((ty, size, fds))
}

pub fn recv_exact(fd: RawFd, n: usize) -> io::Result<Vec<u8>> {
    let mut v = vec![0u8; n];
    let mut got = 0;
    while got < n {
        let r = nix::unistd::read(fd, &mut v[got..n]).map_err(|e| io::Error::from_raw_os_error(e as i32))?;
        if r == 0 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "对端关闭")); }
        got += r;
    }
    Ok(v)
}

pub fn make_eventfd() -> io::Result<OwnedFd> {
    let r = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
    if r < 0 { return Err(io::Error::last_os_error()); }
    Ok(unsafe { OwnedFd::from_raw_fd(r) })
}

pub fn eventfd_write(fd: RawFd, v: u64) -> io::Result<()> {
    let r = unsafe { libc::write(fd, &v.to_ne_bytes() as *const _ as *const _, 8) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

pub fn socketpair_stream() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut sv = [0i32; 2];
    if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0, sv.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((unsafe { OwnedFd::from_raw_fd(sv[0]) }, unsafe { OwnedFd::from_raw_fd(sv[1]) }))
}

pub fn socketpair_seqpacket() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut sv = [0i32; 2];
    if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, sv.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((unsafe { OwnedFd::from_raw_fd(sv[0]) }, unsafe { OwnedFd::from_raw_fd(sv[1]) }))
}

pub fn memfd(name: &str) -> io::Result<OwnedFd> {
    let s = std::ffi::CString::new(name).unwrap();
    let r = unsafe { libc::memfd_create(s.as_ptr(), libc::MFD_CLOEXEC) };
    if r < 0 { return Err(io::Error::last_os_error()); }
    Ok(unsafe { OwnedFd::from_raw_fd(r) })
}

pub fn connect_unix(path: &str) -> io::Result<UnixStream> {
    UnixStream::connect(path)
}

pub fn set_cloexec(fd: RawFd) {
    unsafe {
        let fl = libc::fcntl(fd, libc::F_GETFD);
        if fl >= 0 { libc::fcntl(fd, libc::F_SETFD, fl | libc::FD_CLOEXEC); }
    }
}
