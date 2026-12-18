# LogNook project status

- 2026-12-17: Completed generic Mode `0x01` & continuous OEM logging speedups
  across all hardware adapters (OpenPort 2.0, Candlelight GS-USB OBD, OBDLink
  SX, ELM327 BT, Xtool A30 BT; plan
  [2026-12-15-oem-and-mode01-fast-logging.md](docs/superpowers/plans/2026-12-15-oem-and-mode01-fast-logging.md)):
  - **P0 reliability fixes**: raised `WorkerClient` OEM/Subaru candidate
    timeout to `4 s` (preventing premature 1 s worker kills against the 2.5 s
    worker window), retained the J2534 session on transient Mode `0x01`
    `NoResponse`/`Timeout`, fixed split serial/BT `write_all` TX calls on SX
    and ELM327, and fixed `profile_standby` sleep deadline so OEM polling never
    busy-spins.
  - **Fast Mode `0x01` across all adapters**: removed the inherited 100 ms
    `sample_interval()` cap on SX/ELM327/A30 (`Duration::ZERO`, self-paced by
    ECU latency), cached the standard OBD signal catalog (`OnceLock`), added
    probed multi-PID Mode `0x01` (≤6 PIDs per CAN request with automatic
    single-PID fallback) on OpenPort 2.0 (`ReadMode01Batch` + optional
    `PassThruIoctl` `ISO15765_BS=0`/`ISO15765_STMIN=0` + 1 ms empty retry),
    Candlelight `CanObdAdapter` (reusing ISO-TP FF/FC/CF + 250 ms live timeout
    + 8-URB pipelined async bulk IN reader with `drain_rx()`), OBDLink SX
    (6-PID `STPX`, temporary RAM-only `STSBR` high-baud negotiation switching
    host baud after `OK\r` before reading the new-baud `>` prompt, and non-CAN
    `01XX1`), ELM327 (probed `ATAT2`, physical `ATSH`/`ATCRA`, exact ISO-TP
    frame-count suffix `1..=6`, clone-safe fallback), and Xtool A30 (PID
    deduplication, probed multi-PID with fallback, direct binary OEM decode).
  - **Generic OEM scheduler & adapter fast paths**: lowered OEM pacing floor to
    `5 ms` with fair Mode `0x01`/OEM interleaving, switched to per-group
    exponential backoff (excluding `out_of_range` display warnings), pre-compiled
    `decoder_json` once per plan, added SX CAN 11/500 validation + `STPX R:`
    with `7F xx 78` fallback, ELM327 sticky `ATSH`/`ATCRA` caching, OpenPort
    bounded 2-slot LRU OEM filter cache (respecting the 10-filter hardware cap
    alongside the 8 standard OBD filters), and probed UDS Service `0x22`
    multi-DID batching (≤3 fixed-width DIDs per single CAN TX frame with
    automatic per-route single-DID fallback).
  - All optimizations stay strictly read-only, live inside `lognook-core` /
    `lognook-j2534-worker` (automatic UI + MCP parity), and are verified by
    unit/fixture tests (`cargo test --workspace` 0 failures / 0 warnings,
    `i686` worker 68/68, UI 254/254, `svelte-check` 0 errors / 0 warnings).
    Release builds produced `target/release/lognook-desktop.exe` (34,997,248
    bytes) and `target/i686-pc-windows-msvc/release/lognook-j2534-worker.exe`
    (555,520 bytes). Physical vehicle throughput validation remains pending
    connected hardware tests.

- 2026-12-14: Upgraded **OpenPort 2 → MEDG9.8.1 tuning** and **MEDG fast log**
  to full multi-transport high-speed streaming and 18-channel telemetry:
  - Fixed missing `connect_medg981` / `read_medg981` / `medg981_data` IPC
    allow-list entries in `lognook-j2534-protocol` and added typed
    `drain_medg981`, `medg981_connected`, and `medg981_batch` messages.
  - Added secondary raw CAN (`0x6A0..0x6A7`, `PASS_FILTER` mask `0x7F8`/pattern
    `0x6A0`, J2534 partial-read `ERR_TIMEOUT` support) in the 32-bit x86 worker.
  - Default direct mode is 100% read-only (zero `0x3D` writes) and uses native
    Ford **`0x2C + 0x2A`** periodic streaming (15 DIDs strictly `<= 0x0080A457`,
    10-byte single-segment `0x2C 02`, auto-`0x27 03/04` on `NRC 0x33`) with
    interleaved MAP (`01 0B`) and Baro (`01 33`), cleaning up `2A 04` + `2C 03`
    + `10 01` on disconnect.
  - Added explicit opt-in **`CAN5 50Hz`** checkbox (and MCP `can5: true` flag,
    default `false`) for `LiveBase v2`: verifies `BLD1` (`0x0080BE60`), unlocks
    App `0x27 03/04`, arms `0x0080BE70 = "CAN5"` (3.0 s TTL refreshed every
    1.25 s), assembles and `seq`-deduplicates 5-frame bursts (`0x6A0..0x6A4`),
    and clears `0x0080BE70` cleanly on disconnect or probe failure.
  - Removed the artificial 20 ms `sample_interval` cap and permanent single-timeout
    RAM channel lockout in fallback polling (raised timeout to 200 ms).
  - Expanded both direct OpenPort and `MedgTuningLogAdapter` (live CSV follower)
    to 18 MEDG9.8.1 channels while keeping the first 3 core signal IDs
    (`medg_map_boost_psi`, `medg_global_knock_correction`,
    `medg_cylinder_1_ignition`) as the default graph set and keeping 3-column
    CSVs backward-compatible.
  - Vehicle validation of LogNook's direct OpenPort streaming path remains
    pending a connected car test (the underlying `0x2C+0x2A` ~15 Hz and `CAN5`
    50 Hz raw / 15 Hz fresh wire protocols were live-verified on the 2011 Flex
    via the laptop kit).

- 2026-12-14: Added the **MEDG fast log** source. Follow a current laptop-kit CSV to
  show measured manifold boost, global knock correction, and cylinder 1 delivered
  ignition in the regular graphs and record them to a `.lognook` session. Each
  channel uses its own observation timestamp. The kit logger owns OpenPort.
  Vehicle validation of the new per-channel rates remains pending. See the
  [MEDG tuning workflow](README.md#medg981-tuning-signals).
  The native file picker is the operator's source-selection control. Agent Access
  reads the connected samples and saved sessions through its existing log tools.

- 2026-10-19: Source snapshot for the current version excludes the owner-supplied
  PIDs/CatalogV2 data pack and locally enriched PID SQLite database from Git
  publication, per docs/SUBARU_CATALOG.md. The enriched authoritative file remains
  intact on this PC; Git retains the previously published base catalog. Importer,
  schema extension, application integration and documentation are included.

- 2026-10-19: VIN vehicle projects reuse profiles.sqlite schema v4, with one
  canonical project per scope/VIN, a basic supported generic signal preset,
  Load last state / Start fresh on reconnect, and ready-only workspace autosave.
  Graph settings/layout/colors, catalog filters and preset selection are saved;
  skipped custom definitions and selections remain available. Generic-only
  manual project selection does not create vehicle evidence or VIN autosaves.
  Typed vehicle_projects MCP operations share the Tauri service. Restoring never
  starts recording, OEM tests/polling or CAN jobs. Rust core/desktop checks and
  Svelte/Vite build passed (0 Svelte errors/warnings; Vite chunk-size advisory).
  Automated tests were not run in this task. Physical vehicle behavior remains
  unverified. See docs/VEHICLE_PROJECTS.md for workflow, migration and constraints.
  The final packaged-protocol release build succeeded and produced
  target/release/lognook-desktop.exe (34,250,752 bytes), which was opened and left
  disconnected. Startup and the simulator's no-identity generic-logging fallback
  were visually checked. The simulator's scripted diagnostic reads currently
  lack a responding ECU ID, so they do not establish a project VIN; the returning
  VIN prompt and positive-VIN autosave/restore flow were not exercised at runtime.
  MCP mutation events now synchronize UI state with generation checks; no
  connected MCP client was available for an end-to-end tool invocation.

- 2026-10-19: Community OEM catalog cards now show three compact rows: signal
  actions, a single-line vehicle/request summary, and result/validation status
  with Details. Full applicability, disabled reasons, decoder metadata and source
  provenance remain expandable. This is presentation-only; existing MCP catalog
  data and operations are unchanged. Svelte/Vite build: zero errors or warnings.
  Release app rebuilt; compact cards and expanded Details visually checked while
  disconnected. No hardware requests were sent.

- 2026-10-19: The Presets dialog now uses the dialog as its single scroll
  container and keeps its header, including Close, sticky during scrolling.
  The pinned Presets header itself has a 2px theme-accent border, rounded
  corners, and a shadow; the outer dialog keeps its standard subtle border.
  Preview scrolling leaves room for the pinned header. `pnpm.cmd run build`
  passed with zero Svelte errors or warnings. The release executable was rebuilt
  and the bordered header was visually checked in the running app while scrolling.

- 2026-10-19: Implemented diagnostic signal presets: top-bar picker with
  Suggested/All/My tabs, vehicle context that pre-fills from one exact matching
  saved profile, family/search filters, preview with eligible/skipped and
  task-defining counts, Replace/Add, offline staging, save/edit/copy/delete for
  local custom recipes, and typed MCP parity. Four preset families ship in
  Core/Extended sizes, with distinct knock-correction concepts and target/actual
  companion slots. Custom recipes and staged picker context use profiles.sqlite;
  imports do not modify the authoritative PID catalog. Resolution uses current
  generic adapter capabilities through the same serialized acquisition owner.
  `cargo test --workspace --locked` passed; UI suite: 250 passed; Svelte/Vite
  build: 0 errors, 0 warnings. This first slice does not
  include reviewed model-specific OEM mappings or per-signal rate budgeting;
  recipe priorities are metadata for future scheduling work. No vehicle was
  physically tested. Final verification: workspace tests passed (one ignored
  local-catalog test), UI suite 250 passed, and Svelte/Vite build had zero
  errors/warnings. `cargo build --release -p lognook-desktop
  --features tauri/custom-protocol --locked` produced
  `target/release/lognook-desktop.exe` (33,797,120 bytes). The matching x86
  helper build produced `target/i686-pc-windows-msvc/release/lognook-j2534-worker.exe`
  (488,448 bytes). The rebuilt release app is open with its Presets dialog showing the offline staged
  preview while disconnected. It marks all 9 channels “To check on connection”
  and clearly says support is unknown; no Apply action is available. A simulator
  preview previously returned 9 eligible and 9 skipped channels; it was not
  applied, and the simulator was disconnected afterward. At 762px width, the
  dialog reflowed without horizontal overflow. Selecting Roughness / misfires ·
  Core after Engine tuning · Core successfully replaced the disconnected staged
  preview, confirming repeated selections use the updated picker revision. No
  vehicle or physical adapter was tested. No commit or push was made.
  [Draft design](docs/superpowers/specs/2026-10-19-diagnostic-presets-design.md),
  [implementation plan](docs/superpowers/plans/2026-10-19-diagnostic-presets.md).

- 2026-10-19: Subaru catalog results now place unnamed entries, including
  `IDS_BLANK` placeholders, after named entries before pagination. Filtering and
  MCP use the same ordering; placeholder entries remain searchable. Core
  library checks: 290 passed, one ignored. A read-only catalog check confirmed
  all 14 `IDS_BLANK` entries occupy the final 14 positions. The release app was
  rebuilt successfully and reopened.

- 2026-10-19: Unnamed Subaru entries now use the source Signal ID (or source
  PID ID when no Signal ID exists) as their display name in catalog search,
  details, MCP, and logging. Signal IDs are searchable. Source payloads remain
  intact. Core library checks: 289 passed, one ignored; the local catalog smoke
  also passed when explicitly run against all 45,364 entries. The release
  desktop executable was rebuilt successfully and reopened.

- 2026-10-19: Reworked Subaru catalog cards for the narrow sidebar: names have
  their own wrapping row, actions use compact buttons beneath the name, filters
  fit the panel width, and technical request/source details expand on demand.
  Fitment uses a single-line preview with `+ N more` for the complete scope.
  Cards keep their natural height inside a bounded vertical results scroller.
  Corrected the panel colors to use the application's existing theme tokens. This is
  presentation-only; the full scope data is unchanged and MCP continues to
  return it in full, so MCP has no collapsed-display state to expose. The UI
  suite passed 239 tests and the production UI build has zero Svelte
  errors/warnings. The release app is rebuilt and its compact cards, filters,
  and visible action buttons were checked in the normal desktop sidebar.

- 2026-10-19: Completed live Subaru SSM-KWP logging for the current 684-row
  catalog set through a dedicated OpenPort 2 SSM K-Line mode. UI and typed MCP
  use the same connection and `start_subaru` / `stop_subaru` acquisition path.
  The x86 J2534 worker opens ISO9141 at 4,800 baud and exposes only fixed SSM2
  ECU init (`BF`) and bounded memory-address reads (`A8`); raw request/response
  frames, catalog hash and suspect sample quality are retained. All 684 current
  SSM rows can be graphed: 680 use supported catalog decoders, and four use raw
  `code` output because their conversion method or enum mapping is unavailable.
  Catalog validation stays `not_tested`, `auto_request=0`, and outside presets.
  `cargo test --workspace --quiet`: 746 passed, one ignored; UI tests: 237
  passed; `pnpm.cmd run build`: zero Svelte errors/warnings; i686 Windows worker
  check, release worker build, and release desktop build passed. Artifacts:
  `target/release/lognook-desktop.exe` (32,982,016 bytes) and
  `target/i686-pc-windows-msvc/release/lognook-j2534-worker.exe` (488,448 bytes).
  New SSM source files
  pass standalone rustfmt and `git diff --check` passes; workspace-wide
  `cargo fmt --all -- --check` still reports formatting differences in this
  already dirty checkout, which were not mass-formatted. The ECU address
  interpretation and SSM2 framing follow the community references documented in
  [Subaru catalog workflow](docs/SUBARU_CATALOG.md); no physical Subaru/OpenPort
  test or command was performed, so adapter/ECU compatibility remains unverified.

- 2026-10-19: Added explicit live graph logging for supported local Subaru OEM
  catalog entries. Rows with 11-bit FHI-CAN routes, valid read-only Mode 21/22
  hints, no extra address byte and supported big-endian numeric/enum decoders
  can be added from OEM to the Live signal picker. Checking Log starts/stops
  their reads through the existing serialized OEM acquisition scheduler; graph,
  live CSV and recording receive the same samples and raw response payloads.
  Samples use `subaru:` IDs, suspect quality and a source ID containing the local
  catalog SHA. Imported candidate state remains `not_tested` and
  `auto_request=0`; unsupported route/decoder rows stay searchable and cannot be
  scheduled. OpenPort uses a separate typed worker request for local catalog
  provenance rather than fabricated license fields. MCP `oem_logging` now has
  `start_subaru`/`stop_subaru`, using the same adapter/generation binding. Rust
  workspace check, i686 Windows worker check, `cargo fmt --all -- --check`,
  `git diff --check`, and the UI production build passed. `npm` was not on PATH;
  the bundled Node and `pnpm` were used for `pnpm run build` (zero Svelte
  warnings). The error page root cause was a release executable linked with
  plain Cargo: it retained the configured dev URL `127.0.0.1:1420` instead of
  serving packaged UI assets. The app is now rebuilt through the Tauri CLI with
  a temporary config overriding `beforeBuildCommand` to `pnpm run build`
  (`npm` is unavailable), using `pnpm run tauri build --no-bundle`, then launched
  from `target/release/lognook-desktop.exe`. Tauri codegen assets are present in
  the release build. No tests or physical adapter/vehicle reads were run. No
  commit or push was made. Details:
  [Subaru catalog workflow](docs/SUBARU_CATALOG.md).

- 2026-10-19: Integrated the owner-supplied Subaru OEM catalog with Luna xhigh
  implementation/review agents. The existing SQLite database now has extension
  version 1 (base schema remains 3): **20,855 normalized definitions**, **45,364
  ECU-linked entries**, 168 ECUs and 98 vehicle records. All measurement rows are
  searchable under OEM → Subaru OEM catalog and through typed MCP
  `search_subaru_catalog` / `get_subaru_catalog_detail`. Search is paginated and
  source/decoder detail loads on demand. **36,829 entries** have representable
  FHI-CAN routes for explicit CAN Workbench preparation; selection fills one
  identifier and transmits nothing. Other protocols/address modes remain visible
  with limitations. These counts do not establish vehicle compatibility or
  ordinary continuous graph/log eligibility. Imported hints remain inferred,
  validation remains not_tested and auto_request remains 0. Existing 37,093 OEM
  candidates are unchanged. UI and MCP share the same read-only query service.
  Verified: **731 Rust tests across 32 targets**, zero failures; one local-pack
  smoke ignored by default and passed when explicitly run here; **236 UI tests**,
  zero Svelte errors/warnings, production UI build, formatting and diff checks.
  Database v0.2/v0.3 and focused importer tests pass; integrity/FK checks pass.
  Runtime catalog copies match the authoritative enriched database hash. The local
  release build passed; the embedded-UI executable is
  `target/release/lognook-desktop.exe` (32,738,304 bytes). The app was left closed.
  Import data and backup/distribution details, release build evidence and usage:
  [integration report](results/subaru-catalog-integration-2026-10-19.md),
  [guide](docs/SUBARU_CATALOG.md). No physical requests, driver/firmware changes,
  commit or push were performed.

- 2026-10-15: Implemented the compact graph controls with Luna xhigh implementation
  and review agents. X −/+ and Y −/+ plus Auto share the existing Graph settings
  bar. Combined legend entries and separate chart titles select the Y target;
  scatter controls use the configured axes. Existing per-signal manual bounds,
  live/replay time windows and renderer-local storage are reused. Zoom preserves
  acquisition and recording data. MCP review: presentation-only, with no new
  core operation to expose. Review caught and fixed disabled recovery controls
  in empty replay intervals. **230 UI tests**, zero Svelte errors/warnings,
  production UI build and diff check passed. Release build/evidence and usage:
  [graph controls report](results/graph-quick-controls-2026-10-15.md).
  No physical vehicle testing, commit or push was performed.

- 2026-10-15: Implemented adapter parity: OpenPort standard Mode 06 bitmap and
  monitor reads reuse the bounded J2534 receive path; OpenPort and Candlelight
  OBD now admit catalog-validated OEM polling into the existing acquisition
  scheduler. Typed MCP `oem_logging` supports status, search, start and stop,
  with adapter identity/generation binding and the same catalog gates as UI.
  No catalog candidate was promoted or made auto-requestable. Fixture verification:
  **726 Rust tests across 32 targets**, **222 UI tests**, i686 Windows worker
  check, Svelte/Vite build (zero Svelte errors/warnings), formatting and diff
  checks passed. Evidence and release artifacts:
  [adapter parity report](results/adapter-parity-2026-10-15.md).
  No physical adapter/vehicle requests, commit or push were made. Compact graph
  controls were subsequently implemented as documented in the newer entry above,
  with Y zoom targeting the trace selected through its legend.

- 2026-10-15: Added the optional X/Y scatter graph alongside the default Time
  series view. Its compact Graph type selector now shares the expandable Graph
  settings bar, saving a full toolbar row; X, Y and color-by controls appear in
  the expanded settings only when scatter is selected. The scatter view replaces
  the normal graph. Points pair acquired values using preceding timestamps,
  fresh-sample limits, a 256-sample per-stream working bound and a 128-point
  display cap; the view shows at most 15 seconds and fades older dots away. Color
  grades by sample age
  or a third signal, with a subtle newest-point pulse that respects reduced-motion
  preferences. Existing manual signal bounds control each axis. This is a
  presentation feature using the existing samples, so MCP has no separate graph
  state or operation. `pnpm.cmd run build` is recorded in
  [UI build output](results/xy-scatter-ui-build-2026-10-15.txt); no test suite was
  run for this change. The graph was not visually checked in the desktop window.
  `cargo build -p lognook-desktop --release --features tauri/custom-protocol
  --locked -j 4` rebuilt the embedded-UI app at
  [target/release/lognook-desktop.exe](target/release/lognook-desktop.exe)
  (32,163,840 bytes; 2026-10-15 21:16:29 UTC). Build log:
  [release output](results/xy-scatter-release-build-2026-10-15.txt). The app was
  left closed for the owner to launch. Follow-up performance optimization
  batches live sample graph/readout updates once per animation frame while
  appending every event to the CSV buffer; simulator cadence remains unchanged.
  After live feedback at roughly 200 plotted samples, scatter working/display
  caps were lowered again to 256 per input and 128 visible points, with the
  fading trail retained. UI build passes. The owner reported the simulator now
  seems responsive; no sustained rate measurement was captured. The subsequent
  adapter-parity release rebuild includes these changes.

- 2026-10-15: Implemented opt-in OEM catalog one-shot discovery with Luna xhigh
  sub-agents. **Auto-try visible rows once per connection** observes the actual
  scroll viewport; **Try all filtered** traverses all matching pages and puts
  finite numeric results, including zero, first without comparing unlike units.
  Text/color distinguishes values, undecoded replies, negative replies, no
  response, errors and pending work. Stop, filter changes and connection changes
  cancel queued work; an existing bounded exchange may finish. Candidates not yet
  sent remain eligible after cancellation; completed candidate/source revisions
  are deduplicated for the connection. UI and typed MCP `oem_discovery` share one
  serialized service bound to adapter identity and connection generation; Agent
  Access lock/expiry stops agent-owned work. SX, ELM327 and A30 reuse their OEM
  research paths; OpenPort and Candlelight OBD now support exact-source-route
  Mode 21/22 one-shots using the existing J2534/ISO-TP owners. OpenPort preserves
  pending/final raw replies and ignores unrelated traffic. Simulator outcomes
  explicitly say simulated. Continuous OEM capabilities remain unchanged; the
  read-only catalog, `auto_request`, validation and presets are not promoted by a
  response. Discovery saves research evidence without graph/recording samples.
  Verification: **719 Rust tests across 32 targets**, **222 UI tests**, desktop
  library check, i686 Windows worker check, Svelte/Vite build (zero Svelte
  errors/warnings), Rust formatting and diff checks passed. Rust evidence:
  [workspace output](results/oem-discovery-rust-checks-2026-10-15.txt). Usage and
  API: [discovery](docs/DISCOVERY_DIAGNOSTICS.md), [MCP](docs/AGENT_ACCESS.md).
  Tested working changes are based on `eda608b3f0c6` on
  `codex/can-event-freeze-frame`. No physical vehicle requests, commit or push
  were made for this feature; live acceptance remains pending.
  Both release builds passed: `cargo build --release -p lognook-desktop
  --features tauri/custom-protocol --locked` produced
  `target/release/lognook-desktop.exe` (32,159,744 bytes; 2026-10-15 19:12:11 UTC),
  and `cargo build --release --locked -p lognook-j2534-worker
  --target i686-pc-windows-msvc -j 4` produced
  `target/i686-pc-windows-msvc/release/lognook-j2534-worker.exe` (414,208 bytes;
  2026-10-15 19:08:55 UTC). The desktop embeds the built UI; no development
  server is required. Bundling remains disabled, so no installer was generated.

- 2026-10-15: Live confirmation from the owner's Ford/OpenPort 2 using the original Tactrix provider: all six implemented snapshot reads from ECU `7E8` are positive (stored/pending/permanent DTCs, VIN, calibration ID and ECU name). The previously failing name displays `PCM-PowertrainCtrl`; VIN and calibration remain successful after the shared decoder change. This confirms the combined receive-start, padded-flow-control and name-decoder fixes on this setup. Mode 06 remains unimplemented/not sent, OEM Mode 21/22 remains unavailable on OpenPort, and DTC clearing was not physically tested. Evidence and limitations: [Tactrix/Ford diagnostic confirmation](results/openport2-tactrix-ford-diagnostics-2026-10-15.md). Source changes remain uncommitted and unpushed.

- 2026-10-15: The owner confirmed successful Ford VIN and calibration reads through the original Tactrix provider after the padded flow-control correction. ECU-name bytes `49 0A 01 50 43 4D 00 2D 50 6F 77 65 72 74 72 61 69 6E 43 74 72 6C 00` exposed a shared text-decoder issue: the four-byte acronym and 15-byte description have separate trailing NUL padding around the dash. The Mode 09 decoder now cleans these two fields independently for that 20-byte layout, yielding `PCM-PowertrainCtrl` while preserving response bytes. VIN/calibration parsing and rejection of other control characters remain strict. Both new regression tests, all 17 diagnostic tests, and all 263 core library tests pass; scoped rustfmt and diff checks pass. The desktop custom-protocol release rebuilt successfully at `target/release/lognook-desktop.exe`. Desktop/MCP share the corrected core decoder; historical reports retain their original outcomes. The updated ECU-name decoder has fixture coverage; the next owner-triggered read will verify its live display. No vehicle requests were sent by the agent and changes remain uncommitted.

- 2026-10-15: Original Tactrix/Ford follow-up: the owner confirmed successful Modes 03/07/0A replies after receive-start filtering, but Mode 09 identity reads timed out around 1.5 seconds. Comparing `build_obd_flow_control_filters` with the locally installed Tactrix `C:/Program Files (x86)/OpenECU/OpenPort 2.0/samples/canlogger/canlogger.cpp` revealed missing `ISO15765_FRAME_PAD` on the ISO-TP filter messages. The filter mask/pattern/flow-control messages now use that flag, matching the vendor example, with no timeout or route changes. The new regression failed before the correction; all 43 worker tests and scoped rustfmt now pass. Live Ford VIN/calibration completion still requires a retest; software tests alone do not establish that padding was the only cause. Desktop and MCP use the shared helper without API changes.

- 2026-10-15: Fixed original Tactrix J2534 receive-start handling. The owner's Ford Mode 09 report contained `ProtocolID=6`, `RxStatus=2`, `DataSize=4`, bytes `00 00 07 E8`. The installed Tactrix header defines flag `2` as `START_OF_MESSAGE`; it is a transport notification, not a completed ECU reply. The worker now skips these notifications in Mode 01, Mode 09 and standard DTC decoding while retaining validation of genuinely malformed completed replies. Two regression tests reproduce the captured notification and notification-followed-by-completed-VIN sequence; all 42 worker tests pass, scoped rustfmt passes, and the i686 release helper rebuilt successfully. UI and MCP both use this shared worker; no schema or desktop UI change was needed. A new Ford identity read is still required to confirm the live result. No vehicle commands were sent during this fix; changes remain uncommitted.

- 2026-10-15: Unified Vehicle Diagnostics now reads adapter-reported capabilities for SX, ELM327, A30/A30M, OpenPort 2, Candlelight OBD, and simulator. Candlelight supports standard DTC, Mode 09 identity and Mode 06 reads on its single discovered ECU; it keeps the physical request/response route and refuses multi-ECU discovery instead of merging results. OpenPort supports typed standard DTC services 03/07/0A plus the separate clear service 04, keeps Mode 09 identity, and reports Mode 06 unsupported. Snapshot requests mark unsupported categories not sent. An explicit **Clear DTCs** confirmation sends one fixed Mode 04 `[04]` through the serialized adapter owner, binds the active adapter ID and connection generation, performs no retry, and appends a separate `clear_dtcs` diagnostic report. The MCP exposes the same operation under unlocked Agent Access with `confirm: true`, adapter ID, and generation; `read_vehicle_diagnostics` remains read-only. Raw payload/terminal commands reject Mode 04. Simulator diagnostics and clears are local and visibly labeled. A positive `44` is recorded as an ECU acknowledgement, not proof that a follow-up read is empty. Verification: `cargo test --workspace -j 4` passed (core lib 257 tests, desktop lib 147, J2534 protocol 6, protocol wire integration 6, worker 40, and all core integration targets); `cargo check -p lognook-desktop --lib --locked -j 4` passed; UI tests passed 214/214; `pnpm.cmd run build` passed with zero Svelte errors and warnings; `cargo fmt --all -- --check` and `git diff --check` passed. Release builds passed: [desktop executable](target/release/lognook-desktop.exe) (31,814,656 bytes) and [32-bit J2534 worker](target/i686-pc-windows-msvc/release/lognook-j2534-worker.exe) (353,792 bytes). No vehicle or physical Mode 04 clear was used. Changes are uncommitted and unpushed; the approved feature design remains in `docs/superpowers/specs/`.

- 2026-10-14: Added normal Candlelight/gs_usb OBD logging through the shared `HardwareAdapter` acquisition, live graph, Record, CSV and session pipeline. Identify checks USB identity only; explicit Connect follows generic Mode 01 support pages and requires one responding standard ECU. This first version supports 11-bit / 500 kbit/s and preserves ECU ID plus raw CAN response bytes. Physical USB interface/channel leases prevent simultaneous Workbench and OBD ownership; typed MCP discover/identify/connect/select/status/disconnect/cancel uses the same gates. Generic Mode 01 only: no VIN/profile recognition, OEM candidate reads or state-changing requests. Verification: Rust workspace tests **651 passed across 32 targets**, Tauri library check passed, UI tests **212/212**, Svelte/Vite production build passed with 0 Svelte errors/warnings, and `git diff --check` passed. Release commands `cargo build -p lognook-desktop --release --features tauri/custom-protocol --locked -j 4` and `cargo build --release --locked -p lognook-j2534-worker --target i686-pc-windows-msvc -j 4` passed. Outputs: `target/release/lognook-desktop.exe` (31,500,800 bytes; 2026-10-14 18:17:16 UTC) and `target/i686-pc-windows-msvc/release/lognook-j2534-worker.exe` (336,384 bytes; 2026-10-14 16:04:35 UTC). No physical CAN hardware was tested; no commit or push was made.

- 2026-10-14: Implemented provenance-backed full VIN identity and fully offline WMI/check-digit/model-year decoding; immutable diagnostic-history locators with SHA-256 verification and resumable legacy import; the Profiles dialog Vehicle History view; identity frozen into native recordings at the sample boundary; and typed MCP identity/history/import operations. Generic diagnostic MCP responses redact VIN bytes while explicit identity/report detail can return the full VIN. CSV remains VIN-free by default. OpenPort is limited to Mode 09 VIN/calibration/ECU-name reads. Final verification: `cargo test --workspace -j 4` passed; `cargo check -p lognook-desktop --lib --locked -j 4` passed; UI tests passed 211/211; `pnpm.cmd run build` passed with zero Svelte errors/warnings. Release artifacts were built: `C:\Users\inouk\LogNook-can-event-freeze-frame\target\release\lognook-desktop.exe` (31,109,120 bytes) and `C:\Users\inouk\LogNook-can-event-freeze-frame\target\i686-pc-windows-msvc\release\lognook-j2534-worker.exe` (336,384 bytes); Tauri bundling is disabled, so no installer was produced. Independent Luna max review findings were fixed and its follow-up found no remaining actionable issues. No vehicle or adapter was physically tested. Changes remain uncommitted on `codex/can-event-freeze-frame` because the worktree also contains earlier CAN/profile changes.

- 2026-10-13: Documentation refresh for new contributors and agents. Added a contribution guide and documentation map; corrected current adapter/replay descriptions and labeled dated blueprints, plans, and reports as historical references. The repository has no root license yet. The no-paid-resale policy goal is recorded in a [source-available licensing proposal](docs/licensing-policy-proposal.md); actual terms still need owner/legal review before they grant rights. Start at [CONTRIBUTING.md](CONTRIBUTING.md), [the documentation map](docs/README.md), and the [project README](README.md).

- 2026-10-13: Agent MCP now exposes selected CAN-ID replay through the typed `workbench` operation `replay_can_id`. MCP clients inspect `live:can` with `list_log_sources` and `query_log_range`, then provide the CAN ID, 11-/29-bit format, and elapsed-time range; LogNook selects only current-connection unflagged classic RX frames, capped to the latest 400. Saved captures and caller-provided payloads cannot be replayed. Replay requires unlocked Agent Access and an active CAN mode, records paired CAN/trace evidence, and can be cancelled with `stop_operation`; disconnect finalizes active replay evidence. Verification: 45 Agent tests, 530 Rust workspace tests, Tauri library check, Svelte check (0 errors/warnings), debug desktop build, and `git diff --check` passed. No hardware was accessed or CAN frames transmitted.

- 2026-10-13: Selected CAN-ID transmit replay adds **Select ID** actions to the Traffic monitor's Counts and Frames views. Selection snapshots matching retained RX data frames by exact ID and 11-/29-bit format, then offers **Start TX replay · once** using recorded intervals (minimum 1 ms; gaps over 60 seconds are rejected). Replay requires an active CAN connection and an open paired raw capture; it shares the existing serialized Workbench owner, rejects overlapping TX/scan jobs, exposes submitted-frame progress and a persistent Stop control, and cancels on capture closure/disconnect/error. Connection changes clear frozen selections. Source frames/timing and outgoing TX evidence are recorded separately; known USB submissions remain counted if a subsequent evidence write fails. Source scope is the monitor's latest 400 retained frames. Verification: Rust workspace tests passed 524/524, UI tests passed 193/193, Svelte reported zero errors/warnings, the Tauri debug desktop executable rebuilt, and `git diff --check` passed. Independent Luna review confirmed the reconnect and post-TX evidence-failure fixes. No physical CAN transmissions or desktop visual acceptance were performed during development.

- 2026-10-10: Live graph time scaling now retains up to 600 seconds / 60,000 samples per signal instead of discarding history after 180 replies. The chart selects the visible time window before reducing its rendered points, preserving endpoints and per-bucket minima/maxima so fast simulator and adapter streams cover the selected span without erasing brief peaks. Startup windows begin at elapsed zero, automatic value scales use visible data, disconnected charts retain the selected span, and cursor readouts use retained measurements. Recent signal averages retain their existing sample window. Recording and CSV buffers remain separate from display reduction. Verification: all 188 UI tests passed, Svelte reported zero errors/warnings, the local Tauri debug executable rebuilt successfully, and `git diff --check` passed. Desktop visual and physical hardware acceptance remain unverified.

- 2026-10-09: Live CAN event freeze-frame comparison adds bounded per-mark RX snapshots to the live `CanLiveEventAnalysis` contract and a **Compare snapshots** dialog for each labeled Events group. Chronological columns show each mark's latest retained payload and RX count per CAN ID; standard and extended IDs stay distinct. Exact recurrence is green, same-DLC payloads at least 90% bit-similar are amber, and absent/unknown/pending/incomplete states remain distinct. The summaries are live-only: clearing event analysis clears summaries, saved raw capture and marks remain intact, and reopening a saved capture does not reconstruct the comparison. Correlation colors do not decode signal meaning. Verification: targeted core test `cargo test -p lognook-core --test live_can_events`, UI tests, production build, and `git diff --check` passed (results recorded in the Task 4 report). No physical CAN hardware acceptance was performed.

- 2026-10-09: **MultiAdaptCan-v1** adds compact saved-session Rename, confirmed Delete and Folder actions, with filename/collision, managed-directory, loaded-session and SQLite-sidecar guards. Closing the session viewer now unloads the backend session as well. Share opens a small dialog offering local CSV or an explicit native-session upload to Catbox (200 MB, short public link, no scheduled expiry, no account); streaming, bounded responses/timeouts, provider URL validation and temporary-copy cleanup are implemented. Anonymous uploads cannot be deleted through LogNook and retention is not guaranteed. No recordings were uploaded publicly during development.
- **Rec From Connect** is separate from ordinary Record. It saves up to 100,000 decoded live samples retained by the backend from the current logical connection, then records new samples through the same serialized pipeline. Original timestamps/source/ECU/raw metadata remain intact. A persistent marker documents retained/evicted counts. History clears when the last source disconnects and excludes replay; automatic-trigger history remains independent. Bulk history uses one SQLite transaction and cached inserts; a failed batch rolls back rows and summary bookkeeping. Raw CAN frames still require Capture.
- Verification: Luna at high reasoning implemented the three feature slices and reviewed their integration. `cargo test --workspace -j 1 --quiet` passed **501 tests** (207 core unit, 157 core integration, 110 desktop, 6 J2534 protocol, 21 worker). UI tests passed **166/166**; Svelte/Vite production build passed with **0 errors and 0 warnings**. Tests cover backfill/live ordering, duplicate start, empty/evicted history, mixed-source reset/disarm, CSV round trip, transaction rollback, session unload/mutation guards, share metadata/URL/size limits/cleanup and an actual streamed multipart request to a local HTTP mock. The core unit suite including the 100,000-sample stress case completed in 4.79s after batching versus 17.12s before (suite timings, not an isolated adapter benchmark). `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` passed (46.81s); the updated executable was launched locally. Native folder/clipboard interaction and a real provider upload were not exercised. Next: use a simulator connection to try Rec From Connect → Stop → replay, then Rename/Share/Delete the saved fixture; verify one real upload and Folder/clipboard interaction. Physical adapter testing remains pending.

- 2026-10-09 laptop OpenPort polling follow-up: physical ECU routing works through OPTA. Two selected signals measured about 6.6–6.7 Hz each with zero reported errors; four selected signals measured about 4.8–5.3 Hz each. Removed the remaining 100 ms delay after each completed OpenPort cycle and rebuilt the release app. A throttle-only 24.7 s run returned 822/822 samples, zero errors, about 33 Hz sustained and 35.8 Hz final rate. A later three-signal run reached 12.2 Hz per signal; the newest four-signal run reached 9.43 Hz per signal (about 37.7 aggregate samples/s), with zero reported errors. Worker tests **26/26** and OpenPort core tests **25/25** pass. Evidence remains in the local OpenPort diagnosis report; no driver, firmware or graph smoothing change.

- 2026-10-09 laptop hardware branch `codex/openport-provider-resolution-fix` (base `7326404`): owner confirmed OpenPort 2 / OPTA connection and live standard Mode 01 Ford samples. OPTA's wire log proves a valid PID 00 ECU reply was lost while its DLL waited for an eight-message batch. The worker now reads one message at a time, safely handles untouched timeout buffers, and accepts slash-containing registered Tactrix provider IDs. Four live signals initially measured about 0.9–1 Hz each with zero reported signal errors. Live polling now uses the uniquely discovered ECU's physical OBD route and returns on its matched reply, preserving full functional discovery and core ECU validation. Faster-rate physical measurement is pending. Worker tests **26/26** and i686 release helper build passed; no UI, driver or firmware change. Evidence: [OpenPort OPTA diagnosis](results/openport2-opta-read-batch-diagnosis-2026-10-09.md). Changes are local and unpushed.

- 2026-10-09: Added the small **?** Help button beside **CAN bus fields**. Its dialog explains adapter settings, raw capture versus decoded recording, traffic counts/frames/events, repeated physical-action marks, field decoding/scopes, trigger windows, scans/manual frames, and saved-capture analysis. The **Show control tips on hover** checkbox controls concise native help bubbles across the CAN Workbench, traffic monitor, and field editor, and persists across restart. The dialog adds no permanent toolbar row and returns focus after Close/Escape. Opening Help or toggling the preference sends no adapter request. Guide: [CAN Help](docs/DISCOVERY_DIAGNOSTICS.md#can-help-and-control-explanations).
- Verification for CAN Help: Luna at maximum reasoning implemented both UI slices. UI tests passed **163/163**; `npm run build` passed with zero Svelte errors/warnings; `git diff --check` passed; the custom-protocol desktop rebuild passed. Browser checks verified the dialog, global removal/restoration of CAN hint titles, the disabled preference after reload, and focus return with Close/Escape. The earlier **485-test** Rust workspace and final **203-test** core run cover the unchanged SX implementation in this delivery. Source remains `X:\LogNook`; the rebuilt executable is `D:\LogNook-codex-target\debug\lognook-desktop.exe`. No physical CAN bus or native hover appearance was tested. Next: use CAN → **?** to follow an actual captured event through ranking, field preview, and Save and graph.
- 2026-10-09: OBDLink SX now offers the same 15 one-shot mode tests as A30 in OEM Research: Mode 01 RPM, Mode 02 freeze-frame RPM, Modes 03/07/0A DTCs, Mode 06 bitmap pages and Scion-reference tests 35/A2/A5, and Mode 09 VIN. SX requests use its existing CAN 11/500 connection and functional `7DF` route. The shared executor releases the engine lock while waiting, retains adapter/ECU/NRC/raw evidence, and publishes finite decoded values through the common recording pipeline. Each graph value retains its originating PDU; old report tags and graph-value JSON remain compatible. Mixed-TID, malformed, wrong-ECU and pending/final cases have regression coverage. Existing MCP Mode 06 tools support SX too. The OEM results height slider is replaced by a CAN-style drag handle with pointer and keyboard resizing. Guide: [quick OBD mode tests](docs/DISCOVERY_DIAGNOSTICS.md#run-one-quick-obd-mode-test).
- Verification for SX quick modes and OEM resizing: Luna at maximum reasoning implemented and reviewed the changes. `cargo test --workspace -j 1 --quiet` passed **485 tests** (203 core unit, 156 core integration, 99 desktop, 6 J2534 protocol, 21 worker); the latest core library regressions were rerun after final review and passed **203/203**. UI tests passed **163/163**; `npm run build` passed with zero Svelte errors/warnings; changed-file Rust formatting and `git diff --check` passed; the custom-protocol desktop build passed. Browser checks confirmed all 15 SX options, pointer resizing from 190 to 260 px, keyboard resizing, and collapse/expand. The refreshed `D:\LogNook-codex-target\debug\lognook-desktop.exe` is running; source remains in `X:\LogNook`. Logs: `D:\LogNook-codex-target\verification\2026-10-09-obd-quick-*.log`. No physical SX/A30 or native visual acceptance was run. Next: connect SX to the Scion, use OEM → Try once for RPM, freeze-frame RPM and Mode 06, then export the run report/support ZIP to verify ECU replies and actual timings; the 600–1500 ms per-test limits remain unmeasured on hardware.
- 2026-10-09: Removed the dedicated Scion xB `Read 21 01 once` card and result panel from OEM Research. Generic one-shot catalog candidate reads, continuous OEM logging, and the backend probe implementation remain unchanged. Current source showed that card only with OEM Research open and OBDLink SX selected; the laptop executable and selection were not available to inspect, so its different view cannot be attributed more precisely. Verification: `npm run build` (zero Svelte errors/warnings), custom-protocol desktop build, and `git diff --check` passed; the refreshed D: executable is running. No native visual or laptop comparison was available.
- 2026-10-09: Delivered the CAN candidate byte/bit to field editor, live scope, and graph workflow; dedicated per-ECU DTC, identity, and Mode 06 reads for SX/ELM/A30 with raw evidence in support ZIP and MCP; and simultaneous OBD plus RH02/Candlelight acquisition on one shared recording timeline with independent disconnects. Luna at maximum reasoning implemented and reviewed the features. Verification after crash recovery: `cargo test --workspace -j 1 --quiet` passed **472 tests** (193 core unit, 156 core integration, 96 desktop, 6 J2534 protocol, 21 worker); UI tests **162/162**; `npm run build` passed with **0 Svelte errors and 0 warnings**; the custom-protocol desktop build passed. Binary: `D:\LogNook-codex-target\debug\lognook-desktop.exe`. Verification logs are under `D:\LogNook-codex-target\verification`. Review fixed a test timestamp captured after sending its frame and updated old connection/recording expectations; the CAN preview keeps one decode in flight and coalesces newer frames. No real-bus or native visual acceptance was run; OpenPort dedicated diagnostic reads remain unsupported, unmapped Mode 06 values remain raw, and the interactive CAN scope uses live recent frames while saved-capture analysis remains available. Next: connect OBD and RH02 to a real bus, verify both connection orders and continued recording after one source stops, then compare the diagnostic view with a known scan-tool read. See [Discovery and diagnostics](docs/DISCOVERY_DIAGNOSTICS.md) and the [deferred backlog](docs/FEATURE_BACKLOG.md).

- 2026-10-09: The Codex-launched `--agent-mcp` sidecar now monitors LogNook's local IPC connection and exits when the app closes or locks Agent Access, instead of waiting indefinitely for Codex's stdio host. The monitor skips its status check while a tool call already owns the connection. See [Agent Access lifecycle](docs/AGENT_ACCESS.md). Verification: desktop Rust tests passed (**89/89**); `cargo check --workspace`, changed-file `rustfmt --check`, and `git diff --check` passed. No physical adapter test was relevant to this process-lifecycle fix.

- 2026-10-09: Continuous OEM reads now target up to 20 request starts/s (50 ms start-to-start) across OBDLink SX, ELM327, and A30, with no one-second fixed pause. Failed/undecodable or out-of-range results double the gap up to one second; successful results halve it toward target. Completed standard-PID cycles schedule their next poll after completion so slow reads cannot starve OEM traffic. A30 returns early only after the echoed outer sequence and expected ECU response are complete; unmatched replies stay in raw evidence and the 400 ms timeout remains for silence/mismatch. Verification: `cargo test -p lognook-core -j 1` passed (184 unit and 94 integration tests); `cargo check --workspace` passed; changed Rust files pass `rustfmt --check`; `git diff --check` passed. Workspace-wide `cargo fmt --all -- --check` still reports unrelated formatting drift. No physical adapter test was run; the packaged catalog currently has zero continuously eligible OEM definitions, and OpenPort 2 has no continuous service 21/22 path yet.

- 2026-10-07: Agent Access can list live/saved PID and CAN sources and query bounded elapsed-time ranges. It can send one raw diagnostic payload or terminal command through ELM327/OBDLink SX; raw Candlelight frames use Workbench. Verification: `cargo test -p lognook-core -j 1` and `cargo test -p lognook-desktop --lib` passed. No physical adapter was connected for this check.

- 2026-10-07: Local Agent Access adds PIN-gated MCP control on the same PC for adapter/PID inspection, OEM candidate and A30 Mode 06 reads, communication traces, and CAN Workbench capture/scan/frame tools. Agent CAN work uses the existing serialized owner and paired app-data evidence; locking/expiry stops agent-owned work. Setup and interpretation guide: [Agent Access](docs/AGENT_ACCESS.md). Verification: `cargo test --workspace -j 1` passed (core 316, desktop 79, J2534 protocol 6, J2534 worker 21); UI tests **150/150**; `npm run build` passed with zero Svelte diagnostics; `cargo fmt --all -- --check` and `cargo check --workspace` passed (two existing J2534 worker dead-code warnings). This Windows run did not exercise Unix file permissions, the native MCP unlock/host handshake, or physical adapters.

- Verification for continuous OEM logging: `cargo test -p lognook-core` passed (158 unit tests plus all integration tests); `cargo check -p lognook-desktop` passed; UI tests passed **147/147**; `npm run build --prefix apps/desktop` passed with zero Svelte errors/warnings. No physical adapter test was possible because the bundled catalog has no eligible definition.

- 2026-10-07: Continuous OEM logging now accepts only numeric candidates that are auto-requestable and physically verified for the operator-selected catalog vehicle. Polls share the serialized adapter owner with standard PIDs and one-shot reads; same-route signals share one request, and decoded values with ECU, request route, source revision, and raw response PDU enter the shared graph/recording pipeline. Live status reports request count/rate, sample count, request failures, signal errors, and latency. The bundled catalog currently has 37,093 OEM candidates and zero eligible definitions; no real OEM auto-polling is available until exact-profile validation evidence is added. Design and acceptance limits: [continuous OEM logging plan](docs/superpowers/plans/2026-10-07-continuous-oem-logging.md). Remaining requested features are tracked in the [deferred backlog](docs/FEATURE_BACKLOG.md).

- 2026-10-07: Implemented the first two planned CAN investigation features: a live, bounded, worker-owned event shortlist and a visual CAN signal editor that previews with the Rust decoder and saves fields into the common graph/recording pipeline. The detailed design, limits, and acceptance notes are in [the live CAN investigation plan](docs/superpowers/plans/2026-10-07-live-can-investigation.md). Dedicated diagnostic views, session organisation, vehicle/ECU profiles, and DBC import remain in the [deferred backlog](docs/FEATURE_BACKLOG.md).

- Verification: `cargo test -p lognook-core` passed (**303 tests**); `cargo check -p lognook-desktop` passed; UI tests passed (**145/145**); `npm run build` passed with zero Svelte errors/warnings; `git diff --check` passed. A fake Candlelight worker test confirms live results, clear behavior, and retained event evidence. No physical RH-02/Candlelight session was tested in this turn.

- 2026-10-07: Communications checks. Settings → Diagnostics can summarize 10 seconds of the connected OBD adapter’s existing serialized poll traffic, including poll latency percentiles and per-signal delivery/errors; it sends no extra requests. The Candlelight Workbench has a one-shot Mode 01 PID 00 check using its configured route, active adapter owner, and paired raw capture. Verification: Rust workspace **375 passed**; UI **142/142 passed**; `cargo check --workspace` passed with two existing J2534 worker dead-code warnings; Svelte/Vite build passed with zero diagnostics. Design and hardware acceptance steps: [communications checks](docs/superpowers/specs/2026-10-07-communications-checks.md). Physical OpenPort2 and RH-02 acceptance remains pending.

- 2026-10-07: Follow-up bug recheck. The Mode 01 parser now returns a requested PID as soon as it is decoded, so an unknown trailing PID in the same ECU response cannot invalidate that sample. The OpenPort 2 worker now uses Windows `CREATE_NO_WINDOW`. The derived-signal integration test now checks for the tare-generated zero sample rather than a later changing simulator sample. Verification: workspace Rust tests passed (**375 total**); UI tests **133/133**; `cargo check --workspace` passed with two existing J2534 worker dead-code warnings; Svelte/Vite build passed with zero diagnostics. OpenPort timeout tuning still requires real adapter latency measurements; bounded sample-queue backpressure remains intentional to avoid dropping recorded samples.

- 2026-10-07: Whole-app reliability review fixes. One PID's malformed/negative/decode response no longer drops valid samples from its poll or ends acquisition; transport/session failures still do. Live CSV now has its own bounded 100,000-sample ring and exports currently graphed live signals, including graph-only research/CAN signals. CAN display buffering is capped at 400 pending frames while cumulative counts process every incoming batch. Live traces show a stale label and stop extending the last point after `max(5 seconds, 3 × recent median sample interval)`; disconnects label retained traces. Verification: workspace Rust tests passed (374 total); UI tests **130/130**; `cargo check --workspace` passed with two existing unused-worker warnings; Svelte/Vite build passed with zero diagnostics; `git diff --check` passed. The workspace-wide rustfmt check still reports formatting drift in existing files, so no broad reformat was applied. Physical OpenPort timing and A30 response correlation still need adapter-level verification; the sample pipeline intentionally back-pressures rather than dropping recorded samples if its consumer stalls.

- 2026-10-07: Adapter/mode audit and Candlelight candidate graph integration. Source-backed CAN Mode 21/22 reads now run the shared OEM response decoder and publish finite numeric values with the received CAN timestamp, ECU, research signal ID, raw response PDU, and catalog range quality. The UI graphs the selected candidate immediately; samples use the normal recording/replay/CSV pipeline. Verification: `cargo test --workspace --quiet` passed; CAN integration tests **29/29**; UI tests **122/122**; `cargo check --workspace` passed with two existing unused-helper warnings in the x86 J2534 worker; Svelte/Vite build passed with zero errors/warnings. Physical Candlelight/vehicle acceptance remains pending. The audit matrix below records per-adapter support and remaining limits.

- 2026-10-07: CAN Workbench live traffic has a Summary/Frames switch and shares the right workspace with decoded CAN graphs in a vertical split. The keyboard-accessible divider is draggable; adapter and scan controls remain left. Summary rows are keyed by standard/extended CAN ID and accumulate RX/TX counts for the current connection, latest DLC/payload/ASCII, and mean RX period/rate; reconnect clears totals. The raw-frame view retains at most 400 display rows while counts process each received frame. Verification: UI **122/122 passed**; Svelte/Vite build passed with zero errors or warnings.

- 2026-10-06: CAN Workbench adds repeatable labeled event marks during a raw capture. Each mark records its label, timestamp, and before/after window in the paired JSONL. Replay groups marks by label and ranks IDs/bytes whose payload transitions or frame rates change around repeated actions; raw frames remain evidence and meanings are not auto-decoded. This supports tests such as toggling traction control repeatedly, then reviewing message candidates. Verification: UI **120/120 passed**; desktop Rust **54/54 passed**; core event analysis and `cargo check --workspace` passed; Svelte/Vite build passed. The full workspace suite still has an unrelated failure in `deleting_late_marker_during_playback_clamps_without_restarting` (`crates/lognook-core/tests/playback.rs:345`), reproduced in isolation; playback sources were untouched.

- 2026-10-06: Final diagnostics review corrections add bounded requested-PID reliability summaries: requested/supported state, requested-poll attempts, successes, specifically attributable errors, first-response delay from the first acquisition poll to the first sample, response rates, and read latency. Zero-sample and zero-attempt selections remain visible; each failed poll reports its consecutive failure count and full grouped signal set. OpenPort inventory now records eligible stable provider IDs and safe ignored/missing-DLL explanations, with 64 result rows plus one totals row per discovery. Existing provider APIs, vehicle requests, recording/sample delivery, and the one-second ongoing summary policy are preserved. Fix-wave verification: `cargo test --workspace --quiet` passed 261 tests; workspace check passed with two existing worker dead-code warnings; UI tests passed 91/91; Svelte/Vite build passed with zero errors/warnings; native desktop and x86 worker builds passed. Changed-file formatting and whitespace checks passed; the same 16 untouched baseline workspace formatting differences remain. Physical laptop/native-dialog acceptance remains pending.

- 2026-10-06: Settings now opens a Diagnostics modal with snapshot/live merging, adapter/operation/error filters, durations, per-signal success/rate/latency summaries, and storage/omitted-event feedback. Support ZIP export defaults to no recording; explicit `.lognook` selection and removal are supported, and dialog cancellation preserves the selected recording and retained diagnostics. All 89 UI tests pass; Svelte checking and Vite build pass with zero errors/warnings. Next: interactive Windows recording-picker/save-dialog validation against the native desktop app, including cancellation, external recording selection, and existing ZIP refusal.

- 2026-10-06: Native support ZIP export now includes application/Windows metadata, diagnostics and retained rotations, and existing OEM evidence. A recording is included only through explicit `.lognook` selection, including outside the app directory. Export streams sources, refuses overwrite, cleans up its partial output on failure, and stays independent of acquisition ownership. The desktop archive/command suite and frontend integration pass; interactive native-dialog validation remains next.

- 2026-10-06: OpenPort/J2534 diagnostics progress now crosses the x86 worker IPC boundary for provider resolution, DLL load, device open, version read, channel/filter setup, Mode 01 discovery, and PID reads. Provider-discovery and Identify helpers expose optional diagnostics sinks; existing callers retain terminal responses and original deadlines. Fixture and native x86 worker verification pass; physical adapter timing validation remains pending.

Updated 2026-10-13 · Current build label: **MultiAdaptCan-v1 (`0.1.0-beta.1`)**. The Windows desktop app includes simulated and hardware OBD acquisition, the shared recording/replay pipeline, CSV/FORScan interchange, graphing, OEM research, and a CAN Workbench with traffic analysis, field decoding, explicit scans/sends, and selected-ID replay. The OBDLink SX has completed live read-only acquisition and Ford transport/PID benchmarks on the MSI test computer. The production SX adapter uses the measured grouped Mode 01 path on verified CAN 11/500. The supplied FORScan `edge2.csv` imported as 100,844 samples across 17 numeric signals over 178.148 seconds; its elapsed-only `time(ms)` is anchored to import time. The grouped path returned 350/350 public generic values across seven combined SAE PID groups at 81.42 PID-values/s in the documented test; six advertised PIDs remain review-required for structured or multi-channel decoders. See dated reports for exact environment, physical conditions, and remaining validation limits.

This Git checkout preserves the existing source and external-agent reports. The hardware records are [OBDLink SX / Ford physical test](docs/hardware/2026-10-02-sx-ford.md), [the direct current-check log](docs/hardware/2026-10-02-sx-current-check.log), [the key-on retry log](docs/hardware/2026-10-02-sx-key-on-retry.log), and [the remaining-PID log](docs/hardware/2026-10-02-sx-remaining-pids.log).

## Adapter and operating-mode coverage — 2026-10-13

| Adapter or mode | Current coverage | Important boundary |
|---|---|---|
| Simulator | Standard generic OBD Mode 01 acquisition through `HardwareAdapter`; graph, record, CSV, and replay use the common sample pipeline. | It does not emulate raw CAN traffic or OEM Mode 21/22 replies. |
| OBDLink SX | Standard Mode 01 acquisition; explicit source-backed Mode 21/22 candidate reads; separate captured Scion `21 01` probe. | The Scion probe is its own one-shot workflow; SX is not a raw CAN sniffer. Candidate reads do not auto-poll. |
| Bluetooth ELM327 | Standard Mode 01 acquisition and explicit source-backed Mode 21/22 candidate reads over the selected RFCOMM session. | No raw bus monitor; vehicle support depends on adapter/ECU response and exact catalog route. |
| Xtool A30/A30M | Standard Mode 01 acquisition; fixed one-shot reads for Modes 02/03/06/07/09/0A; source-backed Mode 21/22 candidate reads. | Numeric decodes graph; DTC/VIN text and unmapped Mode 06 counts remain result evidence. Physical Bluetooth interoperability is still under test. |
| OpenPort 2 / J2534 | Standard Mode 01 acquisition through the isolated x86 worker; live Ford samples and per-signal polling rates were measured through the OPTA provider. | No OEM candidate reads or raw-CAN Workbench capture/scans. The Ford results do not establish other-vehicle compatibility or long-duration stability; see the 2026-10-09 report. |
| Candlelight CAN Workbench | Passive raw CAN capture and per-ID live summary; event/snapshot analysis; explicit CAN-ID range and Mode 01/21/22 scans; manual CAN transmit; user-defined payload fields; source-backed one-shot CAN candidate reads; selected-ID replay from retained RX frames. | Scans and TX require an active connection and paired capture. Replay is one pass over a bounded current-connection snapshot. Raw evidence is retained; only successfully decoded finite numeric values become measurement samples. Manual field semantics remain operator-defined. |
| Saved measurement session / CSV replay | Replays stored signals and markers through the playback pipeline; saved CAN capture analysis supports census, payload/counter hints, event correlation, comparison, and configured field decoding. | Saved-capture analysis is read-only; selected-ID TX replay uses only the current live CAN buffer. CAN byte/counter/checksum hints are not semantic decodes or validation. |

There is no single mode set shared by every adapter. Modes 21/22 are available as explicit source-backed tests on SX, ELM327, A30/A30M, and Candlelight; they remain outside automatic polling until validated for the exact ECU. Mode 04 clears, ECU writes/routines/security/session changes, and firmware flashing are not product workflows. Workbench raw frames remain an explicit expert action with exact evidence capture.

## Adapter progress diagnostics — 2026-10-06

- SX, ELM327, and A30 retain the core metadata-only diagnostic sink and report Identify/Connect stages plus selected PID read duration and errors. Grouped SX reads retain the complete requested signal set. Existing Identify entry points remain no-op-sink wrappers; the new `*_with_diagnostics` entry points expose the same operations with progress.
- Adapter commands, timeout/retry settings, and sample contracts are unchanged. Desktop persistence, bounded success aggregation, Settings Diagnostics, and support ZIP export are delivered as described below.

## Adapter diagnostics and support export acceptance — 2026-10-06

- Provider discovery, Identify, Connect, Disconnect, and one-shot research operations now retain correlated start/terminal progress, elapsed time, adapter/signal IDs, and errors. SX/ELM/A30 stages and OpenPort worker stages use the existing serialized owner. Successful acquisition observations become per-signal success/rate/latency summaries at most once per second (plus a final disconnect summary); grouped failures retain the requested signal set. The diagnostics stream contains no measurement values or raw traffic. Existing OEM evidence remains separate and may contain raw replies/decoded values.
- JSONL is stored at `app_data_dir()/diagnostics/operations.jsonl`, with a nonblocking 1,024-item writer queue, 500-event live history, and 5 MiB rotation retaining two prior files. Queue/disk failures surface omitted-event feedback without delaying acquisition or dropping recorded samples. Settings Diagnostics merges snapshot/live events, filters by adapter/operation/failure, and renders an explicit metadata field projection.
- Support ZIPs contain `metadata.json` (application version, OS/version/architecture), current/rotated diagnostics and existing `oem-validation/*.jsonl`. Choose recording explicitly adds one `.lognook` under `recordings/` by basename, including files outside app data; Remove recording restores the default of no recording. Sources stream with ZIP64, destination creation refuses overwrite, and failed writes remove only their newly created partial output. Username and machine name are not collected. OEM evidence and an opted-in recording retain their existing contents.
- Full verification: `cargo test --workspace` **253 passed, 0 failed**; `cargo check --workspace` passed with two existing J2534 worker `dead_code` warnings (`read_bounded_line`, `discard_to_newline`); `npm run test:ui --prefix apps/desktop` **89/89 passed**; `npm run build --prefix apps/desktop` passed with **0 Svelte errors/warnings**; `git diff --check` passed. `cargo fmt --all -- --check` fails on existing formatting differences in 16 files. Targeted `rustfmt --edition 2024 --check --config skip_children=true` passes 23 changed Rust files; the changed SX `tests.rs` retains pre-existing formatting failures independently confirmed against plan base `6385c31`. No baseline formatting was rewritten. Cargo output used `X:\LogNookBuild\adapter-diagnostics-export` with incremental/debug information disabled because C: space is constrained.
- Limitations: software/fixture results do not establish physical A30/ELM/OpenPort compatibility or current SX diagnostics timing. No native modal/picker/save-dialog acceptance, multi-gigabyte recording export, packaged installer, or physical adapter run was performed. Export reads bounded live-file prefixes rather than an atomic snapshot; concurrent rotation may require retry. Rate/timestamp windows use writer processing time under backlog. Non-Windows OS version remains null. Cancelling a picker/save preserves selection/events but clears older error feedback (deferred minor); a concurrent-connect test also retains a timing-sensitive 300 ms receive window.
- Next physical task: on the laptop, close other diagnostic apps and keep the vehicle stationary, in Park with parking brake set, ignition on and engine off for initial reads. Pair/select the A30, repeat **Identify**, then **Connect**, and inspect ordered stages, elapsed times, supported signal IDs, selected Mode 01 sample counts/rates, and any terminal error. Repeat SX Identify/Connect and hot-plug discovery against its known COM port, comparing grouped requested IDs and diagnostics with actual recording samples. Build the x86 worker on the laptop with the registered OpenPort/OPTA provider, Refresh providers, explicitly select it, Identify, then attempt Connect; preserve the precise failing stage/error if unsuccessful. Stop manually; do not change protocol or retry automatically. Open Settings → Diagnostics, exercise picker/save cancellation and existing-destination refusal, explicitly select one resulting `.lognook` if available, then export **one support ZIP for review**. Confirm its metadata, diagnostics/rotations, OEM evidence and only the selected recording; keep raw ECU evidence separate from vehicle validation.

## Delivered

- Vehicle Test Workbench: SX, ELM327, and A30/A30M perform eligible catalog-backed service 21/22 candidate reads through their already-connected acquisition adapter. The A30/A30M selector exposes the captured fixed Mode 01/02/03/06/07/09/0A quick reads; Simulator and OpenPort research actions remain unsupported. The selection queue is sequential, Stop is cooperative, typed ECU outcomes advance while rejected active-session calls halt the queue, and the complete queue can be exported as JSON. Finite graphable values use the existing sample and recording pipeline; no UI-synthesized samples or validation promotion are introduced.

- Rust workspace and shared `HardwareAdapter`, capability, signal, sample, quality, and marker types.
- Read-only simulated Mode 01 acquisition with timestamped values for all 35 seeded, auto-requestable generic signals. The simulator targets a 17 ms sample cycle (about 60 Hz) for the usual three logged PIDs; the physical SX retains a conservative 100 ms target.
- `ObdLinkSxAdapter` over serial: rechecks USB VID/PID `0403:6015` before opening the selected COM port at 115200 8-N-1. It starts with the adapter-only `STI` query, validates its reply through `>`, then queries `STDI` and `STSN`. A queued startup banner/prompt is optional. Each subsequent command waits for a reply prompt.
- Live SX connection queries supported generic Mode 01 PID ranges, follows each bitmap continuation flag, filters the shared 35-signal catalog by ECU support, and reads only selected supported signals. On ISO 15765-4 CAN 11/500, it enables headers and uses grouped `STPX` only when discovery identifies one standard `7E8`–`7EF` responder; it derives the matching physical request header, reassembles complete ISO-TP replies, and restores volatile echo/header settings on disconnect or failure. When a single standard responder ID is unavailable, it retains the per-PID path. The adapter sends no reset, wake pulse, saved-protocol/NVM command, DTC-clear request, OEM/UDS request, or actuator/write request.
- Separate Tauri/UI Identify SX action sends identity queries only; live acquisition is a separate action. The simulator remains available.
- OpenPort 2 software path: 32-bit J2534 04.04 worker, provider listing/identity, fixed standard Mode 01 reads, supported-PID filtering, ECU identity checks, bounded worker IPC/timeouts, and common-pipeline acquisition. The compact toolbar selects Simulator, OBDLink SX, or OpenPort 2 and gates physical connects on identity.
- Bluetooth Classic SPP paths: paired-device discovery, Windows RFCOMM by SPP service UUID, ELM327 selected Mode 01 acquisition, Xtool A30/A30M captured binary transport, source-backed Mode 21/22 one-shots over SX/ELM/A30, and one-shot A30 read tests for captured standard modes. Numeric one-shot results enter the shared sample pipeline and graph; Mode 06 results use `raw count` unless a verified decoder is available.
- Synthetic fixtures plus actual Ford/SX identity, supported-PID, and grouped-response captures. Tests cover no startup banner, optional startup frames, silent replies, wrong identity, exact USB matching, malformed/truncated/multiple-ECU replies, all 35 seed decoders, grouping all signals into seven responses of at most two CAN frames, supported-PID selection, and volatile setting restoration.
- Bounded acquisition-to-recording/UI pipeline, SQLite `.lognook` recording, marker insertion/edit/delete, controlled replay, bounded graph-window queries, and CSV sample/marker event import/export. Finalized sessions cache sample count, duration and signal/unit summaries; per-signal replay lookup and marker duration use SQLite indexes. Legacy v1 recordings are indexed and summarized once when writable.
- Semicolon- or comma-delimited FORScan wide-log import keyed by `time(ms)`, retaining numeric PID columns, extracting units, distinguishing duplicate names, mapping Yes/No to 1/0, and skipping nonnumeric placeholders. Source files provide elapsed time only, so imported wall-clock timestamps are anchored at import time.
- Saved-session Share exports sample/marker CSV, Save As copies the native session file, and live acquisition can export the retained buffer (up to 180 samples per logged PID) without starting a recording.
- Tauri 2 native CSV/session picker and command/event bridge; blocking session/replay queries, file operations, adapter discovery and connection, OEM reads, and CSV exports use async commands so their work stays off the WebView thread. Full-session CSV export releases the engine lock before writing. Svelte/TypeScript UI with a compact single-row acquisition toolbar, saved-session and file-open actions in the top row, a searchable PID picker, combined and separate draggable/resizable graphs, zoom/pan, playback speed/seek, marker controls, recording, CSV export, four saved palettes, high-contrast mode, and persisted 80–120% UI scale.
- Failure handling for adapter reads, invalid measurements, and recording writes. CSV exports refuse to overwrite existing files.
- External-agent tasks and completed reports remain in `Work to do by Ext Agent/` and `results/`.

## Vehicle Test Workbench — 2026-10-06

- All candidate and fixed A30 quick-read requests use `LogNookEngine::execute_research_test` and the acquisition worker's connected `HardwareAdapter`; no separate serial/RFCOMM connection or competing worker is started. The worker serializes requests with live polling, gives a due configured poll priority, and resumes polling after each one-shot request.
- Adapter availability: OBDLink SX and Bluetooth ELM327 support eligible catalog-backed service 21/22 candidate reads. Xtool A30/A30M support those candidate reads plus Mode 01 RPM, Mode 02 freeze-frame RPM, Mode 03 stored DTCs, Mode 06 bitmap pages `00`/`20`/`40`/`60`/`80`/`A0` and captured Scion TIDs `35`/`A2`/`A5`, Mode 07 pending DTCs, Mode 09 VIN, and Mode 0A permanent DTCs. The fixed quick-read selector is A30-only. The standalone Scion `21 01` SX probe remains a separate disconnected workflow. Simulator and OpenPort do not expose research queue requests.
- A30 candidate `Try once` and queue checks reject source-backed CAN request IDs below `0x700` locally while keeping them eligible for SX/ELM where supported. Captured A30 quick reads that receive multiple distinct ECU responders preserve all raw payloads as `WrongResponder` and publish no ambiguous graph/recording values.
- The UI queue tracks `queued`, `running`, `completed`, `error`, and `skipped`; the serialized report uses `completed`, `error`, and `skipped`. Typed ECU outcomes, including negative/NRC, response-pending, no response, malformed data, and wrong responder, are completed results and may advance the queue. A local eligibility error is recorded and may continue; an active-session command/transport error marks the current item as error and stops later requests. Stop lets the in-flight read complete or time out and skips later items.
- JSON run export includes every selected row in order, one-based queue index and original queue size, full selection metadata, per-row status, optional typed result/error, run ID, adapter descriptor captured at start, and start/completion timestamps. The native save dialog uses create-new semantics and refuses overwrite. Returned typed outcomes with run metadata are appended to application-data JSONL; command/transport errors appear in report rows and are not appended as typed probe records.
- Successful finite numeric graphable values, including A30 Mode 06 `raw count` channels, flow through the shared sample event pipeline. Active recordings retain the same samples for replay/CSV; out-of-range catalog values retain `Suspect` quality. DTC/VIN text and nonfinite or nonpositive values do not create numeric samples.
- Graphable Workbench signal metadata and graphable IDs persist locally with workspace preferences, capped at 500 each. Graph selections restore after restart and remain graph-only; no measurements, automatic requests, or logging selections are persisted. Re-run a Workbench read or open a recording to see data points.
- Persistence verification: `npm run test:ui --prefix apps/desktop` passed **97/97**; `npm run build --prefix apps/desktop` passed with **0 Svelte errors and 0 warnings**; `git diff --check` passed.
- Verification on this worktree: `cargo test --workspace -j 1` passed **204 tests, 0 failed**; `cargo check --workspace -j 1` passed with two existing `dead_code` warnings in `workers/lognook-j2534-x86/src/main.rs`: `read_bounded_line` (line 159) and `discard_to_newline` (line 191); `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` passed; `npm run test:ui` passed **84/84**; `npm run build` passed with **0 Svelte errors and 0 warnings**; targeted `rustfmt --check` passed for the changed A30 core module; `git diff --check` passed. The final review added regression coverage for the A30 `0x7xx` request-ID gate and multi-responder quick-read suppression. Workspace-wide `cargo fmt --all -- --check` was not run because it reports pre-existing formatting differences in untouched files.
- These are software/fixture/build results. No physical A30 request or other live vehicle request was performed for this workbench, and the native save dialog was not manually tested. A physical acceptance run still requires an actual connected adapter; a returned candidate response alone does not validate the vehicle definition.

## RH-02 CAN Workbench reports and trigger capture — 2026-10-06

- Saved `.candump.csv` reports pair deterministic Rust census/byte-value histograms with the JSONL evidence journal. Capture comparison reports CAN IDs present on either side and changed per-byte value distributions. Request/reply timing uses only routes present in recorded scan configuration; reports retain raw PDUs and typed outcomes including NRCs.
- Correlation accepts explicitly timestamped common-pipeline samples, aligns their wall-clock time with capture frames, and returns only labeled research hypotheses. It does not create decoded or vehicle-validated signals.
- The serialized Candlelight owner supports a manual, bounded pre/post trigger window (up to 60 seconds each, at most 100,000 frames) and exports the selected window as paired raw CSV/JSONL evidence. Disarm after marking, capture stop, and worker shutdown preserve and emit the incomplete window with an explicit terminal reason; disarm before marking cancels cleanly. Optional DBC skeleton export lists observed IDs with clearly `UNVERIFIED` placeholders and omits signal fields for zero-DLC messages.
- Verification after review fixes: `cargo test --workspace` passed (**309 passed, 0 failed**); `cargo check --workspace` passed with two existing dead-code warnings in `workers/lognook-j2534-x86/src/main.rs`; UI tests passed (**103/103**); `npm run build` passed with **0 Svelte errors/warnings**; targeted Rust formatting and `git diff --check` passed. `cargo fmt --all -- --check` still reports formatting diffs in untouched existing files, which were not mass-reformatted.
- RH-02 hardware is not connected in this environment. Windows device identity, listen-only mode, bitrate, CAN RX/TX, and vehicle response remain unverified; no physical dongle/vehicle test was performed.

## Bluetooth ELM327 and Xtool A30 implementation — 2026-10-05

- Windows enumerates paired Classic Bluetooth devices and opens RFCOMM by the standard SPP UUID; pairing remains in Windows settings. The app toolbar selects a paired device, identifies it as ELM327 or A30/A30M, and connects the persistent Mode 01 adapter through the existing `HardwareAdapter` acquisition pipeline.
- ELM327 sends only fixed AT setup commands, supported-PID bitmap requests, selected catalog Mode 01 PIDs, and exact source-backed 21/22 candidate requests. The A30 adapter uses the captured checksummed framing and startup sequence, discovers Mode 01 support pages, and reads selected signals as timestamped samples.
- The A30 OEM panel offers one-shot reads for Mode 01 RPM, Mode 02 freeze-frame RPM, Mode 03 stored DTCs, Mode 06 bitmap pages and captured Scion TIDs 35/A2/A5, Mode 07 pending DTCs, Mode 09 VIN, and Mode 0A permanent DTCs. Finite decoded numeric readings enter the common graph sample pipeline; Mode 06 is explicitly `raw count`. OEM candidate Mode 21/22 numeric values from SX, ELM, or A30 also graph immediately. Out-of-range candidate values remain graphable with `Suspect` sample quality, and candidate validation is never promoted by a read.
- A30 read-test results preserve exact transmitted frame, raw reply frames, responder, NRC, typed outcome, decoder values, and append to app-data `oem-validation/a30-read-tests.jsonl`. Candidate raw/provenance evidence continues to append separately. No captured `.cfa` is copied into the repository.
- Verification: `cargo test --workspace -j 1` passed (**185 tests**); `cargo check --workspace -j 1` passed with two existing dead-code warnings in the J2534 worker; `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` passed; UI tests passed (**70 tests**); `npm run build` passed with **0 Svelte errors and 0 warnings**; targeted `rustfmt --check` and `git diff --check` passed. Physical Bluetooth pairing/RFCOMM and vehicle exchanges have not been tested, so adapter compatibility remains to be confirmed on hardware.
- Windows commands: from `apps/desktop`, run `npm run tauri dev` to build and launch the app; from the repository root, `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` builds the desktop binary at `target/debug/lognook-desktop.exe`. Frontend checks are `npm run test:ui` and `npm run build` from `apps/desktop`.
- First physical check: pair the ELM327 or Xtool A30 in Windows Bluetooth settings, then launch LogNook, refresh paired devices, and run Identify. For ELM327, connect and confirm supported Mode 01 PIDs; for A30, connect and run Mode 01 RPM, followed by a captured one-shot read. On the Scion xB, try the source-backed `21 01` candidate after confirming the engine ECU route. Keep the vehicle stationary with ignition on and engine off for initial read-only checks. Save the displayed outcomes and app-data evidence JSONL files; a successful response is not vehicle validation.

## OpenPort 2.0 next test

The worker and core/UI integration compile and pass fixture tests, including timeout cleanup and a shared `LogNookEngine` sample. The x86 executable builds for `i686-pc-windows-msvc`. A read-only check on this development PC found only DENSO `DST-010` in the 32-bit J2534 registry; LogNook filters it out because it is not an OpenPort/Tactrix/OPTA provider. No `0403:CC4D` OpenPort USB device was present during the check, so no physical Mode 01 request has been tested through LogNook. The earlier OPTA report verifies identity and passive CAN setup only; its raw frame result was aggregated and rejected.

On the machine with the registered OPTA J2534 provider, run `npm run build:j2534-worker` and `npm run tauri dev` from `apps/desktop`, select **OpenPort 2**, then identify and connect to OPTA. Start with ignition conditions appropriate to a read-only generic OBD test, confirm the supported PID list, and capture ECU ID, raw response, latency, observed sample rate, and errors. If no provider appears or any error occurs, stop and record it; do not replace drivers or try a different protocol automatically. Physical validation remains pending.

## Hardware and environment inventory

- The hardware inventory below was captured on the MSI Windows 11 Home test computer: 64-bit, full version `10.0.26200.9168`; display version `25H2`, build `26200`, UBR `9168`. The registry ProductName still says Windows 10 Home, while CIM reports Windows 11 Home.
- SX USB VID/PID `0403:6015`; hardware IDs `USB\VID_0403&PID_6015&REV_1000` and `USB\VID_0403&PID_6015`; USB instance `USB\VID_0403&PID_6015\113011166292`.
- Port COM4; COM hardware ID `FTDIBUS\COMPORT&VID_0403&PID_6015`; child instance `FTDIBUS\VID_0403+PID_6015+113011166292A\0000`. Device status OK.
- FTDI USB Serial Converter (`oem467.inf` / FTDIBUS) and USB Serial Port (`oem480.inf` / FTSER2K), both driver version `2.12.36.20`. D2XX DLL file version `3.2.21.1` is installed in System32 and SysWOW64.
- Firmware independently confirmed by `STI`: `STN1130 v5.10.1`; hardware reply `OBDLink SX r4.3.1`; serial `113011166292`. Windows properties alone did not expose STN firmware.
- MSI had Rust/Cargo `1.99.0`, stable `x86_64-pc-windows-msvc`, VS Build Tools `17.14.37710.0`, MSVC `14.44.35207`, Windows SDK `10.0.26100.0`, and Node `v24.19.0`; npm was unavailable there. This workspace is on `X:\LogNook`, with the staged Rust/MSVC environment and Node/npm available for local verification.
- OpenPort2 (`0403:CC4D`) is a separate interface. Its initial test is recorded in [the OpenPort2 report](docs/hardware/2026-10-02-openport2.md). Windows currently binds it to the OPTA WinUSB driver, alongside installed Tactrix and OPTA x86 J2534 DLL registrations. SX discovery checks PID as well as FTDI VID.
- The initial Windows inventory was performed with the vehicle connector unplugged and sent no serial/OBD/ECU commands. Exact commands, results, and denied/unavailable queries are recorded in the [hardware report](docs/hardware/2026-10-02-sx-ford.md).

## Physical Ford validation and corrected handshake

- User-supplied OBDwiz/FORScan screens showed successful connections. The user's OBDwiz figure is interpreted as aggregate PID-value rate: its installed 4.36.0 release notes describe PID stuffing. On this Ford, one combined request returns multiple Mode 01 PID values. Five-PID groups measured 80.51 values/s; seven groups covering all 35 auto-requestable generic candidates measured 81.42 values/s (350/350 valid). A six-PID group crossing to a third CAN frame measured 63.60 values/s. Individual bare requests measured about 16.6/s; individual STPX requests about 33/s. The production adapter now implements the verified two-frame grouping strategy.
- Passive banner waits and approved wake pulses did not establish communication. A complete `STI\r` query at 115200 answered immediately through both D2XX and VCP. The earlier assumption that the adapter must emit a fresh startup banner on every host-port open was incorrect.
- Actual replies confirmed ISO 15765-4, CAN 11-bit/500 kbit/s (`STPRS`), 41 PIDs across support ranges `0100`, `0120`, and `0140`, and 12.05 V (`STVR`, D2XX probe). All 35 public generic candidates marked auto-requestable returned a matching positive response and byte width. The other six advertised PIDs (`01`, `15`, `19`, `34`, `38`, `41`) are marked review-required in the seed: monitor-status records or multi-channel O2 values that are not represented safely by the current scalar signal picker.
- The corrected production core adapter connected through `HardwareAdapter`, then requested one supported RPM read (`010C`): **632 rpm**, raw OBD bytes `41 0C 09 E0`, quality Valid, origin Live. It disconnected cleanly. The single read took 56.785 ms; no sustained rate is claimed for that earlier one-PID implementation.
- The original physical transcript predates the merged continuation-range scan. The new raw rate-bench logs capture `0120` (`41 20 A0 07 F1 19`) and `0140`; see the [bench results](docs/hardware/2026-10-02-sx-ford.md). One earlier UI state reported no response for PID 05, which did not recur in the five-signal CSV.
- ECU address is unknown because the replies have no header. All five generic Mode 01 signals have returned valid live samples; throttle and vehicle speed have only one-off direct reads, while the CSV covers RPM, coolant, and intake temperature. Sustained reliability and disconnect recovery remain unverified.
- The user separately authorized wake tests and one `ATSP 6\r` attempt at 2000000 through a temporary harness. That setting command received no reply, so whether it changed NVM remains unknown. It was not repeated and is not part of production code. No bare CR or ECU write was sent. Full traces and limits are in the hardware report.

## Verification

### Git checkout run on the MSI — 2026-10-02

- Checkout: `C:\Users\inouk\LogNook`, branch `main`, initial commit `e294698`. Tracked source was clean before verification and remains unchanged.
- `cargo fmt --all -- --check`, `cargo test --workspace` (**32 passed**), and `cargo check --workspace` passed.
- UI: **3 tests passed**; Svelte check reported **0 errors / 0 warnings**; Vite production build passed.
- `cargo build -p lognook-desktop --features tauri/custom-protocol` passed. The standalone executable at `target\debug\lognook-desktop.exe` launched with window title `LogNook`.
- This Codex shell has Node `v24.19.0` but no `npm` command. `package.json` and `package-lock.json` matched the existing dependency tree, so `apps/desktop/node_modules` temporarily junctioned to that ignored tree for the UI checks. No manifest or source changes were made. The command output is in [the MSI verification log](docs/msi-build-verification.log).
- The native window completed a five-signal live SX recording; the exported CSV contains only valid live rows. A PID 05 timeout had appeared in an earlier UI state but did not recur in this recording. The later rate bench captured the raw `0120` reply bytes and validated the 41-PID bitmap chain.

- Regression reproduced with the real no-banner fixture before the fix, then passed after the handshake correction.
- `cargo test --workspace`: **32 passed, 0 failed** after merging the adapter and adding continuation-range coverage.
- `cargo check --workspace`, `cargo fmt --all -- --check`, and `cargo build -p lognook-desktop --features tauri/custom-protocol`: passed. Cargo Clippy is not installed in this host's toolchain; the laptop report's Clippy run predates the continuation-range change.
- UI: **3 tests passed**, Svelte check reported **0 errors / 0 warnings**, and Vite production build passed.
- The original pre-merge core-adapter check connected, discovered the first PID range, read RPM, and disconnected on COM4. The post-merge direct retry and native UI recording are documented in the current-check hardware record; raw `0120` bytes still need a transcript.
- The updated native Tauri SX controls were not exercised in a window during this follow-up.
- `cargo build -p lognook-desktop --features tauri/custom-protocol`: passed. The standalone debug executable embeds the built UI at `C:\LogNookR\target\debug\lognook-desktop.exe` (15,111,680 bytes); no npm dev server is required to run it.

## Build and launch on this Windows development machine

```bat
call X:\VS\Common7\Tools\VsDevCmd.bat -arch=x64 -host_arch=x64
set RUSTUP_HOME=X:\Rustup\LogNook
set CARGO_HOME=X:\Cargo\LogNook
set PATH=%CARGO_HOME%\bin;%PATH%
set TEMP=X:\BuildTemp\LogNook
set TMP=%TEMP%
cd /d X:\LogNook
cargo test --workspace
cargo check --workspace
cargo fmt --all -- --check
cd apps\desktop
npm run test:ui
npm run build
npm run tauri dev
```

The machine has Rustup, MSVC build tools, Node, and npm. Clippy is not installed in the current Rust toolchain.

## Next validation work — 2026-10-13

1. **Selected CAN-ID replay:** UI/core and MCP schema/behavior tests pass, but no physical CAN replay transmission was performed during implementation. First validate start/stop/disconnect and paired evidence on a simulator or isolated bench bus. Do not infer safe vehicle behavior from software tests or from passive receive data.
2. **2014 Scion xB:** No live-app generic Mode 01 validation is recorded yet; treat this as a separate vehicle test from Ford. The 2026-10-03 direct Toyota Service 22 probe tested 15 DIDs: the 7E0 route received NRC `0x11`, and the researched 700 route returned no data; see [the Scion result](results/scion-xb-2014-live-app-validation-2026-10-03.md). No Toyota Service 21 request was physically tested in that run. Do not repeat those Service 22 probes or invent session commands; first validate generic signals in LogNook, then use only a sourced Service 21 definition with a documented request plan.
3. **OpenPort 2:** Live Ford Mode 01 readings and 1-, 3-, and 4-signal rates are recorded in [the 2026-10-09 OPTA report](results/openport2-opta-read-batch-diagnosis-2026-10-09.md). A longer stability test, reconnect/replay check, and cross-vehicle validation remain open. Do not change the driver or firmware as part of these checks.
4. **Open-source readiness:** This checkout has no root `LICENSE` file. The project owner needs to select and add a repository license before contributors may assume the app code is licensed for reuse or redistribution. The PID database retains separate attribution and license obligations.

## Future feature ideas

These are backlog ideas from [Addons for later](Addons%20for%20later.txt), not yet designed or scheduled:

- An in-app notepad, either always on top or in a separate window, with notes optionally saved alongside CSV data.
- Drawing or annotations on stopped graphs, persisted with the session/export, plus a list of saved annotated screenshots.
- Phone-based remote control, with explicit authentication and safety boundaries to be designed before implementation.
- Phone sensor channels (for example GPS and altitude) alongside vehicle PIDs; microphone use needs a specific measurement definition.
- Video synchronized with session time from a phone camera.
- A feasibility investigation for a virtual dynamometer.

## Remaining POC limits

The Ford bench advertised 41 generic PIDs. The shared scalar signal catalog and production picker support the 35 seed entries marked `public_reference` and `auto_request=True`; the six review-required entries (`01`, `15`, `19`, `34`, `38`, `41`) need structured or sub-channel decoders. The grouped SX path has fixture, unit, and live Ford acquisition evidence; sustained app-rate comparisons across multiple vehicles remain open. OpenPort live Ford polling rates are recorded separately. Multiple ECU responders remain rejected, and Ford enhanced/MS-CAN support is not claimed. Installer work, Linux packaging, and alternate CSV schemas remain open. The COM4 transport remains the production SX implementation; direct D2XX was used only for diagnostics.

## Grouped SX polling implementation and verification — 2026-10-02

The adapter, protocol parser, and simulator now expose and decode all 35
auto-requestable seed signals. The CAN fast path packs selected signal PIDs by
response width, limits each positive payload to 13 bytes (one or two ISO-TP
frames), requests exactly that frame count with `STPX`, and rejects incomplete
or ambiguous replies. `read_samples` still receives only the user's selected
signals. The remaining six advertised PIDs (`01`, `15`, `19`, `34`, `38`, `41`) stay out
of the picker pending structured monitor-status and multi-channel O2 decoders.

Current checkout checks: `cargo fmt --all -- --check`, `cargo test --workspace`
(40 tests passed), `cargo check --workspace`, and
`cargo build -p lognook-desktop --features tauri/custom-protocol` passed. UI
tests: 3 passed; Svelte check: 0 errors / 0 warnings; Vite production build
passed. This host has no `npm` command, so the UI test and build script commands
were run through the bundled Node executable and `apps/desktop/node_modules/.bin`.
The 81.42 PID-values/s result is from the previously completed hardware bench;
the application has not yet been run against the Ford after this code change.

## CSV session player progress — 2026-10-02

- Added mixed sample/marker CSV export and import into a new `.lognook` session. Legacy sample-only CSV and old marker sidecars remain readable; round-trip coverage preserves timestamps, raw bytes, labels, and notes.
- Added streaming, interruptible playback with pause/resume, seek, speed, progress events, persistent marker editing, and a bounded SQLite graph window.
- Added the native CSV/`.lognook` picker, session-aware searchable signal list, combined/separate graph marker lines, zoom/pan/reset, player timeline, marker controls, and themed scrollbars.
- Verification on `feature/csv-session-player`: Rust workspace **65 passed, 0 failed**; `cargo check --workspace` passed; formatting check passed; custom-protocol desktop build passed; UI tests **9 passed**; Svelte check **0 errors / 0 warnings**; Vite build passed.
- A launch smoke check opened a native window titled `LogNook`. The imported CSV player was not manually operated in the native window, and this player change was not tested against a physical SX. Physical SX acquisition/throughput evidence remains in the hardware reports above.
- Fresh-clone build and launch (requires Rust/MSVC plus Node.js/npm):

```bat
cd apps\desktop
npm ci
npm run test:ui
npm run build
cd ..\..
cargo test --workspace
cargo build -p lognook-desktop --features tauri/custom-protocol
cargo run -p lognook-desktop --features tauri/custom-protocol
```

For a development launch instead, run `npm run tauri -- dev` from `apps/desktop`. The MSI machine had Node.js but no `npm` command in the earlier environment check, so install/enable npm there before building this branch.

## Replay and PID workspace refinements — 2026-10-02

- Added persistent per-PID color pickers, current values, and averages over the visible graph range; session averages are queried from SQLite.
- Replay keeps the playhead centered on each progress update, including at recording edges. Clicking the graph, dragging the recording-position slider, and optional wheel scrubbing update the cursor and viewport immediately, with backend seeks coalesced in order. Markers can have blank labels and notes.
- Replay uses absolute playback deadlines and coalesces UI readouts per signal at 50 ms, preserving all recorded samples and marker events.
- Verification: UI tests **18 passed**; `cargo test -p lognook-core` **66 passed**; Svelte check **0 errors / 0 warnings**; Vite build passed; Tauri development build launched. `cargo fmt` was unavailable because the rustfmt toolchain component is not installed.

## Workspace layout and graph rendering — 2026-10-03

- Compressed the session player by about 25%, removed the redundant measurements heading, and added a PID panel show/hide toggle.
- Clipped graph paint to its column and limited replay graph rendering to screen-resolution extrema; acquisition and recordings retain full-resolution samples.
- Reduced the branded top bar, made the acquisition toolbar wrap at narrow widths, moved the toggle to a left-side **Hide List / Show List** rail, and added a Close session action that stops replay and restores live graph selection.
- Verification: UI tests **19 passed**; Svelte check **0 errors / 0 warnings**; Vite production build passed; `cargo test --workspace` passed **67 tests**. Hide/Show List was checked in the 1280 px browser preview; the native CSV close flow and 760 px layout were not manually exercised.

## Selected requested features 1–7 — 2026-10-03

- Workspace preferences restore logged/graphed PIDs, graph mode, PID-list visibility, status-panel height, palette, and high-contrast state. Settings reset clears workspace, graph, color, wheel-scrub, shortcut, trigger, and derived-signal preferences.
- Customizable shortcuts cover recording, replay, markers and marker navigation, PID search, graph zoom, and graph PNG capture. A single Settings panel owns shortcut editing and focus guards.
- Automatic threshold recording supports above/below conditions, hysteresis, hold time, and 0–30 second pre-trigger capture. The Rust pipeline keeps at most 30 seconds/100,000 samples, writes the original sample timestamps, and inserts an automatic marker.
- Graph PNG export includes the rendered SVG, marker/playhead guides, current legend, and title; the shortcut is `Ctrl+Shift+S` by default.
- Derived signals use a safe arithmetic parser over acquired PID identifiers. Unit conversion is expressed in the formula; tare captures the current formula output as an offset. Derived samples are stored alongside unchanged source samples and remain available in CSV and replay.
- The derived-signal editor opens as a popout from the `ƒx` icon on a PID in Graph settings, and pre-fills the formula, name, and unit from that PID.
- Derived traces default to a dotted line and a distinct color. Same-unit formulas share a range with source PIDs to show offsets, and Graph settings can show or hide source lines; the formula appears in parentheses in graph readouts/legends.
- Graph settings persist manual ranges, line styles/thickness, line/scatter/bar/heatmap views, cursor readouts, and a dashed reference snapshot (up to 180 samples per signal).
- The session browser lists app-local `.lognook` recordings by modified time and sample count. The native file picker opens CSV files and `.lognook` sessions from any folder; direct open validates the session file and schema.
- Review fixes: failed or manual disconnects disarm automatic triggers and clear the pre-trigger ring; an open partial recording blocks reconnect so reset adapter clocks cannot mix into it. Session opening now awaits player activation, Space can insert a marker while the graph slider is focused, derived IDs reject duplicates/base PID collisions, and formula help matches supported operators.
- Verification on this checkout after review: `cargo test --workspace` **86 passed**; `cargo check --workspace` passed; `cargo build -p lognook-desktop --features tauri/custom-protocol` passed; UI tests **52 passed**; `npm run build` passed with **0 Svelte errors/warnings**; `git diff --check` passed. `cargo fmt --all -- --check` could not run because rustfmt is not installed in the available stable toolchain.
- This feature batch was verified by simulation/fixtures and compilation only; no physical vehicle or adapter test was performed. PNG capture covers the graph view rather than the whole desktop window. Automatic recording currently starts from one threshold rule; compound/time/change rules and automatic stop actions remain future work. Formula functions beyond arithmetic are not implemented.

## Live graph motion — 2026-10-03

- Live graphs share an animation-frame clock and advance their viewport between PID samples. Line charts extend the last measured point to the right edge for a continuous display; cursor readouts, acquisition samples, recordings, and replay data remain based on real measurements. The live clock resets on connection clock rollover and stops when live acquisition ends.
- UI verification: **53 tests passed**; Svelte check reported **0 errors / 0 warnings**; Vite production build passed. The smooth animation has not yet been manually checked in the native simulator window.

## Session sharing and live CSV snapshots — 2026-10-03

- Each saved-session row has **Share** (saves the complete session as portable CSV with markers) and **Save As** (copies the native `.lognook` file). Source paths are restricted to canonical recordings directly inside LogNook's recordings folder.
- **Save live CSV** exports the retained samples for currently logged PIDs, sorted by timestamp, even when recording is off. The snapshot uses each PID's existing 180-sample in-memory buffer and does not start or modify a recording.
- Verification: UI tests **54 passed**; Svelte check reported **0 errors / 0 warnings**; Vite production build passed; `cargo test --workspace` **86 passed** (including the new CSV snapshot and session export tests); `cargo check --workspace` and the Tauri custom-protocol build passed. Native save dialogs and the visual button flow have not yet been manually exercised.

## OEM PID catalog and Scion xB one-shot — 2026-10-03

- LogNook now reads the authoritative v0.3 catalog at `PIDs/LogNook_PID_Master_v0_3/data/lognook_pids.sqlite` through a paged Rust API opened with SQLite read-only flags. The new **OEM Research** view searches by signal text, brand, model, service, and `21 01`/`2101`; it displays addressing, decoder, applicability, source revision, and license. Results remain separate from the normal Mode 01 signal picker and acquisition queue.
- The SX research action loads the exact Scion candidate group from the catalog, checks the reviewed OBDb Scion-xB source revision, fixed `21 01`/`7E0 → 7E8` routing, `auto_request=0`, `not_tested` state, and the five fixed decoder channels. It verifies adapter identity and CAN 11/500, then sends only `STPX H:7E0, D:2101, T:250`. It captures positive, negative, timeout, malformed, wrong-responder, and wrong-length results with source SHA, SX identity/firmware, raw reply, latency, formulas, and values. Evidence is appended to `app_data_dir()/oem-validation/scion-xb-mode21.jsonl`, outside the read-only catalog.
- The real database regression check found **37,093** total OEM candidates, **352** Scion Service 21 candidates, and **18** Scion `21 01` channels. All queried candidates remain non-auto-polled. The v0.3 source is still a research lead; a response alone will not mark it vehicle-validated.
- Verification after implementation: `cargo test --workspace` **93 passed, 0 failed**; `cargo check -p lognook-desktop --features tauri/custom-protocol` passed; `cargo build -p lognook-desktop --features tauri/custom-protocol` passed; UI tests **54 passed**; Svelte check **0 errors / 0 warnings**; Vite build passed; `git diff --check` passed. `cargo fmt --all -- --check` remains unavailable because the installed Rust toolchain lacks the `rustfmt` component.
- Not verified: the OEM panel has not been manually operated in a native Tauri window, and no request has been sent to a vehicle. `tauri.conf.json` now maps the catalog as a resource, but `bundle.active` remains false; run the app from this checkout so development path resolution can find the database. No installer containing the database was built.
- Next physical step: from the checkout, run `cd apps\desktop` then `npm run tauri -- dev`. With the **2014 Scion xB 2.4L 2AZ-FE** stationary in Park, parking brake set, ignition on, engine off, and other diagnostic apps closed, open **OEM Research**, select the SX port, filter to Scion xB 2014, and press **Try once** on one enabled source-backed row, starting with the reviewed `21 01` definition. Review the raw reply and decoded value; stop and preserve the result if the adapter times out, the ECU replies negatively, or frames are incomplete. This read is not continuous polling and does not validate other Scion candidates.

## Laptop branch integration — 2026-10-04

- Integrated `codex/grouped-toolbar-themes`, including four appearance themes, high contrast, persisted 80–120% UI scale, compact grouped controls, faster graph refresh while scrubbing, and session opening from any folder. Settings, Browse saved sessions, and CSV opening share the app header; the acquisition toolbar fits one row without horizontal scrolling.
- `feature/csv-session-player` and `fix/mode01-pid60-discovery` had no commits missing from `main`; both were already included.
- Verification: Rust workspace **96 passed**; UI tests **57 passed**; Svelte check **0 errors / 0 warnings**; Vite and Tauri custom-protocol builds passed. The native app launched as `LogNook`; 760 px and 970 px browser layouts had no toolbar overflow, and Settings exposed the 80–120% scale control.

## OEM catalog per-candidate one-shot — 2026-10-04

- Each eligible service 21/22 OEM catalog row has a **Try once** action. It works only with a selected OBDLink SX and an idle workspace; OpenPort 2 is excluded while its connection is unavailable. The Tauri command accepts a candidate ID, re-reads that row from the read-only catalog, checks source SHA/license, identifier width, and standard 11-bit ECU headers, verifies SX identity and CAN 11/500, then sends one exact catalog-derived `STPX` read.
- The result shows the adapter, exact request, latency, responding ECU, raw reply, and any decoded selected candidate value. Positive replies must echo the requested service and PID/DID. Typed outcomes preserve NRC codes, response-pending, temporary unavailability, session/security requirements, no response, malformed response, and wrong ECU distinctly. Candidate and response evidence append to app-data `oem-validation/oem-candidate-tries.jsonl`; the OEM database and validation state remain unchanged.
- Review also rejects non-11-bit routes, avoids panics on malformed externally constructed candidates, and does not silently decode an unknown value format as unsigned.
- Verification: `cargo test --workspace -j 1` **146 passed, 0 failed**; `cargo check --workspace -j 1` passed (two existing dead-code warnings in the J2534 worker); `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` passed; UI tests **63 passed**; `npm run build` passed with **0 Svelte errors/warnings**; `git diff --check` passed. Rust formatting check passed on the new probe files and OEM command module. Workspace-wide `cargo fmt --all -- --check` reports formatting diffs across existing files, so those were not mass-reformatted.
- Not verified: no physical adapter request or native-window interaction was performed. This is an SX-only POC verified with fake serial/catalog fixtures; it has not established that any Scion/Toyota OEM PID is supported by the vehicle.
- Next physical task: with the 2014 Scion xB stationary in Park, parking brake set, ignition on, engine off, and other diagnostic apps closed, run the app from this checkout, select OBDLink SX, open OEM Research, filter to the vehicle, and press **Try once** on one enabled source-backed candidate. Save the displayed result and `oem-candidate-tries.jsonl`; stop if the adapter reports an error or the ECU returns a negative/incomplete response.

## Graph and PID label legibility — 2026-10-04

- The no-samples message is rendered outside the stretched SVG, with its 11 px display size compensated for the persisted webview scale. The Log/Graph checkbox columns are closer together; hovering a truncated PID name shows the complete name.
- The live graph's time span follows the retained samples, up to 18 seconds, so faster sample rates keep filling the chart instead of leaving blank time to the left.
- Verification: Svelte check reported **0 errors / 0 warnings**; Vite production build and Tauri custom-protocol build passed. The updated native app launched as `LogNook`.

## Replay graph window completeness — 2026-10-04

- Session graph rendering now keeps all 360 buckets of first/minimum/maximum/last samples (up to 1,440 points per signal), instead of limiting replay traces to the 180-point live buffer. Auto-ranging and cursor readouts use the complete visible session window too.
- Verification: UI tests **64 passed**; Svelte check **0 errors / 0 warnings**; Vite and Tauri custom-protocol builds passed. A regression test verifies full-window endpoints, auto-range extrema, and early cursor lookup.

## USB hot-plug and OpenPort 2 diagnostics — 2026-10-04

- OBDLink SX ports are enumerated at startup, when SX is selected, on window focus, and every two seconds while SX is selected and disconnected. Refresh keeps a still-connected COM selection; unplugging the selected adapter clears its stale identity. The app no longer needs a restart when the SX is plugged in after launch.
- OpenPort 2 now has a manual provider-list refresh. Its diagnostics say which 32-bit J2534 entries were ignored or lack a DLL. Errors identify the provider-list, identify, J2534 channel setup, PID discovery, or individual PID-read stage. A no-response result includes the PID and elapsed wait; a hung worker timeout names the request and deadline. Identify, Connect, and Refresh remain manual; there is no silent provider/protocol fallback.
- Read-only diagnosis on this development PC found DENSO `DST-010` in the 32-bit J2534 registry and no currently-present `0403:CC4D` OpenPort device. The current worker filters DENSO by provider name; that explains the empty OpenPort list but is not a compatibility verdict. DENSO documents DST-010 as a J2534 device with ISO 15765 support, so it remains a future unverified candidate for explicit manual testing. No DENSO DLL was loaded and no vehicle request was sent. Details are recorded in `docs/hardware/2026-10-02-openport2.md`.
- Verification: `cargo test --workspace -j 1` **151 passed, 0 failed**; UI tests **66 passed**; `npm run build` passed with **0 Svelte errors/warnings**; `cargo check --workspace -j 1` passed with two existing J2534 worker dead-code warnings; `npm run build:j2534-worker` and `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` passed. Provider-list output was also checked through the built x86 worker and reported the ignored DENSO entry.
- The updated native app was built and launched. Not verified: physical SX hot-plug, an active OpenPort device, or ECU communication. No alternate OpenPort provider/protocol path is implemented; retry stays manual on the selected eligible provider until a separate protocol strategy is justified and tested.
- Next check: with the app open, plug in the SX and select it; confirm its COM port appears within a few seconds. For OpenPort, press **Refresh providers**; after a compatible provider is registered, press **Identify**, then **Connect**. If it fails, capture the stage-specific status and raw error before retrying.

## Captured Scion Mode 21 reply — 2026-10-04

- The Scion xB `21 01` one-shot still sends `STPX H:7E0, D:2101, T:250` to request ECU `7E8`. Its ISO-TP decoder accepts the A30 capture's 28-byte PDU (`61 01` plus 26 data bytes) as well as the prior 29-byte PDU, preserves the raw response, and decodes only the five selected candidate channels. Other discovered identifiers remain outside automatic acquisition.
- The 18 catalog channels for `21 01` remain community references, unvalidated and not auto-requested. The capture confirms an ECU reply and repeatable stream, not the byte-field map or formulas. No A30 Bluetooth transport, service 30 actuation, or unknown write was added.
- Verification: `cargo test --workspace -j 1` **152 passed, 0 failed**; UI tests **66 passed**; `npm run build` passed with **0 Svelte errors/warnings**; `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` passed. The capture regression failed against the old 29-byte-only check and passed after the change; the test also rejects an unobserved 30-byte response.
- Not verified: no physical OBDLink SX request has been sent, so the candidate formulas remain unvalidated. The A30 `.cfa` was decoded separately on handle `0x13` / DLCI 12; that validates the captured-frame fixture, not an SX exchange.

## A30 protocol and Scion capture archived — 2026-10-04

- Saved the A30 protocol export and Scion xB session analysis under `docs/hardware/a30/`; the archive README records their source hashes and implementation boundary. The raw `.cfa` remains at `X:\p1` and is not checked into the repository.
- Direct extraction of handle `0x13` / DLCI 12 found 993 host frames, 1,979 dongle frames, and zero XOR mismatches. The Scion vehicle is VIN `JTLZE4FE1EJ049314`, ECU string `AZE151 2AZFE`, 2AZ-FE, with the engine at `7E0 → 7E8`.
- Mode 06 bitmap rows in the source Markdown had two incorrect response bytes and counted continuation markers as TIDs. The capture advertises 11 actual TIDs (`01`, `02`, `21`, `35`, `3D`, `42`, `A1`–`A5`); it read only `35`, `A2`, and `A5`. Their raw values are preserved, but MID meanings and UAS scaling remain unknown. LogNook has no Mode 06 implementation.
- A30 Mode 06 response latency ranged from about 96–532 ms. This is evidence for that adapter only, not an SX/J2534 timeout setting. The A30 archive includes state-changing service 30 and an unknown multi-frame write as historical capture evidence; LogNook must not reproduce them as acquisition commands.

## OEM research panel layout — 2026-10-05

- OEM search filters and the Scion one-shot stay above a single results scroll area. The list expands into the remaining sidebar height, reserves the right-side scrollbar gutter, and constrains candidate cards to one column so search results cannot create a horizontal scrollbar or push under the panel edge.
- Verification: `npm run test:ui` passed (67/67); `npm run build` reported 0 Svelte errors/warnings; `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` passed. The rebuilt app was launched for visual review.

## Transient acquisition recovery and Mode 01 diagnostics — 2026-10-05

- Read errors now carry an explicit transient/fatal disposition. The SX retries only a `>` prompt timeout with no response payload (an optional command echo is ignored) or a completed command with no selected-PID reply. It waits 250 ms, resets the failure streak after a successful cycle, and disconnects after three consecutive transient failures. Malformed or partial replies, serial write failures, ECU negative responses, and decode/range errors stay fatal; OpenPort worker timeouts stay fatal because the isolated worker is terminated.
- Mode 01 `7F` replies now retain ECU, requested PID/service, echoed service, and NRC and display them as a negative response instead of “No response.” The parser covers ISO-TP text, legacy text (including command echo), and binary payloads. Failed reads never produce samples.
- Verification: `cargo test --workspace -j 1 --quiet` passed (156 tests); targeted `rustfmt --check` passed for the six changed Rust files; the custom-protocol desktop build passed and the rebuilt app was launched. No physical adapter timeout or ECU negative response was induced. The workspace-wide `cargo fmt --all -- --check` reports formatting differences in untouched files, so those files were left unchanged.

## Recording query and Tauri responsiveness audit — 2026-10-05

- Finalized `.lognook` files now cache sample count, sample duration, and signal/unit pairs. Replay window/average duration checks use that summary; per-signal playhead lookup uses `(signal_id, elapsed_ns DESC, id DESC)`. Marker duration uses an elapsed-time index. Opening legacy v1 files migrates summary and indexes once when writable; read-only files remain openable by scanning without modifying them. In-progress recordings keep their incomplete summary and are scanned for a current view.
- All Tauri commands that touch application state or perform I/O now run as async handlers, including replay seek/control and graph queries. Full-session CSV export releases the engine mutex before writing. This keeps long database, serial, worker, file, and export operations off the WebView thread.
- Verification: `cargo test --workspace -j 1 --quiet` passed (**158 tests**); `cargo check --workspace -j 1` passed with two existing J2534 worker dead-code warnings; `cargo build -p lognook-desktop --features tauri/custom-protocol -j 1` passed; `git diff --check` passed. Workspace `cargo fmt --all -- --check` still reports existing formatting differences across the repository; those were not mass-formatted.
- No native-window stress run or 200k-row timing benchmark was repeated. The remaining audit items are the 180-sample live CSV snapshot retention limit and the missing disconnected trace end/cause cue.
- Next task: implement and verify a clear disconnect end marker/cause in the graph; then decide whether live CSV should export a larger backend snapshot or continue to mean “save exactly what is currently on screen.”
# Diagnostic signal presets (2026-10-19)

The first diagnostic presets implementation slice is complete: eight immutable
built-ins and custom recipe/picker storage are available through the desktop and
MCP, with a same-session acknowledged Apply path. Offline staged previews remain
visible while disconnected and label support as unknown. OEM candidates remain
inert unless current exact evidence and catalog gates qualify them. No physical
vehicle validation has been performed for presets. Focused verification: core
profile-resume owner tests 5/5; desktop UI tests 250/250; Svelte build 0 errors
and 0 warnings; rebuilt release app opened with the offline preview visible and
successfully staged a second recipe while disconnected.
See `docs/SIGNAL_PRESETS.md` and the task report for known limits.
