# Mobile Runner Fork of x86Sim

This fork tracks [`x86sim/x86sim`](https://github.com/x86sim/x86sim) on `main`
and maintains Mobile Runner's memory and latency optimizations on the
`mobile-runner` branch.

## Keeping the fork up to date

```bash
# Sync main with upstream and rebase mobile-runner locally:
bash scripts/sync-upstream.sh

# Sync and push updated branches and tags to origin:
PUSH=1 bash scripts/sync-upstream.sh
```

## Changes on `mobile-runner`

Every launcher change is gated behind `X86SIM_MOBILE_RUNNER=1` (or an explicit
opt-in variable) so stock behavior stays unchanged when unset, and every
translator default is runtime-only (preserves the shared AOT image):

1. **KSM (`PR_SET_MEMORY_MERGE`) on every boot and `mtlvk`** (`boot/mod.rs`,
   `linux/mtlvk/src/main.rs`): calls `prctl(PR_SET_MEMORY_MERGE, 1)` unless
   `X86SIM_KSM=0`, enabling anonymous page deduplication within a phone (~45
   arm64 processes) and across multiple phones whenever `/sys/kernel/mm/ksm/run=1`.
2. **Fixed glibc mmap threshold, idle `malloc_trim(0)`, and lower `gheap` scavenge threshold**
   (`mksimdevice.rs`, `linux/arm64jit/host.cpp`, `linux/arm64jit/gheap.cpp`): fixes
   `glibc.malloc.mmap_threshold=262144` and `trim_threshold=262144` in `GLIBC_TUNABLES`
   (preventing glibc's dynamic 32 MiB threshold growth and arena holing after Dynarmic compilation
   bursts), runs `malloc_trim(0)` in `libarm64jit`'s idle trim loop every `X86SIM_A64_MALLOC_TRIM`
   seconds (default 30, 0 off), and lowers `gheap`'s per-class scavenge threshold to 64 KiB under
   `X86SIM_MOBILE_RUNNER=1` (`X86SIM_A64_GHEAP_SCAVENGE_KB` overrides).
3. **Faster cold boots + lean daemons + Spotlight parking + 2x fast display + first-boot Jetsam guard**
   (`boot/mod.rs`, `mksimdevice.rs`, `jitconf.rs`, `aot.rs`, `services/jetsam.rs`, `bootwatch.rs`, `pool.rs`): sets
   `X86SIM_IO_BOOT_MAX=400M`, `X86SIM_OS_LOG=off` (`OS_ACTIVITY_MODE=disable`),
   `X86SIM_A64_INTERP=4`, `X86SIM_A64_FILETRIM=8`, `X86SIM_A64_FILETRIM_SETTLE=24`,
   `X86SIM_A64_AOT_HUGE=0`, `X86SIM_A64_AOT_LIVE=0` (avoids 5–20 MB/proc `g_live_set` heap retention;
   also freed right after `save_live()` in `jitcache.cpp` when explicitly enabled),
   `X86SIM_FIDELITY=fast` (2x scale on 3x models: 4/9 pixels, overridable via `X86SIM_FIDELITY=native`
   or `<device>/fidelity`), `SIMFB_OUT=/nonexistent/x86sim-disabled` (skips periodic 2 s `framebuffer.bgra`
   disk dumps while keeping `SIMFB_RING` active), `hot_split_pct=20` for AOT builds,
   `MADV_RANDOM` on dyld cache and `.aot.map` after first idle trim,
   `X86SIM_ASSISTANTD=dictation` (dropping `corespeechd` and `campo`), `IOS_SIMULATOR_IOKITSIMD=1`,
   parks `Spotlight.app` before `dyld` unless explicitly enabled via `features.json` or `X86SIM_PARK_SPOTLIGHT=0`,
   uses faster internal polls (`await_launch` 100 ms, `bootwatch` 1 s, `pause::set` 2 ms, `pool::wait_home` 250 ms),
   and uses tighter Jetsam idle timers (`IDLE=15`, `IDLE_HOT=90`, `DIRTY_IDLE=45`, `UISVC=20`, `APP=20`, `LAST=30`)
   gated behind `.home-reached` (`X86SIM_JETSAM_WAIT_HOME`) so fresh first-boot daemons are never killed before Home.
4. **GPU helper bounds, parallel sharing lock, `mtlvk` PSS/keepalive trims, and WSL2 Mesa Dozen auto-discovery**
   (`boot/mod.rs`, `boot/mtlvk.rs`, `linux/mtlvk/src/{conn,keepalive}.rs`):
   - Auto-discovers a local Mesa Dozen ICD at `$XDG_DATA_HOME/x86sim/dozen/share/vulkan/icd.d/dzn_icd.x86_64.json`
     when `/dev/dxg` exists (`X86SIM_DOZEN=0` disables), exporting `VK_ADD_DRIVER_FILES`,
     `LD_LIBRARY_PATH=/usr/lib/wsl/lib:...`, and `dzn_enable_8bit_loads_stores=true`.
   - Serializes simultaneous multi-phone `mtlvk` startup across sibling `var/run-a64*` state dirs
     via an advisory `flock`, reusing the first phone's live helper instead of spawning duplicate
     `mtlvk` scopes and VRAM contexts (`X86SIM_SHARE_MTLVK=0` disables).
   - Releases `Mirror.sent` shadow buffers immediately after `Mirror::to_host()` (saves 40–100 MB Host PSS on Dozen),
     gates `State.lib_bytes` raw `.metallib` retention behind `MTLVK_DUMP_FAILED=1` (saves 20–60 MB Host PSS),
     and gates Dozen's 10 ms GPU keepalive to a 3 s active-commit window (`MTLVK_GPU_KEEPALIVE_WINDOW_MS`, 0 = always)
     so static and paused phones submit 0 GPU work/sec.
   - Always bounds `LP_NUM_THREADS=2` (Lavapipe only), `MTLVK_ARENA_MAX=2`, `MTLVK_FILETRIM=4`,
     and `X86SIM_MTLVK_MEM_HIGH=1G` (`MemoryHigh` on the `x86sim-mtlvk*.scope`).
   - Automatically defaults `SIMFB_HZ=30` whenever the active helper runs on CPU Vulkan (`g.kind == "cpu"`),
     and preserves Dozen's `SIMFB_MAX_INFLIGHT=2` on WSL2 hardware GPU.
5. **Cgroup v2 `MemoryHigh`, userns-safe scope paths, WSL2 zram-aware swap, dynamic post-boot trim, and adaptive pause reclaim**
   (`boot/container.rs`, `boot/mod.rs`, `limits.rs`, `oom.rs`, `pause.rs`):
   - Resolves `oom::cgroup_dir()` host UID from `XDG_RUNTIME_DIR`, `/proc/self/uid_map`, and
     `/proc/self/cgroup` before falling back to `getuid()`, so `sim_pause`, `sim_resume`, post-boot
     reclaim, and `io.pressure` work out of the box inside `unshare -Urm` (`mr-root`).
   - Supports soft memory limits via `X86SIM_MEM_HIGH` (auto-sized to ~60% of host RAM, clamped to 2.5-6 GiB
     when unset under `X86SIM_MOBILE_RUNNER=1`) and `X86SIM_TOTAL_MEM_HIGH`.
   - Caps background AOT updates to `--workers 1` on <= 16 GiB hosts (`X86SIM_AOT_WORKERS` overrides).
   - Recognizes both `/dev/zramN` and WSL2 devtmpfs `/zramN` in `/proc/swaps` and allows
     `X86SIM_DEVICE_SWAP=auto` whenever zram has strictly higher priority than disk swap.
   - Dynamically reclaims 75% of clean boot file cache (`X86SIM_POST_BOOT_RECLAIM_PCT`, `swappiness=0`, zero swap)
     right as the phone reaches Home (`X86SIM_POST_BOOT_RECLAIM=0` disables).
   - On `sim_pause`, drops clean file cache (`swappiness=0`) and (when zram swap is active)
     adaptively compresses cold anonymous pages (`X86SIM_PAUSE_RECLAIM_PCT`, default 55%) into zram;
     when every active phone scope is paused, also reclaims cold pages from shared `x86sim-mtlvk*.scope` helpers.
6. **Single-tree exact tap, Wave 2 fast `simax`/`indigohid` paths & instant MCP `phones_list`** (`host/indigohid/indigohid.c`, `host/simax/simax.m`, `hid.rs`, `ax.rs`, `ring.rs`, `instance.rs`, `bin/mcp_parts/mod.rs`):
   - Rewrote `indigohid` and `simax` listeners into single-thread `poll()` loops (zero per-request thread / Dynarmic `GuestThread` 9 MiB mmap churn; supports persistent host Unix sockets without blocking concurrent callers).
   - Added async `touchtap <x> <y> [hold_ms]` in `indigohid` (schedules touch-up in `poll()` after 16 ms without blocking the host) and short-circuiting `{"op":"find_exact","label":"..."}` (plus optional in-process `"tap": true` via `X86SIM_TAP_MODE=in_process` or `mode="in_process"`) in `simax`, skipping `animating_layer()`, `FBProcessManager`, OCR, and full tree serialization.
   - Advertises `experimental.mobileRunnerExactTap` and `experimental.mobileRunnerWave2`, adds `exact: true` / `json: true` on `wait_for` (`ax::wait_exact`), adds compound `exact_tap_and_wait`, reuses persistent `simhid.sock` and `simax-*.sock` connections, and switches `ring.rs` PNG encoding to lossless `Compression::Fast` + `FilterType::Sub` with a fast `rot == 0` BGRA→RGB row path.
   - Adds `sample_cpu: false` on MCP `phones_list` / `sim_status` (`~10 ms` vs `1,010 ms` CPU-sampling poll),
     caches `Instance` lookups by `var/` + `sim.env` mtime, and skips reading `ax-refs.json` on non-diff snapshots.
