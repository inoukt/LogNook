# LogNook

LogNook is a Windows-first desktop application for vehicle measurement, recording and CAN analysis, built with Rust, Tauri 2, Svelte and TypeScript. The current app includes simulated and hardware OBD paths—with self-paced, read-only multi-PID Mode `0x01` (up to 6 PIDs per CAN request with automatic single-PID fallback) and batched UDS Mode `0x22` OEM polling across OpenPort 2.0, Candlelight GS-USB, OBDLink SX, ELM327, and Xtool A30—`.lognook` recording/replay, CSV and FORScan log interchange, multi-signal live graphs, derived signals, a paged OEM research catalog, local Vehicle/ECU profiles with explicit signal-selection Resume previews, offline VIN decoding and provenance-aware diagnostic history, and a CAN Workbench for traffic capture, event analysis, field decoding, scans, manual sends and one-pass replay of a selected ID from a live or bounded saved capture. Generic OBD acquisition and supported diagnostic reads are read-oriented; CAN Workbench transmission is explicit, local and evidence-recorded. Adapter and vehicle support varies, so check [current project status](PROJECT_STATUS.md) and the relevant hardware report before relying on a result.

Current build label: **MultiAdaptCan-v1** (`0.1.0-beta.1`).

[VIN vehicle projects](docs/VEHICLE_PROJECTS.md) save a vehicle's signal and graph
workspace locally and offer **Load last state** or **Start fresh** when its VIN
is recognized again. Projects reuse vehicle-profile storage; loading never
starts recording, OEM tests or CAN transmission.

The **OEM** catalog offers an opt-in **Auto-try visible rows once per connection**
checkbox and **Try all filtered** action with colored outcomes and values-first
ordering. UI and MCP share the same serialized research queue across supported
OBD adapters. A returned value remains research evidence, not verified vehicle
compatibility. See the [discovery guide](docs/DISCOVERY_DIAGNOSTICS.md).

The graph panel supports the usual **Time series** view and an optional **X/Y scatter** view for comparing selected signals. Scatter uses timestamp-aligned, already acquired samples and color grades by sample age or a selected signal; Time series remains the default. The graph type and signal choices are saved locally.

Saved sessions support Rename, Delete (with confirmation), Open folder, Save As and Share. Share can upload a native session to [Catbox](https://catbox.moe/) for a short public link with no scheduled expiry, or save CSV locally. Anonymous uploads cannot be deleted through LogNook; service retention is not guaranteed.

**Record** starts with new samples. **Rec From Connect** includes up to 100,000 decoded samples retained in memory from the current connection, then records subsequent live samples. Its persistent marker reports evicted history. It cannot recover unselected PIDs, earlier connections, raw CAN frames, or data lost at shutdown; use CAN Capture for raw bus traffic.

This checkout currently has no repository-wide `LICENSE` file. GitHub's [licensing guidance](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/licensing-a-repository) explains that a public repository without a license remains subject to default copyright rules. The owner wants free redistribution and modification while preventing paid resale; that policy is source-available, not legally open source under the standard definition. See the [licensing policy proposal](docs/licensing-policy-proposal.md). The OEM PID database has separate source and licensing requirements documented in [its project guide](PIDs/LogNook_PID_Master_v0_3/docs/03_SOURCES_LICENSING.md).

## MEDG981 tuning signals

For a direct connection, select **OpenPort 2**, choose the J2534 provider, select
**MEDG9.8.1 tuning**, then use **Identify** and **Connect**. Close any other
application using OpenPort first. LogNook opens the extended diagnostic session,
verifies strategy `BA8A-14C204-KE`, opens a secondary raw CAN channel (`0x6A0..0x6A7`),
and uses the fastest available transport:

- **Default (read-only, zero `0x3D` writes)**: Native Ford **`0x2C + 0x2A`**
  periodic raw CAN streaming (`0x6A0/0x6A1`, 15 periodic DIDs strictly
  `<= 0x0080A457` using 10-byte single-segment `0x2C 02` calls, live-verified
  ~14–15 Hz on car) with interleaved measured MAP (`01 0B`) and barometric
  reference (`01 33`).
- **Opt-in `CAN5 50Hz` checkbox** (`can5: true`, `LiveBase v2` builds only):
  checks `BLD1` (`0x0080BE60`), unlocks App `0x27 03/04`, arms the RAM stream
  control word (`0x0080BE70 = "CAN5"`, 3.0 s auto-expiring TTL refreshed every
  1.25 s), verifies a complete 5-frame burst (`0x6A0..0x6A4`), deduplicates on
  `seq`, and zeroes `0x0080BE70` cleanly on disconnect or fallback.
- **Direct polling fallback**: if raw CAN or periodic DIDs are unavailable,
  polls MAP/Baro, live global knock (`0x008070A8`), and delivered cylinder 1
  ignition (`0x008071E4`) directly without permanent timeout lockout.

Both direct streaming and full laptop-kit CSV following expose **18 MEDG9.8.1
tuning channels** (measured manifold boost, global knock correction, cylinder 1
delivered ignition, RPM, VSS, pedal, WGDC, actual/WOT lambda, actual/desired DI
rail pressure, desired intake VCT, ECT, post-IC manifold ACT, desired TIP boost,
torque reduction reason, active cylinder fuel cut, and gear P/N status). All 18
channels are logged automatically; the 3 core tuning graphs open by default and
any of the other 15 can be graphed from the signal list. Use **Record** or
**Rec From Connect** to save them in a `.lognook` session. Build the 32-bit
J2534 worker before testing a source checkout.

To use the laptop-kit logger's capture, start that logger, select **MEDG fast log**
in LogNook, choose **Follow live CSV**, and open the CSV shown by the running
logger. The kit owns OpenPort while LogNook follows the file.

Use the logger that emits `map_sample_s`, `knock_sample_s`, and
`ignition_sample_s` for live following. These are independent observation times.
A value repeated in a later CSV row does not add another sample. Boost comes
from measured MAP with barometric correction. Displayed sample rates depend on
fresh measurements from the logger and vehicle. Archived CSV files can still be
opened using the ordinary session import workflow.

## Build and run

The optional owner-supplied [Subaru OEM catalog](docs/SUBARU_CATALOG.md) is searchable
under OEM and through MCP. It uses a normalized extension of the existing SQLite
catalog; explicit CAN Workbench preparation is separate from validated ordinary
logging. Source datasets are local research inputs with their own provenance and
distribution status.

Requires Rust, Node.js/npm, and the Windows MSVC build tools.

```powershell
cargo test --workspace
cargo check --workspace
cd apps/desktop
npm ci
npm run test:ui
npm run build
npm run tauri -- dev
```

For a packaged-protocol desktop build, run `cargo build -p lognook-desktop --features tauri/custom-protocol` from the repository root.

## Project documents

- [Current project status and next hardware validation](PROJECT_STATUS.md)
- [Contributor setup and development workflow](CONTRIBUTING.md)
- [Documentation map and maintenance guidance](docs/README.md)
- [Agent Access and MCP setup, tools, and feature-parity rules](docs/AGENT_ACCESS.md)
- [Engineering blueprint and architecture](LogNook_Blueprint/README.md)
- [Hardware protocol decisions](LogNook_Blueprint/03_HARDWARE_PROTOCOLS.md)
- [Validation roadmap](LogNook_Blueprint/05_VALIDATION_ROADMAP.md)
- [Future feature ideas](Addons%20for%20later.txt)
- [SX/Ford bench report](docs/hardware/2026-10-02-sx-ford.md)
- [A30 protocol and Scion xB capture research](docs/hardware/a30/README.md)
- [External-agent tasks and completed reports](Work%20to%20do%20by%20Ext%20Agent/README.md)

The repository has been verified with the simulator and captured hardware fixtures. The current grouped SX path has physical Ford bench evidence; longer application stability and cross-vehicle validation remain open. See `PROJECT_STATUS.md` before treating a feature as physically validated.
