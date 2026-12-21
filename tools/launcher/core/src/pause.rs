//! Pausing a running device: every process of its boot runs in one systemd scope (boot::container::scope; the guests
//! and Darling's loaders are moved in by join_scope), and cgroup v2 freezes a cgroup as a whole. A paused phone takes
//! no CPU and keeps its memory, so it resumes where it was, at once, with no boot. The GPU helper (mtlvk) runs outside
//! the scope (one helper may serve several phones) and keeps serving the others.
//!
//! The freeze is the cgroup's own `cgroup.freeze` (not `systemctl freeze`, which needs systemd 254), so the state
//! lives in the kernel: whoever asks sees it, and it ends with the scope. A stop thaws first (instance::stop_container):
//! `darling shutdown` talks to a darlingserver that has to answer. Only a phone at its home screen can be paused: the
//! boot's stall watch (bootwatch) would read a frozen boot as stalled and restart it.
use crate::instance::{Instance, Monitor, Phase};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The scope's cgroup directory of the boot recorded in `st`, while it exists
fn scope_dir(st: &Path) -> Option<PathBuf> {
    let d = crate::oom::cgroup_dir(&crate::oom::unit(st)?);
    d.join("cgroup.freeze").exists().then_some(d)
}

/// The device whose state dir is `st` is paused (its scope frozen, or freezing)
pub fn paused(st: &Path) -> bool {
    scope_dir(st).is_some_and(|d| paused_dir(&d))
}

fn paused_dir(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("cgroup.freeze")).is_ok_and(|v| v.trim() == "1")
}

/// `frozen` of a cgroup.events file: every process of the cgroup is stopped
fn frozen(events: &str) -> Option<bool> {
    events.lines().find_map(|l| l.strip_prefix("frozen ")).map(|v| v.trim() == "1")
}

/// Freezes (`on`) or thaws the scope and waits up to 5 s for the kernel to say it is done
fn set(dir: &Path, on: bool) -> Result<()> {
    std::fs::write(dir.join("cgroup.freeze"), if on { "1" } else { "0" }).with_context(|| format!("writing {}", dir.join("cgroup.freeze").display()))?;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if std::fs::read_to_string(dir.join("cgroup.events")).ok().as_deref().and_then(frozen) == Some(on) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    // freezing waits for every task to reach a stop point (one in an uninterruptible disk read takes a moment): the
    // freeze is set and completes by itself
    if on {
        tracing::warn!("{}: not every process stopped within 5 s; the freeze completes when they do", dir.display());
        return Ok(());
    }
    bail!("{}: did not thaw within 5 s", dir.display())
}

/// The running device's scope and state directory, or why it cannot be paused / resumed
fn running_scope(inst: &Instance, what: &str) -> Result<(PathBuf, PathBuf)> {
    let s = Monitor::default().poll(std::slice::from_ref(inst)).into_iter().next().context("no status")?;
    match s.phase {
        Phase::Off => bail!("{}{}", inst.name, crate::ax::OFF_MARK),
        Phase::Stopping => bail!("{} is stopping", inst.name),
        Phase::Starting | Phase::Running if !s.home && !paused(&s.state_dir) => bail!("{} is still starting: {what} it once it reached its home screen", inst.name),
        _ => {}
    }
    let dir = scope_dir(&s.state_dir).with_context(|| format!("{} runs without its own systemd scope (no systemd user manager, or X86SIM_IO_MAX=0): it cannot be paused", inst.name))?;
    Ok((dir, s.state_dir))
}

fn pause_reclaim_enabled() -> bool {
    match std::env::var("X86SIM_PAUSE_RECLAIM").ok().as_deref() {
        Some("0" | "false" | "off" | "no") => false,
        Some("1" | "true" | "on" | "yes") => true,
        _ => std::env::var("X86SIM_MOBILE_RUNNER").is_ok_and(|v| v == "1"),
    }
}

fn parse_stat_bytes(stat: &str, key: &str) -> u64 {
    stat.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(' ')?.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// Computes the cgroup v2 `memory.reclaim` requests for a frozen scope.
/// Step 1 drops clean file pages (`swappiness=0`, zero swap I/O).
/// Step 2 (only when swap/zram is enabled on the scope) compresses cold anonymous
/// pages into zram so a paused phone takes ~25-35 MB physical RAM.
fn adaptive_reclaim_plan(current_bytes: u64, file_bytes: u64, swap_max: Option<&str>, pct: u64) -> Vec<String> {
    let aggressive = std::env::var("X86SIM_MOBILE_RUNNER").is_ok_and(|v| v == "1");
    adaptive_reclaim_plan_for(current_bytes, file_bytes, swap_max, pct, aggressive)
}

fn adaptive_reclaim_plan_for(current_bytes: u64, file_bytes: u64, swap_max: Option<&str>, pct: u64, aggressive: bool) -> Vec<String> {
    const MIB: u64 = 1024 * 1024;
    let swap_on = swap_max.is_some_and(|v| v.trim() != "0");
    let mut plan = Vec::new();
    let file_target_mb = if file_bytes > 0 {
        let num = if aggressive { file_bytes } else { file_bytes * 3 / 4 };
        (num / MIB).clamp(128, 4096)
    } else {
        512
    };
    plan.push(format!("{file_target_mb}M swappiness=0\n"));
    if swap_on {
        let pct = pct.clamp(10, if aggressive { 100 } else { 85 });
        let remaining_est = current_bytes.saturating_sub(file_target_mb * MIB);
        let base = if current_bytes > 0 { remaining_est.max(current_bytes / 2) } else { 512 * MIB };
        let anon_target_mb = ((base * pct / 100) / MIB).clamp(256, 4096);
        plan.push(format!("{anon_target_mb}M\n"));
    }
    plan
}

fn write_reclaim(dir: &Path, payload: &str) {
    let reclaim = dir.join("memory.reclaim");
    if !reclaim.exists() {
        return;
    }
    // Best-effort hint: partial reclaim returns EAGAIN and kernels without swappiness= return EINVAL.
    // Only retry without swappiness= on EINVAL so EAGAIN during a clean file reclaim never triggers swap.
    if let Err(e) = std::fs::write(&reclaim, payload) {
        if payload.contains("swappiness=") && e.raw_os_error() == Some(libc::EINVAL) {
            if let Some(size) = payload.split_whitespace().next() {
                let _ = std::fs::write(&reclaim, format!("{size}\n"));
            }
        } else {
            tracing::debug!(path = %reclaim.display(), "cgroup reclaim skipped: {e}");
        }
    }
}

/// Best-effort clean file-cache reclaim on a phone scope (e.g. right after
/// reaching Home so one-time boot page cache returns to the host immediately).
pub(crate) fn reclaim_file_cache(unit: &str, target_mb: u64) {
    let dir = crate::oom::cgroup_dir(unit);
    if target_mb == 0 || !dir.join("memory.reclaim").exists() {
        return;
    }
    write_reclaim(&dir, &format!("{target_mb}M swappiness=0\n"));
}

/// Best-effort dynamic clean file-cache reclaim sized as a percentage of the scope's
/// current `memory.stat:file` bytes (`swappiness=0`, zero swap I/O).
pub(crate) fn reclaim_file_cache_pct(unit: &str, pct: u64) {
    const MIB: u64 = 1024 * 1024;
    let dir = crate::oom::cgroup_dir(unit);
    if pct == 0 || !dir.join("memory.reclaim").exists() {
        return;
    }
    let stat = std::fs::read_to_string(dir.join("memory.stat")).unwrap_or_default();
    let file_bytes = parse_stat_bytes(&stat, "file");
    let pct = pct.clamp(10, 95);
    let target_mb = if file_bytes > 0 {
        ((file_bytes * pct / 100) / MIB).clamp(128, 4096)
    } else {
        512
    };
    write_reclaim(&dir, &format!("{target_mb}M swappiness=0\n"));
}

/// Returns true if a GPU helper scope maps a hardware/WDDM Vulkan driver whose UMD
/// anonymous allocations must not be forcibly swapped out by cgroup `memory.reclaim`.
fn is_hw_gpu_scope(dir: &Path) -> bool {
    let Ok(procs) = std::fs::read_to_string(dir.join("cgroup.procs")) else { return false };
    for line in procs.lines() {
        let Ok(pid) = line.trim().parse::<u32>() else { continue };
        let Ok(maps) = std::fs::read_to_string(format!("/proc/{pid}/maps")) else { continue };
        if maps.contains("libvulkan_dzn")
            || maps.contains("libigd12")
            || maps.contains("/dev/dxg")
            || maps.contains("libnvidia")
            || maps.contains("libvulkan_radeon")
            || maps.contains("libvulkan_intel")
            || maps.contains("/dev/dri/renderD")
        {
            return true;
        }
    }
    false
}

/// If every active phone scope under x86sim.slice is frozen, reclaim cold pages
/// from shared GPU helper scopes (`x86sim-mtlvk*.scope`) as well.
fn reclaim_idle_gpu_helpers(slice_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(slice_dir) else { return };
    let mut mtlvk_scopes = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("x86sim-") || !name.ends_with(".scope") {
            continue;
        }
        let path = entry.path();
        if name.starts_with("x86sim-mtlvk") {
            mtlvk_scopes.push(path);
        } else if path.join("cgroup.freeze").exists() && !paused_dir(&path) {
            // Another phone is still actively running; leave shared GPU helpers hot.
            return;
        }
    }
    for dir in mtlvk_scopes {
        write_reclaim(&dir, "128M swappiness=0\n");
        if is_hw_gpu_scope(&dir) {
            // Hardware/WSL2 Dozen UMDs map WDDM/DMA structures in anon memory; OP_SUSPEND_SCOPE
            // already evicted VRAM proxies and trimmed glibc arenas safely without force-swapping UMD state.
            continue;
        }
        let swap_max = std::fs::read_to_string(dir.join("memory.swap.max")).ok();
        if swap_max.as_deref().is_some_and(|v| v.trim() != "0") {
            write_reclaim(&dir, "256M\n");
        }
    }
}

/// Queue `kTrimSigValue` (host.cpp:on_usr1) to every `libarm64jit.so` process in `dir`
/// right before freezing so clean file fault-around, FastDispatch tables, gheap free lists,
/// and glibc arenas are dropped to 0 B before cgroup.freeze=1.
fn pre_freeze_trim(dir: &Path) {
    if !pause_reclaim_enabled() {
        return;
    }
    const TRIM_SIGVAL: i32 = 0x7836_7431; // "x6t1" in host.cpp:on_usr1
    let Ok(procs) = std::fs::read_to_string(dir.join("cgroup.procs")) else { return };
    let mut sent = 0usize;
    for line in procs.lines() {
        let Ok(pid) = line.trim().parse::<libc::pid_t>() else { continue };
        if pid <= 1 {
            continue;
        }
        // Only signal processes that actually loaded libarm64jit.so (never darlingserver or native helpers).
        let Ok(maps) = std::fs::read_to_string(format!("/proc/{pid}/maps")) else { continue };
        if !maps.contains("libarm64jit.so") {
            continue;
        }
        let val = libc::sigval { sival_ptr: TRIM_SIGVAL as usize as *mut libc::c_void };
        // SAFETY: sigqueue with our translator-tagged SIGUSR1 value is handled exclusively by host.cpp:on_usr1.
        if unsafe { libc::sigqueue(pid, libc::SIGUSR1, val) } == 0 {
            sent += 1;
        }
    }
    if sent > 0 {
        // Brief grace so native memlog/trim threads drop pages before cgroup.freeze halts them.
        std::thread::sleep(Duration::from_millis(120));
    }
}

/// Ask the phone's `mtlvk` helper (shared or dedicated) to evict ONLY this paused phone's
/// VRAM render-target proxies and idle shader/Mirror allocations while sibling phones stay active.
fn evict_mtlvk_scope(st: &Path, scope_name: &str) {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    const OP_SUSPEND_SCOPE: u32 = 0x5355_5350; // "SUSP"
    let sock_dir = crate::rundir::sockets(st);
    let mut socks = Vec::new();
    for dir in [&sock_dir, st] {
        if let Ok(shared) = std::fs::read_to_string(dir.join("mtlvk.shared")) {
            let p = PathBuf::from(shared.trim());
            if p.exists() && !socks.contains(&p) {
                socks.push(p);
            }
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("mtlvk") && name.ends_with(".sock") {
                    let p = e.path();
                    if !socks.contains(&p) {
                        socks.push(p);
                    }
                }
            }
        }
    }
    let payload = scope_name.as_bytes();
    let mut msg = Vec::with_capacity(16 + payload.len());
    msg.extend_from_slice(&OP_SUSPEND_SCOPE.to_le_bytes());
    msg.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    msg.extend_from_slice(&1u64.to_le_bytes());
    msg.extend_from_slice(payload);
    for sock in socks {
        let Ok(mut s) = UnixStream::connect(&sock) else { continue };
        let _ = s.set_write_timeout(Some(Duration::from_millis(750)));
        let _ = s.set_read_timeout(Some(Duration::from_millis(750)));
        if s.write_all(&msg).is_ok() {
            let mut reply = [0u8; 20];
            let _ = s.read_exact(&mut reply);
        }
    }
}

fn reclaim_frozen(dir: &Path, st: &Path) {
    if !pause_reclaim_enabled() {
        return;
    }
    if let Some(scope_name) = dir.file_name().and_then(|n| n.to_str()) {
        evict_mtlvk_scope(st, scope_name);
    }
    if !dir.join("memory.reclaim").exists() {
        return;
    }
    let current = std::fs::read_to_string(dir.join("memory.current")).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    let stat = std::fs::read_to_string(dir.join("memory.stat")).unwrap_or_default();
    let file = parse_stat_bytes(&stat, "file");
    let swap_max = std::fs::read_to_string(dir.join("memory.swap.max")).ok();
    let default_pct = if std::env::var("X86SIM_MOBILE_RUNNER").is_ok_and(|v| v == "1") { 95 } else { 55 };
    let pct = std::env::var("X86SIM_PAUSE_RECLAIM_PCT").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(default_pct);
    for payload in adaptive_reclaim_plan(current, file, swap_max.as_deref(), pct) {
        write_reclaim(dir, &payload);
    }
    if let Some(slice_dir) = dir.parent() {
        reclaim_idle_gpu_helpers(slice_dir);
    }
}

/// Pauses a running device; false when it was paused already
pub fn pause(inst: &Instance) -> Result<bool> {
    let (dir, state_dir) = running_scope(inst, "pause")?;
    if paused_dir(&dir) {
        return Ok(false);
    }
    pre_freeze_trim(&dir);
    set(&dir, true)?;
    reclaim_frozen(&dir, &state_dir);
    tracing::info!(device = %inst.name, "paused");
    Ok(true)
}

/// Resumes a paused device; false when it was not paused
pub fn resume(inst: &Instance) -> Result<bool> {
    let (dir, _) = running_scope(inst, "resume")?;
    if !paused_dir(&dir) {
        return Ok(false);
    }
    set(&dir, false)?;
    tracing::info!(device = %inst.name, "resumed");
    Ok(true)
}

/// Thaws the boot recorded in `st` if it is paused (before a stop); quiet
pub fn thaw(st: &Path) {
    if let Some(dir) = scope_dir(st).filter(|d| paused_dir(d)) {
        if let Err(e) = set(&dir, false) {
            tracing::warn!("thawing before the stop: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_reclaim_respects_swap_setting() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(adaptive_reclaim_plan_for(1400 * MIB, 900 * MIB, None, 55, false), vec!["675M swappiness=0\n"]);
        assert_eq!(adaptive_reclaim_plan_for(1400 * MIB, 900 * MIB, Some("0\n"), 55, false), vec!["675M swappiness=0\n"]);
        assert_eq!(
            adaptive_reclaim_plan_for(1400 * MIB, 900 * MIB, Some("max\n"), 55, false),
            vec!["675M swappiness=0\n", "398M\n"]
        );
        assert_eq!(
            adaptive_reclaim_plan_for(3000 * MIB, 1000 * MIB, Some("1073741824\n"), 60, false),
            vec!["750M swappiness=0\n", "1350M\n"]
        );
        assert_eq!(
            adaptive_reclaim_plan_for(1400 * MIB, 900 * MIB, Some("max\n"), 95, true),
            vec!["900M swappiness=0\n", "665M\n"]
        );
    }

    #[test]
    fn reads_frozen_from_events() {
        assert_eq!(frozen("populated 1\nfrozen 1\n"), Some(true));
        assert_eq!(frozen("populated 1\nfrozen 0\n"), Some(false));
        assert_eq!(frozen("populated 0\n"), None);
    }

    #[test]
    fn a_device_without_a_scope_is_not_paused() {
        let d = std::env::temp_dir().join(format!("x86sim-pause-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert!(!paused(&d));
        // a recorded scope that no longer exists (the phone stopped some other way)
        crate::oom::record_scope(&d, "x86sim-1");
        assert!(!paused(&d));
        thaw(&d);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
