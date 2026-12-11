//! Spawn `motif-plugin-host --slot`, handshake SHM fd, Load / GetState.

use std::fs;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::engine::plugins::catalog::motif_plugin_host_path;
use crate::engine::plugins::{CatalogEntry, PluginParamInfo};
use crate::model::PluginFormat;

use super::fdpass;
use super::protocol::{
    apply_timeout, configure_stream, read_message, write_message, ControlReply, ControlRequest,
    EDITOR_CONTROL_TIMEOUT,
};
use super::shm::{SandboxRtHandle, ShmRegion};

pub struct SandboxClient {
    child: Option<Child>,
    stream: UnixStream,
    rt: SandboxRtHandle,
    params: Vec<PluginParamInfo>,
    has_editor: bool,
    exited: bool,
}

impl SandboxClient {
    pub fn spawn(
        entry: &CatalogEntry,
        sample_rate: f64,
        state: Option<&[u8]>,
        is_effect: bool,
    ) -> Result<Self, String> {
        let helper = motif_plugin_host_path().ok_or_else(|| {
            String::from(
                "motif-plugin-host not found next to Motif (build with `cargo build --bins`, or set MOTIF_PLUGIN_HOST)",
            )
        })?;
        let socket_path = unique_socket_path();
        let _ = fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path)
            .map_err(|e| format!("bind sandbox socket {}: {e}", socket_path.display()))?;
        set_cloexec(listener.as_fd_raw())?;

        let shm = ShmRegion::create()?;
        let mut host_cmd = Command::new(&helper);
        super::super::configure_plugin_host_command(&mut host_cmd);
        let mut child = host_cmd
            .arg("--slot")
            .arg(&socket_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("spawn {}: {e}", helper.display()))?;

        let mut stream = match accept_with_timeout(&listener, Duration::from_secs(10)) {
            Ok(s) => s,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&socket_path);
                return Err(error);
            }
        };
        let _ = fs::remove_file(&socket_path);
        if let Err(error) = configure_stream(&stream) {
            let _ = child.kill();
            return Err(error);
        }
        if let Err(error) = fdpass::send_fd(&stream, shm.as_raw_fd()) {
            let _ = child.kill();
            return Err(error);
        }

        let ready: ControlReply = match read_message(&mut stream) {
            Ok(r) => r,
            Err(error) => {
                let _ = child.kill();
                return Err(error);
            }
        };
        if !matches!(ready, ControlReply::Ready) {
            let _ = child.kill();
            return Err(format!("sandbox handshake: expected Ready, got {ready:?}"));
        }

        write_message(
            &mut stream,
            &ControlRequest::Load {
                entry: entry.clone(),
                sample_rate,
                state: state.map(|s| s.to_vec()),
                is_effect,
            },
        )?;
        let loaded: ControlReply = read_message(&mut stream)?;
        let (params, has_editor) = match loaded {
            ControlReply::Loaded { params, has_editor } => (params, has_editor),
            ControlReply::Error { message } => {
                let _ = child.kill();
                return Err(message);
            }
            other => {
                let _ = child.kill();
                return Err(format!("sandbox load: unexpected {other:?}"));
            }
        };

        shm.header()
            .child_alive
            .store(1, std::sync::atomic::Ordering::Release);

        Ok(Self {
            child: Some(child),
            stream,
            rt: SandboxRtHandle::new(shm),
            params,
            has_editor,
            exited: false,
        })
    }

    /// In-process mock: both ends share SHM; the "child" runs on a thread.
    #[cfg(test)]
    pub fn pair_with_slot_thread(
        entry: &CatalogEntry,
        sample_rate: f64,
        state: Option<&[u8]>,
        is_effect: bool,
    ) -> Result<(Self, std::thread::JoinHandle<Result<(), String>>), String> {
        let shm = ShmRegion::create()?;
        let (mut host, child_stream) = UnixStream::pair().map_err(|e| e.to_string())?;
        configure_stream(&host)?;
        configure_stream(&child_stream)?;
        let shm_child = std::sync::Arc::clone(&shm);
        let handle =
            std::thread::spawn(move || super::slot::run_slot_with_shm(child_stream, shm_child));
        let ready: ControlReply = read_message(&mut host)?;
        if !matches!(ready, ControlReply::Ready) {
            return Err(format!("expected Ready, got {ready:?}"));
        }
        write_message(
            &mut host,
            &ControlRequest::Load {
                entry: entry.clone(),
                sample_rate,
                state: state.map(|s| s.to_vec()),
                is_effect,
            },
        )?;
        let loaded: ControlReply = read_message(&mut host)?;
        let (params, has_editor) = match loaded {
            ControlReply::Loaded { params, has_editor } => (params, has_editor),
            ControlReply::Error { message } => return Err(message),
            other => return Err(format!("unexpected {other:?}")),
        };
        shm.header()
            .child_alive
            .store(1, std::sync::atomic::Ordering::Release);
        Ok((
            Self {
                child: None,
                stream: host,
                rt: SandboxRtHandle::new(shm),
                params,
                has_editor,
                exited: false,
            },
            handle,
        ))
    }

    pub fn rt_handle(&self) -> SandboxRtHandle {
        self.rt.clone()
    }

    pub fn parameters(&self) -> &[PluginParamInfo] {
        &self.params
    }

    pub fn child_exited(&mut self) -> bool {
        if self.exited {
            return true;
        }
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(Some(_)) => {
                self.exited = true;
                true
            }
            Ok(None) => false,
            Err(_) => {
                self.exited = true;
                true
            }
        }
    }

    /// Test helper: SIGKILL the slot process and reap it.
    pub fn force_kill_child(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        let _ = child.kill();
        let _ = child.wait();
        self.exited = true;
        true
    }

    pub fn save_state_blob(&mut self, format: PluginFormat) -> Result<Vec<u8>, String> {
        write_message(&mut self.stream, &ControlRequest::GetState { format })?;
        match read_message(&mut self.stream)? {
            ControlReply::State { blob } => Ok(blob),
            ControlReply::Error { message } => Err(message),
            other => Err(format!("GetState: unexpected {other:?}")),
        }
    }

    pub fn set_param_normalized(&mut self, param_id: u32, normalized: f32) -> bool {
        if write_message(
            &mut self.stream,
            &ControlRequest::SetParamNormalized {
                param_id,
                normalized,
            },
        )
        .is_err()
        {
            return false;
        }
        matches!(read_message(&mut self.stream), Ok(ControlReply::Ok))
    }

    pub fn get_param_normalized(&mut self, param_id: u32) -> Option<f32> {
        write_message(
            &mut self.stream,
            &ControlRequest::GetParamNormalized { param_id },
        )
        .ok()?;
        match read_message(&mut self.stream).ok()? {
            ControlReply::ParamNormalized { value } => value,
            _ => None,
        }
    }

    pub fn has_editor(&self) -> bool {
        self.has_editor
    }

    pub fn open_editor(
        &mut self,
        title: &str,
        host_x11: Option<crate::engine::plugins::HostX11>,
        forward_transport: bool,
        close_binding: crate::engine::plugins::EditorCloseBinding,
    ) -> Result<(), String> {
        let (screen, transient_for) = host_x11
            .map(|host| (host.screen, host.transient_for))
            .unwrap_or((0, None));
        apply_timeout(&self.stream, EDITOR_CONTROL_TIMEOUT)?;
        let result = (|| {
            write_message(
                &mut self.stream,
                &ControlRequest::OpenEditor {
                    title: title.to_string(),
                    screen,
                    transient_for,
                    forward_transport,
                    close_binding,
                },
            )?;
            match read_message(&mut self.stream)? {
                ControlReply::Ok => Ok(()),
                ControlReply::Error { message } => Err(message),
                other => Err(format!("OpenEditor: unexpected {other:?}")),
            }
        })();
        let _ = configure_stream(&self.stream);
        result
    }

    pub fn close_editor(&mut self) {
        if write_message(&mut self.stream, &ControlRequest::CloseEditor).is_err() {
            return;
        }
        let _ = read_message::<ControlReply>(&mut self.stream);
    }

    pub fn poll_editor(&mut self) -> Result<(bool, bool), String> {
        write_message(&mut self.stream, &ControlRequest::PollEditor)?;
        match read_message(&mut self.stream)? {
            ControlReply::EditorPoll {
                any_open,
                toggle_playback,
            } => Ok((any_open, toggle_playback)),
            ControlReply::Error { message } => Err(message),
            other => Err(format!("PollEditor: unexpected {other:?}")),
        }
    }

    pub fn set_editor_transport(&mut self, forward: bool) {
        if write_message(
            &mut self.stream,
            &ControlRequest::SetEditorTransport { forward },
        )
        .is_err()
        {
            return;
        }
        let _ = read_message::<ControlReply>(&mut self.stream);
    }

    pub fn set_editor_close_binding(
        &mut self,
        close_binding: crate::engine::plugins::EditorCloseBinding,
    ) {
        if write_message(
            &mut self.stream,
            &ControlRequest::SetEditorCloseBinding { close_binding },
        )
        .is_err()
        {
            return;
        }
        let _ = read_message::<ControlReply>(&mut self.stream);
    }
}

impl Drop for SandboxClient {
    fn drop(&mut self) {
        let _ = write_message(&mut self.stream, &ControlRequest::Shutdown);
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn unique_socket_path() -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    PathBuf::from(format!(
        "/tmp/ms{}{}",
        std::process::id(),
        nonce % 1_000_000
    ))
}

fn accept_with_timeout(listener: &UnixListener, timeout: Duration) -> Result<UnixStream, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                return Ok(stream);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(String::from("timeout waiting for motif-plugin-host --slot"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

fn set_cloexec(fd: i32) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(format!("fcntl GETFD: {}", std::io::Error::last_os_error()));
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(format!(
            "fcntl CLOEXEC: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

trait AsFdRaw {
    fn as_fd_raw(&self) -> i32;
}

impl AsFdRaw for UnixListener {
    fn as_fd_raw(&self) -> i32 {
        use std::os::fd::AsRawFd;
        self.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::plugins::sandbox::protocol::MOCK_SILENT_UNIQUE_ID;
    use crate::engine::plugins::EntryCategory;
    use crate::model::PluginFormat;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn mock_entry() -> CatalogEntry {
        CatalogEntry {
            name: "Mock Silent".into(),
            vendor: "Motif".into(),
            unique_id: MOCK_SILENT_UNIQUE_ID.into(),
            format: PluginFormat::Clap,
            path: PathBuf::from("/tmp/motif-mock-silent"),
            accepts_midi: true,
            has_editor: false,
            category: EntryCategory::Instrument,
            version: 0,
            needs_sandbox: true,
        }
    }

    fn wait_complete(handle: &SandboxRtHandle, min: u64) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while handle.child_complete_seq() < min {
            if Instant::now() >= deadline {
                panic!("child did not complete a process block in time");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn mock_slot_load_silent_process_getstate() {
        let state = b"RKST-restore".to_vec();
        let (mut client, thread) =
            SandboxClient::pair_with_slot_thread(&mock_entry(), 48_000.0, Some(&state), false)
                .expect("pair mock slot");

        let mut handle = client.rt_handle();
        handle.push_note_on(60, 100, 0);
        let mut out_l = vec![0.0f32; 64];
        let mut out_r = vec![0.0f32; 64];
        handle.render_instrument(64, None, &mut out_l, &mut out_r);
        wait_complete(&handle, 1);
        out_l.fill(0.0);
        out_r.fill(0.0);
        handle.render_instrument(64, None, &mut out_l, &mut out_r);
        assert!(out_l.iter().all(|s| *s == 0.0));

        let blob = client
            .save_state_blob(PluginFormat::Clap)
            .expect("GetState");
        assert_eq!(blob, state);

        drop(client);
        thread.join().expect("slot thread").expect("slot loop");
    }

    #[test]
    fn mock_slot_effect_passthrough_after_one_buffer() {
        let (client, thread) =
            SandboxClient::pair_with_slot_thread(&mock_entry(), 48_000.0, None, true)
                .expect("pair mock fx");
        let mut handle = client.rt_handle();
        let mut buf_l = vec![0.0f32; 8];
        let mut buf_r = vec![0.0f32; 8];
        buf_l[0] = 0.5;
        buf_r[0] = -0.25;
        handle.render_effect(8, None, &mut buf_l, &mut buf_r);
        wait_complete(&handle, 1);
        buf_l.fill(0.0);
        buf_r.fill(0.0);
        handle.render_effect(8, None, &mut buf_l, &mut buf_r);
        assert!((buf_l[0] - 0.5).abs() < 1e-6);
        assert!((buf_r[0] + 0.25).abs() < 1e-6);

        drop(client);
        thread.join().expect("slot thread").expect("slot loop");
    }

    #[test]
    fn mock_slot_open_editor_errors_without_gui() {
        let (mut client, thread) =
            SandboxClient::pair_with_slot_thread(&mock_entry(), 48_000.0, None, false)
                .expect("pair mock slot");
        assert!(!client.has_editor());
        let error = client
            .open_editor(
                "Mock",
                None,
                true,
                crate::engine::plugins::EditorCloseBinding::default(),
            )
            .expect_err("silent mock has no editor");
        assert!(
            error.to_ascii_lowercase().contains("no editor"),
            "unexpected error: {error}"
        );
        drop(client);
        thread.join().expect("slot thread").expect("slot loop");
    }
}
