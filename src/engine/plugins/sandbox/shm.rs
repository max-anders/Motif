//! Shared-memory audio + MIDI/param ring. Motif's callback never waits.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use truce_rack::core::transport::TransportInfo;

use crate::engine::plugins::host::MAX_BLOCK_FRAMES;

pub const SHM_MAGIC: u32 = 0x4D54_4946; // MTIF
pub const SHM_VERSION: u32 = 1;
pub const MAX_SHM_EVENTS: usize = 512;

pub const EV_NOTE_ON: u8 = 1;
pub const EV_NOTE_OFF: u8 = 2;
pub const EV_PARAM: u8 = 3;
pub const EV_ALL_NOTES_OFF: u8 = 4;

const HEADER_SIZE: usize = 256;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShmEvent {
    pub sample_offset: u32,
    pub kind: u8,
    pub pitch: u8,
    pub velocity: u8,
    pub _pad: u8,
    pub param_id: u32,
    pub _align: u32,
    pub native_value: f64,
}

#[repr(C)]
pub struct ShmHeader {
    pub magic: u32,
    pub version: u32,
    pub seqlock: AtomicU32,
    pub request_seq: AtomicU64,
    pub complete_seq: AtomicU64,
    pub out_seqlock: AtomicU32,
    pub child_alive: AtomicU32,
    pub frames: u32,
    pub event_count: u32,
    pub force_all_notes_off: u32,
    pub is_effect: u32,
    pub has_transport: u32,
    pub playing: u32,
    pub recording: u32,
    pub loop_active: u32,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub tempo_bpm: f64,
    pub song_position_beats: f64,
    pub bar_start_beats: f64,
    pub song_position_samples: i64,
    pub skip_count: AtomicU64,
    pub wake_word: AtomicU32,
}

fn events_off() -> usize {
    HEADER_SIZE
}

fn audio_off() -> usize {
    HEADER_SIZE + MAX_SHM_EVENTS * std::mem::size_of::<ShmEvent>()
}

fn channel_bytes() -> usize {
    MAX_BLOCK_FRAMES * std::mem::size_of::<f32>()
}

pub fn shm_bytes() -> usize {
    audio_off() + 4 * channel_bytes()
}

pub struct ShmRegion {
    ptr: *mut u8,
    len: usize,
    fd: OwnedFd,
}

unsafe impl Send for ShmRegion {}
unsafe impl Sync for ShmRegion {}

impl ShmRegion {
    pub fn create() -> Result<Arc<Self>, String> {
        let name = std::ffi::CString::new("motif-plugin-shm").unwrap();
        let raw = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        if raw < 0 {
            return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let len = shm_bytes();
        if unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) } != 0 {
            return Err(format!("ftruncate: {}", std::io::Error::last_os_error()));
        }
        Self::map(fd, len, true)
    }

    pub fn from_fd(fd: OwnedFd) -> Result<Arc<Self>, String> {
        let len = shm_bytes();
        Self::map(fd, len, false)
    }

    fn map(fd: OwnedFd, len: usize, init: bool) -> Result<Arc<Self>, String> {
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(format!("mmap shm: {}", std::io::Error::last_os_error()));
        }
        let region = Self {
            ptr: ptr as *mut u8,
            len,
            fd,
        };
        if init {
            unsafe {
                std::ptr::write_bytes(region.ptr, 0, region.len);
            }
            let header = region.header_mut();
            header.magic = SHM_MAGIC;
            header.version = SHM_VERSION;
        }
        Ok(Arc::new(region))
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub fn header(&self) -> &ShmHeader {
        unsafe { &*(self.ptr as *const ShmHeader) }
    }

    fn header_mut(&self) -> &mut ShmHeader {
        unsafe { &mut *(self.ptr as *mut ShmHeader) }
    }

    fn events_ptr(&self) -> *mut ShmEvent {
        unsafe { self.ptr.add(events_off()) as *mut ShmEvent }
    }

    fn in_l_ptr(&self) -> *mut f32 {
        unsafe { self.ptr.add(audio_off()) as *mut f32 }
    }

    fn in_r_ptr(&self) -> *mut f32 {
        unsafe { self.ptr.add(audio_off() + channel_bytes()) as *mut f32 }
    }

    fn out_l_ptr(&self) -> *mut f32 {
        unsafe { self.ptr.add(audio_off() + 2 * channel_bytes()) as *mut f32 }
    }

    fn out_r_ptr(&self) -> *mut f32 {
        unsafe { self.ptr.add(audio_off() + 3 * channel_bytes()) as *mut f32 }
    }

    pub fn copy_inputs(&self, frames: usize, left: &[f32], right: &[f32]) {
        let n = frames.min(MAX_BLOCK_FRAMES);
        unsafe {
            let l = std::slice::from_raw_parts_mut(self.in_l_ptr(), MAX_BLOCK_FRAMES);
            let r = std::slice::from_raw_parts_mut(self.in_r_ptr(), MAX_BLOCK_FRAMES);
            l[..n].fill(0.0);
            r[..n].fill(0.0);
            let ln = n.min(left.len());
            let rn = n.min(right.len());
            l[..ln].copy_from_slice(&left[..ln]);
            r[..rn].copy_from_slice(&right[..rn]);
        }
    }

    pub fn copy_outputs_to(&self, frames: usize, left: &mut [f32], right: &mut [f32]) {
        let n = frames
            .min(MAX_BLOCK_FRAMES)
            .min(left.len())
            .min(right.len());
        unsafe {
            let l = std::slice::from_raw_parts(self.out_l_ptr(), MAX_BLOCK_FRAMES);
            let r = std::slice::from_raw_parts(self.out_r_ptr(), MAX_BLOCK_FRAMES);
            left[..n].copy_from_slice(&l[..n]);
            right[..n].copy_from_slice(&r[..n]);
        }
    }

    pub fn write_outputs(&self, frames: usize, left: &[f32], right: &[f32]) {
        let n = frames.min(MAX_BLOCK_FRAMES);
        unsafe {
            let l = std::slice::from_raw_parts_mut(self.out_l_ptr(), MAX_BLOCK_FRAMES);
            let r = std::slice::from_raw_parts_mut(self.out_r_ptr(), MAX_BLOCK_FRAMES);
            l[..n].fill(0.0);
            r[..n].fill(0.0);
            let ln = n.min(left.len());
            let rn = n.min(right.len());
            l[..ln].copy_from_slice(&left[..ln]);
            r[..rn].copy_from_slice(&right[..rn]);
        }
    }

    pub fn read_inputs(&self, frames: usize, left: &mut [f32], right: &mut [f32]) {
        let n = frames
            .min(MAX_BLOCK_FRAMES)
            .min(left.len())
            .min(right.len());
        unsafe {
            let l = std::slice::from_raw_parts(self.in_l_ptr(), MAX_BLOCK_FRAMES);
            let r = std::slice::from_raw_parts(self.in_r_ptr(), MAX_BLOCK_FRAMES);
            left[..n].copy_from_slice(&l[..n]);
            right[..n].copy_from_slice(&r[..n]);
        }
    }

    pub fn write_events(&self, events: &[ShmEvent]) -> usize {
        let n = events.len().min(MAX_SHM_EVENTS);
        unsafe {
            let dest = std::slice::from_raw_parts_mut(self.events_ptr(), MAX_SHM_EVENTS);
            dest[..n].copy_from_slice(&events[..n]);
        }
        n
    }

    pub fn read_events(&self, count: usize, out: &mut Vec<ShmEvent>) {
        let n = count.min(MAX_SHM_EVENTS);
        out.clear();
        unsafe {
            let src = std::slice::from_raw_parts(self.events_ptr(), MAX_SHM_EVENTS);
            out.extend_from_slice(&src[..n]);
        }
    }

    pub fn wake_child(&self) {
        self.header().wake_word.fetch_add(1, Ordering::Release);
        futex_wake(&self.header().wake_word);
    }
}

impl Drop for ShmRegion {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
    }
}

fn futex_wake(word: &AtomicU32) {
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            word as *const AtomicU32,
            libc::FUTEX_WAKE,
            i32::MAX,
        );
    }
}

pub fn futex_wait(word: &AtomicU32, expected: u32) {
    let ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 50_000_000,
    };
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            word as *const AtomicU32,
            libc::FUTEX_WAIT,
            expected,
            &ts,
        );
    }
}

fn write_transport(header: &mut ShmHeader, transport: Option<TransportInfo>) {
    match transport {
        None => {
            header.has_transport = 0;
        }
        Some(t) => {
            header.has_transport = 1;
            header.tempo_bpm = t.tempo_bpm.unwrap_or(0.0);
            let (num, den) = t.time_signature.unwrap_or((4, 4));
            header.time_sig_num = num;
            header.time_sig_den = den;
            header.song_position_beats = t.song_position_beats.unwrap_or(0.0);
            header.song_position_samples = t.song_position_samples.unwrap_or(0);
            header.bar_start_beats = t.bar_start_beats.unwrap_or(0.0);
            header.playing = u32::from(t.playing);
            header.recording = u32::from(t.recording);
            header.loop_active = u32::from(t.loop_active);
        }
    }
}

pub fn read_transport(header: &ShmHeader) -> Option<TransportInfo> {
    if header.has_transport == 0 {
        return None;
    }
    Some(TransportInfo {
        tempo_bpm: Some(header.tempo_bpm),
        time_signature: Some((header.time_sig_num, header.time_sig_den)),
        song_position_beats: Some(header.song_position_beats),
        song_position_samples: Some(header.song_position_samples),
        bar_start_beats: Some(header.bar_start_beats),
        playing: header.playing != 0,
        recording: header.recording != 0,
        loop_active: header.loop_active != 0,
    })
}

/// RT-side handle: copy bytes only. Never `lock()`, never `sem_wait`/`futex_wait`.
pub struct SandboxRtHandle {
    shm: Arc<ShmRegion>,
    queued: Vec<ShmEvent>,
    overflow_all_notes_off: bool,
    last_complete: u64,
    last_out_l: Vec<f32>,
    last_out_r: Vec<f32>,
    have_output: bool,
}

impl Clone for SandboxRtHandle {
    fn clone(&self) -> Self {
        Self {
            shm: Arc::clone(&self.shm),
            queued: Vec::with_capacity(MAX_SHM_EVENTS),
            overflow_all_notes_off: false,
            last_complete: 0,
            last_out_l: vec![0.0; MAX_BLOCK_FRAMES],
            last_out_r: vec![0.0; MAX_BLOCK_FRAMES],
            have_output: false,
        }
    }
}

impl SandboxRtHandle {
    pub fn new(shm: Arc<ShmRegion>) -> Self {
        Self {
            shm,
            queued: Vec::with_capacity(MAX_SHM_EVENTS),
            overflow_all_notes_off: false,
            last_complete: 0,
            last_out_l: vec![0.0; MAX_BLOCK_FRAMES],
            last_out_r: vec![0.0; MAX_BLOCK_FRAMES],
            have_output: false,
        }
    }

    fn queue(&mut self, event: ShmEvent) {
        if self.queued.len() >= MAX_SHM_EVENTS {
            self.queued.clear();
            self.overflow_all_notes_off = true;
            return;
        }
        self.queued.push(event);
    }

    pub fn push_note_on(&mut self, pitch: u8, velocity: u8, sample_offset: u32) {
        self.queue(ShmEvent {
            sample_offset,
            kind: EV_NOTE_ON,
            pitch,
            velocity,
            _pad: 0,
            param_id: 0,
            _align: 0,
            native_value: 0.0,
        });
    }

    pub fn push_note_off(&mut self, pitch: u8, sample_offset: u32) {
        if self.queued.len() >= MAX_SHM_EVENTS {
            self.queued.clear();
            self.overflow_all_notes_off = true;
            return;
        }
        self.queue(ShmEvent {
            sample_offset,
            kind: EV_NOTE_OFF,
            pitch,
            velocity: 0,
            _pad: 0,
            param_id: 0,
            _align: 0,
            native_value: 0.0,
        });
    }

    pub fn all_notes_off(&mut self) {
        self.queued.clear();
        self.overflow_all_notes_off = true;
    }

    pub fn push_param(&mut self, param_id: u32, native_value: f64, sample_offset: u32) {
        self.queue(ShmEvent {
            sample_offset,
            kind: EV_PARAM,
            pitch: 0,
            velocity: 0,
            _pad: 0,
            param_id,
            _align: 0,
            native_value,
        });
    }

    pub fn take_overflow_all_notes_off(&mut self) -> bool {
        let flag = self.overflow_all_notes_off;
        self.overflow_all_notes_off = false;
        flag
    }

    pub fn child_complete_seq(&self) -> u64 {
        self.shm
            .header()
            .complete_seq
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn mix_completed(
        &mut self,
        frames: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
        replace: bool,
    ) {
        let header = self.shm.header();
        let completed = header.complete_seq.load(Ordering::Acquire);
        if completed > self.last_complete {
            let s1 = header.out_seqlock.load(Ordering::Acquire);
            if s1 % 2 == 0 {
                self.shm
                    .copy_outputs_to(frames, &mut self.last_out_l, &mut self.last_out_r);
                let s2 = header.out_seqlock.load(Ordering::Acquire);
                if s1 == s2 {
                    self.last_complete = completed;
                    self.have_output = true;
                }
            }
        } else if completed > 0 && completed < header.request_seq.load(Ordering::Acquire) {
            header.skip_count.fetch_add(1, Ordering::Relaxed);
        }

        if !self.have_output {
            return;
        }
        let n = frames
            .min(out_l.len())
            .min(out_r.len())
            .min(MAX_BLOCK_FRAMES);
        if replace {
            out_l[..n].copy_from_slice(&self.last_out_l[..n]);
            out_r[..n].copy_from_slice(&self.last_out_r[..n]);
        } else {
            for i in 0..n {
                out_l[i] += self.last_out_l[i];
                out_r[i] += self.last_out_r[i];
            }
        }
    }

    fn publish(
        &mut self,
        frames: usize,
        transport: Option<TransportInfo>,
        in_l: &[f32],
        in_r: &[f32],
        is_effect: bool,
        force_all_notes_off: bool,
    ) {
        let force = force_all_notes_off || self.take_overflow_all_notes_off();
        let events = std::mem::take(&mut self.queued);
        let header = self.shm.header_mut();
        header.seqlock.fetch_add(1, Ordering::Relaxed);
        header.frames = frames.min(MAX_BLOCK_FRAMES) as u32;
        header.is_effect = u32::from(is_effect);
        header.force_all_notes_off = u32::from(force);
        write_transport(header, transport);
        let count = if force {
            0
        } else {
            self.shm.write_events(&events)
        };
        header.event_count = count as u32;
        if is_effect {
            self.shm.copy_inputs(frames, in_l, in_r);
        } else {
            self.shm.copy_inputs(frames, &[], &[]);
        }
        header.seqlock.fetch_add(1, Ordering::Release);
        header.request_seq.fetch_add(1, Ordering::Release);
        self.shm.wake_child();
        self.queued = events;
        self.queued.clear();
    }

    /// Additive instrument mix of the last completed child block, then publish MIDI.
    /// Returns true when this callback had no new child output (expected on the
    /// first buffer; a skip after that).
    pub fn render_instrument(
        &mut self,
        frames: usize,
        transport: Option<TransportInfo>,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> bool {
        if self.shm.header().child_alive.load(Ordering::Acquire) == 0 {
            self.queued.clear();
            return true;
        }
        let had = self.have_output;
        self.mix_completed(frames, out_l, out_r, false);
        self.publish(frames, transport, &[], &[], false, false);
        had && !self.have_output
    }

    /// Publish current dry audio, then replace with last wet (passthrough until
    /// the child has completed one block).
    pub fn render_effect(
        &mut self,
        frames: usize,
        transport: Option<TransportInfo>,
        buf_l: &mut [f32],
        buf_r: &mut [f32],
    ) -> bool {
        if self.shm.header().child_alive.load(Ordering::Acquire) == 0 {
            self.queued.clear();
            return true;
        }
        self.publish(frames, transport, buf_l, buf_r, true, false);
        let had = self.have_output;
        self.mix_completed(frames, buf_l, buf_r, true);
        had && self.last_complete == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_fits_reserved_prefix() {
        assert!(std::mem::size_of::<ShmHeader>() <= HEADER_SIZE);
        assert_eq!(std::mem::size_of::<ShmEvent>(), 24);
    }

    #[test]
    fn seqlock_publish_and_output_copy() {
        let shm = ShmRegion::create().expect("memfd");
        shm.header().child_alive.store(1, Ordering::Release);
        let mut rt = SandboxRtHandle::new(Arc::clone(&shm));
        rt.push_note_on(60, 100, 0);
        let mut out_l = vec![0.0f32; 8];
        let mut out_r = vec![0.0f32; 8];
        rt.render_instrument(8, None, &mut out_l, &mut out_r);

        let header = shm.header();
        assert!(header.request_seq.load(Ordering::Acquire) >= 1);
        assert_eq!(header.event_count, 1);
        let mut events = Vec::new();
        shm.read_events(1, &mut events);
        assert_eq!(events[0].kind, EV_NOTE_ON);
        assert_eq!(events[0].pitch, 60);

        header.out_seqlock.store(1, Ordering::Relaxed);
        let sine: Vec<f32> = (0..8).map(|i| i as f32).collect();
        shm.write_outputs(8, &sine, &sine);
        header.out_seqlock.store(2, Ordering::Release);
        header.complete_seq.store(1, Ordering::Release);

        let mut mix_l = vec![0.0f32; 8];
        let mut mix_r = vec![0.0f32; 8];
        rt.render_instrument(8, None, &mut mix_l, &mut mix_r);
        assert_eq!(&mix_l[..8], &sine[..]);
    }

    #[test]
    fn event_ring_overflow_forces_all_notes_off() {
        let shm = ShmRegion::create().expect("memfd");
        let mut rt = SandboxRtHandle::new(shm);
        for _ in 0..MAX_SHM_EVENTS {
            rt.push_note_on(60, 100, 0);
        }
        rt.push_note_off(60, 0);
        assert!(rt.take_overflow_all_notes_off());
        assert!(rt.queued.is_empty());
    }
}
