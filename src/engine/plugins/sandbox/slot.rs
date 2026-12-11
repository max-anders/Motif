//! Child-side slot: control socket + DSP thread over `HostedPlugin` (or silent mock).
//! Plugin editors are child-owned X11 windows; this thread pumps `on_idle`.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;

use truce_rack::core::editor::WindowHandle;

use super::fdpass;
use super::protocol::{
    configure_stream, poll_readable, read_message, write_message, ControlReply, ControlRequest,
    EDITOR_IDLE_POLL_MS, MOCK_SILENT_UNIQUE_ID,
};
use super::shm::{
    futex_wait, read_transport, ShmEvent, ShmRegion, EV_ALL_NOTES_OFF, EV_NOTE_OFF, EV_NOTE_ON,
    EV_PARAM, MAX_SHM_EVENTS,
};
use crate::engine::plugins::editor_window::{
    EditorCloseBinding, EditorParentWindow, EditorWindowEvent, HostX11,
};
use crate::engine::plugins::host::{
    load_and_activate_allowing_yabridge, HostedPlugin, MAX_BLOCK_FRAMES,
};

enum SlotPlugin {
    Silent { state: Vec<u8> },
    Hosted(HostedPlugin),
}

struct SlotState {
    plugin: SlotPlugin,
    is_effect: bool,
}

pub fn run_plugin_slot(socket_path: &Path) -> Result<(), String> {
    let stream = UnixStream::connect(socket_path).map_err(|e| {
        format!(
            "connect to Motif slot socket {}: {e}",
            socket_path.display()
        )
    })?;
    configure_stream(&stream)?;
    let fd = fdpass::recv_fd(&stream)?;
    let shm = ShmRegion::from_fd(fd)?;
    shm.header().child_alive.store(1, Ordering::Release);
    run_slot_with_shm(stream, shm)
}

pub fn run_slot_with_shm(mut stream: UnixStream, shm: Arc<ShmRegion>) -> Result<(), String> {
    shm.header().child_alive.store(1, Ordering::Release);
    write_message(&mut stream, &ControlReply::Ready)?;

    let slot: Arc<Mutex<Option<SlotState>>> = Arc::new(Mutex::new(None));
    let shm_dsp = Arc::clone(&shm);
    let slot_dsp = Arc::clone(&slot);
    let dsp = thread::spawn(move || dsp_loop(shm_dsp, slot_dsp));

    let result = control_loop(&mut stream, &slot, &shm);
    shm.header().child_alive.store(0, Ordering::Release);
    shm.wake_child();
    let _ = dsp.join();
    result
}

struct ChildEditor {
    window: EditorParentWindow,
    visible: bool,
    last_size: Option<(u32, u32)>,
    pending_toggle_playback: bool,
}

fn control_loop(
    stream: &mut UnixStream,
    slot: &Arc<Mutex<Option<SlotState>>>,
    shm: &Arc<ShmRegion>,
) -> Result<(), String> {
    let mut editor: Option<ChildEditor> = None;
    loop {
        let wait_ms = if editor.as_ref().is_some_and(|session| session.visible) {
            EDITOR_IDLE_POLL_MS
        } else {
            -1
        };
        let readable = match poll_readable(stream, wait_ms) {
            Ok(ready) => ready,
            Err(error) => {
                if is_disconnect(&error) {
                    return Ok(());
                }
                return Err(error);
            }
        };
        if readable {
            let request: ControlRequest = match read_message(stream) {
                Ok(r) => r,
                Err(error) => {
                    if is_disconnect(&error) {
                        return Ok(());
                    }
                    return Err(error);
                }
            };
            match request {
                ControlRequest::Load {
                    entry,
                    sample_rate,
                    state,
                    is_effect,
                } => {
                    let built = if entry.unique_id == MOCK_SILENT_UNIQUE_ID {
                        Ok(SlotState {
                            plugin: SlotPlugin::Silent {
                                state: state.unwrap_or_else(|| b"MOTIFMOCK".to_vec()),
                            },
                            is_effect,
                        })
                    } else {
                        load_and_activate_allowing_yabridge(&entry, sample_rate, state.as_deref())
                            .map(|plugin| SlotState {
                                plugin: SlotPlugin::Hosted(plugin),
                                is_effect,
                            })
                    };
                    match built {
                        Ok(mut state) => {
                            let params = match &state.plugin {
                                SlotPlugin::Silent { .. } => Vec::new(),
                                SlotPlugin::Hosted(plugin) => plugin.parameters(),
                            };
                            let has_editor = match &mut state.plugin {
                                SlotPlugin::Silent { .. } => false,
                                SlotPlugin::Hosted(plugin) => plugin.has_editor(),
                            };
                            *slot.lock().map_err(|e| e.to_string())? = Some(state);
                            write_message(stream, &ControlReply::Loaded { params, has_editor })?;
                        }
                        Err(message) => {
                            write_message(stream, &ControlReply::Error { message })?;
                        }
                    }
                }
                ControlRequest::GetState { format } => {
                    let guard = slot.lock().map_err(|e| e.to_string())?;
                    let reply = match guard.as_ref() {
                        Some(SlotState {
                            plugin: SlotPlugin::Silent { state },
                            ..
                        }) => ControlReply::State {
                            blob: state.clone(),
                        },
                        Some(SlotState {
                            plugin: SlotPlugin::Hosted(plugin),
                            ..
                        }) => match plugin.save_state_blob(format) {
                            Ok(blob) => ControlReply::State { blob },
                            Err(message) => ControlReply::Error { message },
                        },
                        None => ControlReply::Error {
                            message: String::from("plugin not loaded"),
                        },
                    };
                    write_message(stream, &reply)?;
                }
                ControlRequest::SetState { format, blob } => {
                    let mut guard = slot.lock().map_err(|e| e.to_string())?;
                    let reply = match guard.as_mut() {
                        Some(SlotState {
                            plugin: SlotPlugin::Silent { state },
                            ..
                        }) => {
                            *state = blob;
                            ControlReply::Ok
                        }
                        Some(SlotState {
                            plugin: SlotPlugin::Hosted(plugin),
                            ..
                        }) => {
                            let _ = (format, plugin);
                            ControlReply::Error {
                                message: String::from("SetState on hosted plugin: use Load state"),
                            }
                        }
                        None => ControlReply::Error {
                            message: String::from("plugin not loaded"),
                        },
                    };
                    write_message(stream, &reply)?;
                }
                ControlRequest::GetParams => {
                    let guard = slot.lock().map_err(|e| e.to_string())?;
                    let params = match guard.as_ref() {
                        Some(SlotState {
                            plugin: SlotPlugin::Hosted(plugin),
                            ..
                        }) => plugin.parameters(),
                        _ => Vec::new(),
                    };
                    write_message(stream, &ControlReply::Params { params })?;
                }
                ControlRequest::SetParamNormalized {
                    param_id,
                    normalized,
                } => {
                    let mut guard = slot.lock().map_err(|e| e.to_string())?;
                    let ok = match guard.as_mut() {
                        Some(SlotState {
                            plugin: SlotPlugin::Hosted(plugin),
                            ..
                        }) => plugin.set_param_normalized(param_id, normalized),
                        _ => false,
                    };
                    if ok {
                        write_message(stream, &ControlReply::Ok)?;
                    } else {
                        write_message(
                            stream,
                            &ControlReply::Error {
                                message: String::from("set param failed"),
                            },
                        )?;
                    }
                }
                ControlRequest::GetParamNormalized { param_id } => {
                    let guard = slot.lock().map_err(|e| e.to_string())?;
                    let value = match guard.as_ref() {
                        Some(SlotState {
                            plugin: SlotPlugin::Hosted(plugin),
                            ..
                        }) => plugin.get_param_normalized(param_id),
                        _ => None,
                    };
                    write_message(stream, &ControlReply::ParamNormalized { value })?;
                }
                ControlRequest::OpenEditor {
                    title,
                    screen,
                    transient_for,
                    forward_transport,
                    close_binding,
                } => {
                    match open_child_editor(
                        slot,
                        &mut editor,
                        &title,
                        screen,
                        transient_for,
                        forward_transport,
                        close_binding,
                    ) {
                        Ok(()) => write_message(stream, &ControlReply::Ok)?,
                        Err(message) => {
                            write_message(stream, &ControlReply::Error { message })?;
                        }
                    }
                }
                ControlRequest::CloseEditor => {
                    hide_child_editor(slot, editor.as_mut());
                    write_message(stream, &ControlReply::Ok)?;
                }
                ControlRequest::SetEditorTransport { forward } => {
                    if let Some(session) = editor.as_mut() {
                        session.window.set_forward_transport(forward);
                    }
                    write_message(stream, &ControlReply::Ok)?;
                }
                ControlRequest::SetEditorCloseBinding { close_binding } => {
                    if let Some(session) = editor.as_mut() {
                        let _ = session.window.set_close_binding(close_binding);
                    }
                    write_message(stream, &ControlReply::Ok)?;
                }
                ControlRequest::PollEditor => {
                    let any_open = editor.as_ref().is_some_and(|session| session.visible);
                    let toggle_playback = editor
                        .as_mut()
                        .map(|session| {
                            let flag = session.pending_toggle_playback;
                            session.pending_toggle_playback = false;
                            flag
                        })
                        .unwrap_or(false);
                    write_message(
                        stream,
                        &ControlReply::EditorPoll {
                            any_open,
                            toggle_playback,
                        },
                    )?;
                }
                ControlRequest::Shutdown => {
                    shm.header().child_alive.store(0, Ordering::Release);
                    let _ = write_message(stream, &ControlReply::Ok);
                    return Ok(());
                }
            }
        }
        if let Some(session) = editor.as_mut() {
            if session.visible {
                pump_child_editor(slot, session);
            }
        }
    }
}

fn is_disconnect(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("unexpected eof")
        || lower.contains("failed to fill whole buffer")
        || lower.contains("control socket closed")
}

fn open_child_editor(
    slot: &Arc<Mutex<Option<SlotState>>>,
    editor: &mut Option<ChildEditor>,
    title: &str,
    screen: i32,
    transient_for: Option<u64>,
    forward_transport: bool,
    close_binding: EditorCloseBinding,
) -> Result<(), String> {
    if let Some(session) = editor.as_mut() {
        if session.visible {
            return Ok(());
        }
        session.window.set_forward_transport(forward_transport);
        let _ = session.window.set_close_binding(close_binding);
        {
            let mut guard = slot.lock().map_err(|e| e.to_string())?;
            match guard.as_mut() {
                Some(SlotState {
                    plugin: SlotPlugin::Hosted(plugin),
                    ..
                }) => plugin.show_editor(),
                _ => {
                    return Err(String::from("Plugin has no editor GUI"));
                }
            }
        }
        session.window.show();
        session.visible = true;
        return Ok(());
    }

    {
        let mut guard = slot.lock().map_err(|e| e.to_string())?;
        match guard.as_mut() {
            Some(SlotState {
                plugin: SlotPlugin::Hosted(plugin),
                ..
            }) => {
                if !plugin.has_editor() {
                    return Err(String::from("Plugin has no editor GUI"));
                }
            }
            _ => return Err(String::from("Plugin has no editor GUI")),
        }
    }

    let host = HostX11 {
        screen,
        transient_for,
    };
    let mut window =
        EditorParentWindow::create(title, Some(host), forward_transport, close_binding)?;
    let parent = WindowHandle::X11(window.x11_window_id());
    {
        let mut guard = slot.lock().map_err(|e| e.to_string())?;
        match guard.as_mut() {
            Some(SlotState {
                plugin: SlotPlugin::Hosted(plugin),
                ..
            }) => {
                plugin.open_editor(parent, 1.0)?;
                if let Some((w, h)) = plugin.editor_size() {
                    let _ = window.resize(w, h);
                }
                window.set_leak_on_drop(plugin.editor_teardown_leaks_window());
            }
            _ => return Err(String::from("Plugin has no editor GUI")),
        }
    }
    *editor = Some(ChildEditor {
        window,
        visible: true,
        last_size: None,
        pending_toggle_playback: false,
    });
    Ok(())
}

fn hide_child_editor(slot: &Arc<Mutex<Option<SlotState>>>, editor: Option<&mut ChildEditor>) {
    let Some(session) = editor else {
        return;
    };
    if !session.visible {
        return;
    }
    if let Ok(mut guard) = slot.lock() {
        if let Some(SlotState {
            plugin: SlotPlugin::Hosted(plugin),
            ..
        }) = guard.as_mut()
        {
            plugin.hide_editor();
        }
    }
    session.window.hide();
    session.visible = false;
}

fn pump_child_editor(slot: &Arc<Mutex<Option<SlotState>>>, session: &mut ChildEditor) {
    let events = match session.window.poll_events() {
        Ok(events) => events,
        Err(_) => {
            hide_child_editor(slot, Some(session));
            return;
        }
    };
    for event in events {
        match event {
            EditorWindowEvent::CloseRequested => {
                hide_child_editor(slot, Some(session));
                return;
            }
            EditorWindowEvent::TogglePlayback => session.pending_toggle_playback = true,
            EditorWindowEvent::Resized { width, height } => {
                if session.last_size == Some((width, height)) {
                    continue;
                }
                session.last_size = Some((width, height));
                if let Ok(mut guard) = slot.try_lock() {
                    if let Some(SlotState {
                        plugin: SlotPlugin::Hosted(plugin),
                        ..
                    }) = guard.as_mut()
                    {
                        if plugin.editor_is_resizable() {
                            let _ = plugin.editor_set_size(width, height);
                        }
                    }
                }
            }
        }
    }
    if let Ok(mut guard) = slot.try_lock() {
        if let Some(SlotState {
            plugin: SlotPlugin::Hosted(plugin),
            ..
        }) = guard.as_mut()
        {
            plugin.editor_on_idle();
        }
    }
}

fn dsp_loop(shm: Arc<ShmRegion>, slot: Arc<Mutex<Option<SlotState>>>) {
    let mut last_request = 0u64;
    let mut events = Vec::with_capacity(MAX_SHM_EVENTS);
    let mut in_l = vec![0.0f32; MAX_BLOCK_FRAMES];
    let mut in_r = vec![0.0f32; MAX_BLOCK_FRAMES];
    let mut out_l = vec![0.0f32; MAX_BLOCK_FRAMES];
    let mut out_r = vec![0.0f32; MAX_BLOCK_FRAMES];
    let mut touches = Vec::new();

    loop {
        let header = shm.header();
        if header.child_alive.load(Ordering::Acquire) == 0 {
            break;
        }
        let request = header.request_seq.load(Ordering::Acquire);
        if request <= last_request {
            let expected = header.wake_word.load(Ordering::Acquire);
            if header.request_seq.load(Ordering::Acquire) <= last_request {
                futex_wait(&header.wake_word, expected);
            }
            continue;
        }
        let s1 = header.seqlock.load(Ordering::Acquire);
        if s1 % 2 != 0 {
            continue;
        }
        let frames = header.frames as usize;
        let is_effect_hint = header.is_effect != 0;
        let force_ano = header.force_all_notes_off != 0;
        let event_count = header.event_count as usize;
        let transport = read_transport(header);
        shm.read_events(event_count, &mut events);
        shm.read_inputs(frames, &mut in_l, &mut in_r);
        let s2 = header.seqlock.load(Ordering::Acquire);
        if s1 != s2 {
            continue;
        }

        out_l[..frames.min(MAX_BLOCK_FRAMES)].fill(0.0);
        out_r[..frames.min(MAX_BLOCK_FRAMES)].fill(0.0);

        if let Ok(mut guard) = slot.try_lock() {
            if let Some(state) = guard.as_mut() {
                let is_effect = state.is_effect || is_effect_hint;
                apply_and_process(
                    state,
                    is_effect,
                    frames,
                    transport,
                    force_ano,
                    &events,
                    &in_l,
                    &in_r,
                    &mut out_l,
                    &mut out_r,
                    &mut touches,
                );
            }
        }

        header.out_seqlock.fetch_add(1, Ordering::Relaxed);
        shm.write_outputs(frames, &out_l, &out_r);
        header.out_seqlock.fetch_add(1, Ordering::Release);
        header.complete_seq.store(request, Ordering::Release);
        last_request = request;
    }
}

fn apply_and_process(
    state: &mut SlotState,
    is_effect: bool,
    frames: usize,
    transport: Option<truce_rack::core::transport::TransportInfo>,
    force_ano: bool,
    events: &[ShmEvent],
    in_l: &[f32],
    in_r: &[f32],
    out_l: &mut [f32],
    out_r: &mut [f32],
    touches: &mut Vec<u32>,
) {
    match &mut state.plugin {
        SlotPlugin::Silent { .. } => {
            if is_effect {
                let n = frames.min(out_l.len()).min(in_l.len());
                out_l[..n].copy_from_slice(&in_l[..n]);
                out_r[..n].copy_from_slice(&in_r[..n]);
            }
        }
        SlotPlugin::Hosted(plugin) => {
            if force_ano {
                plugin.all_notes_off();
            } else {
                for event in events {
                    match event.kind {
                        EV_NOTE_ON => {
                            plugin.push_note_on(event.pitch, event.velocity, event.sample_offset)
                        }
                        EV_NOTE_OFF => plugin.push_note_off(event.pitch, event.sample_offset),
                        EV_PARAM => plugin.push_param(
                            event.param_id,
                            event.native_value,
                            event.sample_offset,
                        ),
                        EV_ALL_NOTES_OFF => plugin.all_notes_off(),
                        _ => {}
                    }
                }
            }
            if is_effect {
                let n = frames.min(out_l.len()).min(in_l.len());
                out_l[..n].copy_from_slice(&in_l[..n]);
                out_r[..n].copy_from_slice(&in_r[..n]);
                plugin.process_effect(frames, transport, out_l, out_r, touches);
            } else {
                plugin.process_block(frames, transport, out_l, out_r, touches);
            }
        }
    }
}
