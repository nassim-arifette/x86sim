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
2. **Fixed glibc mmap threshold + idle `malloc_trim(0)`** (`mksimdevice.rs`,
   `linux/arm64jit/host.cpp`): fixes `glibc.malloc.mmap_threshold=262144` and
   `trim_threshold=262144` in `GLIBC_TUNABLES` (preventing glibc's dynamic 32 MiB
   threshold growth and arena holing after Dynarmic compilation bursts) and runs
   `malloc_trim(0)` in `libarm64jit`'s idle trim loop every
   `X86SIM_A64_MALLOC_TRIM` seconds (default 30, 0 off).
3. **Faster cold boots + lean daemons + runtime-only translator defaults**
   (`boot/mod.rs`, `mksimdevice.rs`, `jitconf.rs`): sets
   `X86SIM_IO_BOOT_MAX=400M`, `X86SIM_OS_LOG=off` (`OS_ACTIVITY_MODE=disable`),
   `X86SIM_A64_INTERP=4`, `X86SIM_A64_FILETRIM=8`, `X86SIM_A64_FILETRIM_SETTLE=24`,
   `X86SIM_A64_AOT_HUGE=0`, `X86SIM_ASSISTANTD=dictation` (dropping `corespeechd`
   and `campo`), `IOS_SIMULATOR_IOKITSIMD=1`, and tighter Jetsam idle timers
   (`IDLE=15`, `IDLE_HOT=90`, `DIRTY_IDLE=45`, `UISVC=20`, `APP=20`, `LAST=30`).
4. **GPU helper bounds** (`boot/mod.rs`): on CPU Vulkan (`MTLVK_DEVICE_ID=cpu`),
   defaults `LP_NUM_THREADS=2`, `SIMFB_HZ=30`, `MTLVK_ARENA_MAX=2`,
   `MTLVK_PIPELINE_IDLE=45`, `MTLVK_PIPELINE_CACHE_MB=32`, `MTLVK_FILETRIM=4`.
   On Dozen / hardware GPUs, preserves Dozen's `SIMFB_MAX_INFLIGHT=2` while
   bounding `MTLVK_PIPELINE_IDLE=60`, `MTLVK_PIPELINE_CACHE_MB=48`,
   `MTLVK_FILETRIM=4`.
5. **Cgroup v2 `MemoryHigh`, zram-aware swap, and reclaim on pause**
   (`boot/container.rs`, `limits.rs`, `pause.rs`):
   - Supports soft memory limits via `X86SIM_MEM_HIGH` and `X86SIM_TOTAL_MEM_HIGH`.
   - Allows `X86SIM_DEVICE_SWAP=auto` whenever a `/dev/zram*` device has strictly
     higher priority than disk swap (e.g. WSL2 with `zram0` prio 100 and
     `/dev/sdc` prio -2).
   - Requests best-effort cgroup v2 `memory.reclaim` (`512M` with zram swap or
     `512M swappiness=0` without swap) right after `sim_pause` freezes a phone
     (`X86SIM_PAUSE_RECLAIM=0` disables it).
6. **Single-tree exact tap** (`ax.rs`, `bin/mcp_parts/mod.rs`): advertises
   `experimental.mobileRunnerExactTap` and adds `exact_label` on MCP `tap` for
   one-shot visible exact taps without cached refs, scrolling, OCR, or retries.
