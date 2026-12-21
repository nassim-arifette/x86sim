//! x86Sim: keeps the GPU from powering down between frames where waking it stalls the screen.
//!
//! Under WSL 2 (Dozen, Direct3D 12 through the host's GPU paravirtualization) the GPU starts to power down about
//! 50 ms after its queue goes idle, and the transition takes about half a second: work submitted during it waits for
//! it to end and then for the wake (about 48 ms). Measured with raw D3D12 on an Intel Core Ultra 7 155U (Arc
//! graphics), an empty command list after N ms idle is seen complete after: 5 ms idle 0.04 ms, 200 ms idle ~367 ms,
//! 400 ms idle ~165 ms, 600 ms or more ~48 ms (polled or event-waited alike; the Intel graphics power plan at Maximum
//! Performance changes nothing). A phone's compositor commits a frame, stops while the screen is still, and its next
//! frame (a touch, a swipe) lands in the transition: the first frames of every gesture took 150-500 ms.
//!
//! While a client is connected, a tiny command buffer (a 4-byte fill) is committed every MTLVK_GPU_KEEPALIVE_MS
//! (default 10 on Dozen, off on every other driver; 0 = off), at most one in flight. Any process's submission keeps
//! the GPU up, so the phone's own work then starts at once (median completion 0.1 ms in the same test).

use metal2vulkan_runtime::{Buffer, Device, MemoryClass};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
static LAST_ACTIVITY_NS: AtomicU64 = AtomicU64::new(0);
static WAKE: LazyLock<(Mutex<u64>, Condvar)> = LazyLock::new(|| (Mutex::new(0), Condvar::new()));

fn mono_ns() -> u64 {
    EPOCH.elapsed().as_nanos().min(u64::MAX as u128) as u64
}

/// Record real GPU work so Dozen keepalive only stays warm during active interaction windows
/// and sleeps with 0 wakeups/sec on the Condvar when all phones are idle or paused.
pub fn note_activity() {
    let now = mono_ns().max(1);
    let prev = LAST_ACTIVITY_NS.swap(now, Ordering::Relaxed);
    // Avoid taking the wakeup mutex on every 60 Hz commit while already actively ticking;
    // only notify when transitioning out of idle (>250 ms since previous commit).
    if prev == 0 || now.saturating_sub(prev) >= 250_000_000 {
        let (mu, cv) = &*WAKE;
        if let Ok(mut g) = mu.lock() {
            *g = g.wrapping_add(1);
            cv.notify_one();
        }
    }
}

fn active_window_ns(knob: Option<&str>) -> u64 {
    let ms = match knob {
        Some(v) => v.trim().parse::<u64>().unwrap_or(3000),
        None => 3000,
    };
    ms.saturating_mul(1_000_000)
}

fn should_tick(conns: usize, now_ns: u64, last_ns: u64, window_ns: u64) -> bool {
    if conns == 0 {
        return false;
    }
    if window_ns == 0 {
        return true;
    }
    last_ns != 0 && now_ns.saturating_sub(last_ns) <= window_ns
}

/// The period for a device whose driver is `driver` (gpus::Gpu::driver, "Dozen Mesa 27.0.0-devel (...)"):
/// MTLVK_GPU_KEEPALIVE_MS, else 10 ms on Dozen and none elsewhere.
pub fn period(driver: &str, knob: Option<&str>) -> Option<Duration> {
    let ms = match knob {
        Some(v) => v.trim().parse::<u64>().ok()?,
        None if driver.starts_with("Dozen") => 10,
        None => 0,
    };
    (ms > 0).then(|| Duration::from_millis(ms))
}

/// Starts the keepalive thread for `device` (driver `driver`) if its period is not zero; it submits only while
/// `conns` (the connections being served) is above zero.
pub fn start(device: Device, driver: &str, conns: &'static AtomicUsize) {
    let Some(every) = period(driver, std::env::var("MTLVK_GPU_KEEPALIVE_MS").ok().as_deref()) else { return };
    let setup = || -> Result<(metal2vulkan_runtime::CommandQueue, Buffer), String> {
        let queue = device.new_command_queue(4).map_err(|e| format!("queue: {e}"))?;
        let block = device.take_block(MemoryClass::Shared, 4).map_err(|e| format!("take_block: {e}"))?;
        let buf = device.new_buffer(block.id, 0, 4, Some(0)).map_err(|e| format!("new_buffer: {e}"))?;
        Ok((queue, buf))
    };
    let (queue, buf) = match setup() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("mtlvk: GPU keepalive off: {e}");
            return;
        }
    };
    let window_ns = active_window_ns(std::env::var("MTLVK_GPU_KEEPALIVE_WINDOW_MS").ok().as_deref());
    eprintln!(
        "mtlvk: GPU keepalive every {} ms (active window {} ms; MTLVK_GPU_KEEPALIVE_MS / MTLVK_GPU_KEEPALIVE_WINDOW_MS)",
        every.as_millis(),
        window_ns / 1_000_000
    );
    let _ = std::thread::Builder::new().name("gpu-keepalive".into()).spawn(move || loop {
        if !should_tick(conns.load(Ordering::Relaxed), mono_ns(), LAST_ACTIVITY_NS.load(Ordering::Relaxed), window_ns) {
            if window_ns > 0 {
                // Sleep with 0 wakeups/sec until real GPU work resumes (or safety wakeup every 2 s if conns changed).
                let (mu, cv) = &*WAKE;
                let g = mu.lock().unwrap_or_else(|e| e.into_inner());
                let _ = cv.wait_timeout(g, Duration::from_secs(2));
            } else {
                std::thread::sleep(every);
            }
            continue;
        }
        std::thread::sleep(every);
        if !should_tick(conns.load(Ordering::Relaxed), mono_ns(), LAST_ACTIVITY_NS.load(Ordering::Relaxed), window_ns) {
            continue;
        }
        let tick = || -> Result<(), metal2vulkan_runtime::Error> {
            let cb = queue.command_buffer()?;
            let mut enc = cb.blit_command_encoder()?;
            let r = enc.fill_buffer(&buf, 0..4, 0);
            enc.end_encoding();
            r?;
            cb.commit()?;
            // one in flight: while the GPU is waking this waits, and no ticks pile up behind it
            cb.wait_until_completed()
        };
        if let Err(e) = tick() {
            eprintln!("mtlvk: GPU keepalive stopped: {e}");
            return;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::period;
    use std::time::Duration;

    #[test]
    fn on_for_dozen_off_elsewhere_and_the_knob_wins() {
        assert_eq!(period("Dozen", None), Some(Duration::from_millis(10)));
        assert_eq!(period("Dozen Mesa 27.0.0-devel (git-66277bac0e)", None), Some(Duration::from_millis(10)));
        assert_eq!(period("RADV", None), None);
        assert_eq!(period("NVIDIA", Some("25")), Some(Duration::from_millis(25)));
        assert!(super::should_tick(1, 2_000_000_000, 1_000_000_000, 3_000_000_000));
        assert!(!super::should_tick(1, 5_000_000_000, 1_000_000_000, 3_000_000_000));
        assert!(!super::should_tick(0, 2_000_000_000, 1_000_000_000, 3_000_000_000));
        assert!(super::should_tick(1, 9_000_000_000, 0, 0));
        assert_eq!(period("Dozen", Some("0")), None);
        assert_eq!(period("Dozen", Some("soon")), None);
    }
}
