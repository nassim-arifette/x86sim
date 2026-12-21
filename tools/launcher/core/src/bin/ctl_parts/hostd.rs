//! `x86sim ctl hostd STATE DEVICE [--audio SOCK] [--mdns SOCK] [--camera SOCK] [--jetsam]`
use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;
use x86sim_core::services::hostd::{self, HostdOpts};

#[derive(Parser)]
struct Args {
    state: PathBuf,
    device: PathBuf,
    #[arg(long)]
    audio: Option<PathBuf>,
    #[arg(long)]
    mdns: Option<PathBuf>,
    #[arg(long)]
    camera: Option<PathBuf>,
    #[arg(long)]
    jetsam: bool,
}

pub fn main(a: Vec<String>) -> Result<i32> {
    let a: Args = super::parse("x86sim ctl hostd", a);
    hostd::run(HostdOpts {
        state_dir: a.state,
        device_dir: a.device,
        audio_sock: a.audio,
        mdns_sock: a.mdns,
        camera_sock: a.camera,
        jetsam: a.jetsam,
    })?;
    Ok(0)
}
