//! Out-of-process plugin helper. Linux `dlopen` of yabridge chainloaders
//! belongs here so a Wine/bridge `abort()` cannot take down Motif.

use std::env;
use std::path::PathBuf;
use std::process;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("--scan") => scan(args.map(PathBuf::from).collect()),
        Some("--slot") => {
            let path = args.next().map(PathBuf::from).ok_or_else(|| {
                String::from("motif-plugin-host --slot requires a unix socket path")
            })?;
            prepare_slot_process();
            motif::engine::plugins::run_plugin_slot(&path)
        }
        _ => Err(String::from(
            "Usage: motif-plugin-host --scan <dir> [<dir> ...] | --slot <socket>",
        )),
    }
}

fn scan(paths: Vec<PathBuf>) -> Result<(), String> {
    if paths.is_empty() {
        return Err(String::from(
            "motif-plugin-host --scan requires at least one directory",
        ));
    }

    #[cfg(target_os = "linux")]
    {
        motif::engine::plugins::prepare_plugin_host_process();
        motif::engine::plugins::init_xlib_threads();
    }

    let report = motif::engine::plugins::scan_plugin_dirs_unrestricted(&paths);
    let json = serde_json::to_string(&report).map_err(|error| error.to_string())?;
    println!("{json}");
    Ok(())
}

fn prepare_slot_process() {
    #[cfg(target_os = "linux")]
    {
        motif::engine::plugins::prepare_plugin_host_process();
        motif::engine::plugins::init_xlib_threads();
        // Motif already dropped WAYLAND_DISPLAY on the forced-X11 path; keep the
        // child on the same XWayland stack even if a caller re-set it.
        std::env::remove_var("WAYLAND_DISPLAY");
        if std::env::var_os("EGL_PLATFORM").is_none() {
            std::env::set_var("EGL_PLATFORM", "x11");
        }
        if std::env::var_os("LSP_WS_LIB_GLXSURFACE").is_none() {
            std::env::set_var("LSP_WS_LIB_GLXSURFACE", "off");
        }
    }
}
