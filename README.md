# Motif

Early Linux-native DAW prototype in Rust: playlist, piano roll, patterns, mixer, soft-synth piano, and CLAP/VST3 instruments over a real audio engine.

Motif is for people who want a music-making tool that can be reshaped instead of treated like a closed box. The long-term goal is a fast, hackable workflow for composing loops, arranging sections, editing MIDI, trying instruments, and turning musical ideas into structure without fighting the tool.

It takes inspiration from FL Studio and other DAWs, but it is not trying to become a feature-for-feature clone. The focus is the creative loop: create clips quickly, edit notes directly, experiment with patterns and variations, hear everything through real instruments, and keep the architecture open enough that contributors can help shape the workflow.

## Why Motif

- **Built for Linux first:** developed and tested on Linux instead of treating it as an afterthought.
- **Rust + egui codebase:** a native desktop app with a small, inspectable stack for people who want to understand or modify the tool.
- **Playlist and piano roll together:** arrangement editing and MIDI editing are both first-class, with matching shortcuts and gestures.
- **Plugin-friendly direction:** CLAP/VST3 instruments, plugin scanning, plugin state, and native editor windows are already part of the prototype.
- **Workflow experimentation:** patterns, clip variations, linked clips, linked pattern blocks, and bake-to-playlist are all aimed at faster sketch-to-arrangement iteration.
- **Public early:** the project is visible while the foundations are still forming, so useful feedback can influence the shape of the app.

If you found this through a comment thread or a social post: welcome. The project is early, rough, and changing quickly, but the core loop already runs. Curious users, Linux audio people, Rust/egui hackers, plugin-hosting tinkerers, and musicians with workflow opinions are all welcome to look around.

## What Kind of Help Fits Right Now

- Help prioritize what matters next for a fast music-making workflow, especially around playlist, piano roll, patterns, mixer, and plugin UX.
- Help build the project if you are comfortable with Rust, egui, audio, MIDI, Linux desktop apps, plugin hosting, or DAW-style editing tools.
- Try it on Linux and report where setup, audio, plugins, or editing break.
- Open focused issues for sharp edges, crashes, confusing controls, or README gaps.
- Send focused pull requests on this repo. For a larger change, open an issue first so we can work on it together.

## Status

**Early but usable sketchpad** (2026-12-10): playlist + piano roll editing with undo/redo, transport, cpal playback (built-in piano, CLAP/VST3 including yabridge via `motif-plugin-host`, and imported audio sample clips), bottom mixer dock, plugin manager + editor windows (Linux X11/XWayland; yabridge editors float from the helper process), multi-project `.motif` save/open with recent list + recovery autosave, and Settings for shortcuts, themes, plugins, editing, and project prefs. Not a full DAW.

| Area | State |
|---|---|
| Playlist (tracks / MIDI + audio clips) | Working (side-by-side track headers + ruler, like piano roll; Alt+Wheel lane zoom) |
| Pattern strip + rack + row editor (section MIDI overrides) | Working (pattern band pinned under the track list, drag to resize; rack inline step grid + Melody button; melody row editor) |
| Per-track instruments (piano / CLAP / VST3) | Working (native in-process; yabridge in `motif-plugin-host`) |
| Plugin manager (scan / cache) | Working (`plugin_cache.json`; yabridge dirs listed via `motif-plugin-host`) |
| Plugin editor GUI | Working on Linux (X11 / XWayland); yabridge editors are child-owned windows; not Wayland-native |
| Piano roll (notes + key audition + copy/paste) | Working (clip strip above the keys moves and resizes the open clip) |
| MIDI clip variations (save-and-swap takes) | Working (piano-roll panel + playlist clip menu) |
| Linked MIDI clips (shared takes across placements) | Working (link badge on clip; opt-in; sync on edit) |
| Linked pattern blocks (shared row content) | Working (same link badge on strip blocks; sync on edit) |
| Mixer (bottom dock, gain / pan / M/S / meters) | Working (resizable; height in `settings.json`) |
| Undo / redo (clips + notes) | Working (depth in Settings → Editing) |
| Transport + loop + BPM + metronome | Working (includes live CPU / buffer / xrun strip) |
| Performance view | Working (CPU graph + per-track DSP; Ctrl/Cmd+Shift+P) |
| Soft piano + plugin mix (`cpal`) | Working (UI continues if device open fails) |
| Project save/load | Working (`.motif` files; recent projects; recovery autosave) |
| Settings (shortcuts + themes + plugins + editing + project) | Working (`settings.json` in CWD) |
| VST2 / export | Not started |
| Platform support | **Linux** (developed & tested); Windows/macOS untested |

The repository is public from the first commit so progress is visible early - not a closed preview opened up later.

## Screenshots and demo

https://github.com/user-attachments/assets/cc85e1b0-d9e0-4d71-9dbf-ff8df9452a8f

<img width="2536" height="1369" alt="Piano roll" src="https://github.com/user-attachments/assets/0e31860c-b40c-4a1f-a43d-fff56b7b61ba" />

<img width="2536" height="1369" alt="Plugins" src="https://github.com/user-attachments/assets/350214f8-024e-4b54-b0e6-8afc9be37145" />

## Support

Star/watch the repo, open issues, or help build on [GitHub](https://github.com/max-anders/Motif).

**[Support Motif development on Ko-fi](https://ko-fi.com/maxanders)** - tips help fund focused dev time on the app.

## Source and licensing

This is an experimental DAW project I am building because existing DAWs do not let me customize the workflow I want, especially the piano roll, pattern flow, plugin workflow, and the path from loop sketch to arrangement. The test is whether Motif becomes the fastest place for me to turn musical ideas into structured tracks.

The repository is **public while the project is in active development**. You can watch it evolve, report bugs, share ideas, and send pull requests here. **Long-term licensing, distribution, and commercialization have not been decided yet.**

Early versions are rough. I iterate quickly in public; not every path is reviewed to production standards. Direction is founder-led, not a public milestone board, and not every feature request will land.

**Using the code today:** There is no license yet, so this is not a fork-and-ship-your-own-Motif project. Clone it, run it, open issues, and send pull requests on **this** repository. Publishing or redistributing Motif as your own product still needs permission until a license is announced.

**Feedback and contributions:** Bug reports, ideas, and focused PRs on this repo are welcome. I still decide what lands. For a larger slice, open an issue first so we can work on it together.

## License

No license selected yet. Copyright (c) 2026. All rights reserved until stated otherwise here.

When a license is chosen, this section and a `LICENSE` file will be updated.

## Platform support

**Linux only for now** - developed and daily-tested on Arch (Wayland/X11). There is no Windows or macOS build in CI and no maintainer testing on those platforms yet.

The stack (egui, cpal, truce-rack) is cross-platform in principle, so ports may work with extra setup, but **non-Linux use is best-effort**. Bug reports and patches for other OSes are welcome; they are not the current focus.

## Who should try this?

**Good fit:** you are on Linux, comfortable with `cargo run`, and OK reporting rough edges (setup, audio, plugins, or editing).

**Not yet:** you want a stable daily DAW or a one-click installer. Expect bugs, missing features, and manual setup (see **Setup** and **Plugins** below).

**Easiest path:** skim the screenshots or watch the demo above before cloning.

If something breaks after you build, open a GitHub issue with your distro, audio stack (PipeWire / ALSA), and what you were doing.

## Setup

Install Rust if needed:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

Linux needs egui native deps (Wayland/X11 + OpenGL or wgpu stack) and audio (ALSA/PipeWire). Motif also links **libX11** (plugin editor windows) and **libdbus** (realtime audio via rtkit). On Arch:

```bash
sudo pacman -S --needed base-devel pkgconf openssl libxkbcommon wayland alsa-lib libx11 dbus
```

## Run

```bash
cd motif
cargo build --bins
cargo run
```

`cargo build --bins` builds both `motif` and `motif-plugin-host` side by side. Rescan uses the helper (next to the Motif binary, or `MOTIF_PLUGIN_HOST`) so yabridge scan cannot abort the app. `cargo run` alone only builds `motif`.

Release build (snappier UI):

```bash
cargo run --release
```

Linux launcher install (build release, copy `motif` and `motif-plugin-host` side by side to `~/.local/opt/motif`, write a `.desktop` entry). The desktop file sets `Path=` to the repo so `settings.json` and `plugin_cache.json` stay in the project tree:

```bash
./scripts/ship-linux.sh
# optional: --restart after install; optional project file .ship-linux (see script --help)
```

Symlink for a global command: `ln -sf "$(pwd)/scripts/ship-linux.sh" ~/bin/ship-motif`

## Controls

### Playlist (default view)

- **Left-click empty lane** - create a MIDI clip (4 beats)
- **Ctrl/Cmd + drag empty lane** - marquee multi-select
- **Left-click clip** - select clip
- **Double-click clip** - open piano roll for that clip (zoomed out to fit the clip)
- **MIDI clip `...` / take badge (top-right of clip)** - open variation menu (switch take, New empty, New from current); label shows active take name when more than one exists
- **MIDI clip link badge (top-left, `o` / `L`)** - click to enter link mode or unlink (make unique); further duplicates of a linked clip stay in the same group and share all takes + active take; right-click the badge to join another link group
- **Audio clips** - do not open piano roll (arrangement-only clips)
- **Ctrl/Cmd + left-click clip** - toggle multi-select
- **Drag clip body** - move selected clip(s) on timeline (overlapping clips shorten or are replaced on release)
- **Shift + drag clip body** - duplicate selection, then move the copies
- **Drag clip edges** - resize clip length (stops at neighboring clips)
- **Delete / Backspace** - remove selected clip(s)
- **Ctrl/Cmd+C** - copy selected clip(s)
- **Ctrl/Cmd+X** - cut selected clip(s)
- **Ctrl/Cmd+V** - paste clips at the playhead (same tracks)
- **Ctrl/Cmd+D** - duplicate selected clip(s) to the right by selection length (remappable)
- **Ctrl/Cmd+G** - merge adjacent selected clip(s) on the same track (remappable)
- **Ctrl/Cmd+Z** - undo last clip/note edit (remappable)
- **Ctrl/Cmd+Shift+Z** - redo (remappable)
- **Add track** - menu: Built-in Piano or a scanned CLAP/VST3 instrument. The **+** under the last track lane does the same thing (it stays with the track list, above the pattern band)
- **Ctrl/Cmd+W** - open add browser on Instruments (new track; remappable)
- **Ctrl/Cmd+F** - open add browser on FX (remappable)
- **Ctrl/Cmd+B** - open add browser on Samples (remappable)
- **Import sample...** - import an audio clip (`wav/mp3/flac/ogg/m4a/aac`) onto the selected track at the playhead (same Samples tab as Ctrl/Cmd+B)
- **M / S** on track header (or right-click **Mute** / **Solo**) - mute or solo a track; when any track is soloed, only soloed tracks play; otherwise muted tracks are silent
- **Shift+S** - exclusive solo the selected track (clears other solos; press again to clear; remappable). Same with **Shift+click S** on a track header / mixer strip, or right-click **Solo exclusive**
- **Shift+M** - exclusive mute the selected track (clears solos and other mutes; only this track silent; press again to clear; remappable). Same with **Shift+click M** or right-click **Mute exclusive**
- **Right-click track header → Duplicate track** - copy the track (clips, notes, FX, automation, plugin state) directly below; the duplicate is selected and undoable (Ctrl/Cmd+Z)
- **Right-click track header → Rename track...** or **double-click the track name** on the header - rename the track (undoable with Ctrl/Cmd+Z)
- **F2** - rename the selected track (remappable; same dialog as the header menu)
- **Inspector** (optional right panel) - edit the selected track name in the Name field
- **Right-click track header → Delete track** - remove the track and its clips (last track cannot be deleted; Ctrl/Cmd+Z restores a deleted track)
- **X** (while pointer is over a track header) - delete that track (remappable; same rules as context-menu delete)
- **Right-click track header** - open/close plugin editor (plugin tracks) or change instrument (searchable list)
- **Ctrl/Cmd+Shift+E** - open/close plugin editor for the selected track (remappable)
- **Shift+Q** - close a focused plugin editor window (remappable; default)
- **Left-click / drag ruler** - move playhead (snapped to 1/16)
- **Shift + left-click**, **Shift + right-click empty timeline**, or **Shift + right-click drag** on the timeline - move playhead
- **Right-click clip** - delete clip
- **M button (bottom-right on clip)** - mute/unmute this clip only (track M/S still apply)
- **Wheel** - scroll the track list, or the pattern lanes when the pointer is over that band; **Shift+Wheel** - horizontal scroll (shared by both); **Ctrl/Cmd+Wheel** - zoom time (zoom-out floor fits the whole arrangement in view); **Alt+Wheel** - zoom track lane height (over the track list or the ruler)
- **Scrollbars** - always-visible solid bars (drag to scroll). The horizontal bars on the track list and the pattern band stay locked together
- Track headers are a fixed left column beside the timeline (not an overlay). The beat ruler is a fixed top strip. Drag the bar between the track list and the pattern lanes to resize the pattern band (the height is remembered in `settings.json`)

### Piano roll (clip editor)

- **Back to playlist** or **Escape** - return to arrangement
- **Variations panel** (right column; dismiss with **x**, reopen via **Variations** on the ruler) - list takes for this MIDI clip; click to activate; **New** (empty take), **From current** (clone active notes), rename / delete active
- **Open from playlist** - horizontal zoom starts at the zoom-out floor (whole clip in view); wheel zoom afterward as usual
- **Clip strip** (above the keys and the beat ruler) - this track's clips on their own timeline. The open clip is highlighted. Drag its body to move it; drag either edge to resize it (same as the playlist, one undo step). Lengthening while the note grid is zoomed out to fit keeps the new bars in view. Click another MIDI clip on the strip to open it. **Wheel** scrolls the strip; **Ctrl/Cmd+Wheel** zooms it. Creating clips stays on the playlist
- **Left-click empty grid** - add a note (1 beat, snapped to 1/16; rejected if it would overlap another note on the same pitch)
- **Left-click note** - select note
- **Ctrl/Cmd+A** - select all notes in the clip (remappable)
- **Shift+Up / Shift+Down** - move selected note(s) up/down one semitone (remappable; blocked/clamped if same-pitch overlap)
- **Ctrl/Cmd+Up / Down** - move selected note(s) up/down one octave (remappable)
- **Ctrl/Cmd + drag empty grid** - marquee multi-select
- **Drag note body** - move selected note(s) (pitch/start; overlapping same-pitch notes shorten or are replaced on release; adjacent OK; cannot leave the clip)
- **Alt + drag note body or resize** - free horizontal placement (no 1/16 snap)
- **Shift + drag note body** - duplicate selection, then move the copies
- **Drag left/right edge** - resize selected note(s) (same delta; stops at same-pitch neighbors and clip end)
- **Press / drag piano keys** - audition pitches (active track instrument)
- **Left-click / drag ruler** - move playhead (mapped to arrangement time)
- **Shift + left-click**, **Shift + right-click empty grid**, or **Shift + right-click drag** on the grid - move playhead
- **Right-click note** - delete note
- **Right-click drag on grid** - erase notes along the pointer path (one undo step)
- **Delete / Backspace** - remove selected note(s)
- **Ctrl/Cmd+C** - copy selected note(s)
- **Ctrl/Cmd+X** - cut selected note(s)
- **Ctrl/Cmd+V** - paste notes into the open clip at the playhead (works across clips; with all notes selected, replaces the clip contents from beat 0)
- **Ctrl/Cmd+D** - duplicate selected note(s) to the right by selection length (remappable)
- **Ctrl/Cmd+Z** - undo last clip/note edit (remappable)
- **Ctrl/Cmd+Shift+Z** - redo (remappable)
- **Right-click note** - delete note
- **Wheel** - scroll vertical; **Shift+Wheel** - horizontal; **Ctrl/Cmd+Wheel** - zoom time; **Alt+Wheel** - zoom keys
- **Scrollbars** - always-visible solid bars (drag to scroll)
- Piano keys stay pinned on the left while the grid scrolls horizontally (vertical scroll stays synced); the beat ruler stays pinned to the top

### Pattern strip, rack, and row editor (section MIDI overrides)

The pattern band is pinned to the bottom of the playlist for drafting section-scoped MIDI overrides (verse/chorus variations) without touching playlist clips. It has its own vertical scroll; time zoom, the ruler, and the playhead stay shared with the track list. Extra lanes scroll inside the band instead of growing it. The top lane wins when two blocks claim the same track over the same time.

- **Playlist / Patterns row** (between track lanes and pattern strip) - toggle playback priority: **Patterns** (default) replaces playlist MIDI where pattern rows have notes; **Playlist** plays arrangement clips and treats unlocked pattern rows as draft until bake, lock, or block solo. Persisted in the `.motif` project.
- **Click a lane header** - select that pattern lane (accent outline)
- **Double-click lane name** or **right-click header -> Rename** - rename the lane
- **Right-click lane header** - duplicate or delete the lane (cannot delete the last lane)
- **+ row below lanes** - add another pattern lane
- **Left-click empty strip** - create a pattern block (4 beats)
- **Drag empty strip** - marquee multi-select blocks
- **Drag block body** - move selected block(s); **Shift + drag** - duplicate selection, then move the copies
- **Drag block edges** - resize block length
- **Solo button on a block** - solo it (only this block's rows play; ignores playlist MIDI and other patterns) while playing
- **Lock button (k, top-right on block)** - play this block in the song even when the row is set to **Playlist** priority (keep drums/patterns in the strip without baking to arranger clips)
- **Mute button (M, bottom-left on block)** - silence this pattern block without deleting it (independent of lock / global priority)
- **Pattern block link badge (top-left, `o` / `L`)** - same as MIDI clips: link mode so further duplicates share all track rows (notes + step/melody mode); unlink makes unique; right-click joins another pattern link group. Geometry / name / solo stay per placement
- **Delete / Backspace, Ctrl/Cmd+C/X/V/D** - same clip chords as the playlist, applied to the selected block(s)
- **Double-click a block** - open the **pattern rack** for it
- **Rack: inline step grid** - click or drag across cells to toggle 1/16 steps on each row (playhead highlights the active step while playing). Empty rows are **off** (playlist MIDI unchanged); rows with notes are **active** (or **muted** when a higher lane wins that track)
- **Rack: Melody** - open the slim piano-roll editor for that row (melodic drafting, full playlist-piano-roll-parity gestures)
- **Melody editor: Steps** - return to the rack with inline steps for that row
- **Melody editor** - create / move / resize / delete / duplicate / marquee / Ctrl/Cmd+A / copy-paste / Ctrl/Cmd+Z undo on a slim piano roll scoped to the block length
- **< Rack** button or **Escape** - back to the rack from melody; **Escape** from the rack goes back to the playlist
- Deleting a playlist track drops that track's row from every pattern block
- **Bake to playlist** - commits pattern MIDI inside the block window (replace overlapping playlist MIDI), then removes the pattern block

### Transport

- **Play / Pause** - play arrangement notes through each track's instrument (playhead loops). Pause returns the playhead to where playback started (triangle mark on the ruler). **Shift+Space** / Shift+click Pause leaves the playhead in place
- **Stop** - stop, silence, and return to start
- **Metronome** - checkbox in the transport bar; quarter-note clicks at project BPM while playing (downbeat accent on beat 1). Default **on**; persisted in `settings.json`. No clicks when stopped or during piano-key audition alone.
- **Space** - play/pause (factory default; remappable)
- **Shift+Space** - pause in place / play (factory default; remappable)
- **L** - toggle loop / cycle playback on the loop region (remappable)
- **File** menu - New / Open... / Open Recent / Projects... / Save / Save As...
- **Ctrl/Cmd+N** - new project (remappable)
- **Ctrl/Cmd+O** - open `.motif` via native file dialog (remappable)
- **Ctrl/Cmd+S** - save (or Save As when untitled; includes per-track CLAP/VST3 state; remappable)
- **Ctrl/Cmd+Alt+S** - Save As... (remappable)
- **Projects...** - in-app Recent Projects loader
- Window title and toolbar show the project name with `*` when unsaved
- **Perf** toolbar / **Ctrl/Cmd+Shift+P** - Performance view (CPU graph, per-track DSP ms, xruns / lock skips; remappable)
- **Mixer** toolbar / **M** - toggle the bottom mixer panel on playlist / piano roll (drag the top edge to resize; snaps to half / full; remappable)
- **Devices** toolbar / **D** - toggle the right device strip (vertical patch: instrument + FX; M/L/*/Det strip buttons; remappable)
- Transport strip also shows live **CPU % / buffer / latency / xruns / locks**
- **Settings** - themes, shortcut remapping (multiple keys per action, conflict Override), Plugin Manager (Rescan / extra paths), Editing (undo depth), Project (autosave recovery interval, recent list); saved to `settings.json` + `plugin_cache.json`
- **Escape** - leave piano roll, devices full view, Performance, or Settings (factory default; remappable)

### Projects (`.motif`)

- Projects are JSON with a small versioned envelope, saved as `*.motif` (default folder: `~/.local/share/motif/projects` on Linux).
- Legacy bare `project.json` in the working directory still opens on startup if present.
- **Auto-save** writes a crash-recovery backup on an interval (default 3 minutes; Settings → Project). It never overwrites your saved file. On next launch Motif offers Restore or Discard.
- `settings.json` and `plugin_cache.json` stay in the working directory (app prefs / plugin scan cache, not project data).

## Plugins (CLAP / VST3)

Motif hosts **CLAP** and **VST3** instruments in-process via [truce-rack](https://crates.io/crates/truce-rack). **VST2 is not supported.**

- Open **Settings → Plugin Manager → Rescan** to refresh the instrument list from standard OS plugin directories (plus any extra paths you add).
- **Add track** or right-click a track header to pick Built-in Piano or a scanned instrument.
- **Right-click a plugin track header → Open plugin editor** to show the instrument GUI. Editors are X11-only; Motif forces the **X11** winit backend on Linux (XWayland under Hyprland) so host + editor share one stack. Native Wayland Motif + XWayland plugin windows often float but ignore clicks. Override with `MOTIF_UNIX_BACKEND=wayland` if you need a Wayland Motif window. The editor is a dialog (`WM_CLASS` = `MotifPluginEditor`) so Hyprland should float it. Close via the window chrome or the same menu.
- **Vital Linux GUI (NVIDIA EGL):** **1.6.4** abort()s the host when you open the editor; Motif warns first (skipped for **1.6.0**, which is the known-good Linux GUI). Audio still works. **Preferred fix:** install **Vital 1.6.0** from [vital.audio](https://vital.audio) (Linux zip on Arch), copy `lib/clap/Vital.clap` to `~/.clap/` and `lib/vst3/Vital.vst3` to `~/.vst3/` (replace the old bundles; do not nest `Vital.vst3` inside itself), then **Settings -> Plugin Manager -> Rescan**. Existing tracks keep the same plugin id and load whatever files are on disk. Optional last resort (all plugin GUIs, EGL is process-wide): `MOTIF_PLUGIN_GL=software cargo run`. Motif's own window uses wgpu (Vulkan) either way.
- Good Linux smoke targets: native **Vital 1.6.0** (GUI) or **Surge XT** (CLAP/VST3).
- **Serum / yabridge on Linux:** Rescan lists yabridge CLAP/VST3 from `~/.vst3/yabridge`, `~/.clap/yabridge`, and any extra yabridge paths you add. Serum / Serum 2 should appear under **Cached instruments**; Serum 2 FX stays an effect. Scan, load, audio, and the editor GUI all run in a helper process (`motif-plugin-host`) so a Wine/bridge abort cannot kill Motif. Wine + [yabridge](https://github.com/robbert-vdh/yabridge) must already be installed and working (`yabridgectl sync`); Motif does not bundle them. Native Linux plugins (Vital, Surge XT) stay in-process. The yabridge editor is a separate floating X11 window (not embedded into Motif). Open/Close from the track header, the open-editors strip, Space -> Motif transport, and the close chord work the same as native editors. The helper sets `WINEDEBUG=fixme-all` unless you already exported `WINEDEBUG` (override if you need Wine traces).

## Architecture

```text
UI (egui)
  -> Project model (tracks + instruments, clips, notes, tempo, loop)
  -> PlaylistUi / PianoRollUi (shared timeline navigation)
  -> DawEngine trait
       -> AudioEngine (audio-clock transport; cpal mix + sample-accurate sequencing;
                       in-process plugin slots + sandbox clients; editor host)
       -> MockEngine (silent fallback / tests)
  -> PluginCatalog (scan cache; yabridge scan/load in motif-plugin-host; load off the audio thread)
```

If the audio device fails to open, Motif keeps the transport UI and reports it in the status line.

## Pitch range

Full MIDI range (0-127). Snap grid: quarter-beat (1/16 in 4/4).
