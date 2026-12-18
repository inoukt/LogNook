# Implementation Plan: Generic OEM Logging & High-Speed Normal OBD-II Mode `0x01`

**Date**: 2026-12-15  
**Target Repo**: `LogNook` (all adapters: OpenPort 2.0 J2534, Candlelight GS-USB OBD, OBDLink SX, ELM327 BT, Xtool A30 BT; excludes Ford MEDG9.8.1-specific paths)  
**Mode**: Multi-Agent Parallel Execution Plan  
**Status**: Complete (T-01 through T-11 verified & built)

---

## 0. How Any Agent Should Use This Plan

This document is designed so **multiple independent agents** (or human contributors) can pick tasks, execute in parallel without file collisions, verify independently, and record completion right in this file.

### Agent Claim & Completion Protocol
1. **Pick a task** from the [Master Task Board](#1-master-task-board) whose status is `[ ]` (`TODO`) and whose **Depends On** tasks are all `[x]` (`DONE`).
2. **Check Exclusive File Ownership** in the board before starting. Do not claim two tasks concurrently if their file sets overlap unless working sequentially in the same branch/worktree.
3. **Claim the task** by editing its row in the Master Task Board:
   - Change `[ ]` → `[~]` (`IN PROGRESS`) and fill in `Owner` (e.g. `codex-1`, `antigravity`, `claude-2`) + timestamp.
4. **Follow every hard guardrail**:
   - **Read-only guarantee**: Never add write services (`0x2E`, `0x3D`, `0x31`, `0x2F`, `0x11`, Mode `0x04`) to generic Mode `0x01` or generic OEM logging paths.
   - **Probe-and-fallback rule**: Every protocol optimization (`multi-PID Mode 0x01`, `multi-DID Mode 0x22`, `STSBR` high baud, `ATCRA`/`ATAT2`/`01XX1` on ELM327, `PassThruIoctl` `BS`/`STmin`) **MUST** probe once at connect (or on first group attempt) and fall back cleanly to the baseline single-PID / single-DID / 115,200 baud path on any ECU/clone rejection. Never fail a connection because an optional speedup was rejected.
   - **No fabricated data**: Never synthesize samples, drop ECU identity, or hide `7F` negative responses. Preserve `raw_bytes`, `ecu_id`, and `SampleQuality` contracts.
   - **MCP parity**: All adapter optimizations live in `lognook-core` / `lognook-j2534-worker` so UI and Agent Access (MCP) get identical speedups automatically without changing MCP safety gates.
5. **Verify & Mark Complete**:
   - Run every command listed in the task's **Verification** block (zero failures, zero new warnings).
   - Change `[~]` → `[x]` (`DONE`) in the Master Task Board, check off the task's internal checklist boxes, and append a 1-line entry to the [Completion Log](#4-completion-log) with commit SHA (if committed), test counts, and any caveats.

---

## 1. Master Task Board

| Status | ID | Track | Task Title | Impact | Depends On | Primary Owned Files | Owner |
|:---:|---|---|---|---|---|---|---|
| `[x]` | **T-01** | A (P0 Bug) | Fix OpenPort 2.0 OEM worker timeout kill & transient Mode `0x01` session drop | Fixes crashes | None | `openport2/worker_client.rs`, `workers/.../main.rs`, `openport2.rs` (5-line `read_pid` arm) | freebuff-deepseek |
| `[x]` | **T-02** | A (Quick Win) | Remove 100 ms `sample_interval()` cap, split-write TX bugs & per-poll catalog rebuild | **5–10× SX, 3–5× ELM/A30** | None | `obdlink_sx.rs`, `obdlink_sx/serial.rs`, `elm327.rs`, `a30.rs`, `simulator.rs` | freebuff-deepseek |
| `[x]` | **T-03** | B (Mode 01) | OpenPort 2.0 multi-PID Mode `0x01` (≤6 PIDs), batched IPC, `PassThruIoctl` (`BS=0, STmin=0`), 1 ms retry sleep | **3–6× OpenPort** | T-01 | `lognook-j2534-protocol/src/lib.rs`, `workers/.../{j2534.rs,session.rs,main.rs}`, `openport2.rs`, `openport2/worker_client.rs`, `openport2/tests.rs` | freebuff-deepseek |
| `[x]` | **T-04** | B (Mode 01) | Candlelight (`CanObdAdapter`) multi-PID Mode `0x01` (≤6 PIDs) + tighter timeouts | **3–6× Candlelight** | None | `crates/lognook-core/src/can_obd.rs` | freebuff-deepseek |
| `[x]` | **T-05** | B (Mode 01) | Candlelight GS-USB pipelined async bulk IN URB queue & pre-TX RX drain | Eliminates RX FIFO drops + lower latency | None *(merge after T-04 if touching `can_obd.rs`)* | `crates/lognook-core/src/candlelight.rs`, `crates/lognook-core/src/can_workbench.rs` | freebuff-deepseek |
| `[x]` | **T-06** | B (Mode 01) | OBDLink SX 6-PID `STPX` grouping, `STSBR` high-baud negotiation & non-CAN `01XX1` | **1.5–2.5× extra on SX** | T-02 | `crates/lognook-core/src/obdlink_sx.rs`, `crates/lognook-core/src/obdlink_sx/serial.rs` | freebuff-deepseek |
| `[x]` | **T-07** | B (Mode 01) | ELM327 & Xtool A30 fast Mode `0x01` (physical `ATSH`/`ATCRA`, `01XX1`, multi-PID, A30 PID dedup & direct binary OEM decode) | **5–15× ELM, 2–6× A30** | T-02 | `crates/lognook-core/src/elm327.rs`, `crates/lognook-core/src/a30.rs`, `crates/lognook-core/src/bluetooth_spp.rs` | freebuff-deepseek |
| `[x]` | **T-08** | C (OEM Core) | OEM scheduler overhaul: dynamic pacing, per-group backoff, pre-compiled decoders, fair Mode `0x01` interleaving | **2–5× OEM**, fixes starvation & global stalls | None | `crates/lognook-core/src/acquisition.rs`, `crates/lognook-core/src/oem_catalog.rs`, `crates/lognook-core/src/obdlink_sx/oem_probe.rs` | freebuff-deepseek |
| `[x]` | **T-09** | C (OEM Adapters) | Adapter OEM fast paths: SX `STPX R:` & CAN validation, ELM327 sticky `ATSH`, OpenPort cached OEM flow-control filters | **3–10× SX/ELM OEM**, faster OpenPort OEM | T-01, T-06, T-07 | `obdlink_sx.rs`, `obdlink_sx/oem_probe.rs`, `elm327.rs`, `workers/.../{j2534.rs,session.rs}` | freebuff-deepseek |
| `[x]` | **T-10** | C (OEM UDS) | UDS Service `0x22` multi-DID batching (ISO 14229-1) with automatic single-DID fallback | **3–6× UDS OEM** | T-03, T-04, T-08, T-09 | `oem_catalog.rs`, `adapter.rs`, `lognook-j2534-protocol/src/lib.rs`, `workers/.../{j2534.rs,session.rs}`, `openport2.rs`, `can_obd/oem.rs`, `obdlink_sx/oem_probe.rs`, `elm327.rs` | freebuff-deepseek |
| `[x]` | **T-11** | D (Release) | Docs sync, full workspace + i686 + UI verification, release binary builds | Release sign-off | T-01..T-10 | `PROJECT_STATUS.md`, `LogNook_Blueprint/02_ARCHITECTURE.md`, `README.md`, `docs/AGENT_ACCESS.md` | antigravity |

### Parallel Execution Map (Zero-Conflict Waves)
- **Wave 1 (run up to 4 agents simultaneously)**: `T-01`, `T-02`, `T-04`, `T-08` (plus `T-05` if separate from `T-04`)
- **Wave 2 (after Wave 1)**: `T-03`, `T-06`, `T-07`
- **Wave 3 (after Wave 2)**: `T-09`
- **Wave 4 (after Wave 3)**: `T-10`
- **Wave 5 (final)**: `T-11`

---

## 2. Shared Protocol Reference (Used Across Tasks)

### 2.1 SAE J1979 Multi-PID Mode `0x01` Rules (CAN ISO 15765-4)
- **Request**: Single CAN frame `[len, 0x01, pid_1, ..., pid_k]` where `1 <= k <= 6` (`len = 1 + k <= 7`, zero-padded to 8 bytes).
- **Physical vs Functional**: Always use physical ECU header (`response_id - 8`, e.g. `0x7E0 -> 0x7E8`) after discovery confirms a single ECU responder.
- **Response**: Single-frame (`<= 7` payload bytes) or ISO-TP multi-frame (`FF + FC(30 00 00) + CF...`) containing `[0x41, pid_1, data_1..., pid_2, data_2..., ...]`.
- **Existing Parser**: `crate::obdlink_sx_protocol::parse_mode01_payload(ecu_id, payload, pid)` and `parse_mode01_payload_for_service` (`crates/lognook-core/src/obdlink_sx_protocol.rs:200-248`) **already** walk multi-PID `0x41` payloads using `mode01_pid_data_width(pid)` (`obdlink_sx_protocol.rs`).
- **Grouping Algorithm**:
  - Deduplicate PIDs first (multiple signals can share one PID, e.g., Bank 1 O2 voltage + STFT).
  - Cap each group at `<= 6` PIDs (and verify `mode01_pid_data_width(pid).is_some()` for every PID in a multi-PID group; any PID without a known width stays in a 1-PID group).
  - Pack PIDs into groups of up to 6 PIDs (for SX/ELM where expected ISO-TP frame count `R:<frames>` is computed, total response bytes = `1 + sum(1 + width_i)`, `frames = if len <= 7 { 1 } else { 1 + (len - 6).div_ceil(7) }`).
- **Probe & Fallback Contract**:
  - When `unique_pids.len() >= 2` and `multi_pid_supported` is `Unknown`: send the first 2-PID (or full first group) request once.
  - If all requested PIDs decode cleanly → set `multi_pid_supported = Supported`.
  - If ECU returns `7F 01 12` / `7F 01 13` / `7F 01 31`, truncated/partial payload missing requested PIDs, or timeout → set `multi_pid_supported = Unsupported` for the rest of this connection and immediately re-poll those PIDs individually! Never disconnect the session on a failed multi-PID probe.

### 2.2 UDS Service `0x22` Multi-DID Rules (ISO 14229-1)
- **Request**: `[0x22, did1_hi, did1_lo, did2_hi, did2_lo, ...]`
  - Up to **3 DIDs** (`1 + 6 = 7` bytes) fits in a single CAN TX frame (works on every CAN adapter including non-ISO-TP-TX adapters).
  - **4–6 DIDs** requires ISO-TP multi-frame TX (supported natively by J2534 `ISO15765`, STN `STPX`, and `CanObdAdapter` with FF/CF TX). Start with **max 3 DIDs per single-frame TX** for broadest compatibility; optionally allow 6 on J2534/STPX.
- **Response**: `[0x62, did1_hi, did1_lo, data1..., did2_hi, did2_lo, data2..., ...]`.
- **Safe Unpacking Rule**: Only include a DID in a multi-DID batch if its compiled decoder specifies an **exact fixed byte length** (`expected_payload_len`) so sequential cursor walking cannot desynchronize! If any DID in the reply is missing, out of order, or returns `7F 22 13` / `7F 22 31` / `7F 22 12`, mark that `(request_header, response_header)` route `multi_did_supported = false` and fall back to single-DID requests.

---

## 3. Detailed Independent Task Cards

---

### Task T-01: Fix OpenPort 2.0 OEM Worker Timeout Kill & Transient Mode `0x01` Session Drop
- **Status**: `[x]` · **Track**: A (P0 Bug Fixes) · **Depends On**: None
- **Exclusive Files**:
  - `crates/lognook-core/src/openport2/worker_client.rs`
  - `workers/lognook-j2534-x86/src/main.rs`

#### Problem & Exact Locations
1. **Fatal OEM worker kill**:
   - In `crates/lognook-core/src/openport2/worker_client.rs:22,155-165`: `WorkerRequest::ReadOemCandidate { .. }` and `WorkerRequest::ReadSubaruCandidate { .. }` are NOT matched in `request_with_progress`, so they fall through to `_ => SHORT_TIMEOUT` (**1,000 ms**).
   - Meanwhile, `workers/lognook-j2534-x86/src/session.rs:695` passes `timeout_ms = 2_500` and `j2534.rs:41` sets `OEM_CANDIDATE_READ_WINDOW = 2_500 ms`.
   - Whenever an OEM candidate has no ECU response, `WorkerClient` hits 1,000 ms first and calls `self.terminate()` (`worker_client.rs:259,289`), killing the worker process and tearing down the entire live connection instead of letting the worker return `OemCandidateResponse::Failure(NoResponse)`.
2. **Transient Mode `0x01` error drops J2534 session**:
   - In `workers/lognook-j2534-x86/src/main.rs:255-263`: `WorkerRequest::ReadMode01` does `Err(error) => { drop(session.take()); failed(error) }` for *every* error kind, including a single transient `WorkerErrorKind::NoResponse` or `WorkerErrorKind::Timeout`!
   - This breaks `crates/lognook-core/src/acquisition.rs:493-498`'s 3-strike transient retry tolerance.

#### Implementation Spec
1. In `crates/lognook-core/src/openport2/worker_client.rs`:
   - Add `const OEM_CANDIDATE_TIMEOUT: Duration = Duration::from_secs(4);` (strictly greater than the worker's 2,500 ms `OEM_CANDIDATE_READ_WINDOW` plus filter teardown overhead).
   - In `request_with_progress`:
     ```rust
     WorkerRequest::ReadOemCandidate { .. } | WorkerRequest::ReadSubaruCandidate { .. } => OEM_CANDIDATE_TIMEOUT,
     ```
2. In `workers/lognook-j2534-x86/src/main.rs`:
   - In `WorkerRequest::ReadMode01 { pid }`:
     - Only `drop(session.take())` on fatal transport/channel/device failures (`ProviderOpenFailed`, `UnsupportedApi`, `ChannelFailed`, `PassThruFailed`, `IpcFailure`).
     - Keep `session` alive on `WorkerErrorKind::NoResponse | WorkerErrorKind::Timeout | WorkerErrorKind::MalformedResponse | WorkerErrorKind::MultipleResponders` so `OpenPort2Adapter` / `acquisition.rs` can retry cleanly (just like `ReadMode09` and `ReadOemCandidate` already do!).
   - In `crates/lognook-core/src/openport2.rs` (check `read_pid` around line 460): verify that `WorkerResponse::Error { kind: WorkerErrorKind::NoResponse | WorkerErrorKind::Timeout, message }` maps to `LogNookError::transient_signal(...)` so `acquisition.rs` triggers its 3-attempt transient retry instead of disconnecting on strike 1! (If `openport2.rs` is touched here, note that in the board; it's a 5-line match arm in `read_pid`.)

#### Tests to Add
- `worker_client.rs`: unit test verifying `ReadOemCandidate` and `ReadSubaruCandidate` get `>= 4_000 ms` timeout (strictly `> 2_500 ms`).
- `workers/lognook-j2534-x86/src/main.rs` (or `session.rs`): unit test verifying a `NoResponse` / `Timeout` from `ReadMode01` leaves `session.is_some()` while `PassThruFailed` drops `session`.

#### Verification
```powershell
cargo test -p lognook-core openport2
cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc
```

#### Checklist
- [x] `OEM_CANDIDATE_TIMEOUT` (4 s) wired in `worker_client.rs`
- [x] `ReadMode01` preserves session on transient `NoResponse`/`Timeout`
- [x] `read_pid` classifies `NoResponse`/`Timeout` as transient signal error
- [x] Unit tests added and passing on x64 + i686

---

### Task T-02: Remove 100 ms `sample_interval()` Cap, Fix Split-Write TX Bugs & Cache Signal Catalog
- **Status**: `[x]` · **Track**: A (Quick Wins) · **Depends On**: None
- **Exclusive Files**:
  - `crates/lognook-core/src/obdlink_sx.rs`
  - `crates/lognook-core/src/obdlink_sx/serial.rs`
  - `crates/lognook-core/src/elm327.rs`
  - `crates/lognook-core/src/a30.rs`
  - `crates/lognook-core/src/simulator.rs` (for `OnceLock` cached catalog helper if desired)

#### Problem & Exact Locations
1. **Artificial 100 ms sleep after every poll**:
   - `HardwareAdapter::sample_interval()` defaults to `Duration::from_millis(100)` (`crates/lognook-core/src/adapter.rs:135-137`).
   - `OpenPort2Adapter` and `CanObdAdapter` already override it to `Duration::ZERO`, because each hardware exchange already blocks waiting for the ECU.
   - `ObdLinkSxAdapter`, `Elm327Adapter`, and `A30Adapter` do NOT override `sample_interval()`, so `acquisition.rs:511` sleeps 100 ms after every read cycle — capping SX at ~9 Hz even though `STPX` finishes in ~8–15 ms!
2. **Split serial/Bluetooth `write_all` calls**:
   - `crates/lognook-core/src/obdlink_sx/serial.rs:120-140`: allocates `let request = format!("{command}\r");` then ignores it and calls `port.write_all(command.as_bytes())` followed by `port.write_all(b"\r")` (2 syscalls / USB packets!).
   - `crates/lognook-core/src/elm327.rs:86-91`: identical bug — allocates `request` with `\r`, then calls `write_all(command.as_bytes())` + `write_all(b"\r")` (2 Winsock RFCOMM `send()` calls -> can add an entire Bluetooth poll interval!).
3. **Per-poll `standard_obd_signals()` allocation**:
   - `obdlink_sx.rs:436`, `elm327.rs:442`, `a30.rs:868` (plus `openport2.rs:1081` and `can_obd.rs:877`) rebuild a fresh `Vec<SignalDefinition>` of all 35+ signals on *every single `read_samples()` call* and do an $O(N^2)$ `catalog.contains(signal)`.

#### Implementation Spec
1. Override `fn sample_interval(&self) -> Duration { Duration::ZERO }` on:
   - `ObdLinkSxAdapter` (`crates/lognook-core/src/obdlink_sx.rs`)
   - `Elm327Adapter` (`crates/lognook-core/src/elm327.rs`)
   - `A30Adapter` (`crates/lognook-core/src/a30.rs`)
   - *(Keep `SimulatorAdapter` at its existing interval so simulator tests/UI pacing stay unchanged!)*
2. Fix split writes:
   - `crates/lognook-core/src/obdlink_sx/serial.rs`: write `request.as_bytes()` in a **single** `write_all` call.
   - `crates/lognook-core/src/elm327.rs`: write `request.as_bytes()` in a **single** `write_all` call.
3. Add `pub(crate) fn standard_obd_signals_ref() -> &'static [SignalDefinition]` backed by `std::sync::OnceLock` in `crates/lognook-core/src/simulator.rs` (keeping `pub fn standard_obd_signals() -> Vec<SignalDefinition>` for public API compatibility), and switch hot-path `read_samples()` checks in `obdlink_sx.rs`, `elm327.rs`, and `a30.rs` to borrow the `&'static [SignalDefinition]` slice (zero allocations per poll!).
4. Check if any existing tests assert `sample_interval() == Duration::from_millis(100)` for SX/ELM/A30 and update them to assert `Duration::ZERO`.

#### Tests to Add
- Assert `sample_interval() == Duration::ZERO` for `ObdLinkSxAdapter`, `Elm327Adapter`, and `A30Adapter`.
- Assert `serial.rs` / `elm327.rs` fake transport receives `"{cmd}\r"` in a single write call (1 write per command, not 2).

#### Verification
```powershell
cargo test -p lognook-core obdlink_sx
cargo test -p lognook-core elm327
cargo test -p lognook-core a30
cargo test -p lognook-core acquisition
```

#### Checklist
- [x] `sample_interval() -> Duration::ZERO` on SX, ELM327, A30
- [x] Single `write_all` in `obdlink_sx/serial.rs` and `elm327.rs`
- [x] `OnceLock` cached catalog ref used in hot-path `read_samples()`
- [x] All core tests green

---

### Task T-03: OpenPort 2.0 Multi-PID Mode `0x01` (≤6 PIDs), Batched IPC, `PassThruIoctl` (`BS=0, STmin=0`) & 1 ms Sleep
- **Status**: `[x]` · **Track**: B (Mode 01) · **Depends On**: T-01
- **Exclusive Files**:
  - `crates/lognook-j2534-protocol/src/lib.rs`
  - `workers/lognook-j2534-x86/src/j2534.rs`
  - `workers/lognook-j2534-x86/src/session.rs`
  - `workers/lognook-j2534-x86/src/main.rs`
  - `crates/lognook-core/src/openport2.rs`
  - `crates/lognook-core/src/openport2/worker_client.rs`
  - `crates/lognook-core/src/openport2/tests.rs`

#### Problem & Exact Locations
- Currently `openport2.rs:1105-1118` loops 1 PID at a time via `WorkerRequest::ReadMode01 { pid }` (1 JSON-line IPC round-trip + 1 `write_progress("pid_read")` flush per PID!).
- `j2534.rs:496,509` (`decode_mode01_message`) rejects ISO-TP Mode `0x01` responses longer than 10 bytes (6 payload bytes), blocking multi-PID `0x41` replies even though J2534 ISO15765 flow-control filters (`j2534.rs:117-146`) already reassemble multi-frame replies automatically!
- `j2534.rs:1742` sleeps `5 ms` on `ERR_BUFFER_EMPTY` (which on Windows default 15.6 ms timer ticks can stall ~15 ms per poll).
- `DynamicJ2534` (`j2534.rs:1003-1055`) never loads `PassThruIoctl`, so `ISO15765_BS = 0` and `ISO15765_STMIN = 0` are never configured on the ISO15765 channel.

#### Implementation Spec
1. **Protocol (`crates/lognook-j2534-protocol/src/lib.rs`)**:
   - Add `pub const MAX_MODE01_PIDS_PER_GROUP: usize = 6;` and `pub const MAX_MODE01_BATCH_GROUPS: usize = 16;`.
   - Add `WorkerRequest::ReadMode01Batch { groups: Vec<Vec<u8>> }` (each inner group has `1..=6` unique PIDs; total groups `1..=16`).
   - Add `WorkerResponse::Mode01BatchResponses { groups: Vec<Vec<Mode01Payload>> }` (1-to-1 aligned with requested `groups`, or `Mode01GroupResult` containing either `Payloads(Vec<Mode01Payload>)` or `Error { kind, message }` so one bad group doesn't lose good groups in the same batch!).
   - Register `"read_mode01_batch"` in `decode_request_line` and `"mode01_batch_responses"` in `decode_response_line`, with strict field & length validation in both `encode_*` and `decode_*`.
   - Keep existing `WorkerRequest::ReadMode01 { pid }` 100% intact for discovery and backward compatibility.
2. **x86 Worker `j2534.rs`**:
   - Load optional `PassThruIoctl` (`load_optional_function(module, b"PassThruIoctl\0")`) in `DynamicJ2534::load`.
   - After `start_obd_filter(channel)` (or inside `connect_iso15765`), best-effort call `PassThruIoctl(channel, SET_CONFIG = 0x02, &SCONFIG_LIST { [ISO15765_BS(0x1E)=0, ISO15765_STMIN(0x1F)=0] }, null)`. Ignore unsupported/error status gracefully (never fail connect if a DLL rejects `SET_CONFIG`).
   - Add `read_mode01_group(&mut self, channel: u32, pids: &[u8], timeout_ms: u32, expected_ecu: Option<u16>) -> Result<Vec<Mode01Payload>, J2534Failure>`:
     - Builds `[0x01, pid_1, ..., pid_k]` (`data_size = 4 + 1 + pids.len()`).
     - Generalize `decode_mode01_message` (or add `decode_mode01_group_message(message, requested_pids, latency_us)`):
       - For `pids.len() == 1`, keep exact existing checks.
       - For `pids.len() > 1`, allow ISO-TP reassembled payloads up to `64` bytes where `payload[0] == 0x41 && payload.get(1) == Some(&requested_pids[0])` OR `payload == [0x7F, 0x01, nrc]`.
   - Change `thread::sleep(Duration::from_millis(5))` in `read_mode01` (`j2534.rs:1742`) to `Duration::from_millis(1)`.
3. **x86 Worker `session.rs` & `main.rs`**:
   - Add `J2534Session::read_mode01_batch(&mut self, groups: &[Vec<u8>])`: iterates `groups`, calls `read_mode01_group`, returns per-group results without dropping `session` on transient `NoResponse`/`Timeout`.
   - In `main.rs`: handle `WorkerRequest::ReadMode01Batch` **without** emitting per-PID `progress("pid_read")` flushes on the hot path (only emit progress on connect/discovery/diagnostic ops).
4. **Core `OpenPort2Adapter` (`crates/lognook-core/src/openport2.rs` & `worker_client.rs`)**:
   - Track `mode01_multi_pid: MultiPidSupport` (`Unknown | Supported | Unsupported`, reset on disconnect).
   - Build groups of up to 6 unique PIDs (all having known `mode01_pid_data_width`).
   - If `multi_pid == Unknown` and `unique_pids.len() >= 2`: probe the first multi-PID group via `ReadMode01Batch`; if every requested PID decodes cleanly via `parse_mode01_payload`, mark `Supported`; otherwise mark `Unsupported` and immediately fall back to single-PID groups (`vec![vec![p1], vec![p2], ...]`) still sent in **one** `ReadMode01Batch` IPC call!
   - Even when an ECU only supports single-PID Mode `0x01`, `ReadMode01Batch` still cuts IPC round-trips from $K$ to `1` per cycle!
   - Update `worker_client.rs` timeout for `ReadMode01Batch`: scale timeout cleanly (e.g. `Duration::from_millis(1_000 + 250 * groups.len() as u64).min(Duration::from_secs(5))`).

#### Tests to Add
- Protocol round-trip & bounds tests (`>6` PIDs rejected, `>16` groups rejected, empty group rejected).
- Worker `j2534.rs` test: multi-PID `0x41` 14-byte reassembled ISO-TP response (`41 0C 1A F8 0D 40 05 7A 0B 66 11 80 04 55`) decodes cleanly.
- Core `openport2/tests.rs`:
  1. Multi-PID probe succeeds → 6 PIDs read in 1 `ReadMode01Batch` request containing 1 group of 6 PIDs.
  2. Multi-PID probe returns `7F 01 12` or partial payload → falls back to single-PID groups seamlessly without erroring or disconnecting.

#### Verification
```powershell
cargo test -p lognook-j2534-protocol
cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc
cargo test -p lognook-core openport2
```

#### Checklist
- [x] `ReadMode01Batch` added & validated in `lognook-j2534-protocol`
- [x] Optional `PassThruIoctl` `SET_CONFIG(BS=0, STMIN=0)` in `DynamicJ2534`
- [x] `ERR_BUFFER_EMPTY` sleep lowered `5 ms -> 1 ms`
- [x] Hot-path `pid_read` progress flush removed for batch reads
- [x] Auto-probe + single-PID fallback in `OpenPort2Adapter`
- [x] All unit tests green on x64 + i686

---

### Task T-04: Candlelight GS-USB (`CanObdAdapter`) Multi-PID Mode `0x01` (≤6 PIDs) & Tighter Timeouts
- **Status**: `[ ]` · **Track**: B (Mode 01) · **Depends On**: None
- **Exclusive Files**:
  - `crates/lognook-core/src/can_obd.rs`

#### Problem & Exact Locations
- `crates/lognook-core/src/can_obd.rs:219`: `request_mode01` always encodes 1 PID (`vec![2, 0x01, pid, 0, 0, 0, 0, 0]`).
- `crates/lognook-core/src/can_obd.rs:713-719`: `mode01_reply_for_pid` explicitly errors on ISO-TP First Frame (`pci >> 4 == 1`) with `"Multi-frame Mode 01 response is not supported by this logger"`, even though `CanObdAdapter::receive_routed_payloads` (`can_obd.rs:447-568`) **already implements** full ISO-TP FF + FC (`30 00 00`) + CF reassembly!
- `can_obd.rs:28,32`: `RESPONSE_TIMEOUT = 1_000 ms` and `EMPTY_CYCLE_BACKOFF = 250 ms` cause 1.25 s stalls on a single dropped frame.

#### Implementation Spec
1. Add `mode01_multi_pid: MultiPidSupport` (`Unknown | Supported | Unsupported`, reset on disconnect) to `CanObdAdapter`.
2. Add `request_mode01_group(&mut self, request_id: u32, pids: &[u8], response_id: u32) -> Result<Vec<u8>, LogNookError>`:
   - Requires `1 <= pids.len() <= 6`.
   - Builds single-frame CAN TX: `[1 + pids.len() as u8, 0x01, pids..., 0-padded to 8 bytes]`.
   - Transmits on `request_id` (`response_id - 8`), then receives via `receive_routed_payloads` (reusing the existing ISO-TP SF + FF/FC(`30 00 00`)/CF reassembler!) matching service `0x01` / identifier `&[pids[0]]`, with `LIVE_MODE01_TIMEOUT = Duration::from_millis(250)`.
   - Keep `RESPONSE_TIMEOUT = Duration::from_millis(1_000)` only for initial `discover_supported_pids()` at connect (so slow-waking ECUs still connect reliably); use `250 ms` for live polling and `50 ms` for `EMPTY_CYCLE_BACKOFF`.
3. In `HardwareAdapter::read_samples`:
   - Deduplicate unique PIDs across `signals` and group into chunks of up to 6 PIDs (only PIDs with known `mode01_pid_data_width`).
   - Implement the §2.1 probe-and-fallback rule: on `Unknown` with `>= 2` PIDs, try the first multi-PID group; if all requested PIDs decode cleanly with `parse_mode01_payload`, mark `Supported`; on `7F 01 xx`, incomplete PID set, or timeout, mark `Unsupported` and fall back to 1-PID reads for the rest of the connection.
   - Cache `standard_obd_signals_ref()` (or local reference) instead of rebuilding `Vec` every cycle.

#### Tests to Add
- Multi-PID 4-PID request (`[5, 0x01, 0x0C, 0x0D, 0x0B, 0x05, 0, 0]`) receiving ISO-TP FF + transmitting FC `30 00 00` + receiving CF → emits all 4 `Sample`s with valid `ecu_id` and `raw_bytes`.
- Multi-PID probe rejected with `7F 01 12` → automatically falls back to single-PID requests and returns all samples without disconnecting.
- Discovery (`01 00`) continues to reject multi-ECU responders identically to before.

#### Verification
```powershell
cargo test -p lognook-core can_obd
```

#### Checklist
- [x] `request_mode01_group` reuses ISO-TP FF/FC/CF reassembly for 1..=6 PIDs
- [x] Connect-time / first-cycle multi-PID probe + automatic single-PID fallback
- [x] Live Mode `0x01` timeout `250 ms`, `EMPTY_CYCLE_BACKOFF` `50 ms` (discovery stays 1 s)
- [x] Unit tests green

---

### Task T-05: Candlelight GS-USB Pipelined Async Bulk IN Queue & Pre-TX RX Drain
- **Status**: `[x]` · **Track**: B (USB Transport) · **Depends On**: None *(coordinate merge if touching `can_obd.rs`)*
- **Exclusive Files**:
  - `crates/lognook-core/src/candlelight.rs`
  - `crates/lognook-core/src/can_workbench.rs`

#### Problem & Exact Locations
- `crates/lognook-core/src/candlelight.rs:707-732,906-953`: Every `receive()` call allocates a brand-new `mpsc::channel()`, sends a command to the `candlelight-usb` thread, and executes a single synchronous `transfer_blocking` 64-byte bulk IN URB.
- Between two `receive()` calls (especially while decoding or transmitting), **zero** USB bulk IN URBs are posted to the host controller, which on a busy 500 kbps CAN bus (~3,000–5,000 frames/s) can overflow the Candlelight STM32 RX FIFO and drop ISO-TP Consecutive Frames!
- Additionally, every broadcast frame on the bus and every `TxEcho` causes a channel allocation + thread round-trip.

#### Implementation Spec
1. **Dedicated continuous USB IN reader in `candlelight.rs`**:
   - When `start()` transitions the Candlelight channel active, maintain a persistent bounded `nusb` transfer queue (8–16 pre-queued 64-byte bulk IN transfers using `nusb::transfer::Queue` / async poll, or a dedicated reader loop pushing parsed `CanTransportEvent`s into a bounded `crossbeam_channel` / `std::sync::mpsc::sync_channel(1024)`).
   - Keep `TxEcho` tracking internal or fast-path so `receive()` returns immediately from the in-memory bounded channel without creating a per-frame `mpsc::channel()` or round-tripping to the TX command thread.
   - Track overflow/drop counter if the 1,024-frame channel fills so callers can surface pressure diagnostics rather than silently blocking USB IN.
2. **Pre-TX stale RX drain helper**:
   - Add `fn drain_rx(&mut self)` (non-blocking `try_recv()` loop up to 256 frames) on the CAN transport trait (default no-op for mocks) so `CanObdAdapter` / `CanWorkbench` can discard stale broadcast frames queued before a diagnostic request TX — ensuring ISO-TP First Frames are seen immediately without churning through 200 ms of old bus traffic.
3. **Clean shutdown**:
   - Ensure `stop()` / `Drop` cancels pending IN transfers cleanly and joins the reader thread within a bounded timeout (no leaked USB handles or panics on unplug).

#### Tests to Add
- Bounded channel backpressure test (no deadlock when consumer pauses; overflow counter increments cleanly).
- Rapid burst RX fixture test verifying frame ordering and `TxEcho` separation without per-frame channel overhead.
- Clean stop/restart lifecycle test.

#### Verification
```powershell
cargo test -p lognook-core candlelight
cargo test -p lognook-core can_workbench
cargo test -p lognook-core can_obd
```

#### Checklist
- [x] Pre-queued continuous bulk IN reader replaces per-frame `mpsc::channel()` + blocking URB
- [x] Non-blocking `drain_rx()` exposed on transport
- [x] Clean USB stop/unplug teardown verified
- [x] All Candlelight + Workbench + CanObd tests green

---

### Task T-06: OBDLink SX 6-PID `STPX` Grouping, `STSBR` High-Baud Negotiation & Non-CAN `01XX1`
- **Status**: `[ ]` · **Track**: B (Mode 01) · **Depends On**: T-02
- **Exclusive Files**:
  - `crates/lognook-core/src/obdlink_sx.rs`
  - `crates/lognook-core/src/obdlink_sx/serial.rs`

#### Problem & Exact Locations
- `crates/lognook-core/src/obdlink_sx.rs:577-609`: `group_signal_indices` caps total response payload length at **13 bytes** (2 ISO-TP frames), splitting 6 common PIDs into 2–3 `STPX` commands even though SAE J1979 allows up to **6 PIDs** per `STPX` request!
- `crates/lognook-core/src/obdlink_sx/serial.rs:14`: UART baud rate is hardcoded to `115_200` baud (~11.5 KB/s), adding ~3–6 ms of pure serial transmission overhead on multi-frame ASCII responses. STN1130/STN2120 (OBDLink SX) natively supports up to **2,000,000 bps** via `STSBR` (`STBR` / `STSBR` + host `set_baud_rate` + verify `ATI` / `STI`).
- `obdlink_sx.rs:526-552`: Non-CAN fallback sends `01XX` without response-count suffix `1`, waiting out full `ATST` on single-ECU K-Line/J1850 vehicles.

#### Implementation Spec
1. **Expand `STPX` grouping up to 6 PIDs with auto-fallback (`obdlink_sx.rs`)**:
   - Track `sx_group_mode: SxGroupMode` (`Full6PidProbe | Full6Pid | Compact13Byte | SinglePid`).
   - Add `group_signal_indices_with_limit(signals, max_pids, max_response_bytes)`:
     - In `Full6Pid`: allow up to `6` unique PIDs per group (no artificial 13-byte cap; still compute exact `frames = isotp_frame_count(payload_length)`).
     - Note: if a response returns `7F 01 78` (ResponsePending), STN counts that frame toward `R:{frames}`, so if `R:` stops early on `7F 01 78`, retry once without `R:` (bounded by `T:250`) before treating it as an error!
     - On first multi-PID poll (`Full6PidProbe`): if ECU rejects (`7F 01 12`/`13`/`31` or missing PIDs), step down `Full6Pid -> Compact13Byte -> SinglePid` cleanly without disconnecting.
2. **Optional `STSBR` UART baud step-up (`obdlink_sx/serial.rs`)**:
   - After `STI`/`STDI`/`STSN` succeeds at `115_200`, attempt safe temporary baud step-up (never `STWBR` — never write EEPROM!):
     - Try `STSBR 1000000` (or `500000` fallback): send `STSBR <baud>\r`, wait for `OK\r\n>`, switch host serial port baud via `port.set_baud_rate(baud)`, wait 15 ms, send `\r` / `STI\r` and confirm `STN` response within 200 ms.
     - If verification fails at any step, restore host port to `115_200` (STN auto-reverts if not confirmed or send `STSBR 115200` / `ATZ` fallback) and continue normally at `115_200`.
     - Add `fn set_baud_rate(&mut self, baud: u32) -> Result<(), String>` to the serial transport trait (no-op on mock transports so existing fixture tests stay 100% unaffected!).
   - On `disconnect()`, send `STSBR 115200` (best-effort) before closing so the next tool sees the expected 115,200 default.
3. **Non-CAN single-ECU suffix (`obdlink_sx.rs:532`)**:
   - When `self.fast_tx_header.is_none()` and `self.ecu_id.is_some()` (confirmed unique responder): probe `01{pid:02X}1` once; if valid, use `01XX1` for subsequent reads, else fall back to `01XX`.

#### Tests to Add
- `group_signal_indices_with_limit` packs 6 PIDs into 1 group (vs 2–3 groups previously) and computes exact `isotp_frame_count` (e.g., 14 bytes → 3 frames, 20 bytes → 3 frames, 21 bytes → 4 frames).
- Probe step-down test: ECU rejecting 6-PID request falls back to `Compact13Byte` / `SinglePid` without disconnecting.
- `STSBR` negotiation test with mock serial transport: success path verifies `STI` after baud switch and restores `115200` on disconnect; failure path cleanly reverts to `115200`.

#### Verification
```powershell
cargo test -p lognook-core obdlink_sx
```

#### Checklist
- [x] 6-PID `STPX` grouping with automatic step-down fallback
- [x] `7F 01 78` ResponsePending handled cleanly without `R:` truncation
- [x] Temporary `STSBR` baud negotiation (never `STWBR` EEPROM write) + clean `115200` restore on disconnect
- [x] Non-CAN `01XX1` probe + fallback
- [x] All SX tests green

---

### Task T-07: ELM327 & Xtool A30 Mode `0x01` Fast Paths (+ A30 Binary OEM Decode)
- **Status**: `[x]` · **Track**: B (Mode 01) · **Depends On**: T-02
- **Exclusive Files**:
  - `crates/lognook-core/src/elm327.rs`
  - `crates/lognook-core/src/a30.rs`
  - `crates/lognook-core/src/bluetooth_spp.rs`

#### Problem & Exact Locations
1. **ELM327 (`crates/lognook-core/src/elm327.rs`)**:
   - Always polls functionally on `7DF` with `01XX` and NO response-count suffix (`elm327.rs:458`), forcing ELM327 to wait out its full `ATST` timeout (~50–200 ms) on *every* PID.
   - `is_allowed_command` (`elm327.rs:676-691`) currently blocks `ATCRA`, `ATAT2`, `01XX1`, and multi-PID `01...` commands.
2. **Xtool A30 (`crates/lognook-core/src/a30.rs`)**:
   - Sends 1 PID per Bluetooth RFCOMM frame on functional `0xDF` (`a30.rs:392-399,882-919`), and loops over `signals` *without* deduplicating shared PIDs (`a30.rs:882`).
   - `a30.rs:996-1001,1514-1543`: re-encodes binary CAN OEM replies into synthetic ELM ASCII ISO-TP text only to immediately re-parse it back to bytes!

#### Implementation Spec
1. **ELM327 (`crates/lognook-core/src/elm327.rs`)**:
   - Expand `is_allowed_command` (strictly read-only allowlist — NEVER allow `04`, `2E`, `3D`, `31`, `2F`, `ATWS`/`ATZ` outside init):
     - Allow `ATAT2`, `ATCRA<3-hex>` (11-bit CAN RX filter `7E8..=7EF`), `ATCRA` (clear filter), `ATSH<3-hex>`, single-PID with count suffix `01<2-hex>1`, and CAN multi-PID Mode `0x01` `01<4..12-hex>[1-6]`.
   - At connect (after single ECU `7E8..=7EF` is discovered and protocol is confirmed 11-bit CAN via `ATDPN` returning `6` or `A6`):
     - Best-effort `ATAT2` (ignore `?` on clones).
     - Set physical route once: `ATSH<ecu-8>` + `ATCRA<ecu>` (track `active_tx_header` and `active_rx_filter`; if either returns `?` or fails, clear and revert to `ATSH7DF` + `ATCRA`).
     - Probe response-count suffix (`01001` or first PID + `1`): set `supports_resp_count = true/false`.
     - On first multi-PID poll (`>= 2` PIDs on CAN): probe up to 6 PIDs (`01{pids}{frames}` if `supports_resp_count`, else `01{pids}`); on valid multi-PID `0x41` decode set `multi_pid = Supported`, else `Unsupported` and fall back to single-PID.
   - On `disconnect()`: best-effort restore `ATCRA` and `ATSH7DF`.
2. **Xtool A30 (`crates/lognook-core/src/a30.rs`)**:
   - Deduplicate `signals` by `pid` in `read_samples()` (`a30.rs:882`) so two signals sharing a PID only issue 1 Bluetooth exchange.
   - Replace synthetic ASCII round-trip in `a30.rs:996-1001,1514-1543` with direct `decode_oem_candidate_payload(...)` on the already-reassembled binary payload (keep `raw_response` formatted cleanly for evidence logs).
   - Add opt-in / auto-probed multi-PID Mode `0x01` on A30 CAN (`request_record_frames` already supports up to 7 payload bytes `[0x01, p1..p6]` at `a30.rs:482-488` and `decode_can_replies` handles multi-frame ISO-TP blocks at `a30.rs:1624-1808`):
     - Probe 2+ PIDs on physical `0xE0` (or `0xDF`) with strict fallback to single-PID `0xDF` on any `trailer`/framing mismatch so real A30 firmware quirks never break existing logging.
   - Review `SO_RCVTIMEO` in `crates/lognook-core/src/bluetooth_spp.rs:144`: keep safe timeout bounds while ensuring prompt cancellation.

#### Tests to Add
- ELM327:
  - Happy path on 11-bit CAN: sets `ATAT2`, `ATSH7E0`, `ATCRA7E8`, uses multi-PID with frame-count suffix, restores `ATCRA`/`ATSH7DF` on disconnect.
  - Cheap v2.1 clone fixture returning `?` to `ATAT2`, `ATCRA`, and multi-PID → seamlessly falls back to standard `01XX` on `7DF` and still returns all samples!
  - Allowlist rejects Mode `0x04` and write services.
- A30:
  - Two signals sharing one PID trigger only 1 RFCOMM request.
  - Direct binary OEM decode matches prior decoded values & evidence format.
  - Multi-PID probe + single-PID fallback fixture test.

#### Verification
```powershell
cargo test -p lognook-core elm327
cargo test -p lognook-core a30
cargo test -p lognook-core bluetooth_spp
```

#### Checklist
- [x] ELM327 `ATAT2` + `ATSH`/`ATCRA` + `01XX1` + multi-PID CAN with clone-safe fallback
- [x] ELM327 strict read-only command allowlist preserved
- [x] A30 PID deduplication + direct binary OEM decode + probed multi-PID with fallback
- [x] All ELM327 + A30 tests green

---

### Task T-08: OEM Scheduler Overhaul — Dynamic Pacing, Per-Group Backoff, Pre-Compiled Decoders & Fair Interleaving
- **Status**: `[x]` · **Track**: C (OEM Core) · **Depends On**: None
- **Exclusive Files**:
  - `crates/lognook-core/src/acquisition.rs`
  - `crates/lognook-core/src/oem_catalog.rs`
  - `crates/lognook-core/src/obdlink_sx/oem_probe.rs` *(decoder compilation helper only — coordinate if T-09 is active)*

#### Problem & Exact Locations
1. **Hard 50 ms (20 Hz) global OEM cap**: `acquisition.rs:24,513-536` limits ALL OEM polling to 20 requests/sec regardless of adapter speed.
2. **Global backoff punishes healthy groups & triggers on range warnings**: `acquisition.rs:532,742` sets `healthy = failed_signals == 0 && !out_of_range` and doubles a single global interval up to 1 s for *every* group.
3. **Mode `0x01` starvation of OEM groups**: On `Duration::ZERO` adapters (`OpenPort2`, `CanObd`, and after T-02, `SX`/`ELM`/`A30`), `acquisition.rs:441` always runs a full Mode `0x01` cycle before checking `:513` OEM polls, so heavy Mode `0x01` cycles throttle OEM cadence.
4. **Double-decoding & per-sample JSON parsing**: `poll_oem_group` (`acquisition.rs:664-668`) re-decodes `group[0]` (already decoded by the adapter) and `decode_candidate_value` (`obdlink_sx/oem_probe.rs:420`) runs `serde_json::from_str(&candidate.decoder_json)` on *every single sample*.

#### Implementation Spec
1. **Pre-compile OEM decoders (`oem_catalog.rs` + `oem_probe.rs`)**:
   - Parse `decoder_json` once into a typed `CompiledOemDecoder` struct stored alongside each entry in `OemPollPlan` (keeping `decoder_json: String` intact on `OemCandidate` for serialization/UI/MCP).
   - Provide `decode_compiled_value(decoder: &CompiledOemDecoder, payload: &[u8]) -> Result<f64, String>` and call it in `poll_oem_group` — zero `serde_json::from_str` in the hot loop!
   - Also reuse `result.decoded_value` for `group[0]` instead of decoding it twice.
2. **Per-group scheduling & backoff (`acquisition.rs`)**:
   - Replace the single `next_oem_poll_at` + global `oem_poll_interval` with per-group state (`Vec<OemGroupSchedule>` holding `next_due: Instant`, `backoff: Duration`, `consecutive_failures: u32`).
   - Base pacing floor: lower `OEM_POLL_MIN_INTERVAL` from `50 ms` → **`Duration::from_millis(5)`** (up to ~200 Hz aggregate on fast J2534/Candlelight buses, naturally self-paced by actual ECU round-trip latency; keep `OEM_POLL_MAX_BACKOFF = Duration::from_secs(1)`).
   - **Fix `healthy` classification**:
     - `out_of_range` (valid ECU response outside catalog display min/max) MUST NOT trigger transport backoff — only `NoResponse`, `Timeout`, `MalformedResponse`, or `NegativeResponse` should back off **that specific group**!
     - Healthy groups continue polling at full speed while one bad/unsupported DID backs off to 1 s independently.
3. **Fair Mode `0x01` / OEM interleaving (`acquisition.rs`)**:
   - Track `due_mode01` and `earliest_oem_due`. When both Mode `0x01` and OEM groups are active on a `Duration::ZERO` adapter, alternate cleanly (1 Mode `0x01` cycle ↔ 1 due OEM group, or time-budgeted round-robin) so neither starves the other.
   - Update existing test `acquisition::tests::oem_poll_pacing_targets_twenty_hz_and_backs_off_then_recovers` (or add a dedicated test covering per-group backoff + out-of-range non-backoff + fair interleaving).

#### Tests to Add
- Failing DID in Group A backs off Group A (`5 ms -> 10 ms -> ... -> 1000 ms`) while Group B continues polling at full speed without delay.
- `out_of_range` finite reading does NOT trigger backoff.
- Compiled decoder matches `decode_candidate_value` across signed/unsigned, endianness, bit-mask, scale/offset, and enum decoders.
- Fair interleaving test: with `Duration::ZERO` Mode `0x01` + 2 OEM groups, both Mode `0x01` and both OEM groups make steady progress every few ticks.

#### Verification
```powershell
cargo test -p lognook-core acquisition
cargo test -p lognook-core oem
```

#### Checklist
- [x] `CompiledOemDecoder` pre-parsed once in `OemPollPlan` (zero hot-path JSON parse)
- [x] Double decode of `group[0]` removed
- [x] Per-group backoff implemented; `out_of_range` excluded from backoff
- [x] Dynamic pacing floor (`5 ms`) + fair Mode `0x01`/OEM interleaving
- [x] All acquisition & OEM tests green

---

### Task T-09: Adapter OEM Fast Paths — SX `STPX R:` & Validation, ELM327 Sticky `ATSH`, OpenPort Filter Cache
- **Status**: `[x]` · **Track**: C (OEM Adapters) · **Depends On**: T-01, T-06, T-07
- **Exclusive Files**:
  - `crates/lognook-core/src/obdlink_sx.rs`
  - `crates/lognook-core/src/obdlink_sx/oem_probe.rs`
  - `crates/lognook-core/src/elm327.rs`
  - `workers/lognook-j2534-x86/src/j2534.rs`
  - `workers/lognook-j2534-x86/src/session.rs`
  - `workers/lognook-j2534-x86/src/main.rs`

#### Problem & Exact Locations
1. **OBDLink SX OEM stalls 250 ms/poll & skips CAN validation**:
   - `obdlink_sx/oem_probe.rs:98-103`: `STPX H:{hdr}, D:{svc}{id}, T:250` omits `R:<frames>`, causing STN1130 to wait out 250 ms after every reply (~4 Hz max!).
   - `obdlink_sx.rs:367-369`: `validate_oem_candidate_poll` never checks that CAN 11/500 is active, letting non-CAN plans start and fail every poll.
2. **ELM327 sends `ATSH<req>` + `ATSH7DF` on *every* OEM poll**:
   - `elm327.rs:381-391,616-673`: 3 BT commands per single OEM read, and a failed `ATSH7DF` restore masks the actual candidate error.
3. **OpenPort 2.0 churns J2534 filters + flushes JSON progress on every non-standard OEM poll**:
   - `workers/lognook-j2534-x86/src/j2534.rs:1920-1941`: starts and stops a `FLOW_CONTROL_FILTER` on every single poll for routes outside `7E0..=7E7 -> 7E8..=7EF`.
   - `j2534.rs:1189`: `5 ms` sleep on `ERR_BUFFER_EMPTY`.
   - `main.rs:345,379`: emits `progress("oem_candidate_read")` stdout flush on every continuous poll.

#### Implementation Spec
1. **OBDLink SX (`obdlink_sx.rs` + `obdlink_sx/oem_probe.rs`)**:
   - In `validate_oem_candidate_poll`: verify CAN 11/500 is active (reject with a clear error on non-CAN protocols before starting the scheduler).
   - For OEM `STPX` commands: compute expected response frame count `R:<frames>` when the candidate has a fixed byte length (`1 + id_bytes + data_bytes` → `isotp_frame_count`, or `R:1` for `<= 7` byte payloads), AND allow a first-poll probe (if `R:1` returns a `7F xx 78` pending or truncated FF, immediately retry without `R:` and cache `no_r_hint` for that `(header, service, id)`!). This lifts SX OEM from **~4 Hz → 40–70+ Hz**!
2. **ELM327 (`elm327.rs`)**:
   - Track `current_tx_header: Option<String>` and `current_rx_filter: Option<String>` on `Elm327Adapter`.
   - Only send `ATSH<req>` when `current_tx_header.as_deref() != Some(req)` (and `ATCRA<resp>` if supported and changed).
   - Only switch back to Mode `0x01`'s physical/functional header right before a Mode `0x01` read (or on `disconnect()`), NOT after every OEM read!
   - Append response-count digit (`1`) on single-frame OEM reads when `supports_resp_count` is true (with automatic fallback if truncated/`7F xx 78`).
   - Never let a header-restore error overwrite the primary candidate read error.
3. **OpenPort 2.0 x86 Worker (`j2534.rs`, `session.rs`, `main.rs`)**:
   - Maintain a small bounded filter cache in `DynamicJ2534` (or `J2534Session`): `HashMap<(u16, u16), u32>` capped at e.g. `4` non-standard OEM flow-control filters (to stay safely within J2534 hardware 10-filter limits alongside the 8 standard OBD filters — wait: **CRITICAL CHECK**: OpenPort 2.0 `op20pt32.dll` supports **10** filters max per ISO15765 channel! Since `build_obd_flow_control_filters()` installs **8** filters for `7E0..=7E7`, only **2** spare filter slots remain on the same channel!).
   - **J2534 10-Filter Hardware Limit Rule**: Cap cached non-standard OEM filters at **`MAX_CACHED_OEM_FILTERS = 2`** (LRU evicting the oldest via `PassThruStopMsgFilter` before installing a 3rd, and clearing all cached OEM filters in `shutdown()` before `PassThruDisconnect`!).
   - Lower `ERR_BUFFER_EMPTY` sleep in `read_oem_candidate_exchange` (`j2534.rs:1189`) from `5 ms` → `1 ms`.

#### Tests to Add
- SX: `validate_oem_candidate_poll` rejects non-CAN; `STPX` includes `R:1` for fixed short DIDs and falls back on `7F xx 78`.
- ELM327: consecutive OEM polls to the same `710->718` header send `ATSH710` **once**, not every poll; switching back to Mode `0x01` restores the Mode `0x01` header cleanly.
- OpenPort x86 worker: 3 consecutive polls to `710->718` install the filter **once**; adding a 3rd distinct non-standard route evicts the oldest (respecting `MAX_CACHED_OEM_FILTERS = 2`); `shutdown()` stops cached filters cleanly.

#### Verification
```powershell
cargo test -p lognook-core obdlink_sx
cargo test -p lognook-core elm327
cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc
cargo test -p lognook-core openport2
```

#### Checklist
- [x] SX `validate_oem_candidate_poll` enforces CAN 11/500 + `STPX R:` with `7F xx 78` fallback
- [x] ELM327 sticky `ATSH`/`ATCRA` caching (eliminates 2/3 of BT traffic on OEM polling)
- [x] OpenPort 2.0 bounded OEM filter cache (`MAX_CACHED_OEM_FILTERS = 2` for 10-filter hardware limit) + `1 ms` empty sleep
- [x] All unit tests green on x64 + i686

---

### Task T-10: UDS Service `0x22` Multi-DID Batching (ISO 14229-1) with Automatic Single-DID Fallback
- **Status**: `[x]` · **Track**: C (OEM UDS) · **Depends On**: T-03, T-04, T-08, T-09
- **Exclusive Files**:
  - `crates/lognook-core/src/oem_catalog.rs`
  - `crates/lognook-core/src/adapter.rs`
  - `crates/lognook-j2534-protocol/src/lib.rs`
  - `workers/lognook-j2534-x86/src/j2534.rs`
  - `workers/lognook-j2534-x86/src/session.rs`
  - `crates/lognook-core/src/openport2.rs`
  - `crates/lognook-core/src/can_obd/oem.rs`
  - `crates/lognook-core/src/obdlink_sx/oem_probe.rs`
  - `crates/lognook-core/src/elm327.rs`

#### Problem & Exact Locations
- Currently every Mode `0x22` DID requires a separate round-trip even when 3–6 DIDs live on the same ECU (`request_header`, `response_header`) and have known fixed response sizes.

#### Implementation Spec
1. **Batchable Group Formation (`oem_catalog.rs`)**:
   - Keep exact single-DID grouping for Mode `0x21`, `SSM-KWP`, and any Mode `0x22` candidate whose compiled decoder lacks a deterministic fixed byte width (`expected_data_len: Option<usize>`).
   - For Mode `0x22` candidates on the same `(request_header, response_header)` that each have a known `expected_data_len`:
     - Pack up to **3 distinct DIDs** (`1 + 3*2 = 7` request bytes → single-frame CAN TX!) into a multi-DID `OemPollGroup`.
2. **Deterministic Multi-DID `0x62` Unpacker (`oem_catalog.rs` / shared helper)**:
   - Write a pure function `unpack_mode22_multi_did(payload: &[u8], expected: &[(u16, usize)]) -> Result<Vec<(u16, Vec<u8>)>, String>`:
     - Requires `payload.first() == Some(&0x62)`.
     - Walks cursor from byte 1: expects exact 2-byte big-endian `did` matching `expected[i].0`, followed by `expected[i].1` data bytes; returns each `(did, [0x62, hi, lo, data...])` slice so every downstream decoder & evidence logger sees an exact canonical per-DID response!
     - On any mismatch (wrong DID order, truncated payload, trailing unexpected bytes, or `0x7F 0x22 xx`), returns `Err(...)`.
3. **Adapter Execution + Automatic Single-DID Fallback**:
   - Add `execute_oem_multi_did_group` (or extend `execute_oem_poll_group` when `specs` contains 2–3 distinct `22` DIDs) on `OpenPort2Adapter`, `CanObdAdapter`, `ObdLinkSxAdapter`, and `Elm327Adapter`.
   - In `workers/lognook-j2534-x86` + `lognook-j2534-protocol`: add `OemCandidateRequestKind::Mode22Batch { dids: Vec<u16> }` (strictly bounded `1..=3` DIDs, validated in `encode_*`/`decode_*`).
   - **Critical fallback in `acquisition.rs`**: Track `multi_did_disabled_routes: HashSet<(String, String)>`. If a multi-DID batch returns `NRC 0x13` / `0x31` / `0x12` or `unpack_mode22_multi_did` fails, permanently disable multi-DID for that `(request_header, response_header)` for the session and split that group into individual single-DID groups immediately (re-polling them cleanly on the next tick!).

#### Tests to Add
- Pure `unpack_mode22_multi_did` unit tests: 3-DID happy path, truncated payload, wrong DID order, extra trailing bytes, `7F 22 13`.
- Integration test on `OpenPort2Adapter` & `CanObdAdapter`: 3 Mode `0x22` DIDs on `7E0->7E8` sent in **1** frame `22 F4 0C F4 0D F4 05`, unpacked into 3 valid `Sample`s.
- Automatic fallback test: ECU replies `7F 22 13` to 3-DID batch → scheduler splits into 3 single-DID groups and succeeds without disconnecting.

#### Verification
```powershell
cargo test --workspace
cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc
```

#### Checklist
- [x] `unpack_mode22_multi_did` implemented with strict cursor & length verification
- [x] `Mode22Batch { dids }` added & bounded (`1..=3`) in `lognook-j2534-protocol` & x86 worker
- [x] Multi-DID TX/RX wired on OpenPort 2.0, Candlelight, OBDLink SX, and ELM327
- [x] Automatic per-route single-DID fallback tested in `acquisition.rs`
- [x] Full workspace + i686 tests green

---

### Task T-11: Documentation Sync, Full Regression Suite & Release Builds
- **Status**: `[x]` · **Track**: D (Release) · **Depends On**: T-01..T-10
- **Exclusive Files**:
  - `PROJECT_STATUS.md`
  - `LogNook_Blueprint/02_ARCHITECTURE.md`
  - `README.md`
  - `docs/AGENT_ACCESS.md`

#### Implementation Spec
1. Update `PROJECT_STATUS.md` with a concise dated summary of all completed Mode `0x01` & OEM logging improvements, explicitly noting which paths are unit/fixture-verified vs pending physical vehicle rate measurements.
2. Update `LogNook_Blueprint/02_ARCHITECTURE.md` to reflect:
   - `Duration::ZERO` self-paced acquisition across all hardware adapters
   - Probed multi-PID Mode `0x01` (≤6 PIDs) + batched J2534 worker IPC + `PassThruIoctl` (`BS=0, STmin=0`)
   - Candlelight pipelined async bulk IN queue
   - Per-group OEM backoff, compiled decoders, bounded OpenPort OEM filter cache (`<= 2` slots), and probed UDS `0x22` multi-DID batching
3. Confirm MCP parity in `docs/AGENT_ACCESS.md` (note that all optimizations apply identically to MCP `connect_adapter` / `oem_logging` with no new write capabilities).
4. Run full verification & release builds:
```powershell
cargo test --workspace
cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc
cd apps/desktop
npm run test:ui
npm run build
cd ../..
cargo build --release -p lognook-j2534-worker --target i686-pc-windows-msvc
cargo build --release -p lognook-desktop --features tauri/custom-protocol
```

#### Checklist
- [x] All docs updated accurately (no overclaiming unverified hardware runs)
- [x] `cargo test --workspace` 100% green
- [x] `i686-pc-windows-msvc` worker tests 100% green
- [x] `npm run test:ui` + `npm run build` (0 Svelte errors/warnings)
- [x] Both release executables built cleanly

---

## 4. Completion Log

*(Agents: append one row here when marking your task `[x]` in the Master Task Board.)*

| Task ID | Owner / Agent | Date (UTC) | Commit / Branch | Tests Verified | Notes / Caveats |
|---|---|---|---|---|---|
| T-01 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-core openport2`: 52 passed / 0 failed; `cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc`: 61 passed / 0 failed | Touched `crates/lognook-core/src/openport2.rs` (5-line `read_pid` NoResponse/Timeout transient-signal arm, as permitted by task card); added timeout test in `worker_client.rs` and session-retention test in worker `main.rs` |
| T-02 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-core obdlink_sx`: 68 passed / 0 failed; `elm327`: 18 passed / 0 failed; `a30`: 29 passed / 0 failed; `acquisition`: 18 passed / 0 failed | Added 5 unit tests (SX/ELM/A30 `sample_interval() == Duration::ZERO`, SX/ELM single-`write_all` TX); no warnings. SX tests are inline in `obdlink_sx.rs` to stay within exclusive files. |
| T-08 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-core acquisition`: 22 passed / 0 failed; `oem`: 45 passed / 0 failed (lib tests); extra focused checks: `openport2` 52 passed, `obdlink_sx` 68 passed | Added 5 tests (group schedule 5→1000 ms backoff + recovery, compiled decoder parity across uint/signed/bit-mask/scale-offset/enum, per-group backoff vs healthy group, out-of-range non-backoff, fair Mode 0x01/2-group interleaving). `CompiledOemDecoder` metadata is compiled and cached in acquisition plan state rather than adding a field to `OemPollPlan`, because non-owned files construct `OemPollPlan` literals directly; `decoder_json` on `OemCandidate` is unchanged. |
| T-04 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-core can_obd`: 23 passed / 0 failed (lib unit tests) | Only `can_obd.rs` modified; added 2 tests (ISO-TP multi-frame 4-PID flow-control decode, `7F 01 12` probe fallback + no re-probe next cycle); no new warnings. Existing multi-ECU discovery rejection test unchanged and passing. |
| T-05 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-core candlelight`: 6 passed / 0 failed; `can_workbench`: 10 passed / 0 failed; `can_obd`: 23 passed / 0 failed | Only `candlelight.rs` and `can_workbench.rs` modified; added 4 rx-reader tests (8-queued bulk IN reader with 1024-event bounded queue + overflow counter, burst order/TX-echo restoration, bounded stop/restart lifecycle, receiver-closure/channel-mismatch) and 1 `drain_rx()` default no-op test. No physical USB hardware test possible in this environment. |
| T-03 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-j2534-protocol`: 20 passed / 0 failed; `cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc`: 64 passed / 0 failed; `cargo test -p lognook-core openport2`: 54 passed / 0 failed | Added `ReadMode01Batch`/`Mode01BatchResponses` round-trip + bounds validation; optional `PassThruIoctl(SET_CONFIG, BS=0, STmin=0)`; 1 ms Mode 01 retry sleep; multi-PID group decode up to 64 bytes; batch hot path emits no `pid_read` progress; OpenPort probe-and-fallback to single-PID groups in one batch; added protocol, worker, and core tests. No physical J2534 hardware test possible; two warnings in non-owned `obdlink_sx.rs`/`obdlink_sx/serial.rs` from concurrent T-06 work remain. |
| T-07 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-core elm327` (lib): 21 passed / 0 failed; `cargo test -p lognook-core a30` (lib): 33 passed / 0 failed; `cargo test -p lognook-core bluetooth_spp` (lib): 3 passed / 0 failed | Only `elm327.rs` and `a30.rs` modified; `bluetooth_spp.rs` `SO_RCVTIMEO` reviewed (100 ms already keeps safe bounds/prompt cancellation) so unchanged. Added 3 ELM tests + 4 A30 tests (ELM physical route/ATAT2/ATCRA/suffix/multi-PID/disconnect restore; v2.1 clone `?` fallback to `01XX` on `7DF`; read-only allowlist rejection; A30 shared-PID 1 request; direct binary OEM decode parity + raw evidence; A30 multi-PID probe success + single-PID fallback). No warnings; no physical hardware run. |
| T-06 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-core obdlink_sx`: 76 passed / 0 failed (exit 0, no warnings) | Only `obdlink_sx.rs` and `obdlink_sx/serial.rs` modified; added 7 tests inline (6-PID grouping + frame counts, Full6→Compact13→Single step-down without disconnect, `7F 01 78` retry without `R:`, non-CAN `01XX1` success + fallback, `STSBR` success/failure negotiation and disconnect restore). Existing `tests.rs` fixtures unchanged and passing. `STSBR` negotiation is gated off for `with_port` mock fixtures so existing transcripts stay identical. |
| T-09 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test -p lognook-core obdlink_sx`: 79 passed / 0 failed; `cargo test -p lognook-core elm327`: 23 passed / 0 failed; `cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc`: 65 passed / 0 failed; `cargo test -p lognook-core openport2`: 54 passed / 0 failed | SX: `validate_oem_candidate_poll` requires active CAN 11/500; OEM `STPX` computes `R:<frames>` from fixed decoder byte width, probes first poll, retries plain on `7F xx 78`/truncated FF, and caches `no_r_hint` per `(header, service, id)`; R hint is disabled for `with_port` fixtures to keep existing non-owned `oem_probe_tests.rs` transcripts unchanged (new inline tests enable it). ELM327: sticky `ATSH`/`ATCRA` skip unchanged writes, candidate read sets response filter when ATCRA route is supported, no post-OEM restore (Mode 01 read/disconnect restore instead, restore errors cannot mask candidate errors), single-frame OEM reads append response-count `1` with pending/truncated fallback cached per route. OpenPort worker: `MAX_CACHED_OEM_FILTERS = 2` LRU cache in `J2534Session` (`start_oem_filter`/`stop_oem_filter`, evicts oldest before 3rd route, stops cached filters in `shutdown()` before disconnect); `ERR_BUFFER_EMPTY` retry sleep in `read_oem_candidate_exchange` lowered 5 ms→1 ms; removed per-poll OEM/Subaru candidate progress flushes in `main.rs`. No physical hardware run. |
| T-10 | freebuff-deepseek | 2026-12-15 | uncommitted worktree | `cargo test --workspace`: passed (lognook-core lib 344 passed / 1 ignored, desktop lib 159 passed, protocol lib 21 + wire 6, worker host 64, all integration suites; 0 failed); `cargo test -p lognook-j2534-worker --target i686-pc-windows-msvc`: 67 passed / 0 failed | Added `Mode22Batch { dids }` bounded 1..=3 through protocol encode/decode, session validation, and worker TX/RX; `expected_data_len` + strict `unpack_mode22_multi_did` + up-to-3-distinct-DID Mode22 packaging; `HardwareAdapter::execute_oem_multi_did_group` wired on OpenPort, CanObd, OBDLink SX, and ELM327; acquisition tracks `multi_did_disabled_routes` and splits on NRC 0x12/0x13/0x31 or unpack failure without disconnect. Added inline tests for pure unpack, all four adapters, and acquisition fallback. Non-exclusive minimal edits required by the spec: `acquisition.rs` fallback, `can_obd.rs`/`obdlink_sx.rs` one-line trait hooks; no Ford MEDG9.8.1 or write services touched. Workspace host worker test build retains 5 pre-existing dead-code warnings in non-T10 cfg paths; i686 build has zero warnings. No physical hardware run. |
| T-11 | antigravity | 2026-12-18 | uncommitted worktree | `cargo test --workspace`: 0 failed (0 warnings; core lib 345 passed / 1 ignored); `i686` worker: 68 passed / 0 failed; UI: 254 passed / 0 failed; `svelte-check`: 0 errors / 0 warnings; release builds succeeded | Audited T-01..T-10 and fixed 6 real bugs (SX `STSBR` OK-then-baud-switch deadlock + hardware test, ELM327 multi-PID exact ISO-TP frame-count suffix, Candlelight multi-PID fallback skipping `group[0]`, A30 trailing 1-PID chunk disabling multi-PID, OpenPort 1-PID permanently disabling multi-PID, `profile_standby` 100% CPU busy-spin after 60 s) plus 4 cleanups (5 host dead-code warnings, OEM filter LRU peek-before-remove, `read_mode01_batch` fatal early abort, Candlelight `stop()` state reset on unplug). Synced `PROJECT_STATUS.md`, `02_ARCHITECTURE.md`, `README.md`, `AGENT_ACCESS.md`. Built `lognook-desktop.exe` (34,997,248 B) and `lognook-j2534-worker.exe` (555,520 B). No physical hardware run. |
