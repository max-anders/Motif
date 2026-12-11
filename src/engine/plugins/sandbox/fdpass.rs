//! Send a memfd over a unix socket (SCM_RIGHTS). Motif is the sender.

use std::io::{IoSlice, IoSliceMut};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

pub fn send_fd(stream: &UnixStream, fd: RawFd) -> Result<(), String> {
    let dummy = [1u8; 1];
    let mut cmsg = [0u8; 64];
    unsafe {
        let mut iov = libc::iovec {
            iov_base: dummy.as_ptr() as *mut libc::c_void,
            iov_len: dummy.len(),
        };
        let mut msg = libc::msghdr {
            msg_name: std::ptr::null_mut(),
            msg_namelen: 0,
            msg_iov: &mut iov,
            msg_iovlen: 1,
            msg_control: cmsg.as_mut_ptr() as *mut libc::c_void,
            msg_controllen: cmsg.len(),
            msg_flags: 0,
        };
        let hdr = libc::CMSG_FIRSTHDR(&msg);
        if hdr.is_null() {
            return Err(String::from("CMSG_FIRSTHDR failed"));
        }
        (*hdr).cmsg_level = libc::SOL_SOCKET;
        (*hdr).cmsg_type = libc::SCM_RIGHTS;
        (*hdr).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as usize;
        std::ptr::write(libc::CMSG_DATA(hdr) as *mut RawFd, fd);
        msg.msg_controllen = (*hdr).cmsg_len;
        let n = libc::sendmsg(stream.as_raw_fd(), &msg, 0);
        if n < 0 {
            return Err(format!(
                "sendmsg(SCM_RIGHTS): {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    let _ = IoSlice::new(&dummy);
    Ok(())
}

pub fn recv_fd(stream: &UnixStream) -> Result<OwnedFd, String> {
    let mut dummy = [0u8; 1];
    let mut cmsg = [0u8; 64];
    unsafe {
        let mut iov = libc::iovec {
            iov_base: dummy.as_mut_ptr() as *mut libc::c_void,
            iov_len: dummy.len(),
        };
        let mut msg = libc::msghdr {
            msg_name: std::ptr::null_mut(),
            msg_namelen: 0,
            msg_iov: &mut iov,
            msg_iovlen: 1,
            msg_control: cmsg.as_mut_ptr() as *mut libc::c_void,
            msg_controllen: cmsg.len(),
            msg_flags: 0,
        };
        let n = libc::recvmsg(stream.as_raw_fd(), &mut msg, 0);
        if n < 0 {
            return Err(format!(
                "recvmsg(SCM_RIGHTS): {}",
                std::io::Error::last_os_error()
            ));
        }
        let hdr = libc::CMSG_FIRSTHDR(&msg);
        if hdr.is_null()
            || (*hdr).cmsg_level != libc::SOL_SOCKET
            || (*hdr).cmsg_type != libc::SCM_RIGHTS
        {
            return Err(String::from("control message missing SCM_RIGHTS fd"));
        }
        let fd = std::ptr::read(libc::CMSG_DATA(hdr) as *const RawFd);
        if fd < 0 {
            return Err(String::from("received invalid fd"));
        }
        let _ = IoSliceMut::new(&mut dummy);
        Ok(OwnedFd::from_raw_fd(fd))
    }
}
