# truce-rack-vst3 - local patch

Vendored copy of `truce-rack-vst3` 1.1.5 (crates.io), redirected from Motif's
`Cargo.toml` via `[patch.crates-io]`. Keep the crate `version` at `1.1.5` so the
patch stays semver-compatible with the `truce-rack` umbrella.

## Why it is patched

Upstream 1.1.5 attaches a VST3 editor with `IPlugView::attached` but never
installs an `IPlugFrame`, and there is no `Linux::IRunLoop` anywhere in the
crate. On Linux a VST3 editor has no message thread of its own: the plugin
registers its X11 connection fd (and, for JUCE plugins like Vital, internal
event pipes) plus timers through the host `IRunLoop`, and expects the host to
call `onFDIsSet` / `onTimer`. Without that the editor paints once and then
ignores all mouse and keyboard input.

## What changed (all Linux-gated)

- New `run_loop` module: `HostPlugFrame` implements `IPlugFrame` +
  `Linux::IRunLoop`. It records the fds/timers the plugin registers.
- `PluginEditor::open` builds the frame, calls `IPlugView::setFrame` *before*
  `attached`, and keeps the frame alive for the editor's lifetime.
- `PluginEditor::close` calls `removed()` then detaches the frame.
- `PluginEditor::on_idle` calls `run_loop::pump`, which `poll(2)`s the
  registered fds (non-blocking) and fires due timers by calling back into the
  plugin's handlers. Motif already calls `on_idle` every UI frame.
- `IPlugFrame::resizeView` records the requested size and confirms it via
  `onSize`.
- Added `libc` (Linux target only) for `poll(2)`.

Non-Linux platforms are unchanged.

## Second patch: non-NULL host context on `initialize`

Upstream passes `ptr::null_mut()` as the context to `IPluginBase::initialize`
for both the component and the edit controller. Plugins that dereference the
host `IHostApplication` during init without a NULL-check crash on this - e.g.
LSP-Plugins segfaults (`SEGV_MAPERR`) deep inside `lsp-plugins.so` during
`initialize`.

- New `HostApplication` COM object implements `IHostApplication`
  (`getName` -> "Motif"; `createInstance` declines with `kNoInterface`).
- `load_from` builds one `ComWrapper::new(HostApplication)` and passes it to
  both `initialize` calls.
- The `ComPtr<IHostApplication>` is stored in `Vst3Plugin._host_context` so the
  object outlives any pointer the plugin may retain.

This is cross-platform (not Linux-gated).

## Third patch: `_module` must drop after the COM pointers

Upstream declares `_module: LoadedModule` (the `dlopen` handle) *before* the
COM smart pointers (`component`, `processor`, `controller`, `view`, ...). Rust
drops struct fields in declaration order, so on drop the module was `dlclose`d
first, then each `ComPtr::release()` jumped into the now-unmapped plugin `.so`
and crashed with `SEGV_MAPERR` (frame: `IComponent::release` ->
`FUnknown_release`). This stayed latent until the host-context fix above let
VST3 plugins load (and therefore drop) successfully.

- Moved `_module` to be the **last** field of `Vst3Plugin` so the dylib unloads
  only after every COM pointer has been released.
- The explicit `Drop for Vst3Plugin` (terminate/release) is unaffected: it runs
  before any field drops, while the module is still mapped.
- CLAP (`truce-rack-clap`) is not affected: its `plugin` is a raw pointer with
  no drop glue and is destroyed explicitly in `Drop::drop` before the library
  field unloads.

This is cross-platform (not Linux-gated).

## Fourth patch: Linux `ModuleEntry` before `GetPluginFactory`

Upstream Linux `LoadedModule` `dlopen`s then calls `GetPluginFactory` with no
`ModuleEntry`. Native Linux VST3 often still expose a factory. Yabridge
chainloaders set the Wine `bridge` only in `ModuleEntry` and
`GetPluginFactory` is `assert(bridge)` - Motif's `motif-plugin-host --scan`
aborted (`vst3-chainloader.cpp:156`) even when `yabridge-host.exe` worked.

- Linux: call `ModuleEntry` after `dlopen`. Missing symbol = native plugin,
  continue. Symbol present but false = skip the bundle (do not call
  `GetPluginFactory`). Success = `ModuleExit` on `Drop`.
- macOS `bundleEntry` / Windows scan path unchanged.

## Fifth patch: VST3 scan category + actual bus counts

Upstream scan always stored `PluginCategory::Effect` and `accepts_midi:
false`, so Motif listed Serum / Serum 2 under Cached effects. `IPluginFactory2::
getClassInfo2` subcategories (`Instrument|Synth` vs `Fx`) are the real role;
name fallback covers factories without class-info-2 (Serum2 vs Serum2 FX).

`activate` always called `setBusArrangements(1 in, 1 out)`. Instruments are
often 0-in; yabridge then `operator[]`s an empty bus vector and aborts
(`stl_vector.h` assertion after "Finished initializing"). The first fix
queried `getBusCount` up front and clamped it to one bus per side. That
still aborts when the arrangement call itself changes the count (Serum 2).
See the seventh patch.

This is cross-platform (not Linux-gated).

## Sixth patch: `IComponentHandler` + `IParameterChanges`

Upstream never called `IEditController::setComponentHandler` and passed
NULL `inputParameterChanges`. VST3 editors (Serum 2) then move knobs only
on the controller; the processor keeps the init patch (default saw).

- Host `IComponentHandler::performEdit` coalesces `(ParamID, value)` for
  the next audio block.
- `process` builds `IParameterChanges` / `IParamValueQueue` from those
  edits plus Motif `EventBody::ParamValue`.
- `setComponentHandler(NULL)` on drop.

This is cross-platform (not Linux-gated).

## Seventh patch: bus counts after `setBusArrangements`

Snapshotting `getBusCount` before `setBusArrangements`, then forcing stereo
on at most one bus per side, still aborts yabridge when the plugin changes
its bus list inside that call. Serum 2 does this (sidechain / extra outs):
Wine prints `Finished initializing`, then the Linux chainloader dies in
`AudioShmBuffer::num_input_channels` / `num_output_channels`
(`vector<vector<uint32_t>>::operator[]`, `stl_vector.h`).

- Pass every current bus through. An empty main output asks for stereo.
  Inputs and extra buses keep the plugin's arrangement.
- After `setActive` (when yabridge builds the shared-memory map), re-read
  `getBusCount` and store those counts.
- `process` reports exactly that many buses, with real buffers on bus 0
  and silent placeholders after it.

This is cross-platform (not Linux-gated).

## Re-syncing after an upstream bump

If upstream adds real run-loop support, drop this vendored copy and the
`[patch.crates-io]` entry. Otherwise re-copy the new upstream `src/lib.rs` and
re-apply the `run_loop` module + the `open`/`close`/`on_idle` hooks, the
`libc` dependency, host context, `_module` field order, Linux `ModuleEntry`,
factory2 scan categories, post-arrangement bus-count `setBusArrangements`, and
`IComponentHandler` / `IParameterChanges`.
