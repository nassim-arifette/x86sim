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
3. **Faster cold boots + lean daemons + Spotlight parking + first-boot Jetsam guard**
   (`boot/mod.rs`, `mksimdevice.rs`, `jitconf.rs`, `services/jetsam.rs`): sets
   `X86SIM_IO_BOOT_MAX=400M`, `X86SIM_OS_LOG=off` (`OS_ACTIVITY_MODE=disable`),
   `X86SIM_A64_INTERP=4`, `X86SIM_A64_FILETRIM=8`, `X86SIM_A64_FILETRIM_SETTLE=24`,
   `X86SIM_A64_AOT_HUGE=0`, `X86SIM_ASSISTANTD=dictation` (dropping `corespeechd`
   and `campo`), `IOS_SIMULATOR_IOKITSIMD=1`, parks `Spotlight.app` before `dyld` unless
   explicitly enabled via `features.json` or `X86SIM_PARK_SPOTLIGHT=0` (~37 MB less `RssAnon` /
   ~142 MB less PSS at Home), and uses tighter Jetsam idle timers
   (`IDLE=15`, `IDLE_HOT=90`, `DIRTY_IDLE=45`, `UISVC=20`, `APP=20`, `LAST=30`) gated behind
   `.home-reached` (`X86SIM_JETSAM_WAIT_HOME`) so fresh first-boot daemons (`com.apple.datamigrator`,
   `containermanagerd`) are never killed before SpringBoard reaches Home.
4. **GPU helper bounds, parallel sharing lock, and WSL2 Mesa Dozen auto-discovery** (`boot/mod.rs`, `boot/mtlvk.rs`):
   - Auto-discovers a local Mesa Dozen ICD at `$XDG_DATA_HOME/x86sim/dozen/share/vulkan/icd.d/dzn_icd.x86_64.json`
     when `/dev/dxg` exists (`X86SIM_DOZEN=0` disables), exporting `VK_ADD_DRIVER_FILES`,
     `LD_LIBRARY_PATH=/usr/lib/wsl/lib:...`, and `dzn_enable_8bit_loads_stores=true`.
   - Serializes simultaneous multi-phone `mtlvk` startup across sibling `var/run-a64*` state dirs
     via an advisory `flock`, reusing the first phone's live helper instead of spawning duplicate
     `mtlvk` scopes and VRAM contexts (`X86SIM_SHARE_MTLVK=0` disables).
   - Always bounds `LP_NUM_THREADS=2` (Lavapipe only), `MTLVK_ARENA_MAX=2`, `MTLVK_FILETRIM=4`,
     and `X86SIM_MTLVK_MEM_HIGH=1G` (`MemoryHigh` on the `x86sim-mtlvk*.scope`).
   - Automatically defaults `SIMFB_HZ=30` whenever the active helper runs on CPU Vulkan (`g.kind == "cpu"`),
     and preserves Dozen's `SIMFB_MAX_INFLIGHT=2` on WSL2 hardware GPU.
5. **Cgroup v2 `MemoryHigh`, userns-safe scope paths, WSL2 zram-aware swap, post-boot trim, and adaptive pause reclaim**
   (`boot/container.rs`, `boot/mod.rs`, `limits.rs`, `oom.rs`, `pause.rs`):
   - Resolves `oom::cgroup_dir()` host UID from `XDG_RUNTIME_DIR`, `/proc/self/uid_map`, and
     `/proc/self/cgroup` before falling back to `getuid()`, so `sim_pause`, `sim_resume`, post-boot
     reclaim, and `io.pressure` work out of the box inside `unshare -Urm` (`mr-root`).
   - Supports soft memory limits via `X86SIM_MEM_HIGH` (auto-sized to ~60% of host RAM, clamped to 2.5-6 GiB
     when unset under `X86SIM_MOBILE_RUNNER=1`) and `X86SIM_TOTAL_MEM_HIGH`.
   - Caps background AOT updates to `--workers 1` on <= 16 GiB hosts (`X86SIM_AOT_WORKERS` overrides).
   - Recognizes both `/dev/zramN` and WSL2 devtmpfs `/zramN` in `/proc/swaps` and allows
     `X86SIM_DEVICE_SWAP=auto` whenever zram has strictly higher priority than disk swap.
   - Reclaims cold boot file cache (`512M swappiness=0`, zero swap) right as the phone reaches
     the home screen (`X86SIM_POST_BOOT_RECLAIM=0` disables).
   - On `sim_pause`, drops clean file cache (`swappiness=0`) and (when zram swap is active)
     adaptively compresses cold anonymous pages (`X86SIM_PAUSE_RECLAIM_PCT`, default 55%) into zram;
     when every active phone scope is paused, also reclaims cold pages from shared `x86sim-mtlvk*.scope` helpers.
6. **Single-tree exact tap** (`ax.rs`, `bin/mcp_parts/mod.rs`): advertises
   `experimental.mobileRunnerExactTap` and adds `exact_label` on MCP `tap` for
   one-shot visible exact taps without cached refs, scrolling, OCR, or retries.
