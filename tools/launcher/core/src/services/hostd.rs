//! Consolidated per-phone host service daemon (`x86sim ctl hostd`): merges
//! `simaudio`, `mdnsresponder`, `jetsam`, and optional `simcam` into one OS
//! process so N concurrent phones do not spawn 4*N separate 62 MB binaries.
use anyhow::Result;
use std::path::PathBuf;
use std::thread;
use tracing::warn;

#[derive(Debug, Clone)]
pub struct HostdOpts {
    pub state_dir: PathBuf,
    pub device_dir: PathBuf,
    pub audio_sock: Option<PathBuf>,
    pub mdns_sock: Option<PathBuf>,
    pub camera_sock: Option<PathBuf>,
    pub jetsam: bool,
}

pub fn run(opts: HostdOpts) -> Result<()> {
    let mut handles = Vec::new();
    if let Some(sock) = opts.audio_sock {
        handles.push(
            thread::Builder::new()
                .name("hostd-audio".into())
                .spawn(move || {
                    if let Err(e) = super::simaudio::run(&sock) {
                        warn!(component = "simaudio", "exited: {e:#}");
                    }
                })?,
        );
    }
    if let Some(sock) = opts.mdns_sock {
        handles.push(
            thread::Builder::new()
                .name("hostd-mdns".into())
                .spawn(move || {
                    if let Err(e) = super::mdns::run(&sock) {
                        warn!(component = "mdns", "exited: {e:#}");
                    }
                })?,
        );
    }
    if let Some(sock) = opts.camera_sock {
        let dev = opts.device_dir.clone();
        handles.push(
            thread::Builder::new()
                .name("hostd-simcam".into())
                .spawn(move || {
                    if let Err(e) = super::simcam::run(&sock, &dev) {
                        warn!(component = "simcam", "exited: {e:#}");
                    }
                })?,
        );
    }
    if opts.jetsam {
        handles.push(
            thread::Builder::new()
                .name("hostd-jetsam".into())
                .spawn(move || {
                    if let Err(e) = super::jetsam::run(false, false, false) {
                        warn!(component = "jetsam", "exited: {e:#}");
                    }
                })?,
        );
    }
    for h in handles {
        let _ = h.join();
    }
    Ok(())
}
