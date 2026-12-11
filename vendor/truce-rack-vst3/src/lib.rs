//! VST3 host implementation for the truce-rack framework.
//!
//! Built on the community `vst3` Rust bindings — no Steinberg SDK
//! submodule, no cmake. A fresh checkout builds in seconds.
//!
//! # Lifecycle
//!
//! Each `.vst3` bundle exports `GetPluginFactory` (on Linux also
//! `ModuleEntry` / `ModuleExit`; on macOS `bundleEntry` / `bundleExit`).
//! Loading walks:
//!
//! 1. `dlopen` the binary inside the bundle.
//! 2. `ModuleEntry()` on Linux (required by yabridge chainloaders before
//!    `GetPluginFactory`; optional no-op-missing for native plugins).
//!    `bundleEntry()` on macOS.
//! 3. `GetPluginFactory()` → `IPluginFactory`.
//! 4. `createInstance(cid, IComponent::IID)` → `IComponent`.
//! 5. `IPluginBase::initialize(host_context)` on the component.
//! 6. Cast to `IAudioProcessor`.
//! 7. `IComponent::getControllerClassId(&mut cid2)` — if separate,
//!    `factory.createInstance(cid2, IEditController::IID)` and
//!    initialize it. Otherwise cast the component itself.
//! 8. Connect the component and controller `IConnectionPoint`s
//!    (separate-controller case only).
//! 9. `IEditController::setComponentHandler` so GUI `performEdit`
//!    reaches `IAudioProcessor::process` via `IParameterChanges`.
//!
//! Activate passes each existing bus's own speaker arrangement into
//! `setBusArrangements` (an empty main output asks for stereo; inputs
//! and extra buses are left alone). Advertising a bus the plugin does
//! not have, or a count taken before that call, makes yabridge
//! `operator[]` an empty bus vector. `process` reports the bus counts
//! captured after `setActive`, one `AudioBusBuffers` per bus. Then
//! `setupProcessing`, `setActive(true)`, `setProcessing(true)`.
//! Deactivate reverses.

use truce_rack_core::buffer::AudioBuffer;
use truce_rack_core::bus::BusLayout;
use truce_rack_core::error::{Error, Result};
use truce_rack_core::events::EventList;
use truce_rack_core::info::{ParameterInfo, PluginCategory, PluginInfo, PresetInfo};
use truce_rack_core::plugin::{Plugin, PluginCore, ProcessContext, ProcessStatus};
use truce_rack_core::scanner::PluginScanner;
use truce_rack_core::transport::TransportInfo;
use truce_rack_core::wrapper::run_audio_block_with;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex};

use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, Event, Event_::EventTypes_, Event__type0,
    IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentTrait, IConnectionPoint,
    IConnectionPointTrait, IEditController, IEditControllerTrait, IEventList, IEventListTrait,
    BusDirections_, IComponentHandler, IComponentHandlerTrait, IHostApplication,
    IHostApplicationTrait, IParameterChanges, IParameterChangesTrait, IParamValueQueue,
    IParamValueQueueTrait, MediaTypes_, NoteOffEvent, NoteOnEvent, ParamID, ParamValue,
    ParameterInfo as Vst3ParameterInfo, ParameterInfo_::ParameterFlags_, PolyPressureEvent,
    ProcessContext as Vst3ProcessContext, ProcessContext_::StatesAndFlags_, ProcessData,
    ProcessModes_, ProcessSetup, String128, SymbolicSampleSizes_, ViewType,
};
use vst3::Steinberg::{
    FUnknown, IBStream, IBStreamTrait, IPlugView, IPlugViewTrait, IPluginBaseTrait, IPluginFactory,
    IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2,
    PClassInfo2_, PClassInfo_, TUID, ViewRect, kInvalidArgument, kNoInterface, kPlatformTypeHWND,
    kPlatformTypeNSView, kPlatformTypeX11EmbedWindowID, kResultFalse, kResultOk, kResultTrue,
    tresult,
};
#[cfg(target_os = "linux")]
use vst3::Steinberg::IPlugFrame;
use vst3::{Class, ComPtr, ComWrapper};

/// Format identifier used on returned [`PluginInfo`].
pub const FORMAT: &str = "vst3";

/// Bundle directory suffix every VST3 plugin uses.
pub const VST3_EXTENSION: &str = ".vst3";

/// Symbol name `GetPluginFactory` plugins export. Same on every OS.
const GET_FACTORY_SYMBOL: &[u8] = b"GetPluginFactory\0";

/// macOS-only bundle entry point.
#[cfg(target_os = "macos")]
const BUNDLE_ENTRY_SYMBOL: &[u8] = b"bundleEntry\0";

/// macOS-only bundle exit point.
#[cfg(target_os = "macos")]
const BUNDLE_EXIT_SYMBOL: &[u8] = b"bundleExit\0";

/// Linux VST3 module init (Steinberg `module_linux.cpp`; yabridge chainloaders).
#[cfg(target_os = "linux")]
const MODULE_ENTRY_SYMBOL: &[u8] = b"ModuleEntry\0";

/// Linux VST3 module exit.
#[cfg(target_os = "linux")]
const MODULE_EXIT_SYMBOL: &[u8] = b"ModuleExit\0";

/// Stereo speaker arrangement = `kSpeakerL | kSpeakerR`. Defined
/// here to avoid a `kSpeaker*` import dance.
const STEREO_ARRANGEMENT: u64 = 0x03;

/// Upper bound on audio buses we will advertise in one `process` call.
/// Yabridge's channel map is one vector entry per bus; a garbage
/// `getBusCount` must not allocate without limit. Plugins with more
/// buses than this still get the first N, which is inside the map.
const MAX_AUDIO_BUSES: i32 = 32;

/// VST3 scanner.
#[derive(Debug, Default)]
pub struct Vst3Scanner;

impl Vst3Scanner {
    /// Construct a default scanner.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl PluginScanner for Vst3Scanner {
    type Plugin = Vst3Plugin;

    fn scan(&self) -> Result<Vec<PluginInfo>> {
        let mut out = Vec::new();
        for dir in default_vst3_paths() {
            if dir.exists() {
                scan_dir_into(&dir, &mut out);
            }
        }
        Ok(out)
    }

    fn scan_path(&self, path: &Path) -> Result<Vec<PluginInfo>> {
        let mut out = Vec::new();
        if path.exists() {
            scan_dir_into(path, &mut out);
        }
        Ok(out)
    }

    fn load(&self, info: &PluginInfo) -> Result<Self::Plugin> {
        Vst3Plugin::load_from(info)
    }
}

/// Standard VST3 install locations for the current OS.
#[must_use]
pub fn default_vst3_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let mut user = PathBuf::from(home);
        #[cfg(target_os = "macos")]
        user.push("Library/Audio/Plug-Ins/VST3");
        #[cfg(target_os = "linux")]
        user.push(".vst3");
        #[cfg(target_os = "windows")]
        user.push("AppData/Local/Programs/Common/VST3");
        out.push(user);
    }
    #[cfg(target_os = "macos")]
    out.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
    #[cfg(target_os = "linux")]
    out.push(PathBuf::from("/usr/lib/vst3"));
    #[cfg(target_os = "windows")]
    {
        if let Some(pf) = std::env::var_os("CommonProgramFiles") {
            let mut p = PathBuf::from(pf);
            p.push("VST3");
            out.push(p);
        }
    }
    out
}

fn scan_dir_into(dir: &Path, out: &mut Vec<PluginInfo>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        if !name.ends_with(VST3_EXTENSION) {
            continue;
        }
        if let Err(err) = scan_bundle_into(&path, out) {
            eprintln!("[truce-rack-vst3] skipping {}: {err}", path.display());
        }
    }
}

fn scan_bundle_into(bundle: &Path, out: &mut Vec<PluginInfo>) -> Result<()> {
    let module = unsafe { LoadedModule::open(bundle) }?;
    let factory = module.factory()?;
    let factory2: Option<ComPtr<IPluginFactory2>> = factory.cast();
    let count = unsafe { factory.countClasses() };
    let mut info = empty_pclass_info();
    for idx in 0..count {
        if unsafe { factory.getClassInfo(idx, &raw mut info) } != kResultOk {
            continue;
        }
        let category = char8_array_to_string(&info.category);
        if category != "Audio Module Class" {
            continue;
        }
        let name = char8_array_to_string(&info.name);
        let (plugin_category, accepts_midi, vendor) =
            vst3_scan_role(factory2.as_ref(), idx, &name);
        out.push(PluginInfo {
            name,
            vendor,
            version: 0,
            category: plugin_category,
            path: bundle.to_path_buf(),
            unique_id: tuid_to_hex(&info.cid),
            format: FORMAT,
            has_editor: false,
            accepts_midi,
        });
    }
    Ok(())
}

fn vst3_scan_role(
    factory2: Option<&ComPtr<IPluginFactory2>>,
    idx: i32,
    name: &str,
) -> (PluginCategory, bool, String) {
    if let Some(f2) = factory2 {
        let mut info2 = empty_pclass_info2();
        if unsafe { f2.getClassInfo2(idx, &raw mut info2) } == kResultOk {
            let sub = char8_array_to_string(&info2.subCategories);
            let vendor = char8_array_to_string(&info2.vendor);
            let (category, accepts_midi) = vst3_role_from_subcategories(&sub);
            return (category, accepts_midi, vendor);
        }
    }
    let (category, accepts_midi) = vst3_role_from_name(name);
    (category, accepts_midi, String::new())
}

/// Steinberg `PClassInfo2.subCategories` is pipe-separated (`Instrument|Synth`, `Fx`).
fn vst3_role_from_subcategories(sub: &str) -> (PluginCategory, bool) {
    let is_instrument = sub.to_ascii_lowercase().split('|').any(|token| {
        let t = token.trim();
        t == "instrument" || t == "synth" || t.starts_with("instrument")
    });
    if is_instrument {
        (PluginCategory::Instrument, true)
    } else {
        (PluginCategory::Effect, false)
    }
}

fn vst3_role_from_name(name: &str) -> (PluginCategory, bool) {
    let n = name.to_ascii_lowercase();
    if n.contains(" fx") || n.ends_with("fx") || n.contains("effect") {
        return (PluginCategory::Effect, false);
    }
    if n.contains("serum") || n.contains("synth") {
        return (PluginCategory::Instrument, true);
    }
    (PluginCategory::Effect, false)
}

fn empty_pclass_info() -> PClassInfo {
    PClassInfo {
        cid: [0; 16],
        cardinality: 0,
        category: [0; PClassInfo_::kCategorySize as usize],
        name: [0; PClassInfo_::kNameSize as usize],
    }
}

fn empty_pclass_info2() -> PClassInfo2 {
    PClassInfo2 {
        cid: [0; 16],
        cardinality: 0,
        category: [0; 32],
        name: [0; 64],
        classFlags: 0,
        subCategories: [0; PClassInfo2_::kSubCategoriesSize as usize],
        vendor: [0; PClassInfo2_::kVendorSize as usize],
        version: [0; PClassInfo2_::kVersionSize as usize],
        sdkVersion: [0; PClassInfo2_::kVersionSize as usize],
    }
}

#[allow(clippy::cast_sign_loss)]
fn char8_array_to_string(array: &[i8]) -> String {
    // VST3 char8 is signed on Apple, unsigned elsewhere; the cast
    // preserves bit pattern.
    let bytes: Vec<u8> = array
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| b as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[allow(clippy::cast_sign_loss)]
fn tuid_to_hex(cid: &[i8; 16]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(32);
    for &b in cid {
        let _ = write!(s, "{:02x}", b as u8);
    }
    s
}

#[allow(clippy::cast_possible_wrap)]
fn hex_to_tuid(hex: &str) -> Option<TUID> {
    if hex.len() != 32 {
        return None;
    }
    let mut out: TUID = [0; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()? as i8;
    }
    Some(out)
}

#[cfg(target_os = "macos")]
mod mac {
    //! `CFBundle`-backed loader for VST3 bundles on macOS.
    //!
    //! Plugins like Surge XT Effects call into `CFPlugin` during
    //! `bundleEntry` (specifically `CFPlugInRegisterFactories`,
    //! which lives behind the `AddInstanceForFactory` log line).
    //! Those APIs only work when the dylib was loaded through a
    //! registered `CFBundle` — raw `dlopen` leaves the bundle
    //! unknown to CoreFoundation and the plugin dereferences
    //! garbage. Going through `CFBundleLoadExecutable` gives the
    //! plugin the context it expects.

    use std::path::{Path, PathBuf};

    use core_foundation::base::TCFType;
    use core_foundation::bundle::CFBundle;
    use core_foundation::string::CFString;
    use core_foundation::url::{CFURL, kCFURLPOSIXPathStyle};

    use truce_rack_core::error::{Error, Result};

    pub(super) struct MacBundle {
        bundle: CFBundle,
        path: PathBuf,
    }

    impl MacBundle {
        pub(super) fn open(bundle_path: &Path) -> Result<Self> {
            let path_str = bundle_path.to_str().ok_or_else(|| Error::LoadFailed {
                path: bundle_path.to_path_buf(),
                reason: "bundle path is not valid UTF-8".into(),
            })?;
            let cf_path = CFString::new(path_str);
            // CFURLCreateWithFileSystemPath with `isDirectory = true`
            // is what every reference VST3 host uses on macOS — a
            // bundle URL has to be flagged as a directory or
            // CFBundleCreate silently picks the wrong layout.
            let url = unsafe {
                use core_foundation_sys::base::kCFAllocatorDefault;
                use core_foundation_sys::url::CFURLCreateWithFileSystemPath;
                let raw = CFURLCreateWithFileSystemPath(
                    kCFAllocatorDefault,
                    cf_path.as_concrete_TypeRef(),
                    kCFURLPOSIXPathStyle,
                    1,
                );
                if raw.is_null() {
                    return Err(Error::LoadFailed {
                        path: bundle_path.to_path_buf(),
                        reason: "CFURLCreateWithFileSystemPath returned NULL".into(),
                    });
                }
                CFURL::wrap_under_create_rule(raw)
            };

            let bundle = CFBundle::new(url).ok_or_else(|| Error::LoadFailed {
                path: bundle_path.to_path_buf(),
                reason: "CFBundleCreate returned NULL".into(),
            })?;

            // CFBundleLoadExecutable must run before any function
            // pointer lookup. Returns true on success.
            let loaded = unsafe {
                use core_foundation_sys::bundle::CFBundleLoadExecutable;
                CFBundleLoadExecutable(bundle.as_concrete_TypeRef()) != 0
            };
            if !loaded {
                return Err(Error::LoadFailed {
                    path: bundle_path.to_path_buf(),
                    reason: "CFBundleLoadExecutable failed".into(),
                });
            }

            Ok(Self {
                bundle,
                path: bundle_path.to_path_buf(),
            })
        }

        pub(super) fn path(&self) -> &Path {
            &self.path
        }

        /// The raw `CFBundleRef`, type-erased to `*mut c_void` so
        /// the call site doesn't need to depend on
        /// `core-foundation-sys`. Hand this to `bundleEntry` —
        /// it's the host's identity to the plugin.
        pub(super) fn raw(&self) -> *mut std::ffi::c_void {
            self.bundle.as_concrete_TypeRef().cast::<std::ffi::c_void>()
        }

        /// Look up an exported symbol. `name` may end in a trailing
        /// NUL (we strip it before handing the text to `CFString`).
        pub(super) unsafe fn function_ptr(&self, name: &[u8]) -> Option<*mut std::ffi::c_void> {
            let name = match name.split_last() {
                Some((0, rest)) => rest,
                _ => name,
            };
            let name_str = std::str::from_utf8(name).ok()?;
            let cf_name = CFString::new(name_str);
            let ptr = unsafe {
                use core_foundation_sys::bundle::CFBundleGetFunctionPointerForName;
                CFBundleGetFunctionPointerForName(
                    self.bundle.as_concrete_TypeRef(),
                    cf_name.as_concrete_TypeRef(),
                )
            };
            if ptr.is_null() {
                None
            } else {
                Some(ptr.cast_mut().cast::<std::ffi::c_void>())
            }
        }
    }

    // SAFETY: CFBundle is reference-counted by CoreFoundation; we
    // hold one owned reference and CoreFoundation itself is
    // thread-safe for read access. The Drop impl releases the
    // CFBundle but deliberately never calls
    // `CFBundleUnloadExecutable` — VST3 plugins leave Objective-C
    // class registrations and runloop callbacks pointing into the
    // dylib, and unloading invalidates them. Same "don't dlclose"
    // discipline truce-loader follows on the plugin side.
    unsafe impl Send for MacBundle {}
}

/// Per-platform VST3 bundle layout. Linux uses
/// `Contents/<arch>-linux/<stem>.so`; Windows uses
/// `Contents/<arch>-win/<stem>.vst3`. macOS goes through CFBundle
/// instead (see [`mac::MacBundle`]) so its binary lookup lives
/// there.
#[cfg(not(target_os = "macos"))]
fn bundle_binary_path(bundle: &Path) -> PathBuf {
    let stem = bundle
        .file_stem()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    #[cfg(target_os = "linux")]
    {
        if bundle.is_dir() {
            let arch_dir = format!("{}-linux", std::env::consts::ARCH);
            let mut binary = stem.clone();
            binary.push(".so");
            return bundle.join("Contents").join(arch_dir).join(binary);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if bundle.is_dir() {
            let arch_dir = format!("{}-win", std::env::consts::ARCH);
            let mut binary = stem.clone();
            binary.push(".vst3");
            return bundle.join("Contents").join(arch_dir).join(binary);
        }
    }
    let _ = stem;
    bundle.to_path_buf()
}

/// RAII wrapper around the loaded module. On macOS this is a real
/// `CFBundle` so the plugin's `bundleEntry` sees the CFPlugin /
/// CFBundleGetIdentifier context it expects (raw dlopen crashes
/// some bundles — Surge XT Effects calls into CFPlugin's
/// `AddInstanceForFactory` during init). On Linux / Windows the
/// underlying file is a plain dynamic library; `libloading` is
/// enough.
#[cfg(not(target_os = "macos"))]
struct LoadedModule {
    library: libloading::Library,
    /// Linux: `ModuleEntry` succeeded. Native plugins may omit the symbol.
    #[cfg(target_os = "linux")]
    entered: bool,
}

#[cfg(target_os = "macos")]
struct LoadedModule {
    bundle: mac::MacBundle,
    entered: bool,
}

#[cfg(not(target_os = "macos"))]
impl LoadedModule {
    unsafe fn open(bundle: &Path) -> Result<Self> {
        let binary = bundle_binary_path(bundle);
        let library =
            unsafe { libloading::Library::new(&binary) }.map_err(|e| Error::LoadFailed {
                path: bundle.to_path_buf(),
                reason: format!("dlopen: {e}"),
            })?;
        #[cfg(target_os = "linux")]
        {
            // yabridge's GetPluginFactory `assert(bridge)` -- bridge is only
            // set in ModuleEntry. Calling GetPluginFactory first abort()s the
            // process (scan helper SIGABRT). Native Linux VST3 often omit the
            // symbol; treat that as entered=false and still probe the factory.
            let entered = linux_module_enter(&library, bundle)?;
            return Ok(Self { library, entered });
        }
        #[cfg(not(target_os = "linux"))]
        Ok(Self { library })
    }

    fn factory(&self) -> Result<ComPtr<IPluginFactory>> {
        let get_factory: libloading::Symbol<'_, unsafe extern "C" fn() -> *mut IPluginFactory> =
            unsafe { self.library.get(GET_FACTORY_SYMBOL) }.map_err(|e| Error::LoadFailed {
                path: PathBuf::new(),
                reason: format!("missing GetPluginFactory: {e}"),
            })?;
        let ptr = unsafe { get_factory() };
        let factory = unsafe { ComPtr::<IPluginFactory>::from_raw(ptr) }.ok_or_else(|| {
            Error::LoadFailed {
                path: PathBuf::new(),
                reason: "GetPluginFactory returned NULL".into(),
            }
        })?;
        Ok(factory)
    }
}

/// Call Steinberg/yabridge `ModuleEntry`. Missing symbol → `Ok(false)`.
/// Present but false → error so we never call `GetPluginFactory` (yabridge
/// would `assert(bridge)` and abort).
#[cfg(target_os = "linux")]
fn linux_module_enter(library: &libloading::Library, bundle: &Path) -> Result<bool> {
    let entry = match unsafe {
        library.get::<unsafe extern "C" fn(*mut std::ffi::c_void) -> bool>(MODULE_ENTRY_SYMBOL)
    } {
        Ok(symbol) => symbol,
        Err(_) => return Ok(false),
    };
    let ok = unsafe { entry(ptr::null_mut()) };
    if !ok {
        return Err(Error::LoadFailed {
            path: bundle.to_path_buf(),
            reason: "ModuleEntry returned false".into(),
        });
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
impl Drop for LoadedModule {
    fn drop(&mut self) {
        if !self.entered {
            return;
        }
        if let Ok(exit) = unsafe {
            self.library
                .get::<unsafe extern "C" fn() -> bool>(MODULE_EXIT_SYMBOL)
        } {
            unsafe {
                let _ = exit();
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl LoadedModule {
    unsafe fn open(bundle: &Path) -> Result<Self> {
        let mac_bundle = mac::MacBundle::open(bundle)?;

        // VST3 macOS spec: bundleEntry takes the CFBundleRef the
        // host loaded the plugin from. Surge XT Effects (and any
        // bundle that touches CFPlugin/AU registration in init)
        // dereferences that argument; passing nothing crashes
        // inside CFRetain on a register that happened to be
        // non-zero. Reference impl: Steinberg's `module_mac.mm`.
        let entered = unsafe {
            match mac_bundle.function_ptr(BUNDLE_ENTRY_SYMBOL) {
                Some(ptr) => {
                    let entry: unsafe extern "C" fn(*mut std::ffi::c_void) -> bool =
                        std::mem::transmute(ptr);
                    entry(mac_bundle.raw())
                }
                None => false,
            }
        };

        Ok(Self {
            bundle: mac_bundle,
            entered,
        })
    }

    fn factory(&self) -> Result<ComPtr<IPluginFactory>> {
        let raw = unsafe {
            self.bundle
                .function_ptr(GET_FACTORY_SYMBOL)
                .ok_or_else(|| Error::LoadFailed {
                    path: self.bundle.path().to_path_buf(),
                    reason: "missing GetPluginFactory".into(),
                })?
        };
        let get_factory: unsafe extern "C" fn() -> *mut IPluginFactory =
            unsafe { std::mem::transmute(raw) };
        let ptr = unsafe { get_factory() };
        let factory = unsafe { ComPtr::<IPluginFactory>::from_raw(ptr) }.ok_or_else(|| {
            Error::LoadFailed {
                path: self.bundle.path().to_path_buf(),
                reason: "GetPluginFactory returned NULL".into(),
            }
        })?;
        Ok(factory)
    }
}

#[cfg(target_os = "macos")]
impl Drop for LoadedModule {
    fn drop(&mut self) {
        // bundleExit is the symmetric partner to bundleEntry and
        // takes no arguments per the VST3 macOS spec — only
        // bundleEntry sees the CFBundleRef. Most plugins are
        // no-ops; some unregister CFPlugin factories here.
        if self.entered
            && let Some(ptr) = unsafe { self.bundle.function_ptr(BUNDLE_EXIT_SYMBOL) }
        {
            let exit: unsafe extern "C" fn() -> bool = unsafe { std::mem::transmute(ptr) };
            unsafe {
                exit();
            }
        }
    }
}

/// One loaded VST3 plugin instance.
///
/// Holds three COM smart pointers — component, audio processor,
/// edit controller — plus the dlopen handle that keeps the
/// underlying dylib mapped. When `Drop`s, the COM pointers
/// release their objects which triggers `terminate()` and
/// component disposal.
pub struct Vst3Plugin {
    info: PluginInfo,
    layouts: Vec<BusLayout>,
    active_layout: Option<BusLayout>,

    /// Host context handed to `initialize`. Kept alive so a plugin that stored
    /// the context pointer (without its own AddRef) can't dereference freed
    /// memory later.
    _host_context: ComPtr<IHostApplication>,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: ComPtr<IEditController>,
    /// `true` when controller and component are *different* COM
    /// objects (separate-controller architecture) and we've wired
    /// their connection points.
    separate_controller: bool,
    component_cp: Option<ComPtr<IConnectionPoint>>,
    controller_cp: Option<ComPtr<IConnectionPoint>>,

    param_count: usize,
    processing: bool,
    /// Audio bus counts captured after `setActive`. Yabridge sizes its
    /// shared-memory channel map from `getBusCount` at that moment, and
    /// `process` indexes `input_offsets[bus]` / `output_offsets[bus]` for
    /// every bus in `ProcessData`. A higher count aborts the helper
    /// (`stl_vector.h` after "Finished initializing").
    audio_in_buses: i32,
    audio_out_buses: i32,

    /// Cached `IPlugView` for the plugin's editor. Created on
    /// `open()`, released on `close()` / Drop.
    view: Option<ComPtr<IPlugView>>,
    editor_open: bool,

    /// Linux: the host `IPlugFrame`/`IRunLoop` we install via `setFrame`
    /// before `attached`. Kept alive for the lifetime of the open editor so
    /// the plugin's registered fds/timers can be pumped from `on_idle`.
    #[cfg(target_os = "linux")]
    frame: Option<ComPtr<IPlugFrame>>,
    /// Shared run-loop registry, cloned into the frame object above.
    #[cfg(target_os = "linux")]
    run_loop: Option<std::sync::Arc<std::sync::Mutex<run_loop::RunLoopState>>>,

    /// GUI `performEdit` / host `set_parameter` coalesced for the next `process`.
    pending_edits: Arc<Mutex<Vec<(u32, f64)>>>,
    /// Kept alive: the controller stores this pointer from `setComponentHandler`.
    _component_handler: ComPtr<IComponentHandler>,

    /// Holds the dylib mapped for the instance's lifetime. MUST be the last
    /// field: Rust drops fields in declaration order, and every COM pointer
    /// above calls back into this module's code on `release()`. Dropping the
    /// module first `dlclose`s the `.so`, so a later `release()` would jump
    /// into unmapped memory (SEGV). Keep `_module` last so it unloads only
    /// after all COM pointers are released.
    _module: LoadedModule,
}

/// Minimal `IHostApplication` handed to every plugin as its `initialize`
/// context.
///
/// Passing a NULL context to `IPluginBase::initialize` crashes plugins that
/// dereference the host context without a null-check during init — LSP-Plugins
/// query `IHostApplication` off the context and segfault on NULL. We only need
/// to be a valid, non-NULL COM object that answers `getName`. `createInstance`
/// (host-created `IMessage`/`IAttributeList`) is declined; plugins that need it
/// fall back to their own objects.
struct HostApplication;

impl Class for HostApplication {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApplication {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let out = unsafe { &mut *name };
        out.fill(0);
        // NUL-terminated UTF-16, leaving room for the terminator.
        let limit = out.len() - 1;
        for (slot, unit) in out.iter_mut().take(limit).zip("Motif".encode_utf16()) {
            *slot = unit;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        _cid: *mut TUID,
        _iid: *mut TUID,
        obj: *mut *mut std::ffi::c_void,
    ) -> tresult {
        if !obj.is_null() {
            unsafe { *obj = ptr::null_mut() };
        }
        kNoInterface
    }
}

/// Host-side `IComponentHandler`. VST3 editors call `performEdit` here; we
/// queue the normalized value for `IParameterChanges` on the next `process`.
/// Without this, knobs move in the GUI while the processor keeps the init
/// patch (Serum 2 default saw).
struct HostComponentHandler {
    pending: Arc<Mutex<Vec<(u32, f64)>>>,
}

impl Class for HostComponentHandler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for HostComponentHandler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, value_normalized: ParamValue) -> tresult {
        if let Ok(mut q) = self.pending.lock() {
            push_coalesced_edit(&mut q, id, value_normalized);
        }
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, _flags: i32) -> tresult {
        kResultOk
    }
}

fn push_coalesced_edit(out: &mut Vec<(u32, f64)>, id: u32, value: f64) {
    if let Some(slot) = out.iter_mut().rev().find(|(existing, _)| *existing == id) {
        slot.1 = value;
    } else {
        out.push((id, value));
    }
}

struct HostParamQueue {
    id: ParamID,
    points: Vec<(i32, ParamValue)>,
}

impl Class for HostParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for HostParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id
    }

    unsafe fn getPointCount(&self) -> i32 {
        i32::try_from(self.points.len()).unwrap_or(i32::MAX)
    }

    unsafe fn getPoint(
        &self,
        index: i32,
        sample_offset: *mut i32,
        value: *mut ParamValue,
    ) -> tresult {
        if index < 0 {
            return kInvalidArgument;
        }
        let Some(&(off, val)) = self.points.get(index as usize) else {
            return kInvalidArgument;
        };
        if !sample_offset.is_null() {
            unsafe { *sample_offset = off };
        }
        if !value.is_null() {
            unsafe { *value = val };
        }
        kResultOk
    }

    unsafe fn addPoint(
        &self,
        _sample_offset: i32,
        _value: ParamValue,
        _index: *mut i32,
    ) -> tresult {
        kResultFalse
    }
}

struct HostParameterChanges {
    queues: RefCell<Vec<ComPtr<IParamValueQueue>>>,
}

impl Class for HostParameterChanges {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for HostParameterChanges {
    unsafe fn getParameterCount(&self) -> i32 {
        i32::try_from(self.queues.borrow().len()).unwrap_or(i32::MAX)
    }

    unsafe fn getParameterData(&self, index: i32) -> *mut IParamValueQueue {
        if index < 0 {
            return ptr::null_mut();
        }
        self.queues
            .borrow()
            .get(index as usize)
            .map_or(ptr::null_mut(), |q| q.as_ptr())
    }

    unsafe fn addParameterData(
        &self,
        _id: *const ParamID,
        _index: *mut i32,
    ) -> *mut IParamValueQueue {
        ptr::null_mut()
    }
}

impl Vst3Plugin {
    fn load_from(info: &PluginInfo) -> Result<Self> {
        let module = unsafe { LoadedModule::open(&info.path) }?;
        let factory = module.factory()?;

        let cid = hex_to_tuid(&info.unique_id).ok_or_else(|| Error::LoadFailed {
            path: info.path.clone(),
            reason: format!("could not parse VST3 unique_id {:?}", info.unique_id),
        })?;

        // Create IComponent.
        let component_ptr =
            unsafe { create_instance::<IComponent>(&factory, &cid) }.ok_or_else(|| {
                Error::LoadFailed {
                    path: info.path.clone(),
                    reason: "factory.createInstance(IComponent) returned NULL".into(),
                }
            })?;
        let component = component_ptr;

        // Build a minimal host context. A NULL context crashes plugins that
        // dereference `IHostApplication` during init without a null-check
        // (e.g. LSP-Plugins segfaults inside `initialize`). We keep the COM
        // object alive for the plugin's lifetime in `_host_context`.
        let host_context = ComWrapper::new(HostApplication)
            .to_com_ptr::<IHostApplication>()
            .ok_or_else(|| Error::LoadFailed {
                path: info.path.clone(),
                reason: "failed to create host IHostApplication context".into(),
            })?;
        let context_arg = host_context.as_com_ref().as_ptr().cast::<FUnknown>();

        // Initialize the component with the host context.
        if unsafe { component.initialize(context_arg) } != kResultOk {
            return Err(Error::LoadFailed {
                path: info.path.clone(),
                reason: "IComponent::initialize returned non-OK".into(),
            });
        }

        // Cast to IAudioProcessor.
        let processor = component
            .as_com_ref()
            .cast::<IAudioProcessor>()
            .ok_or_else(|| Error::LoadFailed {
                path: info.path.clone(),
                reason: "component does not implement IAudioProcessor".into(),
            })?;

        // Look up the separate-controller class id; if present we
        // create a separate controller and connect to it. Otherwise
        // the component is itself the controller.
        let mut controller_cid: TUID = [0; 16];
        let cls_id_status = unsafe { component.getControllerClassId(&raw mut controller_cid) };
        let (controller, separate_controller) = if cls_id_status == kResultTrue {
            let ctrl_ptr = unsafe { create_instance::<IEditController>(&factory, &controller_cid) }
                .ok_or_else(|| Error::LoadFailed {
                    path: info.path.clone(),
                    reason: "factory.createInstance(IEditController) returned NULL".into(),
                })?;
            if unsafe { ctrl_ptr.initialize(context_arg) } != kResultOk {
                return Err(Error::LoadFailed {
                    path: info.path.clone(),
                    reason: "IEditController::initialize returned non-OK".into(),
                });
            }
            (ctrl_ptr, true)
        } else {
            // Single-component plugin — controller and component
            // share an object. Cast through queryInterface so the
            // refcount is correct.
            let ctrl = component
                .as_com_ref()
                .cast::<IEditController>()
                .ok_or_else(|| Error::LoadFailed {
                    path: info.path.clone(),
                    reason:
                        "component is not its own controller and didn't report a controller cid"
                            .into(),
                })?;
            (ctrl, false)
        };

        let pending_edits = Arc::new(Mutex::new(Vec::new()));
        let handler_ptr = ComWrapper::new(HostComponentHandler {
            pending: Arc::clone(&pending_edits),
        })
        .to_com_ptr::<IComponentHandler>()
        .ok_or_else(|| Error::LoadFailed {
            path: info.path.clone(),
            reason: "failed to create host IComponentHandler".into(),
        })?;
        let _ = unsafe { controller.setComponentHandler(handler_ptr.as_ptr()) };

        // Optional: connect the two connection points so the
        // plugin's component and controller can talk to each
        // other (param/audio synchronisation). Best-effort —
        // some plugins skip these even when the controller is
        // separate.
        let (component_cp, controller_cp) = if separate_controller {
            let cp_a = component.as_com_ref().cast::<IConnectionPoint>();
            let cp_b = controller.as_com_ref().cast::<IConnectionPoint>();
            if let (Some(a), Some(b)) = (&cp_a, &cp_b) {
                unsafe {
                    a.connect(b.as_com_ref().as_ptr().cast());
                    b.connect(a.as_com_ref().as_ptr().cast());
                }
            }
            (cp_a, cp_b)
        } else {
            (None, None)
        };

        let param_count_raw = unsafe { controller.getParameterCount() }.max(0);
        #[allow(clippy::cast_sign_loss)]
        let param_count = param_count_raw as usize;

        let mut info = info.clone();
        // The editor exists if `createView("editor")` returns a
        // non-null view. We probe by creating + releasing it once
        // at load time. (Some plugins are slow to create the view;
        // a heavier-weight host would defer this to first open.)
        info.has_editor = unsafe { create_editor_view(&controller) }.is_some();

        Ok(Self {
            info,
            layouts: vec![BusLayout::stereo()],
            active_layout: None,
            _module: module,
            _host_context: host_context,
            component,
            processor,
            controller,
            separate_controller,
            component_cp,
            controller_cp,
            param_count,
            processing: false,
            audio_in_buses: 0,
            audio_out_buses: 0,
            view: None,
            editor_open: false,
            #[cfg(target_os = "linux")]
            frame: None,
            #[cfg(target_os = "linux")]
            run_loop: None,
            pending_edits,
            _component_handler: handler_ptr,
        })
    }
}

const fn hosted_bus_count(reported: i32) -> i32 {
    if reported < 0 {
        0
    } else if reported > MAX_AUDIO_BUSES {
        MAX_AUDIO_BUSES
    } else {
        reported
    }
}

/// Arrangement to send for one bus. The main output with no speakers yet
/// asks for stereo so a synth renders. Every other bus, including an
/// optional sidechain, keeps the plugin's current arrangement so
/// `setBusArrangements` does not drop that bus.
const fn speaker_arrangement_for_activate(bus_index: i32, current: u64, output: bool) -> u64 {
    if output && bus_index == 0 && current == 0 {
        STEREO_ARRANGEMENT
    } else {
        current
    }
}

fn current_speaker_arrangement(processor: &ComPtr<IAudioProcessor>, dir: i32, index: i32) -> u64 {
    let mut arr = 0u64;
    let status = unsafe { processor.getBusArrangement(dir, index, &raw mut arr) };
    if status == kResultOk {
        arr
    } else {
        0
    }
}

/// One `AudioBusBuffers` per bus yabridge allocated. Bus 0 carries the
/// host buffers. Later buses are silent placeholders so `numInputs` /
/// `numOutputs` match the map without reading past bus 0.
fn audio_bus_list(count: i32, main: &AudioBusBuffers) -> Vec<AudioBusBuffers> {
    let n = usize::try_from(count.max(0)).unwrap_or(0);
    let mut buses = Vec::with_capacity(n);
    if n == 0 {
        return buses;
    }
    buses.push(*main);
    let silent = AudioBusBuffers {
        numChannels: 0,
        silenceFlags: 0,
        __field0: AudioBusBuffers__type0 {
            channelBuffers32: ptr::null_mut(),
        },
    };
    for _ in 1..n {
        buses.push(silent);
    }
    buses
}

impl Vst3Plugin {
    /// Offer the plugin its current bus list. Called while the component
    /// is still inactive, before `setupProcessing` / `setActive`.
    fn apply_bus_arrangements(&self) {
        let audio = MediaTypes_::kAudio as i32;
        let input = BusDirections_::kInput as i32;
        let output = BusDirections_::kOutput as i32;
        let n_in = hosted_bus_count(unsafe { self.component.getBusCount(audio, input) });
        let n_out = hosted_bus_count(unsafe { self.component.getBusCount(audio, output) });
        let mut inputs: Vec<u64> = (0..n_in)
            .map(|index| {
                speaker_arrangement_for_activate(
                    index,
                    current_speaker_arrangement(&self.processor, input, index),
                    false,
                )
            })
            .collect();
        let mut outputs: Vec<u64> = (0..n_out)
            .map(|index| {
                speaker_arrangement_for_activate(
                    index,
                    current_speaker_arrangement(&self.processor, output, index),
                    true,
                )
            })
            .collect();
        let in_ptr = if n_in > 0 {
            inputs.as_mut_ptr()
        } else {
            ptr::null_mut()
        };
        let out_ptr = if n_out > 0 {
            outputs.as_mut_ptr()
        } else {
            ptr::null_mut()
        };
        let _ = unsafe { self.processor.setBusArrangements(in_ptr, n_in, out_ptr, n_out) };
    }

    /// Bus counts yabridge just used to build its channel map. Must run
    /// after `setActive`, which is when that map is created.
    fn capture_process_bus_counts(&mut self) {
        let audio = MediaTypes_::kAudio as i32;
        let input = BusDirections_::kInput as i32;
        let output = BusDirections_::kOutput as i32;
        self.audio_in_buses =
            hosted_bus_count(unsafe { self.component.getBusCount(audio, input) });
        self.audio_out_buses =
            hosted_bus_count(unsafe { self.component.getBusCount(audio, output) });
    }

    /// Activate (`state = true`) or deactivate the main audio input/output bus
    /// (index 0). VST3 buses are inactive until the host activates them; see the
    /// call site in `activate`. Only the main bus is touched because `process`
    /// only supplies the main bus buffers.
    unsafe fn activate_main_buses(&self, state: bool) {
        let on: u8 = u8::from(state);
        let audio = MediaTypes_::kAudio as i32;
        let input = BusDirections_::kInput as i32;
        let output = BusDirections_::kOutput as i32;
        unsafe {
            if self.component.getBusCount(audio, input) > 0 {
                self.component.activateBus(audio, input, 0, on);
            }
            if self.component.getBusCount(audio, output) > 0 {
                self.component.activateBus(audio, output, 0, on);
            }
        }
    }
}

/// Call `IEditController::createView("editor")` and wrap the raw
/// pointer. Returns `None` when the plugin has no editor.
unsafe fn create_editor_view(controller: &ComPtr<IEditController>) -> Option<ComPtr<IPlugView>> {
    let raw = unsafe { controller.createView(ViewType::kEditor) };
    if raw.is_null() {
        return None;
    }
    unsafe { ComPtr::<IPlugView>::from_raw(raw) }
}

fn platform_type_for_handle(
    handle: truce_rack_core::editor::WindowHandle,
) -> (*const i8, *mut std::ffi::c_void) {
    use truce_rack_core::editor::WindowHandle;
    match handle {
        WindowHandle::NSView(p) => (kPlatformTypeNSView, p),
        WindowHandle::HWND(p) => (kPlatformTypeHWND, p),
        WindowHandle::X11(id) => (kPlatformTypeX11EmbedWindowID, id as *mut std::ffi::c_void),
    }
}

/// Run `factory.createInstance` for `I` and wrap the result as a
/// `ComPtr<I>`. The factory call uses the interface's `IID`
/// directly so the plugin returns the correct `*mut c_void`.
unsafe fn create_instance<I>(factory: &ComPtr<IPluginFactory>, cid: &TUID) -> Option<ComPtr<I>>
where
    I: vst3::Interface,
{
    let mut obj: *mut std::ffi::c_void = ptr::null_mut();
    // `com_scrape_types::Guid` and `TUID` share the same
    // `[i8; 16]` layout — reinterpret to avoid an extra copy.
    let iid_bytes: &TUID =
        unsafe { &*(std::ptr::from_ref::<vst3::com_scrape_types::Guid>(&I::IID).cast::<TUID>()) };
    let cid_ptr = cid.as_ptr();
    let iid_ptr = iid_bytes.as_ptr();
    if unsafe { factory.createInstance(cid_ptr, iid_ptr, &raw mut obj) } != kResultOk
        || obj.is_null()
    {
        return None;
    }
    unsafe { ComPtr::<I>::from_raw(obj.cast()) }
}

impl Drop for Vst3Plugin {
    fn drop(&mut self) {
        if self.processing {
            unsafe { self.processor.setProcessing(0) };
        }
        if self.active_layout.is_some() {
            unsafe { self.component.setActive(0) };
        }
        if let (Some(a), Some(b)) = (&self.component_cp, &self.controller_cp) {
            unsafe {
                a.disconnect(b.as_com_ref().as_ptr().cast());
                b.disconnect(a.as_com_ref().as_ptr().cast());
            }
        }
        let _ = unsafe { self.controller.setComponentHandler(ptr::null_mut()) };
        if self.separate_controller {
            unsafe { self.controller.terminate() };
        }
        unsafe { self.component.terminate() };
    }
}

impl PluginCore for Vst3Plugin {
    fn info(&self) -> &PluginInfo {
        &self.info
    }
    fn active_layout(&self) -> Option<&BusLayout> {
        self.active_layout.as_ref()
    }
    fn supported_layouts(&self) -> &[BusLayout] {
        &self.layouts
    }

    fn parameter_count(&self) -> usize {
        self.param_count
    }

    fn parameter_info(&self, index: usize) -> Result<ParameterInfo> {
        if index >= self.param_count {
            return Err(Error::InvalidParameter(index));
        }
        let mut info = empty_parameter_info();
        let i32_index = i32::try_from(index).map_err(|_| Error::InvalidParameter(index))?;
        if unsafe { self.controller.getParameterInfo(i32_index, &raw mut info) } != kResultOk {
            return Err(Error::InvalidParameter(index));
        }
        Ok(vst3_param_info_to_rack(&info))
    }

    fn parameter_value(&self, index: usize) -> Result<f64> {
        if index >= self.param_count {
            return Err(Error::InvalidParameter(index));
        }
        let mut info = empty_parameter_info();
        let i32_index = i32::try_from(index).map_err(|_| Error::InvalidParameter(index))?;
        if unsafe { self.controller.getParameterInfo(i32_index, &raw mut info) } != kResultOk {
            return Err(Error::InvalidParameter(index));
        }
        Ok(unsafe { self.controller.getParamNormalized(info.id) })
    }

    fn parameter_value_string(&self, index: usize, _value: f64) -> Result<String> {
        // VST3 exposes IEditController::getParamStringByValue —
        // wiring it requires a TChar (UTF-16) buffer round-trip.
        // Tracked as a follow-on to avoid pulling in a wide-char
        // dep here.
        let _ = index;
        Err(Error::Other("vst3 parameter_value_string TODO".into()))
    }

    fn set_parameter(&mut self, index: usize, value: f64) -> Result<()> {
        if index >= self.param_count {
            return Err(Error::InvalidParameter(index));
        }
        let mut info = empty_parameter_info();
        let i32_index = i32::try_from(index).map_err(|_| Error::InvalidParameter(index))?;
        if unsafe { self.controller.getParameterInfo(i32_index, &raw mut info) } != kResultOk {
            return Err(Error::InvalidParameter(index));
        }
        let clamped = value.clamp(0.0, 1.0);
        if unsafe { self.controller.setParamNormalized(info.id, clamped) } != kResultOk {
            return Err(Error::Other(
                "IEditController::setParamNormalized failed".into(),
            ));
        }
        if let Ok(mut q) = self.pending_edits.lock() {
            push_coalesced_edit(&mut q, info.id, clamped);
        }
        Ok(())
    }

    fn preset_count(&self) -> usize {
        // VST3 exposes presets via the `IUnitInfo` interface,
        // wired in a follow-on. Treat as zero for now.
        0
    }
    fn preset_info(&self, index: usize) -> Result<PresetInfo> {
        Err(Error::InvalidParameter(index))
    }
    fn load_preset(&mut self, _preset_number: i32) -> Result<()> {
        Err(Error::Other("vst3 preset loading not yet wired".into()))
    }

    fn save_state(&self) -> Result<Vec<u8>> {
        let stream = ComWrapper::new(MemoryStream::default());
        let stream_ptr = stream
            .to_com_ptr::<IBStream>()
            .ok_or_else(|| Error::Other("MemoryStream missing IBStream IID".into()))?;
        let status = unsafe { self.component.getState(stream_ptr.as_ptr()) };
        if status != kResultOk {
            return Err(Error::Other(format!(
                "IComponent::getState returned {status}"
            )));
        }
        Ok(stream.data.borrow().clone())
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<()> {
        let stream = ComWrapper::new(MemoryStream {
            data: std::cell::RefCell::new(bytes.to_vec()),
            position: std::cell::Cell::new(0),
        });
        let stream_ptr = stream
            .to_com_ptr::<IBStream>()
            .ok_or_else(|| Error::Other("MemoryStream missing IBStream IID".into()))?;
        let status = unsafe { self.component.setState(stream_ptr.as_ptr()) };
        if status != kResultOk {
            return Err(Error::Other(format!(
                "IComponent::setState returned {status}"
            )));
        }
        Ok(())
    }

    fn activate(
        &mut self,
        layout: BusLayout,
        sample_rate: f64,
        max_block_size: usize,
    ) -> Result<()> {
        self.apply_bus_arrangements();

        let mut setup = ProcessSetup {
            #[allow(clippy::cast_possible_wrap)]
            processMode: ProcessModes_::kRealtime as i32,
            #[allow(clippy::cast_possible_wrap)]
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            maxSamplesPerBlock: i32::try_from(max_block_size).unwrap_or(i32::MAX),
            sampleRate: sample_rate,
        };
        if unsafe { self.processor.setupProcessing(&raw mut setup) } != kResultOk {
            return Err(Error::Other(
                "IAudioProcessor::setupProcessing failed".into(),
            ));
        }
        // Activate the main audio buses. VST3 buses default to INACTIVE and must
        // be activated (while the component is still inactive) before processing.
        // Skipping this is a spec violation that leaves many plugins (LSP) either
        // outputting silence or passing audio through unprocessed — i.e. the FX
        // "doesn't route sound cleanly". We only feed the main bus (index 0) in
        // `process`, so we activate exactly that bus on each side.
        unsafe { self.activate_main_buses(true) };
        if unsafe { self.component.setActive(1) } != kResultOk {
            return Err(Error::Other("IComponent::setActive(true) failed".into()));
        }
        self.capture_process_bus_counts();
        // setProcessing(true) is advisory: the VST3 SDK lets plugins return
        // kNotImplemented (or, like LSP-Plugins, kResultFalse) here without it
        // being an error. Treating a non-OK return as fatal wrongly refused to
        // load those plugins entirely (their FX slot never activated, so their
        // editor could never be opened). Log and continue; process() still runs.
        let sp = unsafe { self.processor.setProcessing(1) };
        if sp != kResultOk {
            eprintln!(
                "truce-rack-vst3: IAudioProcessor::setProcessing(true) returned {sp} (non-fatal, continuing)"
            );
        }
        self.processing = true;
        self.active_layout = Some(layout);
        Ok(())
    }

    fn deactivate(&mut self) {
        if self.processing {
            unsafe { self.processor.setProcessing(0) };
            self.processing = false;
        }
        if self.active_layout.is_some() {
            unsafe { self.component.setActive(0) };
            unsafe { self.activate_main_buses(false) };
        }
        self.active_layout = None;
    }
    fn is_active(&self) -> bool {
        self.active_layout.is_some()
    }

    fn editor(&mut self) -> Option<&mut dyn truce_rack_core::editor::PluginEditor> {
        if !self.info.has_editor {
            return None;
        }
        Some(self)
    }
}

impl truce_rack_core::editor::PluginEditor for Vst3Plugin {
    fn open(
        &mut self,
        parent: truce_rack_core::editor::WindowHandle,
        _scale: f64,
    ) -> truce_rack_core::error::Result<()> {
        if self.editor_open {
            return Ok(());
        }
        let view = unsafe { create_editor_view(&self.controller) }
            .ok_or_else(|| Error::Other("IEditController::createView returned NULL".into()))?;
        let (type_str, parent_ptr) = platform_type_for_handle(parent);
        if unsafe { view.isPlatformTypeSupported(type_str) } != kResultOk {
            return Err(Error::Other(
                "IPlugView::isPlatformTypeSupported returned false".into(),
            ));
        }

        // Linux: a VST3 editor only receives input if the host installs an
        // `IPlugFrame` that also implements `Linux::IRunLoop`, then pumps the
        // fds/timers the plugin registers through it. Install the frame BEFORE
        // `attached` so the plugin can register during attach. Without this the
        // editor paints once but never processes mouse/keyboard events.
        #[cfg(target_os = "linux")]
        {
            let state =
                std::sync::Arc::new(std::sync::Mutex::new(run_loop::RunLoopState::default()));
            let frame_obj =
                ComWrapper::new(run_loop::HostPlugFrame::new(std::sync::Arc::clone(&state)));
            if let Some(frame_ptr) = frame_obj.to_com_ptr::<IPlugFrame>() {
                unsafe { view.setFrame(frame_ptr.as_ptr()) };
                self.frame = Some(frame_ptr);
                self.run_loop = Some(state);
            }
        }

        if unsafe { view.attached(parent_ptr, type_str) } != kResultOk {
            #[cfg(target_os = "linux")]
            {
                unsafe { view.setFrame(ptr::null_mut()) };
                self.frame = None;
                self.run_loop = None;
            }
            return Err(Error::Other("IPlugView::attached returned non-OK".into()));
        }
        self.view = Some(view);
        self.editor_open = true;
        Ok(())
    }

    fn close(&mut self) {
        if let Some(view) = self.view.take() {
            unsafe { view.removed() };
            // Detach the frame after `removed` (the plugin unregisters its
            // handlers through the still-installed run loop during `removed`).
            #[cfg(target_os = "linux")]
            unsafe {
                view.setFrame(ptr::null_mut())
            };
        }
        #[cfg(target_os = "linux")]
        {
            self.frame = None;
            self.run_loop = None;
        }
        self.editor_open = false;
    }

    fn is_open(&self) -> bool {
        self.editor_open
    }

    fn size(&self) -> Option<(u32, u32)> {
        let view = self.view.as_ref()?;
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { view.getSize(&raw mut rect) } != kResultOk {
            return None;
        }
        let w = u32::try_from(rect.right - rect.left).ok()?;
        let h = u32::try_from(rect.bottom - rect.top).ok()?;
        Some((w, h))
    }

    fn is_resizable(&self) -> bool {
        let Some(view) = self.view.as_ref() else {
            return false;
        };
        unsafe { view.canResize() == kResultOk }
    }

    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        let view = self.view.as_ref()?;
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: i32::try_from(width).ok()?,
            bottom: i32::try_from(height).ok()?,
        };
        // Plugins may snap to a constraint via checkSizeConstraint.
        let _ = unsafe { view.checkSizeConstraint(&raw mut rect) };
        if unsafe { view.onSize(&raw mut rect) } != kResultOk {
            return None;
        }
        let w = u32::try_from(rect.right - rect.left).ok()?;
        let h = u32::try_from(rect.bottom - rect.top).ok()?;
        Some((w, h))
    }

    fn show(&mut self) {
        // VST3 attaches once and stays visible — no show/hide
        // separate from attached/removed.
    }

    fn hide(&mut self) {
        // Same as show — VST3 has no distinct hide.
    }

    fn on_idle(&mut self) {
        // Linux: drive the plugin's registered fds/timers so its editor
        // processes X11 input and repaints. No-op on other platforms.
        #[cfg(target_os = "linux")]
        if let Some(state) = &self.run_loop {
            run_loop::pump(state);
        }
    }
}

fn empty_parameter_info() -> Vst3ParameterInfo {
    Vst3ParameterInfo {
        id: 0,
        title: [0; 128],
        shortTitle: [0; 128],
        units: [0; 128],
        stepCount: 0,
        defaultNormalizedValue: 0.0,
        unitId: 0,
        flags: 0,
    }
}

fn vst3_param_info_to_rack(info: &Vst3ParameterInfo) -> ParameterInfo {
    let name = string128_to_string(&info.title);
    let short_name = string128_to_string(&info.shortTitle);
    let unit = string128_to_string(&info.units);
    let mut flags = truce_rack_core::info::ParameterFlags::empty();
    if info.flags & ParameterFlags_::kIsBypass != 0 {
        flags |= truce_rack_core::info::ParameterFlags::BYPASS;
    }
    if info.flags & ParameterFlags_::kCanAutomate != 0 {
        flags |= truce_rack_core::info::ParameterFlags::AUTOMATABLE;
    }
    if info.flags & ParameterFlags_::kIsHidden != 0 {
        flags |= truce_rack_core::info::ParameterFlags::HIDDEN;
    }
    if info.flags & ParameterFlags_::kIsReadOnly != 0 {
        flags |= truce_rack_core::info::ParameterFlags::READ_ONLY;
    }
    if info.flags & ParameterFlags_::kIsList != 0 {
        flags |= truce_rack_core::info::ParameterFlags::ENUMERATED;
    }
    ParameterInfo {
        id: info.id,
        name,
        short_name,
        unit,
        min: 0.0,
        max: 1.0,
        default: info.defaultNormalizedValue,
        step_count: u32::try_from(info.stepCount).unwrap_or(0),
        flags,
    }
}

/// VST3 `String128` is `[char16; 128]` (UTF-16). Walk the slice
/// until the first NUL and decode to UTF-8.
fn string128_to_string(buf: &[u16; 128]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Translate a host [`TransportInfo`] snapshot into Steinberg's
/// `Vst::ProcessContext`. Only the fields the host reported get
/// their `k…Valid` flag set; everything else stays zero so the
/// plugin treats it as absent.
// `StatesAndFlags` is `c_int` or `c_uint` depending on platform, so
// the `as u32` casts are only redundant on some targets.
#[allow(clippy::unnecessary_cast)]
fn build_vst3_context(t: &TransportInfo, sample_rate: f64) -> Vst3ProcessContext {
    // SAFETY: ProcessContext is a repr(C) aggregate of integers,
    // floats, and small POD sub-structs (Chord, FrameRate). An
    // all-zero value is the valid "no flags set" state; we then
    // fill in the fields the host actually reported.
    let mut ctx: Vst3ProcessContext = unsafe { std::mem::zeroed() };
    ctx.sampleRate = sample_rate;

    let mut state: u32 = 0;
    if let Some(tempo) = t.tempo_bpm {
        ctx.tempo = tempo;
        state |= StatesAndFlags_::kTempoValid as u32;
    }
    if let Some((num, den)) = t.time_signature {
        ctx.timeSigNumerator = i32::try_from(num).unwrap_or(4);
        ctx.timeSigDenominator = i32::try_from(den).unwrap_or(4);
        state |= StatesAndFlags_::kTimeSigValid as u32;
    }
    if let Some(beats) = t.song_position_beats {
        // projectTimeMusic is in quarter notes (TQuarterNotes = f64).
        ctx.projectTimeMusic = beats;
        state |= StatesAndFlags_::kProjectTimeMusicValid as u32;
    }
    if let Some(samples) = t.song_position_samples {
        ctx.projectTimeSamples = samples;
    }
    if let Some(bar) = t.bar_start_beats {
        ctx.barPositionMusic = bar;
        state |= StatesAndFlags_::kBarPositionValid as u32;
    }
    if t.playing {
        state |= StatesAndFlags_::kPlaying as u32;
    }
    if t.recording {
        state |= StatesAndFlags_::kRecording as u32;
    }
    if t.loop_active {
        state |= StatesAndFlags_::kCycleActive as u32;
    }
    ctx.state = state;
    ctx
}

impl Plugin<f32> for Vst3Plugin {
    fn process(
        &mut self,
        buffer: &mut AudioBuffer<'_, f32>,
        events: &EventList,
        context: &mut ProcessContext<'_>,
    ) -> Result<ProcessStatus> {
        if !self.is_active() {
            return Err(Error::NotActivated);
        }
        let frames = buffer.num_frames();

        let mut edits = match self.pending_edits.lock() {
            Ok(mut g) => std::mem::take(&mut *g),
            Err(_) => Vec::new(),
        };
        for event in events {
            if let truce_rack_core::events::EventBody::ParamValue { param_id, value } = event.body {
                push_coalesced_edit(&mut edits, param_id, value);
            }
        }
        let mut queue_ptrs = Vec::with_capacity(edits.len());
        for (id, value) in edits {
            let queue = ComWrapper::new(HostParamQueue {
                id,
                points: vec![(0, value)],
            });
            if let Some(ptr) = queue.to_com_ptr::<IParamValueQueue>() {
                queue_ptrs.push(ptr);
            }
        }
        let input_changes_wrapper = ComWrapper::new(HostParameterChanges {
            queues: RefCell::new(queue_ptrs),
        });
        let input_changes_ptr = input_changes_wrapper
            .to_com_ptr::<IParameterChanges>()
            .ok_or_else(|| Error::Other("HostParameterChanges missing IParameterChanges IID".into()))?;

        // Build an IEventList for the plugin's inputEvents slot.
        // We translate truce-rack MIDI events to VST3 Event structs.
        let mut translated = EventBuffer::default();
        for event in events {
            translated.push_rack(event);
        }
        let input_events_wrapper = ComWrapper::new(EventList3 {
            events: std::cell::RefCell::new(translated.events),
        });
        let input_events_ptr = input_events_wrapper
            .to_com_ptr::<IEventList>()
            .ok_or_else(|| Error::Other("EventList3 missing IEventList IID".into()))?;
        let output_events_wrapper = ComWrapper::new(EventList3::default());
        let output_events_ptr = output_events_wrapper
            .to_com_ptr::<IEventList>()
            .ok_or_else(|| Error::Other("EventList3 missing IEventList IID".into()))?;

        let main_inputs = buffer.main_inputs();
        let mut input_ptrs: Vec<*mut f32> =
            main_inputs.iter().map(|c| c.as_ptr().cast_mut()).collect();
        let input_bus = AudioBusBuffers {
            numChannels: i32::try_from(input_ptrs.len()).unwrap_or(0),
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: input_ptrs.as_mut_ptr(),
            },
        };

        let main_outputs = buffer.main_outputs();
        let mut output_ptrs: Vec<*mut f32> =
            main_outputs.iter_mut().map(|c| c.as_mut_ptr()).collect();
        let output_bus = AudioBusBuffers {
            numChannels: i32::try_from(output_ptrs.len()).unwrap_or(0),
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: output_ptrs.as_mut_ptr(),
            },
        };
        let mut input_buses = audio_bus_list(self.audio_in_buses, &input_bus);
        let mut output_buses = audio_bus_list(self.audio_out_buses, &output_bus);

        // Build the transport context up front so its backing
        // struct outlives the process call.
        let mut process_context = context
            .transport
            .map(|t| build_vst3_context(&t, context.sample_rate));

        let mut data = ProcessData {
            #[allow(clippy::cast_possible_wrap)]
            processMode: ProcessModes_::kRealtime as i32,
            #[allow(clippy::cast_possible_wrap)]
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: i32::try_from(frames).unwrap_or(i32::MAX),
            numInputs: self.audio_in_buses,
            numOutputs: self.audio_out_buses,
            inputs: if self.audio_in_buses > 0 {
                input_buses.as_mut_ptr()
            } else {
                ptr::null_mut()
            },
            outputs: if self.audio_out_buses > 0 {
                output_buses.as_mut_ptr()
            } else {
                ptr::null_mut()
            },
            inputParameterChanges: input_changes_ptr.as_ptr(),
            outputParameterChanges: ptr::null_mut::<IParameterChanges>(),
            inputEvents: input_events_ptr.as_ptr(),
            outputEvents: output_events_ptr.as_ptr(),
            processContext: process_context
                .as_mut()
                .map_or(ptr::null_mut(), std::ptr::from_mut),
        };

        let processor_ptr = self.processor.as_ptr();
        let status = run_audio_block_with::<Vst3Plugin, i32>(FORMAT, -1, || unsafe {
            ((*(*processor_ptr).vtbl).process)(processor_ptr, &raw mut data)
        });
        if status == kResultOk {
            Ok(ProcessStatus::Continue)
        } else {
            Ok(ProcessStatus::Error)
        }
    }
}

// ---------------------------------------------------------------------------
// EventList3 — in-memory IEventList impl for MIDI in/out.
// ---------------------------------------------------------------------------

/// Translation buffer for truce-rack-core `EventList` → VST3 `Event[]`.
#[derive(Default)]
struct EventBuffer {
    events: Vec<Event>,
}

impl EventBuffer {
    fn push_rack(&mut self, event: &truce_rack_core::events::Event) {
        use truce_rack_core::events::{EventBody, MidiData};
        let offset = i32::try_from(event.sample_offset).unwrap_or(i32::MAX);
        let EventBody::Midi(body) = event.body else {
            return;
        };
        let header = |type_: u16| Event {
            busIndex: 0,
            sampleOffset: offset,
            ppqPosition: 0.0,
            flags: 0,
            r#type: type_,
            __field0: Event__type0 {
                noteOn: NoteOnEvent {
                    channel: 0,
                    pitch: 0,
                    tuning: 0.0,
                    velocity: 0.0,
                    length: 0,
                    noteId: -1,
                },
            },
        };
        match body {
            MidiData::NoteOn {
                channel,
                note,
                velocity,
            } => {
                let mut ev = header(u16::try_from(EventTypes_::kNoteOnEvent).unwrap_or(0));
                ev.__field0 = Event__type0 {
                    noteOn: NoteOnEvent {
                        channel: i16::from(channel),
                        pitch: i16::from(note),
                        tuning: 0.0,
                        velocity: f32::from(velocity) / 127.0,
                        length: 0,
                        noteId: -1,
                    },
                };
                self.events.push(ev);
            }
            MidiData::NoteOff {
                channel,
                note,
                velocity,
            } => {
                let mut ev = header(u16::try_from(EventTypes_::kNoteOffEvent).unwrap_or(0));
                ev.__field0 = Event__type0 {
                    noteOff: NoteOffEvent {
                        channel: i16::from(channel),
                        pitch: i16::from(note),
                        velocity: f32::from(velocity) / 127.0,
                        noteId: -1,
                        tuning: 0.0,
                    },
                };
                self.events.push(ev);
            }
            MidiData::PolyAftertouch {
                channel,
                note,
                pressure,
            } => {
                let mut ev = header(u16::try_from(EventTypes_::kPolyPressureEvent).unwrap_or(0));
                ev.__field0 = Event__type0 {
                    polyPressure: PolyPressureEvent {
                        channel: i16::from(channel),
                        pitch: i16::from(note),
                        pressure: f32::from(pressure) / 127.0,
                        noteId: -1,
                    },
                };
                self.events.push(ev);
            }
            // VST3 routes CC / ProgramChange / ChannelAftertouch /
            // PitchBend / Sysex through IParameterChanges or
            // IMidiMapping rather than IEventList. Wiring those is
            // a follow-on; for hosting test purposes notes are the
            // primary need.
            _ => {}
        }
    }
}

#[derive(Default)]
struct EventList3 {
    events: std::cell::RefCell<Vec<Event>>,
}

impl Class for EventList3 {
    type Interfaces = (IEventList,);
}

#[allow(clippy::cast_sign_loss)]
impl IEventListTrait for EventList3 {
    unsafe fn getEventCount(&self) -> i32 {
        i32::try_from(self.events.borrow().len()).unwrap_or(i32::MAX)
    }

    unsafe fn getEvent(&self, index: i32, out: *mut Event) -> i32 {
        if out.is_null() || index < 0 {
            return -1;
        }
        let events = self.events.borrow();
        let Some(event) = events.get(index as usize) else {
            return -1;
        };
        unsafe { *out = *event };
        kResultOk
    }

    unsafe fn addEvent(&self, event: *mut Event) -> i32 {
        if event.is_null() {
            return -1;
        }
        self.events.borrow_mut().push(unsafe { *event });
        kResultOk
    }
}

// ---------------------------------------------------------------------------
// MemoryStream — in-memory IBStream impl for state save/load.
// ---------------------------------------------------------------------------

/// Backing storage for the `IBStream` we hand to
/// `IComponent::setState` / `getState`. The plugin reads and
/// writes through `read`/`write`; the host inspects
/// `data` / `position` after the call.
#[derive(Default)]
struct MemoryStream {
    data: std::cell::RefCell<Vec<u8>>,
    position: std::cell::Cell<usize>,
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(
        &self,
        buffer: *mut std::ffi::c_void,
        num_bytes: i32,
        num_bytes_read: *mut i32,
    ) -> i32 {
        if buffer.is_null() || num_bytes < 0 {
            return -1;
        }
        let pos = self.position.get();
        #[allow(clippy::cast_sign_loss)]
        let want = num_bytes as usize;
        let data = self.data.borrow();
        let available = data.len().saturating_sub(pos);
        let take = want.min(available);
        if take > 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr().add(pos), buffer.cast::<u8>(), take);
            }
        }
        self.position.set(pos + take);
        if !num_bytes_read.is_null() {
            unsafe {
                *num_bytes_read = i32::try_from(take).unwrap_or(i32::MAX);
            }
        }
        kResultOk
    }

    unsafe fn write(
        &self,
        buffer: *mut std::ffi::c_void,
        num_bytes: i32,
        num_bytes_written: *mut i32,
    ) -> i32 {
        if buffer.is_null() || num_bytes < 0 {
            return -1;
        }
        let pos = self.position.get();
        #[allow(clippy::cast_sign_loss)]
        let want = num_bytes as usize;
        let mut data = self.data.borrow_mut();
        if data.len() < pos + want {
            data.resize(pos + want, 0);
        }
        unsafe {
            std::ptr::copy_nonoverlapping(buffer.cast::<u8>(), data.as_mut_ptr().add(pos), want);
        }
        self.position.set(pos + want);
        if !num_bytes_written.is_null() {
            unsafe {
                *num_bytes_written = i32::try_from(want).unwrap_or(i32::MAX);
            }
        }
        kResultOk
    }

    #[allow(clippy::cast_possible_wrap)]
    unsafe fn seek(&self, pos: i64, mode: i32, result: *mut i64) -> i32 {
        // VST3 SDK SeekMode: 0 = `SeekSet`, 1 = `SeekCur`, 2 = `SeekEnd`.
        let data_len = self.data.borrow().len() as i64;
        let current = self.position.get() as i64;
        let new_pos = match mode {
            0 => pos,
            1 => current + pos,
            2 => data_len + pos,
            _ => return -1,
        };
        if new_pos < 0 {
            return -1;
        }
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        self.position.set(new_pos as usize);
        if !result.is_null() {
            unsafe {
                *result = new_pos;
            }
        }
        kResultOk
    }

    #[allow(clippy::cast_possible_wrap)]
    unsafe fn tell(&self, pos: *mut i64) -> i32 {
        if pos.is_null() {
            return -1;
        }
        unsafe {
            *pos = self.position.get() as i64;
        }
        kResultOk
    }
}

/// Linux host run loop: `IPlugFrame` + `Linux::IRunLoop` implementation and the
/// idle pump that drives the plugin editor's registered fds and timers.
///
/// VST3 editors on Linux have no message thread of their own; the plugin
/// registers its X11 connection fd (and JUCE's internal event pipes) plus one or
/// more timers with the host's `IRunLoop`, and expects the host to call
/// `onFDIsSet` / `onTimer`. `pump` is invoked from `PluginEditor::on_idle`, which
/// Motif calls every UI frame. Without it the editor renders but never sees mouse
/// or keyboard input.
#[cfg(target_os = "linux")]
mod run_loop {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use vst3::Class;
    use vst3::Steinberg::Linux::{
        FileDescriptor, IEventHandler, IRunLoop, IRunLoopTrait, ITimerHandler, TimerInterval,
    };
    use vst3::Steinberg::{
        IPlugFrame, IPlugFrameTrait, IPlugView, ViewRect, kResultOk, tresult,
    };

    /// A file-descriptor handler the plugin registered. The `*mut IEventHandler`
    /// is stored as `usize` so the state stays `Send` (it is only ever touched on
    /// the UI thread).
    #[derive(Clone, Copy)]
    struct EventReg {
        handler: usize,
        fd: FileDescriptor,
    }

    /// A periodic timer the plugin registered.
    struct TimerReg {
        handler: usize,
        interval: Duration,
        next: Instant,
    }

    /// Shared registry of the plugin's fds/timers, mutated from the `IRunLoop`
    /// callbacks and drained by [`pump`]. Both run on the UI thread.
    #[derive(Default)]
    pub(crate) struct RunLoopState {
        events: Vec<EventReg>,
        timers: Vec<TimerReg>,
        /// Last size the plugin asked for via `resizeView` (width, height in px).
        /// Exposed for a future host-driven window resize; currently informational.
        pub(crate) pending_resize: Option<(i32, i32)>,
    }

    /// Host object passed to the plugin via `IPlugView::setFrame`. Implements
    /// both `IPlugFrame` (resize callback) and `Linux::IRunLoop` (fd/timer
    /// registration) so the plugin's `queryInterface(IRunLoop)` succeeds.
    pub(crate) struct HostPlugFrame {
        state: Arc<Mutex<RunLoopState>>,
    }

    impl HostPlugFrame {
        pub(crate) fn new(state: Arc<Mutex<RunLoopState>>) -> Self {
            Self { state }
        }
    }

    impl Class for HostPlugFrame {
        type Interfaces = (IPlugFrame, IRunLoop);
    }

    impl IPlugFrameTrait for HostPlugFrame {
        unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
            if view.is_null() || new_size.is_null() {
                return kResultOk;
            }
            let rect = unsafe { *new_size };
            if let Ok(mut st) = self.state.lock() {
                st.pending_resize = Some((rect.right - rect.left, rect.bottom - rect.top));
            }
            // Accept the requested size back to the view. The parent container
            // window tracks the child, so confirming the size is enough here.
            unsafe { ((*(*view).vtbl).onSize)(view, new_size) };
            kResultOk
        }
    }

    impl IRunLoopTrait for HostPlugFrame {
        unsafe fn registerEventHandler(
            &self,
            handler: *mut IEventHandler,
            fd: FileDescriptor,
        ) -> tresult {
            if handler.is_null() {
                return kResultOk;
            }
            if let Ok(mut st) = self.state.lock() {
                let key = handler as usize;
                if !st.events.iter().any(|e| e.handler == key && e.fd == fd) {
                    st.events.push(EventReg { handler: key, fd });
                }
            }
            kResultOk
        }

        unsafe fn unregisterEventHandler(&self, handler: *mut IEventHandler) -> tresult {
            if let Ok(mut st) = self.state.lock() {
                let key = handler as usize;
                st.events.retain(|e| e.handler != key);
            }
            kResultOk
        }

        unsafe fn registerTimer(
            &self,
            handler: *mut ITimerHandler,
            milliseconds: TimerInterval,
        ) -> tresult {
            if handler.is_null() {
                return kResultOk;
            }
            let interval = Duration::from_millis(milliseconds.max(1));
            if let Ok(mut st) = self.state.lock() {
                st.timers.push(TimerReg {
                    handler: handler as usize,
                    interval,
                    next: Instant::now() + interval,
                });
            }
            kResultOk
        }

        unsafe fn unregisterTimer(&self, handler: *mut ITimerHandler) -> tresult {
            if let Ok(mut st) = self.state.lock() {
                let key = handler as usize;
                st.timers.retain(|t| t.handler != key);
            }
            kResultOk
        }
    }

    /// Drive one idle tick: dispatch readable fds and due timers to the plugin.
    ///
    /// Registrations are snapshotted under the lock and dispatched with the lock
    /// released, because the plugin may register/unregister handlers re-entrantly
    /// from inside `onFDIsSet` / `onTimer`. Each handler is re-checked against the
    /// live registry immediately before it is called so a handler unregistered
    /// earlier in the same tick is never invoked on a stale pointer.
    pub(crate) fn pump(state: &Arc<Mutex<RunLoopState>>) {
        let now = Instant::now();
        let (events, due_timers): (Vec<EventReg>, Vec<usize>) = {
            let mut st = match state.lock() {
                Ok(st) => st,
                Err(_) => return,
            };
            let events = st.events.clone();
            let mut due = Vec::new();
            for timer in st.timers.iter_mut() {
                if now >= timer.next {
                    due.push(timer.handler);
                    // Advance to the next tick from now, dropping any missed
                    // ticks so a slow frame cannot cause a burst of callbacks.
                    timer.next = now + timer.interval;
                }
            }
            (events, due)
        };

        if !events.is_empty() {
            let mut pfds: Vec<libc::pollfd> = events
                .iter()
                .map(|e| libc::pollfd {
                    fd: e.fd,
                    events: libc::POLLIN,
                    revents: 0,
                })
                .collect();
            let ready = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, 0) };
            if ready > 0 {
                for (pfd, reg) in pfds.iter().zip(events.iter()) {
                    let signalled =
                        pfd.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0;
                    if signalled && is_event_registered(state, reg.handler, reg.fd) {
                        let handler = reg.handler as *mut IEventHandler;
                        unsafe { ((*(*handler).vtbl).onFDIsSet)(handler, reg.fd) };
                    }
                }
            }
        }

        for handler_key in due_timers {
            if is_timer_registered(state, handler_key) {
                let handler = handler_key as *mut ITimerHandler;
                unsafe { ((*(*handler).vtbl).onTimer)(handler) };
            }
        }
    }

    fn is_event_registered(
        state: &Arc<Mutex<RunLoopState>>,
        handler: usize,
        fd: FileDescriptor,
    ) -> bool {
        state
            .lock()
            .map(|st| st.events.iter().any(|e| e.handler == handler && e.fd == fd))
            .unwrap_or(false)
    }

    fn is_timer_registered(state: &Arc<Mutex<RunLoopState>>, handler: usize) -> bool {
        state
            .lock()
            .map(|st| st.timers.iter().any(|t| t.handler == handler))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuid_hex_roundtrip() {
        let cid: TUID = [
            0x01, 0x23, 0x45, 0x67, -0x10, -0x10, -0x10, -0x10, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let hex = tuid_to_hex(&cid);
        let parsed = hex_to_tuid(&hex).expect("parse");
        assert_eq!(parsed, cid);
    }

    #[test]
    fn char8_skips_trailing_nul() {
        let mut arr = [0i8; 16];
        for (i, &b) in b"Hello".iter().enumerate() {
            // ASCII byte → i8 always fits losslessly; the cast is
            // bit-pattern-identical for `b` < 128.
            arr[i] = i8::try_from(b).expect("ASCII byte fits in i8");
        }
        assert_eq!(char8_array_to_string(&arr), "Hello");
    }

    #[test]
    fn vst3_subcategory_instrument_vs_fx() {
        let (cat, midi) = vst3_role_from_subcategories("Instrument|Synth");
        assert_eq!(cat, PluginCategory::Instrument);
        assert!(midi);
        let (cat, midi) = vst3_role_from_subcategories("Fx|Filter");
        assert_eq!(cat, PluginCategory::Effect);
        assert!(!midi);
    }

    #[test]
    fn vst3_name_fallback_serum_vs_fx() {
        let (cat, midi) = vst3_role_from_name("Serum2");
        assert_eq!(cat, PluginCategory::Instrument);
        assert!(midi);
        let (cat, midi) = vst3_role_from_name("Serum2 FX");
        assert_eq!(cat, PluginCategory::Effect);
        assert!(!midi);
    }

    #[test]
    fn empty_main_output_asks_for_stereo_other_buses_stay() {
        assert_eq!(
            speaker_arrangement_for_activate(0, 0, true),
            STEREO_ARRANGEMENT
        );
        assert_eq!(speaker_arrangement_for_activate(0, 0x03, true), 0x03);
        assert_eq!(speaker_arrangement_for_activate(1, 0, true), 0);
        assert_eq!(speaker_arrangement_for_activate(0, 0, false), 0);
        assert_eq!(speaker_arrangement_for_activate(0, 0x03, false), 0x03);
    }

    #[test]
    fn hosted_bus_count_clamps_to_map() {
        assert_eq!(hosted_bus_count(-1), 0);
        assert_eq!(hosted_bus_count(0), 0);
        assert_eq!(hosted_bus_count(2), 2);
        assert_eq!(hosted_bus_count(100), MAX_AUDIO_BUSES);
    }

    #[test]
    fn audio_bus_list_matches_count_and_silences_extras() {
        let main = AudioBusBuffers {
            numChannels: 2,
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: ptr::null_mut(),
            },
        };
        assert!(audio_bus_list(0, &main).is_empty());
        let buses = audio_bus_list(2, &main);
        assert_eq!(buses.len(), 2);
        assert_eq!(buses[0].numChannels, 2);
        assert_eq!(buses[1].numChannels, 0);
    }

    #[test]
    fn coalesced_edits_keep_last_value_per_id() {
        let mut q = Vec::new();
        push_coalesced_edit(&mut q, 1, 0.2);
        push_coalesced_edit(&mut q, 2, 0.5);
        push_coalesced_edit(&mut q, 1, 0.9);
        assert_eq!(q, vec![(1, 0.9), (2, 0.5)]);
    }
}
