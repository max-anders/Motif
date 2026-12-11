//! Out-of-process plugin slot (Linux). Motif never `dlopen`s yabridge; a child
//! `motif-plugin-host --slot` does, over SHM audio + a unix-socket control plane.

#[cfg(target_os = "linux")]
mod client;
#[cfg(target_os = "linux")]
mod fdpass;
#[cfg(target_os = "linux")]
mod protocol;
#[cfg(target_os = "linux")]
mod shm;
#[cfg(target_os = "linux")]
mod slot;

#[cfg(target_os = "linux")]
pub use client::SandboxClient;
#[cfg(target_os = "linux")]
pub use protocol::MOCK_SILENT_UNIQUE_ID;
#[cfg(target_os = "linux")]
pub use shm::SandboxRtHandle;
#[cfg(target_os = "linux")]
pub use slot::run_plugin_slot;

#[cfg(not(target_os = "linux"))]
mod stub {
    use crate::engine::plugins::{CatalogEntry, PluginParamInfo};
    use crate::model::PluginFormat;

    pub const MOCK_SILENT_UNIQUE_ID: &str = "__motif_mock_silent__";

    pub struct SandboxClient;

    impl SandboxClient {
        pub fn spawn(
            _entry: &CatalogEntry,
            _sample_rate: f64,
            _state: Option<&[u8]>,
            _is_effect: bool,
        ) -> Result<Self, String> {
            Err(String::from("Out-of-process plugin host is Linux-only"))
        }

        pub fn rt_handle(&self) -> SandboxRtHandle {
            SandboxRtHandle
        }

        pub fn child_exited(&mut self) -> bool {
            false
        }

        pub fn save_state_blob(&mut self, _format: PluginFormat) -> Result<Vec<u8>, String> {
            Err(String::from("sandbox unavailable"))
        }

        pub fn set_param_normalized(&mut self, _param_id: u32, _normalized: f32) -> bool {
            false
        }

        pub fn get_param_normalized(&mut self, _param_id: u32) -> Option<f32> {
            None
        }

        pub fn parameters(&self) -> &[PluginParamInfo] {
            &[]
        }

        pub fn has_editor(&self) -> bool {
            false
        }

        pub fn open_editor(
            &mut self,
            _title: &str,
            _host_x11: Option<crate::engine::plugins::HostX11>,
            _forward_transport: bool,
            _close_binding: crate::engine::plugins::EditorCloseBinding,
        ) -> Result<(), String> {
            Err(String::from("Out-of-process plugin host is Linux-only"))
        }

        pub fn close_editor(&mut self) {}

        pub fn poll_editor(&mut self) -> Result<(bool, bool), String> {
            Err(String::from("sandbox unavailable"))
        }

        pub fn set_editor_transport(&mut self, _forward: bool) {}

        pub fn set_editor_close_binding(
            &mut self,
            _close_binding: crate::engine::plugins::EditorCloseBinding,
        ) {
        }
    }

    #[derive(Clone)]
    pub struct SandboxRtHandle;

    impl SandboxRtHandle {
        pub fn push_note_on(&mut self, _pitch: u8, _velocity: u8, _sample_offset: u32) {}
        pub fn push_note_off(&mut self, _pitch: u8, _sample_offset: u32) {}
        pub fn all_notes_off(&mut self) {}
        pub fn push_param(&mut self, _param_id: u32, _native_value: f64, _sample_offset: u32) {}
        pub fn take_overflow_all_notes_off(&mut self) -> bool {
            false
        }
        pub fn render_instrument(
            &mut self,
            _frames: usize,
            _transport: Option<truce_rack::core::transport::TransportInfo>,
            _out_l: &mut [f32],
            _out_r: &mut [f32],
        ) -> bool {
            false
        }
        pub fn render_effect(
            &mut self,
            _frames: usize,
            _transport: Option<truce_rack::core::transport::TransportInfo>,
            _buf_l: &mut [f32],
            _buf_r: &mut [f32],
        ) -> bool {
            false
        }
    }

    pub fn run_plugin_slot(_socket_path: &std::path::Path) -> Result<(), String> {
        Err(String::from("Out-of-process plugin host is Linux-only"))
    }
}

#[cfg(not(target_os = "linux"))]
pub use stub::{run_plugin_slot, SandboxClient, SandboxRtHandle, MOCK_SILENT_UNIQUE_ID};
