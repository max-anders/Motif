//! Length-prefixed JSON control messages (UI thread). Not used on the audio callback.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::engine::plugins::editor_window::EditorCloseBinding;
use crate::engine::plugins::{CatalogEntry, PluginParamInfo};
use crate::model::PluginFormat;

/// Catalog `unique_id` that loads a silent mock in the child (CI; no Wine).
pub const MOCK_SILENT_UNIQUE_ID: &str = "__motif_mock_silent__";

const MAX_CONTROL_BYTES: u32 = 16 * 1024 * 1024;
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
/// Wine/yabridge GUI create can exceed the ordinary control timeout.
pub const EDITOR_CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// Child idle pump interval while a plugin editor is mapped.
pub const EDITOR_IDLE_POLL_MS: i32 = 16;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlRequest {
    Load {
        entry: CatalogEntry,
        sample_rate: f64,
        #[serde(default, with = "b64_opt")]
        state: Option<Vec<u8>>,
        is_effect: bool,
    },
    GetState {
        format: PluginFormat,
    },
    SetState {
        format: PluginFormat,
        #[serde(with = "b64_vec")]
        blob: Vec<u8>,
    },
    GetParams,
    SetParamNormalized {
        param_id: u32,
        normalized: f32,
    },
    GetParamNormalized {
        param_id: u32,
    },
    OpenEditor {
        title: String,
        screen: i32,
        #[serde(default)]
        transient_for: Option<u64>,
        forward_transport: bool,
        close_binding: EditorCloseBinding,
    },
    CloseEditor,
    SetEditorTransport {
        forward: bool,
    },
    SetEditorCloseBinding {
        close_binding: EditorCloseBinding,
    },
    PollEditor,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlReply {
    Ready,
    Loaded {
        params: Vec<PluginParamInfo>,
        has_editor: bool,
    },
    State {
        #[serde(with = "b64_vec")]
        blob: Vec<u8>,
    },
    Params {
        params: Vec<PluginParamInfo>,
    },
    ParamNormalized {
        value: Option<f32>,
    },
    EditorPoll {
        any_open: bool,
        toggle_playback: bool,
    },
    Ok,
    Error {
        message: String,
    },
}

mod b64_vec {
    use base64::Engine as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &Vec<u8>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        base64::engine::general_purpose::STANDARD
            .decode(text.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

mod b64_opt {
    use base64::Engine as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        value: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => {
                serializer.serialize_some(&base64::engine::general_purpose::STANDARD.encode(bytes))
            }
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        let opt = Option::<String>::deserialize(deserializer)?;
        match opt {
            None => Ok(None),
            Some(text) if text.is_empty() => Ok(None),
            Some(text) => base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map(Some)
                .map_err(serde::de::Error::custom),
        }
    }
}

pub fn configure_stream(stream: &UnixStream) -> Result<(), String> {
    stream
        .set_read_timeout(Some(CONTROL_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(CONTROL_TIMEOUT))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn write_message<T: Serialize>(stream: &mut UnixStream, value: &T) -> Result<(), String> {
    let json = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    if json.len() > MAX_CONTROL_BYTES as usize {
        return Err(String::from("control message too large"));
    }
    let len = (json.len() as u32).to_le_bytes();
    stream.write_all(&len).map_err(|e| e.to_string())?;
    stream.write_all(&json).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())
}

pub fn read_message<T: for<'de> Deserialize<'de>>(stream: &mut UnixStream) -> Result<T, String> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).map_err(|e| e.to_string())?;
    let len = u32::from_le_bytes(len_buf);
    if len == 0 || len > MAX_CONTROL_BYTES {
        return Err(format!("invalid control length {len}"));
    }
    let mut json = vec![0u8; len as usize];
    stream.read_exact(&mut json).map_err(|e| e.to_string())?;
    serde_json::from_slice(&json).map_err(|e| e.to_string())
}

/// Wait until `stream` is readable, or `timeout_ms` elapses (`-1` = forever).
/// `Ok(true)` means a control message should be read.
pub fn poll_readable(stream: &UnixStream, timeout_ms: i32) -> Result<bool, String> {
    let mut pfd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let n = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if n < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(err.to_string());
    }
    if n == 0 {
        return Ok(false);
    }
    let hangup = (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0;
    let readable = (pfd.revents & libc::POLLIN) != 0;
    if hangup && !readable {
        return Err(String::from("control socket closed"));
    }
    Ok(readable)
}

pub fn apply_timeout(stream: &UnixStream, timeout: Duration) -> Result<(), String> {
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::plugins::EntryCategory;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    fn sample_entry() -> CatalogEntry {
        CatalogEntry {
            name: "Mock".into(),
            vendor: "Motif".into(),
            unique_id: MOCK_SILENT_UNIQUE_ID.into(),
            format: PluginFormat::Clap,
            path: PathBuf::from("/tmp/none"),
            accepts_midi: true,
            has_editor: false,
            category: EntryCategory::Instrument,
            version: 0,
            needs_sandbox: true,
        }
    }

    #[test]
    fn control_json_round_trip_on_socket_pair() {
        let (mut a, mut b) = UnixStream::pair().expect("pair");
        configure_stream(&mut a).unwrap();
        configure_stream(&mut b).unwrap();
        let req = ControlRequest::Load {
            entry: sample_entry(),
            sample_rate: 48_000.0,
            state: Some(b"RKST-test".to_vec()),
            is_effect: false,
        };
        write_message(&mut a, &req).unwrap();
        let got: ControlRequest = read_message(&mut b).unwrap();
        assert_eq!(got, req);

        write_message(
            &mut b,
            &ControlReply::State {
                blob: b"saved-blob".to_vec(),
            },
        )
        .unwrap();
        let reply: ControlReply = read_message(&mut a).unwrap();
        assert_eq!(
            reply,
            ControlReply::State {
                blob: b"saved-blob".to_vec()
            }
        );
    }

    #[test]
    fn editor_control_json_round_trip() {
        let (mut a, mut b) = UnixStream::pair().expect("pair");
        configure_stream(&mut a).unwrap();
        configure_stream(&mut b).unwrap();
        let req = ControlRequest::OpenEditor {
            title: "Serum".into(),
            screen: 0,
            transient_for: Some(0x1234),
            forward_transport: true,
            close_binding: EditorCloseBinding::default(),
        };
        write_message(&mut a, &req).unwrap();
        let got: ControlRequest = read_message(&mut b).unwrap();
        assert_eq!(got, req);

        write_message(
            &mut b,
            &ControlReply::EditorPoll {
                any_open: true,
                toggle_playback: true,
            },
        )
        .unwrap();
        let reply: ControlReply = read_message(&mut a).unwrap();
        assert_eq!(
            reply,
            ControlReply::EditorPoll {
                any_open: true,
                toggle_playback: true,
            }
        );

        write_message(&mut a, &ControlRequest::CloseEditor).unwrap();
        let close: ControlRequest = read_message(&mut b).unwrap();
        assert_eq!(close, ControlRequest::CloseEditor);

        write_message(&mut a, &ControlRequest::PollEditor).unwrap();
        let poll: ControlRequest = read_message(&mut b).unwrap();
        assert_eq!(poll, ControlRequest::PollEditor);
    }
}
