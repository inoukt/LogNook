<script lang="ts">
  import { onMount, tick } from "svelte";
  import { invoke, isTauri } from "@tauri-apps/api/core";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { LiveCsvBuffer, liveCsvSamples } from "./liveCsv";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import DerivedSignalsPanel from "./DerivedSignalsPanel.svelte";
  import PlaybackPanel from "./PlaybackPanel.svelte";
  import SessionBrowser from "./SessionBrowser.svelte";
  import SessionShare from "./SessionShare.svelte";
  import { openAndActivateRecording } from "./sessionBrowser";
  import { adapterLabel, connectionControlState, type AdapterKind, type OpenPortMode } from "./connectionControls";
  import AutomaticTriggerPanel from "./AutomaticTriggerPanel.svelte";
  import SettingsPanel from "./SettingsPanel.svelte";
  import DiagnosticsPanel from "./DiagnosticsPanel.svelte";
  import { mergeDiagnostics, supportBundleArgs } from "./diagnostics";
  import SignalGraphs from "./SignalGraphs.svelte";
  import OemCatalogPanel from "./OemCatalogPanel.svelte";
  import { prepareSubaruWorkbench, type SubaruWorkbenchCandidate, type SubaruWorkbenchSelection } from "./subaruWorkbench";
import type { SubaruCatalogRow } from "./subaruCatalog";
  import ResearchRunResults from "./ResearchRunResults.svelte";
  import CanTrafficPanel from "./CanTrafficPanel.svelte";
  import CanWorkbenchPanel from "./CanWorkbenchPanel.svelte";
  import CanHelp from "./CanHelp.svelte";
  import VehicleDiagnosticsPanel from "./VehicleDiagnosticsPanel.svelte";
  import VehicleProfilePanel from "./VehicleProfilePanel.svelte";
  import PresetPicker from "./PresetPicker.svelte";
  import VehicleProjectPrompt from "./VehicleProjectPrompt.svelte";
  import { vehicleProjects, normalizeVehicleProjectWorkspace, type VehicleProject, type VehicleProjectStatus, type VehicleProjectsResult, type VehicleProjectUpdatedEvent } from "./vehicleProjects";
  import VehicleHistoryPanel from "./VehicleHistoryPanel.svelte";
  import {
    listVehicleProfiles, saveVehicleProfile, recognizeVehicle, prepareProfileResume,
    applyProfileResume, discardProfileResume, vehicleProfilesStatus,
    type VehicleProfile, type VehicleProfileStatus, type ProfileResumePreview,
    type ProfileResumeApplyResult, type ProfileSelectionSnapshot,
  } from "./vehicleProfiles";
  import type { SavedCanReplayPreviewView } from "./savedCanReplay";
  import {
    appendCanFrames, appendCanTrafficSummary, canIdReplayEnabled, canSignalIdsNeedingReset, canSignalOption,
    canTransmitEnabled, createCanWorkbenchCommands, mergeCanIdReplayStatus,
    adjustCanMonitorHeight, restoreCanSignalDefinitions,
    clearCanSessionSamples as withoutCanSamples, emptyCanSessionEvents,
  } from "./canWorkbench";
  import type { CanTrafficSummary } from "./canWorkbench";
  import { MAX_GRAPH_SAMPLES, SESSION_GRAPH_BUCKETS } from "./graphPreferences";
  import { appendLiveGraphSample } from "./liveGraphHistory";
  import { reconcileSxPorts } from "./adapterDiscovery";
  import {
    defaultAutomaticTriggerConfig, disarmedAutomaticTriggerStatus, normalizeAutomaticTriggerConfig,
    restoreAutomaticTriggerConfig, type AutomaticTriggerConfig, type AutomaticTriggerStatus,
  } from "./automaticTrigger";
  import {
    derivedSignalOptions, formulaSignalIds, graphScaleSignalIds, restoreDerivedSignalDefinitions,
    type DerivedSignalDefinition, type DerivedSignalSource,
  } from "./derivedSignals";
  import type { ShortcutAction } from "./shortcuts";
  import type {
    A30GraphValue, AgentAccessStatus, AgentSignalSelection, BluetoothSppDevice, CanFrame, CanIdReplayStatus, CanLiveEventSnapshot, CanScanResult, CanSignalDefinition, CanTransportError,
    CanDeviceCandidate, CanDeviceSelection, CanTriggerCaptureResult, CanTxStatus,
    CanWorkbenchStatus, ChartTrace, DiagnosticRecord, ConnectionCapabilities, DeviceDescriptor, EngineEvent, Marker, PlaybackState,
    J2534Provider, J2534ProviderDiscovery, OemCandidateTrySpec, OemPollingStatus, RecordingInfo, ResearchRunViewState,
    Sample, SignalDefinition,
  } from "./types";
  import {
    averageInWindow, clampSeekPosition, filterSignals, followPlayhead, graphRefreshIntervalMs, orderMarkersForTimeline,
    panTimeWindow, rememberWorkbenchGraphSignalId, restoreResearchSignalOptions, restoreWorkbenchGraphSignalIds,
    restoreWorkspacePreferences, sampleTimeRange, scrubTimeWindow, setGraphSignal,
    setLogSignal, signalColor, swapPositions, upsertResearchSignalOption, zoomTimeWindow, type SignalOption, type TimeWindow,
    type WorkspacePreferences, type WorkspaceTheme,
  } from "./workspace";

  const defaultWorkspacePreferences: WorkspacePreferences = {
    logSignalIds: ["engine_rpm", "coolant_temp", "intake_temp"],
    graphSignalIds: ["engine_rpm", "coolant_temp", "intake_temp"],
    graphMode: "overlay",
    signalPickerVisible: true,
    statusHeight: 42,
    theme: "midnight",
    highContrast: false,
    uiScale: 100,
  };
  const workspacePreferencesKey = "lognook.workspace-preferences";
  const researchSignalOptionsKey = "lognook.research-signal-options";
  const workbenchGraphSignalIdsKey = "lognook.workbench-graph-signal-ids";
  const canSignalDefinitionsKey = "lognook.can-signal-definitions";
  const automaticTriggerPreferencesKey = "lognook.automatic-trigger";
  const liveCsvBuffer = new LiveCsvBuffer();
  const canWorkbenchCommands = createCanWorkbenchCommands(invoke);

  let signalCatalog: SignalDefinition[] = [];
  let derivedSignalDefinitions: DerivedSignalDefinition[] = [];
  let sxPorts: string[] = [];
  let selectedSxPort = "";
  let sxIdentity: DeviceDescriptor | undefined;
  let bluetoothDevices: BluetoothSppDevice[] = [];
  let selectedBluetoothAddress = "";
  let bluetoothIdentity: DeviceDescriptor | undefined;
  let bluetoothDiscoveryError = "";
  let refreshingBluetoothDevices = false;
  let openPortProviders: J2534Provider[] = [];
  let openPortProviderDiagnostics: string[] = [];
  let selectedOpenPortProvider = "";
  let openPortMode: OpenPortMode = "obd_can";
  let openPortMedgCan5 = false;
  let openPortIdentity: DeviceDescriptor | undefined;
  let canObdAdapters: CanDeviceCandidate[] = [];
  let selectedCanObdDeviceId = "";
  let canObdInterfaceNumber = 0;
  let canObdChannel = 0;
  let canObdIdentity: { selectionKey: string; device: DeviceDescriptor } | undefined;
  let canObdConnecting = false;
  let canObdCancelRequested = false;
  let canObdDiscoveryError = "";
  const medgRecordingNames: Record<string, string> = {
    medg_map_boost_psi: "Measured manifold boost",
    medg_global_knock_correction: "Global knock correction",
    medg_cylinder_1_ignition: "Cylinder 1 delivered ignition",
    medg_rpm: "Engine RPM",
    medg_vss_mph: "Vehicle speed",
    medg_pedal: "Accelerator pedal",
    medg_wgdc: "Wastegate duty cycle",
    medg_lambda_act: "Actual wideband lambda",
    medg_lambda_wot: "Commanded WOT lambda",
    medg_rail_act_psi: "Actual DI rail pressure",
    medg_rail_des_psi: "Desired DI rail pressure",
    medg_vct_des_deg: "Desired intake VCT",
    medg_ect_f: "Coolant temperature (ECT)",
    medg_act_f: "Manifold air charge temp (ACT)",
    medg_tip_des_boost_psi: "Desired TIP boost",
    medg_tr_reason: "Torque reduction reason",
    medg_cyl_cut: "Active cylinder fuel cut",
    medg_gear_pn: "Gear status (P/N vs Gear)",
  };
  const medgDefaultGraphIds = [
    "medg_map_boost_psi",
    "medg_global_knock_correction",
    "medg_cylinder_1_ignition",
  ];
  let preMedgSelection: { log: string[]; graph: string[] } | null = null;
  let selectedAdapter: AdapterKind = "simulator";
  let activeAdapterDescriptor: DeviceDescriptor | null = null;
  let activeConnectionCapabilities: ConnectionCapabilities | null = null;
  let logSignalIds = [...defaultWorkspacePreferences.logSignalIds];
  let graphSignalIds = [...logSignalIds];
  let latest: Record<string, Sample> = {};
  let series: Record<string, Sample[]> = {};
  let liveCsvBufferVersion = 0;
  let pendingLiveSamples: Sample[] = [];
  let liveSampleFlushFrame: number | undefined;
  let sessionSeries: Record<string, Sample[]> = {};
  let sessionAverages: Record<string, number> = {};
  let signalColors: Record<string, string> = {};
  let session: RecordingInfo | null = null;
  let liveGraphSignalIds: string[] | null = null;
  let playback: PlaybackState = { session_id: 0, position_ns: 0, duration_ns: 0, speed: 1, playing: false };
  let timeWindow: TimeWindow = { startNs: 0, endNs: 0 };
  let obdConnected = false;
  let canConnected = false;
  let connected = false;
  let recording = false;
  let automaticRecording = false;
  let automaticTriggerConfig: AutomaticTriggerConfig = { ...defaultAutomaticTriggerConfig };
  let automaticTriggerStatus: AutomaticTriggerStatus = { ...disarmedAutomaticTriggerStatus };
  let automaticTriggerPreferencesReady = false;
  let derivedSignalPreferencesReady = false;
  let replaying = false;
  let busy = false;
  let status = "Disconnected";
  let recordingPath = "";
  let exportPath = "";
  let markerNote = "";
  let error = "";
  let signalSearch = "";
  let signalSearchInput: HTMLInputElement | undefined;
  let derivedSignalDialog: HTMLDialogElement | undefined;
  let derivedSignalSource: DerivedSignalSource | null = null;
  let signalPickerVisible = true;
  let pidPickerView: "signals" | "oem" | "can" = "signals";
  let subaruWorkbenchSelection: SubaruWorkbenchSelection | null = null;
  let subaruSelectionToken = 0;

  function selectSubaruRequest(row: SubaruWorkbenchCandidate) {
    if (busy || replaying || session !== null || canScanRunning || canIdReplayActive || researchRunView.running) return;
    const prepared = prepareSubaruWorkbench(row, ++subaruSelectionToken);
    if (!prepared) { showError(row.manual_read_reason || "This entry needs protocol/request mapping review before a CAN test."); return; }
    subaruWorkbenchSelection = prepared;
    pidPickerView = "can";
  }
  let subaruLoggingBusy = false;
  let subaruLoggingRequest = 0;

  function addSubaruSignal(row: SubaruCatalogRow) {
    const id = `subaru:${row.id}`;
    const name = row.name.trim() || `${row.request_service} ${row.request_identifier}`;
    const readSource = row.protocol === "SSM-KWP"
      ? `SSM memory ${row.source_did || row.request_identifier}`
      : `Service ${row.request_service} ${row.request_identifier}`;
    const rawCode = row.protocol === "SSM-KWP" && !row.decoder_supported;
    researchSignalOptions = upsertResearchSignalOption(researchSignalOptions, {
      id,
      name,
      unit: rawCode ? "code" : row.unit || "code",
      description: `Subaru OEM catalog · ${readSource}${rawCode ? " · raw code (source conversion not supported)" : ""} · ${row.request_header} → ${row.response_header} · ${row.ecu_name} · ${row.source_id} ${row.source_revision} · catalog SHA-256 ${row.catalog_sha256} · not vehicle verified`,
      formula: rawCode ? `raw SSM code at ${row.source_did}` : row.protocol === "SSM-KWP" ? `SSM-KWP memory ${row.source_did}` : row.request_hint,
      research: true,
    });
    workbenchGraphSignalIds = rememberWorkbenchGraphSignalId(workbenchGraphSignalIds, id);
    signalSearch = name;
    pidPickerView = "signals";
    status = `Added ${name} to Live signals · select Log to start read-only polling`;
  }
  let canWorkbenchStatus: CanWorkbenchStatus | null = null;
  let canIdReplayStatus: CanIdReplayStatus | null = null;
  let canIdReplayStartPending = false;
  let canIdReplayStopPending = false;
  let canIdReplayError = "";
  let canIdReplayHistorySpanNs = 0;
  let activeCanIdReplayId: number | null = null;
  let canIdReplayGeneration = 0;
  let pendingCanIdReplayEvents: CanIdReplayStatus[] = [];
  let canSignalDefinitions: CanSignalDefinition[] = [];
  let canFrames: CanFrame[] = [];
  let canTrafficSummary: CanTrafficSummary[] = [];
  let canLiveEventAnalysis: CanLiveEventSnapshot | null = null;
  let canScanResults: CanScanResult[] = [];
  let canTxStatuses: CanTxStatus[] = [];
  let canTransportErrors: CanTransportError[] = [];
  let canTriggerCapture: CanTriggerCaptureResult | null = null;
  let canScanRunning = false;
  let canCaptureOpen = false;
  let canCapturePath = "";
  let queuedCanFrames: CanFrame[] = [];
  let queuedCanTrafficSummary: CanTrafficSummary[] | null = null;
  let canFrameFlushScheduled = false;
  let theme: WorkspaceTheme = defaultWorkspacePreferences.theme;
  let highContrast = defaultWorkspacePreferences.highContrast;
  let uiScale = defaultWorkspacePreferences.uiScale;
  let sessionBrowserOpen = false;
  let wheelScrubbing = false;
  let workspacePreferencesReady = false;
  let statusHeight = 42;
  let statusResize: { y: number; height: number } | null = null;
  let measurementsElement: HTMLElement | undefined;
  let canMonitorHeight = 240;
  let canSplitResize: { y: number; height: number; availableHeight: number } | null = null;
  let graphMode: "overlay" | "separate" = "overlay";
  let unlisten: UnlistenFn | undefined;
  let agentSelectionUnlisten: UnlistenFn | undefined;
  let diagnosticsUnlisten: UnlistenFn | undefined;
  let diagnosticsOpen = false;
  let vehicleDiagnosticsOpen = false;
  let vehicleProfilesOpen = false;
  let presetsOpen = false;
  let vehicleHistoryOpen = false;
  let vehicleProfilesDialog: HTMLDialogElement | undefined;
  let presetsDialog: HTMLDialogElement | undefined;
  let vehicleProfileMode = false;
  let vehicleProfileBusy = false;
  let vehicleProfileError = "";
  let savedVehicleProfiles: VehicleProfile[] = [];
  let activeVehicleProject: VehicleProject | null = null;
  let vehicleProjectStatus: VehicleProjectStatus | null = null;
  let vehicleProjectPromptOpen = false;
  let vehicleProjectBusy = false;
  let vehicleProjectError = "";
  let vehicleProjectSaveTimer: number | undefined;
  let vehicleProjectSaveInFlight: Promise<void> | null = null;
  let lastVehicleProjectSaveSignature = "";
  let vehicleProjectManualMode = false;
  let unavailableProjectSignalIds = new Set<string>();
  let vehicleCatalogFilters: Record<string, unknown> = {};
  let vehicleCurrentPresetId: string | null = null;
  let vehicleWorkspaceRestoreToken = 0;
  let vehicleProfileStatus: VehicleProfileStatus | null = null;
  let vehicleProfilePreview: ProfileResumePreview | null = null;
  let vehicleProfileSelectionUnlisten: UnlistenFn | undefined;
  let vehicleProjectUnlisten: UnlistenFn | undefined;
  let lastAppliedProfilePreviewId: string | null = null;
  let vehicleProfileCatalogVehicles: { vehicle_id: string; brand: string; model: string; model_year: number | null; engine: string }[] = [];
  let diagnosticRecords: DiagnosticRecord[] = [];
  let diagnosticsListenerError = "";
  let agentAccessStatus: AgentAccessStatus = { configured: false, unlocked: false, host_connected: false, expires_at_unix_ms: null, active_operation: null, trace_gaps: 0 };
  let agentSetupJson = "";

  function chooseDiagnosticsRecording() {
    return invoke<string | null>("choose_diagnostics_recording");
  }

  function exportSupportBundle(recordingPath: string | null) {
    return invoke<string | null>("export_support_bundle", supportBundleArgs(recordingPath));
  }

  async function configureAgentPin(pin: string) {
    agentAccessStatus = await invoke<AgentAccessStatus>("configure_agent_pin", { pin });
  }

  async function unlockAgentAccess(pin: string) {
    agentAccessStatus = await invoke<AgentAccessStatus>("unlock_agent_access", { pin });
  }

  async function lockAgentAccess() {
    agentAccessStatus = await invoke<AgentAccessStatus>("lock_agent_access");
  }
  let sxPortRefreshTimer: number | undefined;
  let refreshingSxPorts = false;
  let sxDiscoveryError = "";
  let researchSignalOptions: SignalOption[] = [];
  let workbenchGraphSignalIds: string[] = [];
  let researchRunView: ResearchRunViewState = {
    rows: [], running: false, currentItem: "", completedCount: 0, totalCount: 0, report: null,
  };
  let reportExporting = false;
  let researchReportExportPath = "";
  $: bluetoothIdentityMatches = Boolean(bluetoothIdentity?.path === selectedBluetoothAddress
    && (selectedAdapter === "elm327"
      ? bluetoothIdentity?.hardware_family.includes("ELM327")
      : selectedAdapter === "a30" && bluetoothIdentity?.hardware_family.includes("A30")));
  $: canObdSelectionKey = `${selectedCanObdDeviceId}:${canObdInterfaceNumber}:${canObdChannel}`;
  $: canObdIdentityMatches = canObdIdentity?.selectionKey === canObdSelectionKey;
  let graphRequest = 0;
  let readoutRequest = 0;
  let graphRefreshTimer: number | undefined;
  let pendingGraphRefresh: { info: RecordingInfo; signalIds: string[]; range: TimeWindow } | undefined;
  let lastGraphRefreshAt = 0;
  let scrubPending: number | null = null;
  let scrubInFlight: number | null = null;
  let availableSignals: SignalOption[] = [];
  let visibleLiveSignalIds: string[] = [];
  $: connected = obdConnected || canConnected;
  $: canIdReplayActive = canIdReplayStartPending || canIdReplayStatus?.state === "running";
  $: canIdReplayStartEnabled = canIdReplayEnabled(
    canWorkbenchStatus,
    canCaptureOpen,
    busy || replaying || researchRunView.running || session !== null || canIdReplayStartPending || canIdReplayStopPending,
    canScanRunning,
    canIdReplayActive,
  );
  $: medgDirectMode = selectedAdapter === "openport2" && openPortMode === "medg981";
  $: medgMode = medgDirectMode || selectedAdapter === "medg_tuning_log";
  $: connectionControls = connectionControlState(selectedAdapter, {
    busy: busy || researchRunView.running,
    recording,
    replaying,
    hasSignals: logSignalIds.length > 0 && requestedAdapterSignals().length > 0,
    profileStandby: (selectedAdapter !== "simulator" && selectedAdapter !== "candlelight_obd" && !medgMode && !(selectedAdapter === "openport2" && openPortMode === "subaru_ssm")) || (selectedAdapter === "simulator" && vehicleProfileMode),
    sxPort: selectedSxPort,
    sxIdentityMatches: sxIdentity?.path === selectedSxPort,
    openPortProvider: selectedOpenPortProvider,
    openPortIdentityMatches: openPortIdentity?.stable_id === selectedOpenPortProvider,
    openPortMode,
    bluetoothAddress: selectedBluetoothAddress,
    bluetoothIdentityMatches,
    canObdDevice: selectedCanObdDeviceId,
    canObdIdentityMatches,
  });

  $: derivedOptions = derivedSignalOptions(derivedSignalDefinitions);
  $: canSignalOptions = canSignalDefinitions.map(canSignalOption);
  $: canCorrelationSamples = Object.values(series)
    .flat()
    .filter((sample) => !sample.source_id.startsWith("can:"))
    .slice(-1024);
  $: availableSignals = session
    ? session.signals.map((recorded): SignalOption => {
        const known = signalCatalog.find((signal) => signal.id === recorded.id)
          ?? derivedOptions.find((signal) => signal.id === recorded.id);
        return known ?? {
          id: recorded.id,
          name: medgRecordingNames[recorded.id] ?? recorded.id,
          unit: recorded.unit,
          description: "Recorded signal",
        };
      })
    : medgMode
      ? activeConnectionCapabilities?.supported_signals ?? []
      : [...signalCatalog, ...derivedOptions, ...researchSignalOptions, ...canSignalOptions];
  $: visibleSignals = graphSignalIds.flatMap((id) => {
    const signal = availableSignals.find((candidate) => candidate.id === id);
    return signal ? [signal] : [];
  });
  $: visibleLiveSignalIds = visibleSignals
    .filter((signal) => (series[signal.id]?.length ?? 0) > 0)
    .map(({ id }) => id);
  $: graphWindowSignalIds = [...new Set([
    ...graphSignalIds,
    ...visibleSignals.flatMap((signal) => formulaSignalIds(signal.formula, signalCatalog)),
  ])];
  $: filteredSignals = filterSignals(availableSignals, signalSearch);
  $: hasLiveCsvSamples = liveCsvBufferVersion >= 0 && liveCsvBuffer.hasSignals(visibleLiveSignalIds);
  $: automaticTriggerSignals = session ? [] : availableSignals.filter((signal) => logSignalIds.includes(signal.id));
  $: currentDerivedValues = Object.fromEntries(derivedSignalDefinitions.map((definition) => [
    definition.id,
    latest[definition.id]?.value,
  ]));
  $: if (!automaticTriggerStatus.armed && automaticTriggerSignals.length
    && !automaticTriggerSignals.some((signal) => signal.id === automaticTriggerConfig.signal_id)) {
    updateAutomaticTriggerConfig(automaticTriggerConfig);
  }
  $: liveGraphRange = sampleTimeRange(visibleSignals.flatMap((signal) => (series[signal.id] ?? []).slice(-MAX_GRAPH_SAMPLES)));
  $: signalAverages = session
    ? sessionAverages
    : Object.fromEntries(availableSignals.map((signal) => [
        signal.id,
        averageInWindow((series[signal.id] ?? []).slice(-MAX_GRAPH_SAMPLES), liveGraphRange),
      ]));
  $: markers = orderMarkersForTimeline(session?.markers ?? []);
  $: traces = visibleSignals.map((signal): ChartTrace => {
    const sourceSignalIds = formulaSignalIds(signal.formula, signalCatalog);
    const scaleSignalIds = graphScaleSignalIds(signal.id, visibleSignals, availableSignals);
    const samplesBySignal = session ? sessionSeries : series;
    return {
      signalId: signal.id,
      name: signal.name,
      pid: signal.pid,
      unit: signal.unit,
      color: signalColorFor(signal),
      formula: signal.formula,
      sourceSignalIds,
      scaleSamples: scaleSignalIds.filter((id) => id !== signal.id).flatMap((id) => samplesBySignal[id] ?? []),
      samples: samplesBySignal[signal.id] ?? [],
      current: latest[signal.id],
      sampleRate: sampleRate(signal.id),
    };
  });
  $: if (session) scheduleGraphWindow(session, graphWindowSignalIds, timeWindow);
  $: if (workspacePreferencesReady) {
    try {
      localStorage.setItem(workspacePreferencesKey, JSON.stringify({
        ...defaultWorkspacePreferences,
        logSignalIds: preMedgSelection?.log ?? logSignalIds,
        graphSignalIds: preMedgSelection?.graph ?? liveGraphSignalIds ?? graphSignalIds,
        graphMode,
        signalPickerVisible,
        statusHeight,
        theme,
        highContrast,
        uiScale,
      }));
      localStorage.setItem(researchSignalOptionsKey, JSON.stringify(researchSignalOptions));
      localStorage.setItem(workbenchGraphSignalIdsKey, JSON.stringify(workbenchGraphSignalIds));
      localStorage.setItem(canSignalDefinitionsKey, JSON.stringify(canSignalDefinitions));
    } catch { /* Preferences are optional. */ }
  }
  $: if (workspacePreferencesReady && isTauri()) {
    invoke("agent_sync_signal_selection", { logSignalIds, graphSignalIds }).catch(() => {});
  }
  $: if (workspacePreferencesReady && activeVehicleProject && vehicleProjectStatus?.state === "ready" && !vehicleProjectPromptOpen && !vehicleProjectManualMode && obdConnected) {
    logSignalIds; graphSignalIds; derivedSignalDefinitions; canSignalDefinitions; signalColors;
    vehicleCatalogFilters; vehicleCurrentPresetId; graphMode; signalPickerVisible; statusHeight;
    queueVehicleProjectSave();
  }
  $: if (workspacePreferencesReady) {
    try { localStorage.setItem("lognook.vehicle-profile-mode.v1", JSON.stringify(vehicleProfileMode)); }
    catch { /* Optional UI preference; backend profiles remain authoritative. */ }
  }
  $: if (vehicleProfilesDialog) {
    if (vehicleProfilesOpen && !vehicleProfilesDialog.open) vehicleProfilesDialog.showModal();
    else if (!vehicleProfilesOpen && vehicleProfilesDialog.open) vehicleProfilesDialog.close();
  }
  $: if (presetsDialog) {
    if (presetsOpen && !presetsDialog.open) presetsDialog.showModal();
    else if (!presetsOpen && presetsDialog.open) presetsDialog.close();
  }
  $: if (workspacePreferencesReady && isTauri()) {
    getCurrentWebview().setZoom(uiScale / 100).catch(showError);
  }
  $: if (automaticTriggerPreferencesReady) {
    try { localStorage.setItem(automaticTriggerPreferencesKey, JSON.stringify(automaticTriggerConfig)); }
    catch { /* Preferences are optional. */ }
  }
  $: if (derivedSignalPreferencesReady) {
    try { localStorage.setItem("lognook.derived-signals", JSON.stringify(derivedSignalDefinitions)); }
    catch { /* Preferences are optional. */ }
  }

  onMount(() => {
    let disposed = false;
    let agentStatusTimer: number | undefined;
    const graphPreferencesChanged = () => queueVehicleProjectSave();
    window.addEventListener("lognook-graph-preferences-changed", graphPreferencesChanged);
    const refreshAgentAccess = () => {
      if (isTauri()) void invoke<AgentAccessStatus>("agent_access_status").then((value) => agentAccessStatus = value).catch(() => {});
    };
    let savedWorkspacePreferences: string | null = null;
    let savedResearchSignalOptions: string | null = null;
    let savedWorkbenchGraphSignalIds: string | null = null;
    let savedCanSignalDefinitions: string | null = null;
    let savedAutomaticTrigger: string | null = null;
    let savedDerivedSignals: string | null = null;
    try {
      savedWorkspacePreferences = localStorage.getItem(workspacePreferencesKey);
      savedResearchSignalOptions = localStorage.getItem(researchSignalOptionsKey);
      savedWorkbenchGraphSignalIds = localStorage.getItem(workbenchGraphSignalIdsKey);
      savedCanSignalDefinitions = localStorage.getItem(canSignalDefinitionsKey);
      savedAutomaticTrigger = localStorage.getItem(automaticTriggerPreferencesKey);
      savedDerivedSignals = localStorage.getItem("lognook.derived-signals");
    } catch { /* Preferences are optional. */ }
    canSignalDefinitions = restoreCanSignalDefinitions(savedCanSignalDefinitions);
    try {
      const colors = JSON.parse(localStorage.getItem("lognook.signal-colors") ?? "{}");
      if (colors && typeof colors === "object" && !Array.isArray(colors)) signalColors = colors;
    } catch { /* Ignore unavailable or malformed local preferences. */ }
    listen<EngineEvent>("lognook-event", ({ payload }) => handleEvent(payload))
      .then((stop) => disposed ? stop() : unlisten = stop)
      .catch(showError);
    if (isTauri()) {
      try { vehicleProfileMode = localStorage.getItem("lognook.vehicle-profile-mode.v1") === "true"; } catch { /* Optional preference. */ }
      void refreshVehicleProfileView();
      listen<ProfileResumeApplyResult>("vehicle-profile-resumed", ({ payload }) => {
        void installResumedVehicleProfile(payload).catch((reason) => vehicleProfileError = String(reason));
      }).then((stop) => disposed ? stop() : vehicleProfileSelectionUnlisten = stop).catch(showError);
      listen<VehicleProjectUpdatedEvent>("vehicle-project-updated", ({ payload }) => {
        void applyVehicleProjectUpdate(payload).catch((reason) => vehicleProjectError = String(reason));
      }).then((stop) => disposed ? stop() : vehicleProjectUnlisten = stop).catch(showError);
      listen<AgentSignalSelection>("agent-signal-selection", ({ payload }) => {
        logSignalIds = payload.log_signal_ids;
        graphSignalIds = payload.graph_signal_ids;
      })
        .then((stop) => disposed ? stop() : agentSelectionUnlisten = stop)
        .catch(() => {});
      refreshAgentAccess();
      void invoke<string>("agent_setup_json").then((value) => agentSetupJson = value).catch(showError);
      agentStatusTimer = window.setInterval(refreshAgentAccess, 2000);
      listen<DiagnosticRecord>("diagnostics-event", ({ payload }) => {
        diagnosticRecords = mergeDiagnostics(diagnosticRecords, [payload]);
      })
        .then((stop) => disposed ? stop() : diagnosticsUnlisten = stop)
        .catch(() => diagnosticsListenerError = "Live diagnostics are unavailable. Refresh to load the latest snapshot.");
    }
    void refreshSxPorts();
    void refreshBluetoothDevices();
    const refreshSelectedSx = () => {
      if (document.visibilityState === "visible" && selectedAdapter === "obdlink_sx") {
        void refreshSxPorts();
      }
    };
    sxPortRefreshTimer = window.setInterval(() => {
      if (selectedAdapter === "obdlink_sx" && !obdConnected) void refreshSxPorts();
    }, 2000);
    window.addEventListener("focus", refreshSelectedSx);
    document.addEventListener("visibilitychange", refreshSelectedSx);
    invoke<SignalDefinition[]>("available_signals")
      .then((signals) => {
        signalCatalog = signals;
        derivedSignalDefinitions = restoreDerivedSignalDefinitions(savedDerivedSignals, signals.map(({ id }) => id));
        derivedSignalPreferencesReady = true;
        researchSignalOptions = restoreResearchSignalOptions(savedResearchSignalOptions);
        const knownGraphSignalIds = new Set([
          ...signals.map(({ id }) => id),
          ...derivedSignalDefinitions.map(({ id }) => id),
          ...researchSignalOptions.map(({ id }) => id),
          ...canSignalDefinitions.map(({ id }) => id),
        ]);
        workbenchGraphSignalIds = restoreWorkbenchGraphSignalIds(savedWorkbenchGraphSignalIds)
          .filter((id) => knownGraphSignalIds.has(id));
        const preferences = restoreWorkspacePreferences(
          savedWorkspacePreferences,
          [
            ...signals.map(({ id }) => id),
            ...derivedSignalDefinitions.map(({ id }) => id),
            ...canSignalDefinitions.map(({ id }) => id),
          ],
          defaultWorkspacePreferences,
          Math.max(36, window.innerHeight * 0.3),
          [...workbenchGraphSignalIds, ...canSignalDefinitions.map(({ id }) => id)],
        );
        logSignalIds = preferences.logSignalIds;
        automaticTriggerConfig = restoreAutomaticTriggerConfig(
          savedAutomaticTrigger,
          preferences.logSignalIds,
          preferences.logSignalIds[0] ?? signals[0]?.id ?? defaultAutomaticTriggerConfig.signal_id,
        );
        automaticTriggerPreferencesReady = true;
        if (session) liveGraphSignalIds = preferences.graphSignalIds;
        else graphSignalIds = preferences.graphSignalIds;
        graphMode = preferences.graphMode;
        signalPickerVisible = preferences.signalPickerVisible;
        statusHeight = preferences.statusHeight;
        theme = preferences.theme;
        highContrast = preferences.highContrast;
        uiScale = preferences.uiScale;
        workspacePreferencesReady = true;
      })
      .catch(() => error = "Open LogNook as a desktop app to access the acquisition engine.");
    invoke<AutomaticTriggerStatus>("automatic_trigger_status")
      .then((triggerStatus) => handleEvent({ type: "triggerStatus", payload: triggerStatus }))
      .catch(() => {});
    return () => {
      disposed = true;
      if (liveSampleFlushFrame !== undefined) window.cancelAnimationFrame(liveSampleFlushFrame);
      pendingLiveSamples = [];
      if (sxPortRefreshTimer !== undefined) window.clearInterval(sxPortRefreshTimer);
      if (agentStatusTimer !== undefined) window.clearInterval(agentStatusTimer);
      window.removeEventListener("focus", refreshSelectedSx);
      document.removeEventListener("visibilitychange", refreshSelectedSx);
      window.removeEventListener("lognook-graph-preferences-changed", graphPreferencesChanged);
      unlisten?.();
      agentSelectionUnlisten?.();
      diagnosticsUnlisten?.();
      vehicleProfileSelectionUnlisten?.();
      vehicleProjectUnlisten?.();
    };
  });

  async function refreshSxPorts() {
    if (!isTauri() || refreshingSxPorts || busy || obdConnected) return;
    refreshingSxPorts = true;
    try {
      const detectedPorts = await invoke<string[]>("available_obdlink_sx_ports");
      const refreshed = reconcileSxPorts(detectedPorts, selectedSxPort);
      sxPorts = refreshed.ports;
      if (refreshed.selectionChanged) {
        selectedSxPort = refreshed.selectedPort;
        sxIdentity = undefined;
      }
      sxDiscoveryError = "";
    } catch (caught) {
      sxPorts = [];
      selectedSxPort = "";
      sxIdentity = undefined;
      sxDiscoveryError = String(caught);
    } finally {
      refreshingSxPorts = false;
    }
  }

  async function refreshBluetoothDevices() {
    if (!isTauri() || refreshingBluetoothDevices || busy || obdConnected) return;
    refreshingBluetoothDevices = true;
    try {
      bluetoothDevices = await invoke<BluetoothSppDevice[]>("paired_bluetooth_devices");
      if (!bluetoothDevices.some((device) => device.address === selectedBluetoothAddress)) {
        selectedBluetoothAddress = bluetoothDevices[0]?.address ?? "";
        bluetoothIdentity = undefined;
      }
      bluetoothDiscoveryError = "";
    } catch (caught) {
      bluetoothDevices = [];
      selectedBluetoothAddress = "";
      bluetoothIdentity = undefined;
      bluetoothDiscoveryError = String(caught);
    } finally {
      refreshingBluetoothDevices = false;
    }
  }

  function runShortcut(action: ShortcutAction) {
    if (action === "toggleRecording") {
      if (busy || researchRunView.running) return;
      if (recording) stopRecording();
      else if (connected && !replaying) startRecording();
    } else if (action === "togglePlayback") {
      if (session && !recording && !busy) togglePlayback();
    } else if (action === "insertMarker") {
      if (busy) return;
      if (recording) insertLiveMarker();
      else if (session) addMarker("Manual marker", "");
    } else if (action === "previousMarker") {
      jumpToMarker(-1);
    } else if (action === "nextMarker") {
      jumpToMarker(1);
    } else if (action === "focusPidSearch") {
      focusPidSearch();
    } else if (action === "captureScreenshot") {
      window.dispatchEvent(new Event("lognook-capture-screenshot"));
    } else if (action === "zoomIn") {
      zoom(2);
    } else if (action === "zoomOut") {
      zoom(0.5);
    }
  }

  function jumpToMarker(direction: -1 | 1) {
    if (!session || busy) return;
    const marker = direction < 0
      ? [...markers].reverse().find((item) => item.elapsed_ns < playback.position_ns)
      : markers.find((item) => item.elapsed_ns > playback.position_ns);
    if (marker) seek(marker.elapsed_ns);
  }

  async function focusPidSearch() {
    if (!signalPickerVisible) signalPickerVisible = true;
    await tick();
    signalSearchInput?.focus();
  }

  function handleEvent(event: EngineEvent) {
    if (event.type === "playbackSample") {
      if (event.payload.session_id !== playback.session_id || scrubPending !== null || scrubInFlight !== null) return;
      const sample = event.payload.sample;
      readoutRequest++;
      latest = { ...latest, [sample.signal_id]: sample };
    } else if (event.type === "canWorkbenchStatus") {
      const wasCanConnected = canConnected;
      if (event.payload.connected && !canConnected) {
        resetCanIdReplayUi();
        if (!obdConnected) {
          if (session) void clearSession();
          resetLiveHistory();
        }
        const empty = emptyCanSessionEvents();
        canFrames = empty.frames;
        canTrafficSummary = empty.trafficSummary;
        canLiveEventAnalysis = null;
        canScanResults = empty.scanResults;
        canTxStatuses = empty.txStatuses;
        canTransportErrors = empty.transportErrors;
        canTriggerCapture = empty.triggerCapture;
        canScanRunning = empty.scanRunning;
        queuedCanFrames = [];
        queuedCanTrafficSummary = empty.trafficSummary;
        canCaptureOpen = false;
        canCapturePath = "";
        clearCanSignalSamples();
      }
      canWorkbenchStatus = event.payload;
      canConnected = event.payload.connected;
      if (!obdConnected) {
        activeAdapterDescriptor = null;
        activeConnectionCapabilities = null;
      }
      if (event.payload.connected) {
        pidPickerView = "can";
        const canStatus = `Candlelight CAN · ${event.payload.bitrate.toLocaleString()} bit/s · ${event.payload.listen_only ? "listen-only" : "active"}`;
        status = obdConnected && activeAdapterDescriptor
          ? `${activeAdapterDescriptor.hardware_family} + ${canStatus}`
          : canStatus;
      } else {
        if (wasCanConnected || canIdReplayStartPending || activeCanIdReplayId !== null) resetCanIdReplayUi();
        canCaptureOpen = false;
        canCapturePath = "";
        clearCanSignalSamples();
        if (!obdConnected) recording = false;
        status = obdConnected && activeAdapterDescriptor
          ? `${activeAdapterDescriptor.hardware_family} · read only`
          : "Disconnected";
      }
    } else if (event.type === "canIdReplayStatus") {
      const update = event.payload;
      if (canIdReplayStartPending) {
        const current = pendingCanIdReplayEvents.find((item) => item.replay_id === update.replay_id) ?? null;
        const merged = mergeCanIdReplayStatus(current, update);
        pendingCanIdReplayEvents = [
          ...pendingCanIdReplayEvents.filter((item) => item.replay_id !== update.replay_id),
          merged,
        ].slice(-4);
      } else if (activeCanIdReplayId === update.replay_id) {
        canIdReplayStatus = mergeCanIdReplayStatus(canIdReplayStatus, update);
        if (canIdReplayStatus.state !== "running") {
          canIdReplayStopPending = false;
          canIdReplayError = canIdReplayStatus.state === "failed" ? canIdReplayStatus.error ?? "CAN ID replay failed." : "";
        }
      } else if (update.state === "running" && canWorkbenchStatus?.connected && canIdReplayStatus?.state !== "running") {
        // Explicit replay started through MCP still gets the visible global Stop control.
        activeCanIdReplayId = update.replay_id;
        canIdReplayStatus = update;
        canIdReplayHistorySpanNs = 0;
        canIdReplayError = "";
      }
    } else if (event.type === "canFrames") {
      queuedCanFrames = appendCanFrames(queuedCanFrames, event.payload, 400);
      queuedCanTrafficSummary = appendCanTrafficSummary(queuedCanTrafficSummary ?? canTrafficSummary, event.payload);
      if (!canFrameFlushScheduled) {
        canFrameFlushScheduled = true;
        requestAnimationFrame(() => {
          const incoming = queuedCanFrames;
          canFrames = appendCanFrames(canFrames, incoming);
          canTrafficSummary = queuedCanTrafficSummary ?? canTrafficSummary;
          queuedCanTrafficSummary = canTrafficSummary;
          queuedCanFrames = [];
          canFrameFlushScheduled = false;
        });
      }
    } else if (event.type === "canLiveEventAnalysis") {
      if (!canLiveEventAnalysis || event.payload.capture_id >= canLiveEventAnalysis.capture_id) {
        canLiveEventAnalysis = event.payload;
      }
    } else if (event.type === "canScanStarted") {
      canScanRunning = true;
    } else if (event.type === "canScanStopped" || event.type === "canScanCompleted") {
      canScanRunning = false;
    } else if (event.type === "canScanResult") {
      canScanResults = [...canScanResults, event.payload].slice(-500);
    } else if (event.type === "canTxStatus") {
      canTxStatuses = [...canTxStatuses, event.payload].slice(-50);
    } else if (event.type === "canTransportError") {
      canTransportErrors = [...canTransportErrors, event.payload].slice(-50);
    } else if (event.type === "canTriggerCapture") {
      canTriggerCapture = event.payload;
    } else if (event.type === "sample") {
      const sample = event.payload;
      if (sample.origin === "live") {
        if (!session) {
          liveCsvBuffer.append(sample);
          pendingLiveSamples.push(sample);
          if (liveSampleFlushFrame === undefined) liveSampleFlushFrame = window.requestAnimationFrame(flushLiveSamples);
        }
      }
    } else if (event.type === "playbackMarker") {
      if (event.payload.session_id !== playback.session_id) return;
      const marker = event.payload.marker;
      if (session && !session.markers.some((item) => item.id === marker.id)) {
        session = { ...session, markers: [...session.markers, marker] };
      }
    } else if (event.type === "marker") {
      if (session && !session.markers.some((marker) => marker.id === event.payload.id)) {
        session = { ...session, markers: [...session.markers, event.payload] };
      }
    } else if (event.type === "triggerStatus") {
      automaticTriggerStatus = event.payload;
      if (event.payload.armed) status = "Automatic trigger armed";
      if (event.payload.recording) {
        automaticRecording = true;
        recording = true;
        recordingPath = event.payload.recording_path ?? "automatic trigger";
        status = "Automatic trigger fired · recording";
      } else if (automaticRecording) {
        automaticRecording = false;
        recording = false;
      }
    } else if (event.type === "connected") {
      vehicleProfileStatus = null;
      void refreshVehicleProfileView();
      if (!canConnected && !obdConnected) {
        if (session) void clearSession();
        resetLiveHistory();
      }
      obdConnected = true;
      activeAdapterDescriptor = event.payload.device;
      activeConnectionCapabilities = event.payload;
      const family = event.payload.device.hardware_family.toLowerCase();
      if (event.payload.protocol.startsWith("MEDG9.8.1")) {
        selectedAdapter = "openport2";
        selectedOpenPortProvider = event.payload.device.stable_id;
        openPortMode = "medg981";
        setMedgConnection(event.payload);
      } else if (event.payload.device.stable_id.startsWith("medg981-csv:")) {
        selectedAdapter = "medg_tuning_log";
        setMedgConnection(event.payload);
      } else if (family.includes("simulator")) selectedAdapter = "simulator";
      else if (family.includes("obdlink sx")) {
        selectedAdapter = "obdlink_sx";
        selectedSxPort = event.payload.device.path ?? selectedSxPort;
      } else if (family.includes("openport")) {
        selectedAdapter = "openport2";
        selectedOpenPortProvider = event.payload.device.stable_id;
        openPortMode = event.payload.protocol.startsWith("Subaru SSM2") ? "subaru_ssm" : "obd_can";
      } else if (family.includes("a30")) {
        selectedAdapter = "a30";
        selectedBluetoothAddress = event.payload.device.path ?? selectedBluetoothAddress;
      } else if (family.includes("elm")) {
        selectedAdapter = "elm327";
        selectedBluetoothAddress = event.payload.device.path ?? selectedBluetoothAddress;
      } else if (family.includes("candlelight gs-usb obd")) {
        selectedAdapter = "candlelight_obd";
        const parts = event.payload.device.path?.split(" · ") ?? [];
        const id = parts[0] ?? selectedCanObdDeviceId;
        const interfaceNumber = Number(parts[1]?.replace("interface ", "")) || 0;
        const channel = Number(parts[2]?.replace("channel ", "")) || 0;
        selectedCanObdDeviceId = id;
        canObdInterfaceNumber = interfaceNumber;
        canObdChannel = channel;
        canObdIdentity = { selectionKey: `${id}:${interfaceNumber}:${channel}`, device: event.payload.device };
      }
      pidPickerView = "signals";
      const obdStatus = event.payload.device.hardware_family === "simulator"
        ? "Simulated OBD · read only"
        : `${event.payload.device.hardware_family} · read only`;
      status = canConnected && canWorkbenchStatus
        ? `${obdStatus} + Candlelight CAN · ${canWorkbenchStatus.bitrate.toLocaleString()} bit/s · ${canWorkbenchStatus.listen_only ? "listen-only" : "active"}`
        : obdStatus;
    } else if (event.type === "disconnected") {
      obdConnected = false;
      restorePreMedgSelection();
      logSignalIds = logSignalIds.filter((id) => !id.startsWith("subaru:"));
      vehicleProfileStatus = null;
      vehicleProfilePreview = null;
      lastAppliedProfilePreviewId = null;
      activeAdapterDescriptor = null;
      activeConnectionCapabilities = null;
      if (!canConnected) recording = false;
      status = canConnected && canWorkbenchStatus
        ? `Candlelight CAN · ${canWorkbenchStatus.bitrate.toLocaleString()} bit/s · ${canWorkbenchStatus.listen_only ? "listen-only" : "active"}`
        : "Disconnected";
    } else if (event.type === "playbackState") {
      if (event.payload.session_id !== playback.session_id) return;
      const pendingPosition = scrubPending ?? scrubInFlight;
      playback = pendingPosition === null ? event.payload : { ...event.payload, position_ns: pendingPosition };
      if (playback.playing && session) {
        let followRange = timeWindow;
        if (followRange.endNs - followRange.startNs >= playback.duration_ns) {
          followRange = { startNs: 0, endNs: 30_000_000_000 };
        }
        timeWindow = followPlayhead(followRange, playback.position_ns, playback.duration_ns);
      }
      replaying = playback.playing;
      status = playback.playing
        ? "Replaying session"
        : playback.duration_ns > 0 && playback.position_ns >= playback.duration_ns
          ? "Replay complete"
          : "Session paused";
    } else if (event.type === "recordingFailed") {
      automaticRecording = false;
      recording = false;
      recordingPath = event.payload.path;
      status = `Recording stopped · preserved ${event.payload.sample_count} samples`;
    } else if (event.type === "error") {
      showError(event.payload);
    }
  }

  async function run(action: () => Promise<void>) {
    error = "";
    busy = true;
    try { await action(); } catch (reason) { showError(reason); }
    finally { busy = false; }
  }

  function showError(reason: unknown) {
    error = reason instanceof Error ? reason.message : String(reason);
  }

  async function clearSession() {
    if (session) await invoke("close_session");
    readoutRequest++;
    graphRequest++;
    if (graphRefreshTimer !== undefined) clearTimeout(graphRefreshTimer);
    graphRefreshTimer = undefined;
    pendingGraphRefresh = undefined;
    scrubPending = null;
    if (liveGraphSignalIds) graphSignalIds = liveGraphSignalIds;
    liveGraphSignalIds = null;
    session = null;
    latest = {};
    sessionSeries = {};
    sessionAverages = {};
    replaying = false;
    playback = { session_id: 0, position_ns: 0, duration_ns: 0, speed: 1, playing: false };
    signalSearch = "";
    if (!connected) status = "Disconnected";
  }

  function resetLiveHistory() {
    if (liveSampleFlushFrame !== undefined) window.cancelAnimationFrame(liveSampleFlushFrame);
    liveSampleFlushFrame = undefined;
    pendingLiveSamples = [];
    latest = {};
    series = {};
    liveCsvBuffer.clear();
    liveCsvBufferVersion++;
  }

  function flushLiveSamples() {
    liveSampleFlushFrame = undefined;
    const incoming = pendingLiveSamples;
    pendingLiveSamples = [];
    if (session || !incoming.length) return;
    const nextSeries = { ...series };
    const nextLatest = { ...latest };
    for (const sample of incoming) {
      nextSeries[sample.signal_id] = appendLiveGraphSample(nextSeries[sample.signal_id] ?? [], sample);
      nextLatest[sample.signal_id] = sample;
    }
    series = nextSeries;
    latest = nextLatest;
    liveCsvBufferVersion++;
  }

  async function activateSession(info: RecordingInfo) {
    readoutRequest++;
    graphRequest++;
    scrubPending = null;
    if (!session) liveGraphSignalIds = [...graphSignalIds];
    session = info;
    playback = { session_id: 0, position_ns: 0, duration_ns: info.duration_ns, speed: 1, playing: false };
    graphSignalIds = info.signals.map((signal) => signal.id);
    timeWindow = { startNs: 0, endNs: info.duration_ns };
    resetLiveHistory();
    sessionSeries = {};
    sessionAverages = {};
    playback = await invoke<PlaybackState>("playback_state");
    await refreshPlaybackReadouts(playback.position_ns, info.signals.map((signal) => signal.id));
    sessionBrowserOpen = false;
    recordingPath = "loaded";
    exportPath = "";
    replaying = false;
    if (!connected) status = "Session loaded";
    signalSearch = "";
  }

  function openSavedRecording(path: string) {
    return run(() => openAndActivateRecording(
      () => invoke<RecordingInfo>("open_recording", { path }),
      activateSession,
    ));
  }

  async function refreshGraphWindow(info: RecordingInfo, signalIds: string[], range: TimeWindow) {
    const request = ++graphRequest;
    try {
      const [samples, averages] = await Promise.all([
        signalIds.length
          ? invoke<Sample[]>("recording_window", {
              signalIds,
              startNs: range.startNs,
              endNs: range.endNs,
              maxBuckets: SESSION_GRAPH_BUCKETS,
            })
          : Promise.resolve([]),
        invoke<Record<string, number>>("recording_averages", { startNs: range.startNs, endNs: range.endNs }),
      ]);
      if (request !== graphRequest || info !== session) return;
      const grouped: Record<string, Sample[]> = {};
      for (const sample of samples) (grouped[sample.signal_id] ??= []).push(sample);
      sessionSeries = grouped;
      sessionAverages = averages;
    } catch (reason) {
      if (request === graphRequest) showError(reason);
    }
  }

  async function refreshPlaybackReadouts(positionNs: number, signalIds: string[]) {
    const request = ++readoutRequest;
    const values = await invoke<Sample[]>("recording_values_at", { signalIds, positionNs });
    if (request === readoutRequest && session) {
      latest = Object.fromEntries(values.map((sample) => [sample.signal_id, sample]));
    }
  }

  function connect() {
    return run(async () => {
      const requested = requestedAdapterSignals();
      if (!requested.length) throw new Error("Select at least one supported engine signal first");
      await invoke("configure_derived_signals", {
        definitions: derivedSignalDefinitions,
        activeIds: derivedSignalDefinitions.filter((definition) => requested.includes(definition.id)).map(({ id }) => id),
      });
      const capabilities = await invoke<ConnectionCapabilities>("connect_simulator", { signalIds: requested });
      activeAdapterDescriptor = capabilities.device;
      activeConnectionCapabilities = capabilities;
      const availableIds = new Set([...capabilities.supported_signals.map(({ id }) => id), ...derivedSignalDefinitions.map(({ id }) => id), ...canSignalDefinitions.map(({ id }) => id)]);
      logSignalIds = logSignalIds.filter((id) => availableIds.has(id));
      graphSignalIds = graphSignalIds.filter((id) => availableIds.has(id));
    });
  }

  function connectSx() {
    return run(async () => {
      const requested = requestedAdapterSignals();
      if (!requested.length) throw new Error("Select at least one supported engine signal first");
      await invoke("configure_derived_signals", {
        definitions: derivedSignalDefinitions,
        activeIds: derivedSignalDefinitions.filter((definition) => requested.includes(definition.id)).map(({ id }) => id),
      });
      const capabilities = await invoke<ConnectionCapabilities>("connect_obdlink_sx", {
        portName: selectedSxPort,
        signalIds: requested,
      });
      activeAdapterDescriptor = capabilities.device;
      activeConnectionCapabilities = capabilities;
      const availableIds = new Set([...capabilities.supported_signals.map(({ id }) => id), ...derivedSignalDefinitions.map(({ id }) => id), ...canSignalDefinitions.map(({ id }) => id)]);
      logSignalIds = logSignalIds.filter((id) => availableIds.has(id));
      graphSignalIds = graphSignalIds.filter((id) => availableIds.has(id));
    });
  }

  function connectOpenPort() {
    return run(async () => {
      if (openPortMode === "medg981") {
        const capabilities = await invoke<ConnectionCapabilities>("connect_openport2_medg981", {
          providerId: selectedOpenPortProvider,
          can5: openPortMedgCan5,
        });
        setMedgConnection(capabilities);
        return;
      }
      if (openPortMode === "subaru_ssm") {
        const capabilities = await invoke<ConnectionCapabilities>("connect_openport2_ssm", {
          providerId: selectedOpenPortProvider,
        });
        activeAdapterDescriptor = capabilities.device;
        activeConnectionCapabilities = capabilities;
        logSignalIds = logSignalIds.filter((id) => id.startsWith("subaru:"));
        graphSignalIds = graphSignalIds.filter((id) => id.startsWith("subaru:"));
        status = "Connected · Subaru SSM K-Line · select SSM-KWP catalog signals to log";
        return;
      }
      const requested = requestedAdapterSignals();
      if (!requested.length) throw new Error("Select at least one supported engine signal first");
      await invoke("configure_derived_signals", {
        definitions: derivedSignalDefinitions,
        activeIds: derivedSignalDefinitions.filter((definition) => requested.includes(definition.id)).map(({ id }) => id),
      });
      const capabilities = await invoke<ConnectionCapabilities>("connect_openport2", {
        providerId: selectedOpenPortProvider,
        signalIds: requested,
      });
      activeAdapterDescriptor = capabilities.device;
      activeConnectionCapabilities = capabilities;
      const availableIds = new Set([...capabilities.supported_signals.map(({ id }) => id), ...derivedSignalDefinitions.map(({ id }) => id), ...canSignalDefinitions.map(({ id }) => id)]);
      logSignalIds = logSignalIds.filter((id) => availableIds.has(id));
      graphSignalIds = graphSignalIds.filter((id) => availableIds.has(id));
    });
  }

  function connectBluetooth() {
    return run(async () => {
      const requested = requestedAdapterSignals();
      if (!requested.length) throw new Error("Select at least one supported engine signal first");
      await invoke("configure_derived_signals", {
        definitions: derivedSignalDefinitions,
        activeIds: derivedSignalDefinitions.filter((definition) => requested.includes(definition.id)).map(({ id }) => id),
      });
      const command = selectedAdapter === "a30" ? "connect_a30" : "connect_elm327";
      const capabilities = await invoke<ConnectionCapabilities>(command, {
        address: selectedBluetoothAddress,
        signalIds: requested,
      });
      activeAdapterDescriptor = capabilities.device;
      activeConnectionCapabilities = capabilities;
      const availableIds = new Set([...capabilities.supported_signals.map(({ id }) => id), ...derivedSignalDefinitions.map(({ id }) => id), ...canSignalDefinitions.map(({ id }) => id)]);
      logSignalIds = logSignalIds.filter((id) => availableIds.has(id));
      graphSignalIds = graphSignalIds.filter((id) => availableIds.has(id));
    });
  }

  function canObdSelection(): CanDeviceSelection {
    if (!selectedCanObdDeviceId) throw new Error("Choose a Candlelight GS-USB adapter first");
    if (!Number.isInteger(canObdInterfaceNumber) || canObdInterfaceNumber < 0 || canObdInterfaceNumber > 255
      || !Number.isInteger(canObdChannel) || canObdChannel < 0 || canObdChannel > 255) {
      throw new Error("USB interface and channel must be byte-sized integers");
    }
    return {
      id: selectedCanObdDeviceId,
      interface_number: canObdInterfaceNumber,
      channel: canObdChannel,
    };
  }

  function connectCanObd() {
    canObdConnecting = true;
    canObdCancelRequested = false;
    return run(async () => {
      const requested = requestedAdapterSignals();
      if (!requested.length) throw new Error("Select at least one generic OBD signal first");
      const selection = canObdSelection();
      if (!canObdIdentityMatches) throw new Error("Identify this USB interface and channel before connecting");
      await invoke("configure_derived_signals", {
        definitions: derivedSignalDefinitions,
        activeIds: derivedSignalDefinitions.filter((definition) => requested.includes(definition.id)).map(({ id }) => id),
      });
      const capabilities = await invoke<ConnectionCapabilities>("connect_can_obd", {
        selection,
        signalIds: requested,
      });
      activeAdapterDescriptor = capabilities.device;
      activeConnectionCapabilities = capabilities;
      const availableIds = new Set([
        ...capabilities.supported_signals.map(({ id }) => id),
        ...derivedSignalDefinitions.map(({ id }) => id),
      ]);
      logSignalIds = logSignalIds.filter((id) => availableIds.has(id));
      graphSignalIds = graphSignalIds.filter((id) => availableIds.has(id));
    }).finally(() => {
      canObdConnecting = false;
      canObdCancelRequested = false;
    });
  }

  async function cancelCanObdConnect() {
    if (!canObdConnecting || canObdCancelRequested) return;
    try {
      canObdCancelRequested = await invoke<boolean>("cancel_can_obd_connect");
    } catch (reason) {
      showError(reason);
    }
  }

  function followMedgTuningLog() {
    return run(async () => {
      const capabilities = await invoke<ConnectionCapabilities | null>("follow_medg_tuning_log");
      if (capabilities) setMedgConnection(capabilities);
    });
  }

  function setMedgConnection(capabilities: ConnectionCapabilities) {
    activeVehicleProject = null;
    vehicleProjectStatus = null;
    vehicleProjectPromptOpen = false;
    vehicleProjectManualMode = false;
    activeAdapterDescriptor = capabilities.device;
    activeConnectionCapabilities = capabilities;
    preMedgSelection ??= { log: logSignalIds, graph: liveGraphSignalIds ?? graphSignalIds };
    logSignalIds = capabilities.supported_signals.map(({ id }) => id);
    const defaultGraphs = medgDefaultGraphIds.filter((id) => logSignalIds.includes(id));
    graphSignalIds = defaultGraphs.length > 0 ? defaultGraphs : [...logSignalIds];
    if (session) liveGraphSignalIds = [...graphSignalIds];
  }

  function connectSelectedAdapter() {
    if (selectedAdapter === "medg_tuning_log") return followMedgTuningLog();
    if (selectedAdapter === "candlelight_obd") return connectCanObd();
    if (selectedAdapter === "openport2" && openPortMode !== "obd_can") return connectOpenPort();
    if (selectedAdapter !== "simulator") return connectSelectedProfileAdapter();
    if (vehicleProfileMode) return connectSelectedProfileAdapter();
    return connect();
  }

  function selectedProfileAdapterChoice() {
    if (selectedAdapter === "obdlink_sx") return { kind: "obd_link_sx", port_name: selectedSxPort };
    if (selectedAdapter === "openport2") return openPortMode === "subaru_ssm"
      ? { kind: "open_port2_subaru_ssm", provider_id: selectedOpenPortProvider }
      : { kind: "open_port2", provider_id: selectedOpenPortProvider };
    if (selectedAdapter === "a30") return { kind: "a30", address: selectedBluetoothAddress };
    if (selectedAdapter === "elm327") return { kind: "elm327", address: selectedBluetoothAddress };
    if (selectedAdapter === "candlelight_obd") {
      const selection = canObdSelection();
      return { kind: "candlelight_obd", ...selection };
    }
    return { kind: "simulator" };
  }

  function connectSelectedProfileAdapter() {
    return run(async () => {
      activeVehicleProject = null;
      vehicleProjectStatus = null;
      vehicleProjectPromptOpen = false;
      vehicleProjectManualMode = false;
      lastVehicleProjectSaveSignature = "";
      unavailableProjectSignalIds = new Set();
      const capabilities = await invoke<ConnectionCapabilities>("connect_profile_adapter", { choice: selectedProfileAdapterChoice() });
      activeAdapterDescriptor = capabilities.device;
      activeConnectionCapabilities = capabilities;
      await refreshVehicleProfileView();
      await recognizeVehicleProfile(true);
    });
  }

  async function refreshVehicleProfileView() {
    if (!isTauri()) return;
    try {
      const [profiles, profileStatus] = await Promise.all([listVehicleProfiles(), vehicleProfilesStatus()]);
      savedVehicleProfiles = profiles;
      vehicleProfileStatus = profileStatus;
      vehicleProfilePreview = profileStatus.preview;
    } catch (reason) { vehicleProfileError = String(reason); }
  }

  async function openVehicleProfiles() {
    vehicleProfilesOpen = true;
    await refreshVehicleProfileView();
    try { vehicleProfileCatalogVehicles = await invoke("oem_vehicle_profiles"); }
    catch { /* Catalog association is optional; generic profiles remain usable. */ }
  }

  async function openSignalPresets() {
    presetsOpen = true;
    await refreshVehicleProfileView();
  }

  async function recognizeVehicleProfile(autoPrepare = false) {
    if (vehicleProfileBusy) return;
    vehicleProfileBusy = true;
    vehicleProfileError = "";
    try {
      const current = await vehicleProfilesStatus();
      await recognizeVehicle(current.obd_connection_generation);
      await refreshVehicleProfileView();
      if (autoPrepare) {
        const prepared = await vehicleProjects({ op: "prepare_on_connect", expected_generation: current.obd_connection_generation }) as Extract<VehicleProjectsResult, { kind: "prepared" }>;
        activeVehicleProject = prepared.project;
        vehicleProjectStatus = await vehicleProjects({ op: "status" }) as VehicleProjectStatus;
        vehicleProjectPromptOpen = prepared.choice_required;
        if (prepared.state === "created" && prepared.project) {
          activeVehicleProject = prepared.project;
          await applyProjectWorkspace(prepared.project, null);
        }
        if (prepared.state === "unknown_vin") {
          vehicleProjectPromptOpen = false;
          await continueGenericProfileSelection(current.obd_connection_generation);
        }
        if (!prepared.project) activeVehicleProject = null;
        await refreshVehicleProfileView();
      }
    } catch (reason) {
      vehicleProfileError = String(reason);
      if (autoPrepare) {
        activeVehicleProject = null;
        vehicleProjectPromptOpen = false;
        try {
          const current = await vehicleProfilesStatus();
          vehicleProjectStatus = { state: "unknown_vin", connection_generation: current.obd_connection_generation, project_id: null, project: null, choice_required: false };
          await continueGenericProfileSelection(current.obd_connection_generation);
        } catch (fallbackError) { showError(`VIN read failed; generic logging could not resume: ${String(fallbackError)}`); }
      }
    }
    finally { vehicleProfileBusy = false; }
  }

  async function applyProjectWorkspace(project: VehicleProject, selection: ProfileSelectionSnapshot | null) {
    vehicleWorkspaceRestoreToken++;
    activeVehicleProject = project;
    const restored = selection ?? project.profile.selection;
    derivedSignalDefinitions = restored.derived_definitions;
    canSignalDefinitions = restored.can_fields;
    logSignalIds = [...restored.log_signal_ids];
    graphSignalIds = [...restored.graph_signal_ids];
    const workspace = normalizeVehicleProjectWorkspace(project.workspace);
    if (workspace.graph_preferences) {
      localStorage.setItem("lognook.graph-preferences.v1", JSON.stringify(workspace.graph_preferences));
      window.dispatchEvent(new CustomEvent("lognook-graph-preferences-restored", { detail: workspace.graph_preferences }));
      const colors = (workspace.graph_preferences as unknown as { signal_colors?: unknown }).signal_colors;
      if (colors && typeof colors === "object" && !Array.isArray(colors)) signalColors = colors as Record<string, string>;
    } else {
      localStorage.removeItem("lognook.graph-preferences.v1");
      window.dispatchEvent(new CustomEvent("lognook-graph-preferences-restored", { detail: null }));
      signalColors = {};
    }
    const layout = workspace.layout_preferences;
    graphMode = layout?.graphMode === "separate" ? "separate" : "overlay";
    signalPickerVisible = typeof layout?.signalPickerVisible === "boolean" ? layout.signalPickerVisible : true;
    if (Number.isFinite(layout?.statusHeight)) statusHeight = Math.max(36, Math.min(window.innerHeight * 0.3, Number(layout?.statusHeight)));
    vehicleCatalogFilters = workspace.catalog_filters;
    vehicleCurrentPresetId = workspace.current_preset_id;
    vehicleProjectStatus = await vehicleProjects({ op: "status" }) as VehicleProjectStatus;
    if (vehicleProjectStatus.state === "ready") lastVehicleProjectSaveSignature = vehicleProjectSaveSignature();
  }

  async function applyVehicleProjectUpdate(event: VehicleProjectUpdatedEvent) {
    if (!obdConnected) return;
    const currentProfileStatus = await vehicleProfilesStatus();
    if (currentProfileStatus.obd_connection_generation !== event.connection_generation || !currentProfileStatus.obd_connected) return;
    const currentProjectStatus = await vehicleProjects({ op: "status" }) as VehicleProjectStatus;
    if (currentProjectStatus.connection_generation !== event.connection_generation) return;
    vehicleProfileStatus = currentProfileStatus;
    vehicleProjectStatus = currentProjectStatus;
    const result = event.result;
    switch (result.kind) {
      case "prepared":
        activeVehicleProject = result.project;
        vehicleProjectPromptOpen = result.choice_required;
        if (result.state === "created" && result.project) {
          vehicleProjectManualMode = false;
          unavailableProjectSignalIds = new Set();
          await applyProjectWorkspace(result.project, null);
        } else if (!result.project) {
          vehicleProjectPromptOpen = false;
          activeVehicleProject = null;
        }
        break;
      case "loaded":
        vehicleProjectManualMode = false;
        unavailableProjectSignalIds = new Set(result.applied.skipped.map(({ reference }) => reference));
        await applyProjectWorkspace(result.project, result.applied.selection);
        vehicleProjectPromptOpen = false;
        break;
      case "fresh":
        vehicleProjectManualMode = false;
        unavailableProjectSignalIds = new Set();
        await applyProjectWorkspace(result.project, result.selection);
        vehicleProjectPromptOpen = false;
        break;
      case "manual_selected":
        vehicleProjectManualMode = true;
        unavailableProjectSignalIds = new Set(result.skipped_refs);
        await applyProjectWorkspace(result.project, result.selection);
        vehicleProjectStatus = { ...vehicleProjectStatus!, state: "unknown_vin", project_id: result.project.profile.id, project: result.project, choice_required: false };
        vehicleProjectPromptOpen = false;
        status = `Manual vehicle project selected · ${result.project.profile.name} · ECU compatibility not established`;
        break;
      case "saved":
        if (activeVehicleProject?.profile.id === result.project.profile.id && vehicleProjectStatus.connection_generation === event.connection_generation) {
          activeVehicleProject = { ...activeVehicleProject, profile: { ...activeVehicleProject.profile, revision: result.project.profile.revision } };
        }
        break;
      default:
        return;
    }
    await refreshVehicleProfileView();
  }

  async function chooseVehicleProject(choice: "load_last_state" | "start_fresh") {
    const project = activeVehicleProject;
    const generation = vehicleProjectStatus?.connection_generation;
    if (!project || generation === undefined || generation === null || vehicleProjectBusy) return;
    vehicleProjectBusy = true;
    vehicleProjectError = "";
    try {
      const result = await vehicleProjects({ op: choice, project_id: project.profile.id, expected_revision: project.profile.revision, expected_generation: generation }) as Extract<VehicleProjectsResult, { kind: "loaded" | "fresh" }>;
      vehicleProjectManualMode = false;
      unavailableProjectSignalIds = result.kind === "loaded" ? new Set(result.applied.skipped.map(({ reference }) => reference)) : new Set();
      await applyProjectWorkspace(result.project, result.kind === "loaded" ? result.applied.selection : result.selection);
      vehicleProjectPromptOpen = false;
      await refreshVehicleProfileView();
      if (result.kind === "loaded" && result.applied.skipped.length) status = `Vehicle workspace loaded · ${result.applied.skipped.length} saved signal selection(s) unavailable and retained`;
      else status = choice === "load_last_state" ? "Vehicle workspace loaded" : "Started fresh with supported generic signals";
    } catch (reason) { vehicleProjectError = String(reason); }
    finally { vehicleProjectBusy = false; }
  }

  function queueVehicleProjectSave() {
    if (!activeVehicleProject || vehicleProjectStatus?.state !== "ready" || vehicleProjectPromptOpen || !obdConnected) return;
    if (vehicleProjectSaveSignature() === lastVehicleProjectSaveSignature) return;
    if (vehicleProjectSaveTimer !== undefined) window.clearTimeout(vehicleProjectSaveTimer);
    vehicleProjectSaveTimer = window.setTimeout(() => {
      vehicleProjectSaveTimer = undefined;
      void flushVehicleProjectSave().catch((reason) => {
        vehicleProjectError = `Workspace autosave failed: ${String(reason)}`;
        showError(vehicleProjectError);
      });
    }, 700);
  }

  async function flushVehicleProjectSave() {
    if (vehicleProjectSaveInFlight) await vehicleProjectSaveInFlight;
    if (vehicleProjectSaveSignature() === lastVehicleProjectSaveSignature) return;
    const project = activeVehicleProject;
    const generation = vehicleProjectStatus?.connection_generation;
    if (!project || generation === undefined || generation === null || vehicleProjectStatus?.state !== "ready" || vehicleProjectPromptOpen) return;
    const workspace = normalizeVehicleProjectWorkspace(project.workspace);
    const uiSignature = vehicleProjectSaveSignature();
    workspace.graph_preferences = (() => {
      try {
        const stored = JSON.parse(localStorage.getItem("lognook.graph-preferences.v1") ?? "null");
        return stored && typeof stored === "object" ? { ...stored, signal_colors: signalColors } : stored;
      }
      catch { return null; }
    })();
    workspace.layout_preferences = { graphMode, signalPickerVisible, statusHeight };
    workspace.catalog_filters = vehicleCatalogFilters;
    workspace.current_preset_id = vehicleCurrentPresetId;
    const current = currentVehicleSelection();
    current.log_signal_ids = [...new Set([...current.log_signal_ids, ...project.profile.selection.log_signal_ids.filter((id) => unavailableProjectSignalIds.has(id))])];
    current.graph_signal_ids = [...new Set([...current.graph_signal_ids, ...project.profile.selection.graph_signal_ids.filter((id) => unavailableProjectSignalIds.has(id))])];
    current.derived_definitions = [...current.derived_definitions, ...project.profile.selection.derived_definitions.filter(({ id }) => unavailableProjectSignalIds.has(id) && !current.derived_definitions.some((item) => item.id === id))];
    current.can_fields = [...current.can_fields, ...project.profile.selection.can_fields.filter(({ id }) => unavailableProjectSignalIds.has(id) && !current.can_fields.some((item) => item.id === id))];
    const projectId = project.profile.id;
    const resultPromise = vehicleProjects({ op: "save", project_id: projectId, expected_revision: project.profile.revision, expected_generation: generation, selection: { ...current, oem_references: project.profile.selection.oem_references }, workspace })
      .then((value) => {
        const result = value as Extract<VehicleProjectsResult, { kind: "saved" }>;
        if (activeVehicleProject?.profile.id === projectId && vehicleProjectStatus?.connection_generation === generation) {
          activeVehicleProject = result.project;
          lastVehicleProjectSaveSignature = uiSignature;
          if (vehicleProjectSaveSignature() !== uiSignature) queueVehicleProjectSave();
        }
      });
    vehicleProjectSaveInFlight = resultPromise;
    try { await resultPromise; }
    finally { vehicleProjectSaveInFlight = null; }
  }

  function vehicleProjectSaveSignature() {
    if (!activeVehicleProject) return "";
    return JSON.stringify({
      selection: currentVehicleSelection(),
      graph: localStorage.getItem("lognook.graph-preferences.v1"),
      colors: signalColors,
      filters: vehicleCatalogFilters,
      currentPresetId: vehicleCurrentPresetId,
      layout: { graphMode, signalPickerVisible, statusHeight },
    });
  }

  function updateVehicleProjectFilters(filters: Record<string, unknown>) {
    vehicleCatalogFilters = filters;
  }

  function updateVehicleProjectPreset(presetId: string | null) {
    vehicleCurrentPresetId = presetId;
    if (activeVehicleProject) {
      const workspace = normalizeVehicleProjectWorkspace(activeVehicleProject.workspace);
      activeVehicleProject = { ...activeVehicleProject, workspace: { ...workspace, current_preset_id: presetId } };
    }
    queueVehicleProjectSave();
  }

  async function selectManualVehicleProject(profileId: string) {
    if (!vehicleProfileStatus?.obd_connected || vehicleProjectBusy) return;
    const profile = savedVehicleProfiles.find(({ id }) => id === profileId);
    if (!profile) return;
    vehicleProjectBusy = true;
    vehicleProjectError = "";
    try {
      const result = await vehicleProjects({ op: "select_manual", project_id: profileId, expected_generation: vehicleProfileStatus.obd_connection_generation }) as Extract<VehicleProjectsResult, { kind: "manual_selected" }>;
      vehicleProjectManualMode = true;
      unavailableProjectSignalIds = new Set(result.skipped_refs);
      await applyProjectWorkspace(result.project, result.selection);
      vehicleProjectStatus = { ...vehicleProjectStatus!, state: "unknown_vin", project_id: result.project.profile.id, project: result.project, choice_required: false };
      status = `Manual vehicle project selected · ${result.project.profile.name} · ECU compatibility not established`;
    } catch (reason) { vehicleProjectError = String(reason); }
    finally { vehicleProjectBusy = false; }
  }

  async function continueWithoutVin() {
    if (vehicleProjectBusy) return;
    vehicleProjectBusy = true;
    vehicleProjectError = "";
    try {
      const generation = vehicleProjectStatus?.connection_generation ?? 0;
      await continueGenericProfileSelection(generation);
      vehicleProjectPromptOpen = false;
      await refreshVehicleProfileView();
    } catch (reason) { vehicleProjectError = String(reason); }
    finally { vehicleProjectBusy = false; }
  }

  async function continueGenericProfileSelection(generation: number) {
    const supportedIds = new Set(activeConnectionCapabilities?.supported_signals.map(({ id }) => id) ?? []);
    const requested = logSignalIds.filter((id) => supportedIds.has(id));
    const usable = requested.length ? requested : ["engine_rpm", "vehicle_speed", "coolant_temp", "intake_temp", "throttle_pos"].filter((id) => supportedIds.has(id));
    if (!usable.length) throw new Error("This adapter reported no supported generic signals to continue with.");
    const graphSelection = graphSignalIds.filter((id) => usable.includes(id));
    await invoke("continue_profile_selection", {
      logSignalIds: usable,
      graphSignalIds: graphSelection.length ? graphSelection : usable,
      derivedDefinitions: derivedSignalDefinitions,
      expectedObdGeneration: generation,
    });
    logSignalIds = usable;
    graphSignalIds = graphSelection.length ? graphSelection : usable;
    status = "VIN unavailable · continued generic supported logging";
  }

  function currentVehicleSelection(): ProfileSelectionSnapshot {
    return {
      log_signal_ids: [...logSignalIds], graph_signal_ids: [...graphSignalIds],
      derived_definitions: [...derivedSignalDefinitions], can_fields: [...canSignalDefinitions],
      oem_references: [],
      can_source_id: canWorkbenchStatus?.connected ? canWorkbenchStatus.source_id : null,
      can_bitrate: canWorkbenchStatus?.connected ? canWorkbenchStatus.bitrate : null,
      can_channel: canWorkbenchStatus?.connected ? canWorkbenchStatus.target_channel : null,
    };
  }

  async function saveCurrentVehicleProfile(name: string, manualAssociation: boolean, catalogVehicleId: string | null = null) {
    if (vehicleProfileBusy) return;
    vehicleProfileBusy = true;
    vehicleProfileError = "";
    try {
      const current = await vehicleProfilesStatus();
      if (!current.current_observation && !manualAssociation) await recognizeVehicle(current.obd_connection_generation);
      await saveVehicleProfile({
        profile_id: null, expected_revision: null, name, selection: currentVehicleSelection(),
        manual_association: manualAssociation, catalog_vehicle_id: catalogVehicleId,
      });
      vehicleProfileMode = true;
      await refreshVehicleProfileView();
    } catch (reason) { vehicleProfileError = String(reason); }
    finally { vehicleProfileBusy = false; }
  }

  async function previewVehicleProfile(profileId: string) {
    if (vehicleProfileBusy) return;
    vehicleProfileBusy = true;
    vehicleProfileError = "";
    try {
      const current = await vehicleProfilesStatus();
      vehicleProfilePreview = await prepareProfileResume(profileId, current.obd_connection_generation);
      vehicleProfileStatus = current;
    } catch (reason) { vehicleProfileError = String(reason); }
    finally { vehicleProfileBusy = false; }
  }

  async function installResumedVehicleProfile(result: ProfileResumeApplyResult) {
    const current = await vehicleProfilesStatus();
    if (!current.obd_connected || current.obd_connection_generation !== result.obd_connection_generation || lastAppliedProfilePreviewId === result.preview_id) return;
    lastAppliedProfilePreviewId = result.preview_id;
    const restored = result.selection;
    for (const option of result.graph_options) researchSignalOptions = upsertResearchSignalOption(researchSignalOptions, option);
    derivedSignalDefinitions = restored.derived_definitions;
    if (restored.can_fields.length) {
      canSignalDefinitions = restored.can_fields;
      workbenchGraphSignalIds = [...new Set([...workbenchGraphSignalIds, ...restored.can_fields.map((field) => field.id)])];
    }
    logSignalIds = restored.log_signal_ids;
    graphSignalIds = restored.graph_signal_ids;
    vehicleProfilePreview = null;
    vehicleProfileStatus = current;
    status = `Resumed vehicle profile · ${savedVehicleProfiles.find((profile) => profile.id === result.profile_id)?.name ?? result.profile_id}`;
  }

  async function resumeVehicleProfile(previewId: string, revision: number, generation: number) {
    if (vehicleProfileBusy) return;
    vehicleProfileBusy = true;
    vehicleProfileError = "";
    try { await installResumedVehicleProfile(await applyProfileResume(previewId, revision, generation)); }
    catch (reason) { vehicleProfileError = String(reason); }
    finally { vehicleProfileBusy = false; }
  }

  async function discardVehicleProfilePreview(previewId: string) {
    try { await discardProfileResume(previewId); vehicleProfilePreview = null; }
    catch (reason) { vehicleProfileError = String(reason); }
  }

  async function continueVehicleProfileSelection() {
    if (vehicleProfileBusy) return;
    vehicleProfileBusy = true;
    vehicleProfileError = "";
    try {
      const current = await vehicleProfilesStatus();
      const requested = requestedAdapterSignals();
      await invoke("continue_profile_selection", {
        logSignalIds: requested, graphSignalIds: graphSignalIds.filter((id) => requested.includes(id)),
        derivedDefinitions: derivedSignalDefinitions, expectedObdGeneration: current.obd_connection_generation,
      });
      await refreshVehicleProfileView();
    } catch (reason) { vehicleProfileError = String(reason); }
    finally { vehicleProfileBusy = false; }
  }

  async function cancelVehicleProfileOperation() {
    try { await invoke("cancel_vehicle_profile_operations"); await refreshVehicleProfileView(); }
    catch (reason) { vehicleProfileError = String(reason); }
  }

  function selectAdapter(adapter: AdapterKind) {
    if (researchRunView.running) return;
    selectedAdapter = adapter;
    if (adapter === "obdlink_sx") void refreshSxPorts();
    if (adapter === "openport2") void refreshOpenPortProviders();
    if (adapter === "elm327" || adapter === "a30") void refreshBluetoothDevices();
    if (adapter === "candlelight_obd") void refreshCanObdAdapters();
  }

  async function refreshCanObdAdapters() {
    canObdDiscoveryError = "";
    try {
      const adapters = await invoke<CanDeviceCandidate[]>("available_can_obd_adapters");
      canObdAdapters = adapters;
      if (!adapters.some(({ id }) => id === selectedCanObdDeviceId)) {
        selectedCanObdDeviceId = adapters[0]?.id ?? "";
        canObdIdentity = undefined;
      }
    } catch (reason) {
      canObdAdapters = [];
      selectedCanObdDeviceId = "";
      canObdIdentity = undefined;
      canObdDiscoveryError = String(reason);
    }
  }

  function identifyCanObd() {
    return run(async () => {
      const selection = canObdSelection();
      canObdIdentity = undefined;
      const device = await invoke<DeviceDescriptor>("identify_can_obd", { selection });
      canObdIdentity = { selectionKey: canObdSelectionKey, device };
    });
  }

  function identifyBluetooth() {
    return run(async () => {
      bluetoothIdentity = undefined;
      const command = selectedAdapter === "a30" ? "identify_a30" : "identify_elm327";
      bluetoothIdentity = await invoke<DeviceDescriptor>(command, { address: selectedBluetoothAddress });
    });
  }

  function refreshOpenPortProviders() {
    return run(async () => {
      openPortIdentity = undefined;
      openPortProviderDiagnostics = [];
      try {
        const discovery = await invoke<J2534ProviderDiscovery>("available_openport2_providers");
        openPortProviders = discovery.providers;
        openPortProviderDiagnostics = discovery.diagnostics;
        if (!openPortProviders.some(({ id }) => id === selectedOpenPortProvider)) {
          selectedOpenPortProvider = openPortProviders[0]?.id ?? "";
        }
      } catch (caught) {
        openPortProviders = [];
        selectedOpenPortProvider = "";
        openPortProviderDiagnostics = [`Provider discovery failed: ${String(caught)}`];
      }
    });
  }

  function identifySx() {
    return run(async () => {
      sxIdentity = undefined;
      sxIdentity = await invoke<DeviceDescriptor>("identify_obdlink_sx", { portName: selectedSxPort });
    });
  }

  function identifyOpenPort() {
    return run(async () => {
      openPortIdentity = undefined;
      openPortIdentity = await invoke<DeviceDescriptor>("identify_openport2", {
        providerId: selectedOpenPortProvider,
      });
    });
  }

  function restorePreMedgSelection() {
    if (!preMedgSelection) return;
    logSignalIds = preMedgSelection.log;
    if (session) liveGraphSignalIds = preMedgSelection.graph;
    else graphSignalIds = preMedgSelection.graph;
    preMedgSelection = null;
  }

  function disconnect() {
    return run(async () => {
      if (vehicleProjectSaveTimer !== undefined) window.clearTimeout(vehicleProjectSaveTimer);
      vehicleProjectSaveTimer = undefined;
      try { await flushVehicleProjectSave(); }
      catch (reason) {
        vehicleProjectError = `Workspace save before disconnect failed: ${String(reason)}`;
        showError(vehicleProjectError);
      }
      await invoke("disconnect_obd");
      obdConnected = false;
      restorePreMedgSelection();
      activeVehicleProject = null;
      vehicleProjectStatus = null;
      vehicleProjectPromptOpen = false;
      vehicleProjectManualMode = false;
      activeAdapterDescriptor = null;
      activeConnectionCapabilities = null;
      if (!canConnected) recording = false;
      status = canConnected && canWorkbenchStatus
        ? `Candlelight CAN · ${canWorkbenchStatus.bitrate.toLocaleString()} bit/s · ${canWorkbenchStatus.listen_only ? "listen-only" : "active"}`
        : "Disconnected";
    });
  }

  function startRecording() {
    return run(async () => {
      await clearSession();
      recordingPath = await invoke<string>("start_recording");
      recording = true;
      exportPath = "";
    });
  }

  function recordFromConnect() {
    return run(async () => {
      await clearSession();
      const result = await invoke<{ path: string; backfilled_count: number; omitted_count: number }>("start_recording_from_connect");
      recordingPath = result.path;
      recording = true;
      exportPath = "";
      status = `Recording · ${result.backfilled_count.toLocaleString()} retained samples included${result.omitted_count ? ` · ${result.omitted_count.toLocaleString()} older samples unavailable` : ""}`;
    });
  }

  function stopRecording() {
    return run(async () => {
      const result = await invoke<{ path: string; sample_count: number }>("stop_recording");
      recordingPath = result.path;
      recording = false;
      automaticRecording = false;
      status = `Saved ${result.sample_count.toLocaleString()} samples`;
      await activateSession(await invoke<RecordingInfo>("load_last_recording"));
    });
  }

  function insertLiveMarker() {
    return run(async () => {
      await invoke("insert_marker", { label: "Manual marker", note: markerNote.trim() });
      markerNote = "";
    });
  }

  function exportCsv() {
    return run(async () => { exportPath = await invoke<string>("export_csv"); });
  }

  function exportLiveCsv() {
    return run(async () => {
      const samples = liveCsvSamples(liveCsvBuffer.snapshot(), visibleLiveSignalIds);
      const path = await invoke<string | null>("export_live_csv", { samples });
      if (path) {
        exportPath = path;
        status = `Saved ${samples.length.toLocaleString()} live samples${liveCsvBuffer.droppedSamples ? ` · oldest samples omitted at the buffer limit` : ""}`;
      }
    });
  }

  let sharePath = "";
  function shareRecording(path: string) {
    sharePath = path;
  }

  function saveRecordingAs(path: string) {
    return run(async () => {
      const destination = await invoke<string | null>("save_recording_as", { path });
      if (destination) status = "Session copy saved";
    });
  }

  function openSessionFile() {
    return run(async () => {
      const info = await invoke<RecordingInfo | null>("open_session_file");
      if (info) await activateSession(info);
    });
  }

  function updateAutomaticTriggerConfig(config: AutomaticTriggerConfig) {
    automaticTriggerConfig = normalizeAutomaticTriggerConfig(
      config,
      automaticTriggerSignals.map((signal) => signal.id),
      automaticTriggerSignals[0]?.id ?? defaultAutomaticTriggerConfig.signal_id,
    );
  }

  function armAutomaticTrigger() {
    return run(async () => {
      updateAutomaticTriggerConfig(automaticTriggerConfig);
      automaticTriggerStatus = await invoke<AutomaticTriggerStatus>("arm_automatic_trigger", {
        config: automaticTriggerConfig,
      });
      status = "Automatic trigger armed";
    });
  }

  function disarmAutomaticTrigger() {
    return run(async () => {
      automaticTriggerStatus = await invoke<AutomaticTriggerStatus>("disarm_automatic_trigger");
      status = connected ? "Automatic trigger disarmed" : "Disconnected";
    });
  }

  function closeSession() {
    return run(async () => {
      await invoke("stop_replay");
      await clearSession();
    });
  }

  function togglePlayback() {
    return run(async () => {
      if (playback.playing) await invoke("pause_replay");
      else {
        if (session && playback.duration_ns > 0) {
          const currentSpan = timeWindow.endNs - timeWindow.startNs;
          const view = currentSpan >= playback.duration_ns
            ? { startNs: 0, endNs: 30_000_000_000 }
            : timeWindow;
          timeWindow = followPlayhead(view, playback.position_ns, playback.duration_ns);
        }
        await invoke("start_replay", { speed: playback.speed });
      }
      playback = await invoke<PlaybackState>("playback_state");
    });
  }

  function scheduleGraphWindow(info: RecordingInfo, signalIds: string[], range: TimeWindow) {
    pendingGraphRefresh = { info, signalIds: [...signalIds], range: { ...range } };
    if (graphRefreshTimer !== undefined) return;
    const scrubbing = scrubPending !== null || scrubInFlight !== null;
    const delay = Math.max(0, graphRefreshIntervalMs(scrubbing) - (performance.now() - lastGraphRefreshAt));
    graphRefreshTimer = window.setTimeout(() => {
      graphRefreshTimer = undefined;
      lastGraphRefreshAt = performance.now();
      const request = pendingGraphRefresh;
      pendingGraphRefresh = undefined;
      if (request && request.info === session) {
        refreshGraphWindow(request.info, request.signalIds, request.range);
      }
    }, delay);
  }

  function returnToStart() {
    return seek(0);
  }

  function seek(positionNs: number) {
    return run(async () => {
      await invoke("seek_replay", { positionNs: clampSeekPosition(positionNs, playback.duration_ns) });
      playback = await invoke<PlaybackState>("playback_state");
      await refreshPlaybackReadouts(playback.position_ns, session?.signals.map((signal) => signal.id) ?? graphSignalIds);
    });
  }

  function scrubWheel(deltaY: number) {
    if (!session) return;
    const base = scrubPending ?? scrubInFlight ?? playback.position_ns;
    const result = scrubTimeWindow(base, deltaY, timeWindow, playback.duration_ns);
    scrubTo(result.positionNs, result.range);
  }

  function scrubTo(positionNs: number, range = followPlayhead(timeWindow, positionNs, playback.duration_ns)) {
    scrubPending = clampSeekPosition(positionNs, playback.duration_ns);
    playback = { ...playback, position_ns: scrubPending };
    timeWindow = range;
    if (scrubInFlight === null) flushScrub();
  }

  async function flushScrub() {
    while (scrubPending !== null) {
      const info = session;
      const positionNs = scrubPending;
      const signalIds = info?.signals.map((signal) => signal.id) ?? graphSignalIds;
      scrubPending = null;
      scrubInFlight = positionNs;
      try {
        await invoke("seek_replay", { positionNs });
        const [state, values] = await Promise.all([
          invoke<PlaybackState>("playback_state"),
          invoke<Sample[]>("recording_values_at", { signalIds, positionNs }),
        ]);
        if (session === info && scrubPending === null) {
          playback = state;
          latest = Object.fromEntries(values.map((sample) => [sample.signal_id, sample]));
          if (playback.playing && session) timeWindow = followPlayhead(timeWindow, playback.position_ns, playback.duration_ns);
        }
      } catch (reason) {
        showError(reason);
      } finally {
        scrubInFlight = null;
      }
    }
  }

  function setSpeed(speed: number) {
    return run(async () => {
      await invoke("set_replay_speed", { speed });
      playback = await invoke<PlaybackState>("playback_state");
    });
  }

  function addMarker(label: string, note: string) {
    return run(async () => {
      const marker = await invoke<Marker>("add_playback_marker", { label, note });
      if (session) session = { ...session, markers: [...session.markers, marker] };
    });
  }

  function updateMarker(id: number, label: string, note: string) {
    return run(async () => {
      const marker = await invoke<Marker>("update_playback_marker", { id, label, note });
      if (session) session = { ...session, markers: session.markers.map((item) => item.id === id ? marker : item) };
    });
  }

  function deleteMarker(id: number) {
    return run(async () => {
      await invoke("delete_playback_marker", { id });
      if (session) session = { ...session, markers: session.markers.filter((marker) => marker.id !== id) };
      playback = await invoke<PlaybackState>("playback_state");
      if (timeWindow.endNs > playback.duration_ns) {
        const endNs = Math.min(timeWindow.endNs, playback.duration_ns);
        const startNs = Math.min(timeWindow.startNs, endNs);
        timeWindow = startNs < endNs
          ? { startNs, endNs }
          : { startNs: 0, endNs: playback.duration_ns };
      }
    });
  }

  function zoom(factor: number) {
    if (!session) return;
    timeWindow = zoomTimeWindow(timeWindow, playback.position_ns, factor, playback.duration_ns);
  }

  function pan(fraction: number) {
    if (!session) return;
    timeWindow = panTimeWindow(
      timeWindow,
      (timeWindow.endNs - timeWindow.startNs) * fraction,
      playback.duration_ns,
    );
  }

  function resetZoom() {
    if (session) timeWindow = { startNs: 0, endNs: playback.duration_ns };
  }

  function toggleLogSignal(signalId: string, enabled: boolean) {
    const previousLogSignalIds = logSignalIds;
    const previousGraphSignalIds = graphSignalIds;
    ({ logSignalIds, graphSignalIds } = setLogSignal(logSignalIds, graphSignalIds, signalId, enabled));
    if (!signalId.startsWith("subaru:")) return;
    const request = ++subaruLoggingRequest;
    if (!obdConnected || !activeAdapterDescriptor || !isTauri()) {
      logSignalIds = previousLogSignalIds;
      graphSignalIds = previousGraphSignalIds;
      showError("Connect an OBD adapter before logging a Subaru catalog signal.");
      return;
    }
    subaruLoggingBusy = true;
    void (async () => {
      try {
        const current = await vehicleProfilesStatus();
        const candidateIds = logSignalIds
          .filter((id) => id.startsWith("subaru:"))
          .map((id) => id.slice("subaru:".length));
        const result = await invoke<OemPollingStatus>("set_subaru_logging", {
          candidateIds,
          adapterId: activeAdapterDescriptor!.stable_id,
          connectionGeneration: current.obd_connection_generation,
        });
        if (request === subaruLoggingRequest) {
          status = result.active
            ? `Subaru OEM research logging · ${result.signal_count} selected · reads are unverified`
            : "Subaru OEM research logging stopped";
        }
      } catch (reason) {
        if (request === subaruLoggingRequest) {
          logSignalIds = previousLogSignalIds;
          graphSignalIds = previousGraphSignalIds;
          showError(reason);
        }
      } finally {
        if (request === subaruLoggingRequest) subaruLoggingBusy = false;
      }
    })();
  }

  function requestedAdapterSignals() {
    const supportedIds = new Set(availableSignals
      .filter(({ id }) => !id.startsWith("can:"))
      .map(({ id }) => id));
    return logSignalIds.filter((id) => supportedIds.has(id));
  }

  function toggleGraphSignal(signalId: string, enabled: boolean) {
    graphSignalIds = setGraphSignal(graphSignalIds, signalId, enabled);
    if (enabled && canSignalDefinitions.some(({ id }) => id === signalId)) {
      workbenchGraphSignalIds = rememberWorkbenchGraphSignalId(workbenchGraphSignalIds, signalId);
    }
    if (session && !playback.playing) {
      refreshPlaybackReadouts(playback.position_ns, session.signals.map((signal) => signal.id)).catch(showError);
    }
  }

  function updateCanSignalDefinitions(fields: CanSignalDefinition[]) {
    const resetSignalIds = canSignalIdsNeedingReset(canSignalDefinitions, fields);
    if (resetSignalIds.length) clearCanSignalSamples(resetSignalIds);
    const oldIds = new Set(canSignalDefinitions.map(({ id }) => id));
    const nextIds = new Set(fields.map(({ id }) => id));
    canSignalDefinitions = fields;
    workbenchGraphSignalIds = workbenchGraphSignalIds.filter((id) => !oldIds.has(id) || nextIds.has(id));
    logSignalIds = [...new Set([
      ...logSignalIds.filter((id) => !oldIds.has(id) || nextIds.has(id)),
      ...fields.map(({ id }) => id),
    ])];
    graphSignalIds = graphSignalIds.filter((id) => !oldIds.has(id) || nextIds.has(id));
  }

  async function saveCanSignalField(field: CanSignalDefinition) {
    const next = [...canSignalDefinitions.filter(({ id }) => id !== field.id), field];
    if (canWorkbenchStatus?.connected) await invoke("configure_can_signals", { fields: next });
    updateCanSignalDefinitions(next);
    graphSignalIds = setGraphSignal(graphSignalIds, field.id, true);
    workbenchGraphSignalIds = rememberWorkbenchGraphSignalId(workbenchGraphSignalIds, field.id);
  }

  async function removeCanSignalField(signalId: string) {
    const next = canSignalDefinitions.filter(({ id }) => id !== signalId);
    if (canWorkbenchStatus?.connected) await invoke("configure_can_signals", { fields: next });
    updateCanSignalDefinitions(next);
  }

  async function clearLiveCanEventAnalysis() {
    await invoke("clear_can_event_results");
  }

  function clearCanSignalSamples(signalIds = canSignalDefinitions.map(({ id }) => id)) {
    const cleared = withoutCanSamples(
      latest,
      series,
      signalIds,
    );
    latest = cleared.latest;
    series = cleared.series;
  }

  function clearCanTriggerCapture() {
    canTriggerCapture = null;
  }

  function resetCanIdReplayUi() {
    canIdReplayGeneration++;
    canIdReplayStatus = null;
    canIdReplayStartPending = false;
    canIdReplayStopPending = false;
    canIdReplayError = "";
    canIdReplayHistorySpanNs = 0;
    activeCanIdReplayId = null;
    pendingCanIdReplayEvents = [];
  }

  async function startCanIdReplay(frames: CanFrame[]) {
    if (!canIdReplayStartEnabled || frames.length === 0) {
      throw new Error("ID replay requires an active CAN connection, a paired capture, no scan, and at least one retained RX frame.");
    }
    return startCanReplayRequest(
      () => canWorkbenchCommands.startCanIdReplay(frames),
      Math.max(0, frames[frames.length - 1].elapsed_ns - frames[0].elapsed_ns),
    );
  }

  async function startCanReplayRequest(
    request: () => Promise<CanIdReplayStatus>,
    historySpanNs: number,
  ): Promise<CanIdReplayStatus> {
    if (canIdReplayActive || canScanRunning || busy) throw new Error("Stop the current operation before starting another replay.");
    const generation = canIdReplayGeneration;
    canIdReplayStartPending = true;
    canIdReplayStopPending = false;
    canIdReplayError = "";
    canIdReplayStatus = null;
    activeCanIdReplayId = null;
    pendingCanIdReplayEvents = [];
    canIdReplayHistorySpanNs = historySpanNs;
    try {
      const started = await request();
      if (generation !== canIdReplayGeneration) throw new Error("The CAN connection changed while starting replay.");
      activeCanIdReplayId = started.replay_id;
      canIdReplayStatus = mergeCanIdReplayStatus(null, started);
      for (const update of pendingCanIdReplayEvents) {
        if (update.replay_id === activeCanIdReplayId) {
          canIdReplayStatus = mergeCanIdReplayStatus(canIdReplayStatus, update);
        }
      }
      pendingCanIdReplayEvents = [];
      canIdReplayError = canIdReplayStatus.state === "failed" ? canIdReplayStatus.error ?? "CAN ID replay failed." : "";
      if (canIdReplayStatus.state !== "running") canIdReplayStopPending = false;
      return canIdReplayStatus;
    } catch (reason) {
      if (generation === canIdReplayGeneration) {
        canIdReplayError = String(reason);
        pendingCanIdReplayEvents = [];
      }
      throw reason;
    } finally {
      if (generation === canIdReplayGeneration) canIdReplayStartPending = false;
    }
  }

  function startSavedCanReplay(preview: SavedCanReplayPreviewView, expectedCanGeneration: number, expectedOutputCaptureId: number) {
    return startCanReplayRequest(
      () => invoke<CanIdReplayStatus>("start_saved_can_replay", { previewId: preview.preview_id, expectedCanGeneration, expectedOutputCaptureId }),
      preview.summary.source_span_ns,
    );
  }

  async function stopCanIdReplay() {
    if (canIdReplayStatus?.state !== "running" || canIdReplayStopPending) return;
    const generation = canIdReplayGeneration;
    canIdReplayStopPending = true;
    canIdReplayError = "";
    try {
      await canWorkbenchCommands.stopCanIdReplay();
    } catch (reason) {
      if (generation === canIdReplayGeneration) {
        canIdReplayStopPending = false;
        canIdReplayError = String(reason);
      }
      throw reason;
    }
  }

  function startCanOemCandidate(candidateId: string) {
    return run(async () => {
      const spec = await invoke<OemCandidateTrySpec>("start_can_oem_candidate", { candidateId });
      graphResearchCandidate(spec.candidate);
      status = `Started source-backed CAN read · ${candidateId}`;
    });
  }

  function updateDerivedSignals(definitions: DerivedSignalDefinition[]) {
    const oldIds = new Set(derivedSignalDefinitions.map(({ id }) => id));
    const nextIds = new Set(definitions.map(({ id }) => id));
    const added = definitions.filter(({ id }) => !oldIds.has(id)).map(({ id }) => id);
    const keepSelected = (ids: string[]) => ids.filter((id) => !oldIds.has(id) || nextIds.has(id));
    logSignalIds = [...new Set([...keepSelected(logSignalIds), ...added])];
    graphSignalIds = [...new Set([...keepSelected(graphSignalIds), ...added])];
    derivedSignalDefinitions = definitions;
  }

  function openDerivedSignalEditor(source: DerivedSignalSource) {
    derivedSignalSource = source;
    derivedSignalDialog?.showModal();
  }

  function tareDerivedSignal(signalId: string) {
    return run(async () => {
      const tareOffset = await invoke<number>("tare_derived_signal", { signalId });
      derivedSignalDefinitions = derivedSignalDefinitions.map((definition) => definition.id === signalId
        ? { ...definition, tare_offset: tareOffset }
        : definition);
    });
  }

  function updateSignalColor(signalId: string, color: string) {
    signalColors = { ...signalColors, [signalId]: color };
    try { localStorage.setItem("lognook.signal-colors", JSON.stringify(signalColors)); } catch { /* Preferences are optional. */ }
  }

  function graphResearchCandidate(candidate: import("./types").OemCandidate) {
    const id = `oem:${candidate.candidate_id}`;
    researchSignalOptions = upsertResearchSignalOption(researchSignalOptions, {
      id,
      name: candidate.name,
      unit: candidate.unit,
      description: `Service ${candidate.service} · ${candidate.request_header} → ${candidate.response_header} · ${candidate.research_state} · ${candidate.vehicle_validation} · SHA ${candidate.source_blob_sha} · ${candidate.license ?? "license not listed"}`,
      formula: candidate.formula,
      pid: candidate.service === "21" ? Number.parseInt(candidate.identifier, 16) : undefined,
      research: true,
    });
    workbenchGraphSignalIds = rememberWorkbenchGraphSignalId(workbenchGraphSignalIds, id);
    graphSignalIds = [...new Set([...graphSignalIds, id])];
  }

  function graphA30ReadValue(value: A30GraphValue) {
    if (!signalCatalog.some((signal) => signal.id === value.signal_id)) {
      researchSignalOptions = upsertResearchSignalOption(researchSignalOptions, {
        id: value.signal_id,
        name: value.name,
        unit: value.unit,
        description: `Mode ${value.service.toString(16).toUpperCase().padStart(2, "0")} captured read result`,
        pid: value.pid ?? undefined,
        research: true,
      });
    }
    workbenchGraphSignalIds = rememberWorkbenchGraphSignalId(workbenchGraphSignalIds, value.signal_id);
    graphSignalIds = [...new Set([...graphSignalIds, value.signal_id])];
  }

  function updateResearchRunView(view: ResearchRunViewState) {
    researchRunView = view;
    researchReportExportPath = "";
  }

  async function exportResearchRunReport() {
    const report = researchRunView.report;
    if (!report || reportExporting) return;
    reportExporting = true;
    try {
      researchReportExportPath = await invoke<string | null>("export_research_run_report", { report }) ?? "";
    } catch (reason) {
      showError(reason);
    } finally {
      reportExporting = false;
    }
  }

  function resetPreferences() {
    if (researchRunView.running) return;
    const preferences = restoreWorkspacePreferences(null, signalCatalog.map(({ id }) => id), defaultWorkspacePreferences, Math.max(36, window.innerHeight * 0.3));
    logSignalIds = preferences.logSignalIds;
    if (session) liveGraphSignalIds = preferences.graphSignalIds;
    else graphSignalIds = preferences.graphSignalIds;
    graphMode = preferences.graphMode;
    signalPickerVisible = preferences.signalPickerVisible;
    statusHeight = preferences.statusHeight;
    theme = preferences.theme;
    highContrast = preferences.highContrast;
    uiScale = preferences.uiScale;
    signalColors = {};
    wheelScrubbing = false;
    automaticTriggerConfig = { ...defaultAutomaticTriggerConfig };
    derivedSignalDefinitions = [];
    canSignalDefinitions = [];
    researchSignalOptions = [];
    workbenchGraphSignalIds = [];
    try {
      localStorage.removeItem(workspacePreferencesKey);
      localStorage.removeItem(researchSignalOptionsKey);
      localStorage.removeItem(workbenchGraphSignalIdsKey);
      localStorage.removeItem(canSignalDefinitionsKey);
      localStorage.removeItem("lognook.signal-colors");
      localStorage.removeItem("lognook.wheel-scrubbing");
      localStorage.removeItem("lognook.automatic-trigger");
      localStorage.removeItem("lognook.derived-signals");
      localStorage.removeItem("lognook.graph-preferences.v1");
      localStorage.removeItem("lognook.vehicle-profile-mode.v1");
      vehicleProfileMode = false;
    } catch { /* Preferences are optional. */ }
    window.dispatchEvent(new Event("lognook-reset-graph-preferences"));
  }

  function swapGraphPositions(fromId: string, toId: string) {
    graphSignalIds = swapPositions(graphSignalIds, graphSignalIds.indexOf(fromId), graphSignalIds.indexOf(toId));
  }

  function resizeStatus(event: PointerEvent) {
    if (!statusResize) return;
    statusHeight = Math.max(36, Math.min(window.innerHeight * 0.3, statusResize.height + statusResize.y - event.clientY));
  }

  function finishStatusResize() {
    statusResize = null;
  }

  function startCanSplitResize(event: PointerEvent) {
    const splitter = event.currentTarget as HTMLDivElement | null;
    if (!measurementsElement || !splitter) return;
    canSplitResize = { y: event.clientY, height: canMonitorHeight, availableHeight: measurementsElement.clientHeight };
    splitter.setPointerCapture(event.pointerId);
  }

  function resizeCanSplit(event: PointerEvent) {
    if (!canSplitResize) return;
    canMonitorHeight = adjustCanMonitorHeight(
      canSplitResize.height,
      event.clientY - canSplitResize.y,
      canSplitResize.availableHeight,
    );
  }

  function finishCanSplitResize() {
    canSplitResize = null;
  }

  function resizeCanSplitFromKeyboard(event: KeyboardEvent) {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    canMonitorHeight = adjustCanMonitorHeight(
      canMonitorHeight,
      event.key === "ArrowUp" ? 16 : -16,
      measurementsElement?.clientHeight ?? window.innerHeight,
    );
  }

  function resizeStatusFromKeyboard(event: KeyboardEvent) {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    statusHeight = Math.max(36, Math.min(window.innerHeight * 0.3, statusHeight + (event.key === "ArrowUp" ? 16 : -16)));
  }

  function sampleRate(signalId: string): string {
    const points = session ? sessionSeries[signalId] ?? [] : series[signalId] ?? [];
    if (points.length < 2) return "— Hz";
    const previous = points.at(-2)!;
    const current = points.at(-1)!;
    const delta = current.elapsed_ns - previous.elapsed_ns;
    return delta > 0 ? `${(1e9 / delta).toFixed(1)} Hz` : "— Hz";
  }

  function formatSignalValue(value: number | undefined, unit: string): string {
    return value === undefined ? `— ${unit}` : `${value.toFixed(1)} ${unit}`;
  }

  function signalColorFor(signal: SignalOption): string {
    const avoidColors = formulaSignalIds(signal.formula, availableSignals).flatMap((id) => {
      const source = availableSignals.find((candidate) => candidate.id === id);
      return source ? [signalColor(source.id, availableSignals.indexOf(source), signalColors)] : [];
    });
    return signalColor(signal.id, availableSignals.indexOf(signal), signalColors, avoidColors);
  }
</script>

<svelte:head>
  <title>LogNook · Acquisition</title>
  <meta name="description" content="Vehicle signal acquisition, recording, replay, and CAN bench research." />
</svelte:head>

<div class="app-shell" data-theme={theme} data-high-contrast={highContrast} style={`--status-height:${statusHeight}px;--ui-scale-factor:${uiScale / 100}`}>
  <header class="topbar">
    <a class="brand" href="/" aria-label="LogNook home"><span class="brand-mark">L</span><span>Log<span class="brand-accent">Nook</span></span></a>
    <div class="connection-state" aria-label={status} title={status}><span class:online={connected} class:replay={replaying} class="state-dot"></span></div>
    <SettingsPanel
      bind:wheelScrubbing
      bind:theme
      bind:highContrast
      bind:uiScale
      resetDisabled={!workspacePreferencesReady || connected || recording || replaying || session !== null || researchRunView.running}
      onAction={runShortcut}
      onReset={resetPreferences}
      diagnosticsOpen={diagnosticsOpen}
      onDiagnostics={() => diagnosticsOpen = !diagnosticsOpen}
      agentAccessStatus={agentAccessStatus}
      onAgentConfigurePin={configureAgentPin}
      onAgentUnlock={unlockAgentAccess}
      onAgentLock={lockAgentAccess}
      agentSetupJson={agentSetupJson}
    />
    <button class="button secondary" title="Vehicle diagnostics: DTCs, identity and Mode 06" onclick={() => vehicleDiagnosticsOpen = true}>Diagnostics</button>
    <button class="button secondary" title="Saved vehicle and ECU signal selections" onclick={openVehicleProfiles}>Profiles</button>
    <button class="button secondary" title="Browse diagnostic signal recipes" onclick={openSignalPresets}>Presets</button>
    <div class="session-tools">
      <details class="session-browser-details topbar-session-browser" bind:open={sessionBrowserOpen}>
        <summary aria-label="Browse saved sessions" title="Browse saved sessions">Browse saved sessions</summary>
        <SessionBrowser open={sessionBrowserOpen} disabled={busy || recording || researchRunView.running} openDisabled={connected || recording || researchRunView.running} onOpen={openSavedRecording} onShare={shareRecording} onSaveAs={saveRecordingAs} />
      </details>
      {#if !session}
        <button class="button secondary open-csv-compact" title="Open CSV or LogNook session" aria-label="Open session file" onclick={openSessionFile} disabled={busy || connected || recording || researchRunView.running}>CSV</button>
      {/if}
    </div>
    <span class="milestone">MultiAdaptCan-v1</span>
  </header>

  {#if canIdReplayStatus || canIdReplayStartPending || canIdReplayError}
    <aside class="can-id-replay-global" aria-label="CAN ID replay status">
      {#if canIdReplayStartPending && !canIdReplayStatus}<span role="status">Starting CAN ID replay…</span>{/if}
      {#if canIdReplayStatus}
        <span role="status">CAN ID replay {canIdReplayStatus.state} · {canIdReplayStatus.sent_frames.toLocaleString()}/{canIdReplayStatus.total_frames.toLocaleString()} TX frames submitted · {canIdReplayStatus.extended ? "29" : "11"}-bit 0x{canIdReplayStatus.can_id.toString(16).toUpperCase()}{#if canIdReplayHistorySpanNs} · {(canIdReplayHistorySpanNs / 1e9).toFixed(3)} s retained RX history{/if} · Adapter TX echoes are tracked separately; ECU receipt is not confirmed.</span>
      {/if}
      {#if canIdReplayError}<span class="can-id-replay-error" role="alert">{canIdReplayError}</span>{/if}
      {#if canIdReplayStatus?.state === "running"}
        <button class="button danger" type="button" onclick={stopCanIdReplay} disabled={canIdReplayStopPending}>Stop ID replay</button>
      {/if}
    </aside>
  {/if}

  <SessionShare path={sharePath} onClose={() => sharePath = ""} onSaved={(message) => status = message} />
  {#if vehicleProjectPromptOpen}
    <VehicleProjectPrompt
      project={activeVehicleProject}
      busy={vehicleProjectBusy}
      error={vehicleProjectError}
      onLoad={() => void chooseVehicleProject("load_last_state")}
      onFresh={() => void chooseVehicleProject("start_fresh")}
      onClose={continueWithoutVin}
    />
  {/if}
  {#if unavailableProjectSignalIds.size && activeVehicleProject}
    <aside class="vehicle-project-unavailable" role="status">
      Saved selections unavailable on this connection (kept in {activeVehicleProject.profile.name}): {Array.from(unavailableProjectSignalIds).join(", ")}
    </aside>
  {/if}

  <DiagnosticsPanel
    open={diagnosticsOpen}
    liveRecords={diagnosticRecords}
    listenerError={diagnosticsListenerError}
    connectedAdapterId={obdConnected && activeAdapterDescriptor ? activeAdapterDescriptor.stable_id : null}
    connectedAdapterLabel={activeAdapterDescriptor?.hardware_family ?? "OBD adapter"}
    onClose={() => diagnosticsOpen = false}
    onChooseRecording={chooseDiagnosticsRecording}
    onExport={exportSupportBundle}
  />
  <VehicleDiagnosticsPanel
    open={vehicleDiagnosticsOpen}
    adapterFamily={obdConnected ? activeAdapterDescriptor?.hardware_family ?? null : null}
    adapterId={obdConnected ? activeAdapterDescriptor?.stable_id ?? null : null}
    connectionGeneration={obdConnected ? vehicleProfileStatus?.obd_connection_generation ?? null : null}
    diagnosticCapabilities={obdConnected ? activeConnectionCapabilities?.diagnostics ?? null : null}
    onClose={() => vehicleDiagnosticsOpen = false}
  />
  <dialog class="vehicle-profiles-dialog" aria-label="Signal presets" bind:this={presetsDialog} onclose={() => presetsOpen = false}>
    <PresetPicker
      open={presetsOpen}
      connected={obdConnected}
      generation={vehicleProfileStatus?.obd_connection_generation ?? 0}
      logIds={logSignalIds}
      graphIds={graphSignalIds}
      definitions={signalCatalog}
      profiles={savedVehicleProfiles}
      profileMatches={vehicleProfileStatus?.profile_matches ?? []}
      selectionSnapshot={currentVehicleSelection()}
      selectedPresetId={vehicleCurrentPresetId}
      onSelectedPresetId={updateVehicleProjectPreset}
      onClose={() => presetsOpen = false}
      onApply={(selection) => { logSignalIds = selection.log_signal_ids; graphSignalIds = selection.graph_signal_ids; status = "Preset selection applied through the connected acquisition owner"; }}
    />
  </dialog>
  <main>
    <dialog class="vehicle-profiles-dialog" aria-labelledby="vehicle-profiles-title" bind:this={vehicleProfilesDialog}
      onclose={() => vehicleProfilesOpen = false}
      oncancel={() => { vehicleProfilesOpen = false; if (vehicleProfileBusy) void cancelVehicleProfileOperation(); }}>
      <div class="vehicle-profile-dialog-bar">
        <label><input type="checkbox" bind:checked={vehicleProfileMode} /> Use saved profiles when connecting the simulator</label>
        <button class="button secondary" type="button" onclick={() => vehicleHistoryOpen = !vehicleHistoryOpen}>{vehicleHistoryOpen ? "Vehicle profiles" : "Vehicle history"}</button>
        <button class="button secondary" type="button" onclick={() => vehicleProfilesOpen = false}>Close</button>
      </div>
      {#if vehicleHistoryOpen}
        <VehicleHistoryPanel open={vehicleHistoryOpen} profiles={savedVehicleProfiles} onOpenRecording={openSavedRecording} />
      {:else}
      <VehicleProfilePanel
        profiles={savedVehicleProfiles}
        catalogProfiles={vehicleProfileCatalogVehicles}
        status={vehicleProfileStatus}
        preview={vehicleProfilePreview}
        busy={vehicleProfileBusy || busy || recording || replaying || session !== null || researchRunView.running || canScanRunning || canIdReplayActive}
        error={vehicleProfileError}
        onRecognize={() => void recognizeVehicleProfile()}
        onSave={(name, manualAssociation, catalogVehicleId) => void saveCurrentVehicleProfile(name, manualAssociation, catalogVehicleId)}
        onPrepareResume={(id) => void previewVehicleProfile(id)}
        onManualAssociate={(id) => void previewVehicleProfile(id)}
        onManualProjectSelect={(id) => void selectManualVehicleProject(id)}
        onApplyResume={(id, revision, generation) => void resumeVehicleProfile(id, revision, generation)}
        onDiscardResume={(id) => void discardVehicleProfilePreview(id)}
        onContinueSelection={() => void continueVehicleProfileSelection()}
      />
      {#if vehicleProfileBusy}<button class="button danger" type="button" onclick={cancelVehicleProfileOperation}>Stop profile operation</button>{/if}
      {/if}
    </dialog>
    <section class="workspace-toolbar" aria-label="Acquisition controls">
      <div class="workspace-title"><p class="eyebrow">LIVE WORKSPACE</p><h1>Acquisition</h1></div>
      <div class="toolbar-groups">
        <div class="toolbar-group utility-group" role="group" aria-label="Graph and data tools">
          <div class="mode-control">
            <span class="toolbar-label">GRAPH VIEW</span>
            <div class="mode-switch" role="group" aria-label="Graph view">
              <button class:active={graphMode === "overlay"} aria-pressed={graphMode === "overlay"} onclick={() => graphMode = "overlay"}>Combined</button>
              <button class:active={graphMode === "separate"} aria-pressed={graphMode === "separate"} onclick={() => graphMode = "separate"}>Separate</button>
            </div>
          </div>
          <div class="session-actions">
            {#if recording}
              <input class="text-input toolbar-input" bind:value={markerNote} placeholder="Marker note (optional)" aria-label="Marker note" disabled={busy} />
              <button class="button secondary" onclick={insertLiveMarker} disabled={busy}>＋ Marker</button>
            {:else if connected && !session}
              <button class="button secondary" onclick={exportLiveCsv} disabled={busy || !hasLiveCsvSamples} title="Save the retained live samples for logged signals as CSV">Save CSV</button>
            {:else}
              <button class="button secondary" onclick={exportCsv} disabled={busy || (!recordingPath && !session)} title="Export recorded data as CSV" aria-label="Export CSV">Export</button>
            {/if}
          </div>
        </div>
        <span class="toolbar-divider" aria-hidden="true"></span>
        <div class="toolbar-group connection-actions" role="group" aria-label="Connection and recording controls">
          {#if obdConnected}
            <button class="button secondary" onclick={disconnect} disabled={busy || researchRunView.running}>{selectedAdapter === "medg_tuning_log" ? "Stop following" : "Disconnect OBD"}</button>
          {:else}
            <select class="text-input adapter-select" value={selectedAdapter} onchange={(event) => selectAdapter(event.currentTarget.value as AdapterKind)} aria-label="Adapter" disabled={busy || recording || replaying || researchRunView.running}>
              <option value="simulator">Simulator</option>
              <option value="obdlink_sx">OBDLink SX</option>
              <option value="elm327">Bluetooth ELM327</option>
              <option value="a30">Xtool A30/A30M</option>
              <option value="openport2">OpenPort 2</option>
              <option value="candlelight_obd">Candlelight OBD (GS-USB)</option>
              <option value="medg_tuning_log">MEDG fast log</option>
            </select>
            {#if selectedAdapter === "obdlink_sx"}
              <select class="text-input port-select" bind:value={selectedSxPort} onchange={() => sxIdentity = undefined} aria-label="OBDLink SX serial port" disabled={busy || recording || sxPorts.length === 0 || replaying || researchRunView.running}>
                {#if sxPorts.length === 0}<option value="">No SX found</option>{/if}
                {#each sxPorts as port}<option value={port}>{port}</option>{/each}
              </select>
            {:else if selectedAdapter === "openport2"}
              <select class="text-input provider-select" bind:value={selectedOpenPortProvider} onchange={() => openPortIdentity = undefined} aria-label="OpenPort J2534 provider" disabled={busy || recording || openPortProviders.length === 0 || replaying || researchRunView.running}>
                {#if openPortProviders.length === 0}<option value="">No OpenPort provider</option>{/if}
                {#each openPortProviders as provider}<option value={provider.id}>{provider.name}</option>{/each}
              </select>
              <select class="text-input protocol-select" bind:value={openPortMode} aria-label="OpenPort protocol mode" disabled={busy || recording || replaying || researchRunView.running}>
                <option value="obd_can">OBD-II CAN</option>
                <option value="subaru_ssm">Subaru SSM K-Line</option>
                <option value="medg981">MEDG9.8.1 tuning</option>
              </select>
              {#if openPortMode === "medg981"}
                <label class="adapter-number" title="Opt-in 50 Hz CAN5 broadcast (LiveBase v2 RAM control word at 0x0080BE70; unchecked uses read-only 0x2C+0x2A)">
                  <input type="checkbox" bind:checked={openPortMedgCan5} aria-label="Enable MEDG9.8.1 CAN5 50 Hz stream" disabled={busy || recording || replaying || researchRunView.running} />
                  CAN5 50Hz
                </label>
              {/if}
              <button class="button secondary adapter-refresh" onclick={refreshOpenPortProviders} disabled={busy || recording || replaying || researchRunView.running} title="Refresh registered 32-bit J2534 providers" aria-label="Refresh OpenPort providers">↻</button>
            {:else if selectedAdapter === "elm327" || selectedAdapter === "a30"}
              <select class="text-input bluetooth-select" bind:value={selectedBluetoothAddress} onchange={() => bluetoothIdentity = undefined} aria-label="Paired Bluetooth device" disabled={busy || recording || replaying || bluetoothDevices.length === 0 || researchRunView.running}>
                {#if bluetoothDevices.length === 0}<option value="">No paired Bluetooth device</option>{/if}
                {#each bluetoothDevices as device (device.address)}<option value={device.address}>{device.name} · {device.address}</option>{/each}
              </select>
              <button class="button secondary adapter-refresh" onclick={refreshBluetoothDevices} disabled={busy || recording || replaying || refreshingBluetoothDevices || researchRunView.running} title="Refresh paired Bluetooth devices" aria-label="Refresh Bluetooth devices">↻</button>
            {:else if selectedAdapter === "candlelight_obd"}
              <select class="text-input can-obd-device-select" bind:value={selectedCanObdDeviceId} onchange={() => canObdIdentity = undefined} aria-label="Candlelight USB adapter" disabled={busy || recording || canObdAdapters.length === 0 || replaying || researchRunView.running}>
                {#if canObdAdapters.length === 0}<option value="">No Candlelight GS-USB adapter</option>{/if}
                {#each canObdAdapters as device (device.id)}<option value={device.id}>{device.product ?? "USB CAN"}{device.serial_number ? ` · ${device.serial_number}` : ` · ${device.bus_id}`}</option>{/each}
              </select>
              <label class="adapter-number">Interface <input class="text-input" type="number" min="0" max="255" bind:value={canObdInterfaceNumber} aria-label="USB interface number" disabled={busy || recording || replaying || researchRunView.running} /></label>
              <label class="adapter-number">Channel <input class="text-input" type="number" min="0" max="255" bind:value={canObdChannel} aria-label="CAN channel number" disabled={busy || recording || replaying || researchRunView.running} /></label>
              <button class="button secondary adapter-refresh" onclick={refreshCanObdAdapters} disabled={busy || recording || replaying || researchRunView.running} title="Refresh detected GS-USB devices" aria-label="Refresh Candlelight devices">↻</button>
            {/if}
            {#if selectedAdapter !== "simulator" && selectedAdapter !== "medg_tuning_log"}
              <button class="button secondary" onclick={selectedAdapter === "candlelight_obd" ? identifyCanObd : selectedAdapter === "openport2" ? identifyOpenPort : selectedAdapter === "obdlink_sx" ? identifySx : identifyBluetooth} disabled={connectionControls.identifyDisabled} title={`Identify ${adapterLabel(selectedAdapter)}`} aria-label={`Identify ${adapterLabel(selectedAdapter)}`}>Identify</button>
              {#if (selectedAdapter === "obdlink_sx" && sxIdentity?.path === selectedSxPort) || (selectedAdapter === "openport2" && openPortIdentity?.stable_id === selectedOpenPortProvider) || ((selectedAdapter === "elm327" || selectedAdapter === "a30") && bluetoothIdentityMatches) || (selectedAdapter === "candlelight_obd" && canObdIdentityMatches)}
                <span class="adapter-identified" title={selectedAdapter === "openport2" ? openPortIdentity?.firmware : selectedAdapter === "obdlink_sx" ? sxIdentity?.firmware : selectedAdapter === "candlelight_obd" ? canObdIdentity?.device.hardware_family : bluetoothIdentity?.hardware_family}>Ready</span>
              {/if}
            {/if}
            {#if canObdConnecting}
              <button class="button danger" type="button" onclick={cancelCanObdConnect} disabled={canObdCancelRequested}>{canObdCancelRequested ? "Cancelling…" : "Cancel Connect"}</button>
            {/if}
            <button class="button primary" onclick={connectSelectedAdapter} disabled={connectionControls.connectDisabled} title={connectionControls.connectLabel} aria-label={connectionControls.connectLabel}>{selectedAdapter === "medg_tuning_log" ? "Follow live CSV" : "Connect"}</button>
          {/if}
          {#if recording}
            <button class="button danger" onclick={stopRecording} disabled={busy || researchRunView.running} title="Stop recording" aria-label="Stop recording">Stop</button>
          {:else}
            <button class="button record" onclick={startRecording} disabled={busy || !connected || replaying}>● Record</button>
            <button class="button record" onclick={recordFromConnect} disabled={busy || !connected || replaying} title="Record available decoded samples since connection, then continue live. Memory holds at most 100,000 samples; earlier data may be unavailable. Raw CAN frames need Capture.">Rec From Connect</button>
          {/if}
        </div>
      </div>
    </section>


    {#if session}
      <PlaybackPanel
        info={session}
        {playback}
        {markers}
        range={timeWindow}
        openDisabled={connected}
        disabled={busy || recording}
        onOpen={openSessionFile}
        onClose={closeSession}
        onTogglePlay={togglePlayback}
        onStart={returnToStart}
        onScrub={scrubTo}
        onSpeed={setSpeed}
        onAddMarker={addMarker}
        onUpdateMarker={updateMarker}
        onDeleteMarker={deleteMarker}
        onJumpMarker={seek}
        onZoom={zoom}
        onPan={pan}
        onReset={resetZoom}
      />
    {/if}

    <dialog class="derived-signal-dialog" aria-label="Derived signal editor" bind:this={derivedSignalDialog} onclose={() => derivedSignalSource = null}>
      <button class="derived-dialog-close" type="button" aria-label="Close derived signal editor" onclick={() => derivedSignalDialog?.close()}>×</button>
      <DerivedSignalsPanel
        definitions={derivedSignalDefinitions}
        baseSignalIds={signalCatalog.map(({ id }) => id)}
        sourceSignal={derivedSignalSource}
        currentValues={currentDerivedValues}
        disabled={busy || obdConnected || recording || replaying || session !== null}
        tareDisabled={busy || !obdConnected || replaying || session !== null}
        onChange={updateDerivedSignals}
        onTare={tareDerivedSignal}
      />
    </dialog>

    <div class="workspace-grid" class:pid-picker-hidden={!signalPickerVisible}>
      <button class="pid-list-toggle" aria-controls="signal-picker" aria-expanded={signalPickerVisible} onclick={() => signalPickerVisible = !signalPickerVisible} disabled={researchRunView.running}>{signalPickerVisible ? "Hide List" : "Show List"}</button>
      <aside id="signal-picker" class="panel signal-panel" hidden={!signalPickerVisible}>
        <div class="panel-heading"><div><p class="eyebrow">{session || pidPickerView === "signals" ? "SIGNAL PICKER" : pidPickerView === "oem" ? "PID DATABASE" : "TEST WORKBENCH"}</p><div style="display:flex; align-items:center; gap:6px;"><h2>{session ? "Recorded signals" : pidPickerView === "signals" ? "Engine · Mode 01" : pidPickerView === "oem" ? "OEM research" : "CAN bus fields"}</h2>{#if !session && pidPickerView === "can"}<CanHelp />{/if}</div></div><span class="count-pill">{session ? `${graphSignalIds.length} graphed` : pidPickerView === "signals" ? `${logSignalIds.length} logging · ${graphSignalIds.length} graphed` : pidPickerView === "oem" ? "OEM catalog" : `${canSignalDefinitions.length} CAN fields`}</span></div>
        {#if !session}
          <div class="pid-picker-tabs three-tabs" role="group" aria-label="Signal source and workbench">
          <button class:active={pidPickerView === "signals"} aria-label="Live PIDs" aria-pressed={pidPickerView === "signals"} onclick={() => pidPickerView = "signals"} disabled={researchRunView.running}>Live</button>
          <button class:active={pidPickerView === "oem"} aria-label="OEM Research" aria-pressed={pidPickerView === "oem"} onclick={() => pidPickerView = "oem"} disabled={researchRunView.running}>OEM</button>
          <button class:active={pidPickerView === "can"} aria-label="CAN Workbench" aria-pressed={pidPickerView === "can"} onclick={() => pidPickerView = "can"} disabled={researchRunView.running}>CAN</button>
        </div>
        {/if}
        {#if session || pidPickerView === "signals"}
          <input class="text-input signal-search" type="search" bind:this={signalSearchInput} bind:value={signalSearch} placeholder="Search PID, name or unit" aria-label="Search signals" />
          <AutomaticTriggerPanel
            signals={automaticTriggerSignals}
            config={automaticTriggerConfig}
            status={automaticTriggerStatus}
            disabled={busy || (!obdConnected && !automaticTriggerStatus.armed) || recording || replaying || session !== null}
            onConfigChange={updateAutomaticTriggerConfig}
            onArm={armAutomaticTrigger}
            onDisarm={disarmAutomaticTrigger}
          />
          <div class="signal-columns" aria-hidden="true"><span></span><span></span><span>Log</span><span>Graph</span></div>
          <div class="signal-list">
            {#each filteredSignals as signal (signal.id)}
              <div class="signal-option">
                <input class="signal-color" type="color" value={signalColorFor(signal)} aria-label={`Color for ${signal.name}`} onchange={(event) => updateSignalColor(signal.id, event.currentTarget.value)} />
                <span class="signal-copy">
                  <span class="signal-name-row"><span title={signal.name}>{signal.name}</span><strong>{formatSignalValue(latest[signal.id]?.value, signal.unit)}</strong></span>
                  <small title={signal.description}>{signal.id.startsWith("subaru:") ? "SUBARU · UNVERIFIED" : signal.research ? "RESEARCH" : signal.pid === undefined ? signal.id : `PID ${signal.pid.toString(16).toUpperCase().padStart(2, "0")}`} · avg {formatSignalValue(signalAverages[signal.id], signal.unit)}</small>
                </span>
                <input type="checkbox" aria-label={`Log ${signal.name}`} checked={session ? true : logSignalIds.includes(signal.id)} onchange={(event) => toggleLogSignal(signal.id, event.currentTarget.checked)} disabled={session !== null || (!signal.id.startsWith("subaru:") && obdConnected && !vehicleProfileStatus?.profile_standby) || (signal.id.startsWith("subaru:") && vehicleProfileStatus?.profile_standby === true) || recording || busy || (subaruLoggingBusy && signal.id.startsWith("subaru:")) || (signal.id.startsWith("subaru:") && !obdConnected) || (researchSignalOptions.some((research) => research.id === signal.id) && !signal.id.startsWith("subaru:"))} />
                <input type="checkbox" aria-label={`Graph ${signal.name}`} checked={graphSignalIds.includes(signal.id)} onchange={(event) => toggleGraphSignal(signal.id, event.currentTarget.checked)} disabled={busy || (!session && !logSignalIds.includes(signal.id) && !researchSignalOptions.some((research) => research.id === signal.id) && !workbenchGraphSignalIds.includes(signal.id))} />
              </div>
            {:else}
              <p class="no-signals">{availableSignals.length ? "No matching signals" : "Loading signals…"}</p>
            {/each}
          </div>
          <p class="panel-hint">{session ? "Recorded signals are fixed; Graph controls visibility." : "Logging acquires the PID and adds it to Graph. Hide a trace while continuing to log it."}</p>
        {:else if pidPickerView === "oem"}
        {#key vehicleWorkspaceRestoreToken}
        <OemCatalogPanel
          savedWorkspaceFilters={vehicleCatalogFilters}
          onWorkspaceFiltersChange={updateVehicleProjectFilters}
          subaruDisabled={busy || replaying || session !== null || canScanRunning || canIdReplayActive || researchRunView.running}
          onSubaruSelect={selectSubaruRequest}
          onAddSubaruSignal={addSubaruSignal}
          selectedPort={selectedAdapter === "obdlink_sx" ? selectedSxPort : ""}
          selectedBluetoothAddress={selectedAdapter === "a30" || selectedAdapter === "elm327" ? selectedBluetoothAddress : ""}
          selectedAdapter={medgDirectMode || selectedAdapter === "medg_tuning_log" ? undefined : selectedAdapter}
          activeAdapter={activeAdapterDescriptor}
          connectionGeneration={obdConnected ? vehicleProfileStatus?.obd_connection_generation ?? null : null}
          onGraphCandidate={graphResearchCandidate}
          onGraphReadValue={graphA30ReadValue}
          onRunUpdate={updateResearchRunView}
          canConnected={canWorkbenchStatus?.connected ?? false}
          canCandidateDisabled={!canTransmitEnabled(canWorkbenchStatus, canCaptureOpen) || busy || canScanRunning}
          onTryCanCandidate={startCanOemCandidate}
          disabled={busy || !obdConnected || !activeAdapterDescriptor || medgMode || replaying || session !== null}
        />
        {/key}
        {/if}
        <CanWorkbenchPanel
          subaruSelection={subaruWorkbenchSelection}
          hidden={session !== null || pidPickerView !== "can"}
          workspaceBusy={busy || replaying || researchRunView.running || session !== null}
          {recording}
          status={canWorkbenchStatus}
          fields={canSignalDefinitions}
          scanResults={canScanResults}
          txStatuses={canTxStatuses}
          transportErrors={canTransportErrors}
          triggerCapture={canTriggerCapture}
          correlationSamples={canCorrelationSamples}
          scanRunning={canScanRunning}
          canIdReplayRunning={canIdReplayActive}
          canIdReplayStatus={canIdReplayStatus}
          onStartSavedCanReplay={startSavedCanReplay}
          onStopCanIdReplay={stopCanIdReplay}
          bind:captureOpen={canCaptureOpen}
          bind:capturePath={canCapturePath}
          onFieldsChanged={updateCanSignalDefinitions}
          onClearTriggerCapture={clearCanTriggerCapture}
        />
      </aside>

      <section class="measurements" class:can-split={!session && pidPickerView === "can"} style={`--can-monitor-height:${canMonitorHeight}px`} bind:this={measurementsElement} aria-label="Measurements">
        {#if !session && pidPickerView === "can"}
          <CanTrafficPanel
            frames={canFrames}
            trafficSummary={canTrafficSummary}
            liveEventAnalysis={canLiveEventAnalysis}
            fields={canSignalDefinitions}
            canIdReplayEnabled={canIdReplayStartEnabled}
            canIdReplayGeneration={canIdReplayGeneration}
            replayStartPending={canIdReplayStartPending}
            replayStopPending={canIdReplayStopPending}
            replayStatus={canIdReplayStatus}
            replayError={canIdReplayError}
            onSaveField={saveCanSignalField}
            onRemoveField={removeCanSignalField}
            onClearEvents={clearLiveCanEventAnalysis}
            onStartCanIdReplay={startCanIdReplay}
            onStopCanIdReplay={stopCanIdReplay}
          />
          <div class="can-monitor-splitter" role="slider" tabindex="0" aria-orientation="vertical" aria-valuemin="120" aria-valuemax={Math.max(120, (measurementsElement?.clientHeight ?? 288) - 168)} aria-valuenow={canMonitorHeight} aria-label="CAN monitor height"
            onpointerdown={startCanSplitResize} onpointermove={resizeCanSplit} onpointerup={finishCanSplitResize} onpointercancel={finishCanSplitResize} onkeydown={resizeCanSplitFromKeyboard}></div>
        {/if}
        {#if visibleSignals.length === 0}
          <div class="empty-state"><span class="empty-icon">⌁</span><h3>{session ? "No signals selected" : "Select signals to begin"}</h3><p>{session ? "Choose recorded signals to add them to the graph." : "Choose one or more PIDs, then connect an adapter."}</p></div>
        {:else}
          <div class="graph-workspace">
            <SignalGraphs
              {traces}
              {graphSignalIds}
              {graphMode}
              onReorder={swapGraphPositions}
              onCreateDerivedSignal={openDerivedSignalEditor}
              onToggleGraphSignal={toggleGraphSignal}
              onSeek={session ? seek : undefined}
              onWheelScrub={session && wheelScrubbing ? scrubWheel : undefined}
              onZoomTime={session ? zoom : undefined}
              onResetTimeZoom={session ? resetZoom : undefined}
              live={!session && connected}
              timeWindow={session ? timeWindow : undefined}
              markers={session ? markers : []}
              playheadNs={session ? playback.position_ns : undefined}
            />
          </div>
        {/if}
        {#if !session && pidPickerView === "oem"}
          <ResearchRunResults
            state={researchRunView}
            exportDisabled={reportExporting}
            exportPath={researchReportExportPath}
            onExport={exportResearchRunReport}
          />
        {/if}
      </section>
    </div>
  </main>
  <footer class="status-dock" aria-live="polite">
    <div class="status-resize-grip" role="slider" tabindex="0" aria-orientation="vertical" aria-valuemin="36" aria-valuemax={Math.round(window.innerHeight * 0.3)} aria-valuenow={Math.round(statusHeight)} aria-label="Resize status panel"
      onpointerdown={(event) => { statusResize = { y: event.clientY, height: statusHeight }; event.currentTarget.setPointerCapture(event.pointerId); }}
      onpointermove={resizeStatus} onpointerup={finishStatusResize} onpointercancel={finishStatusResize} onkeydown={resizeStatusFromKeyboard}></div>
    <div class="status-content">
      <strong>{status}</strong>
      {#if error}<span class="status-error" role="alert">{error}</span>{/if}
      {#if selectedAdapter === "obdlink_sx" && sxDiscoveryError}<span class="status-error" role="alert">SX port scan failed: {sxDiscoveryError}</span>{/if}
      {#if (selectedAdapter === "elm327" || selectedAdapter === "a30") && bluetoothDiscoveryError}<span class="status-error" role="alert">Bluetooth device scan failed: {bluetoothDiscoveryError}</span>{:else if (selectedAdapter === "elm327" || selectedAdapter === "a30") && !bluetoothDevices.length}<span class="status-info">Pair the adapter in Windows Bluetooth settings, then refresh paired devices.</span>{/if}
      {#if selectedAdapter === "openport2"}
        {#if openPortProviders.length}<span class="status-info">{openPortProviders.length} eligible 32-bit J2534 provider(s) registered; Identify checks adapter availability.</span>{/if}
        {#each openPortProviderDiagnostics as diagnostic}<span class={openPortProviders.length ? "status-info" : "status-error"} role={openPortProviders.length ? undefined : "alert"}>{diagnostic}</span>{/each}
      {/if}
      {#if selectedAdapter === "medg_tuning_log"}
        <span class="status-info">Follow the CSV from the running MEDG logger. LogNook graphs and records new samples while the kit logger owns OpenPort.</span>
      {/if}
      {#if medgDirectMode}
        <span class="status-info">LogNook connects through OpenPort and verifies the MEDG9.8.1 ECU strategy before logging.</span>
      {/if}
      {#if selectedAdapter === "candlelight_obd"}
        {#if canObdDiscoveryError}<span class="status-error" role="alert">Candlelight discovery failed: {canObdDiscoveryError}</span>{/if}
        <span class="status-info">Identify checks USB identity only and sends no CAN frame. Connect discovers generic Mode 01 support over 11-bit CAN at 500 kbit/s.</span>
        <span class="status-info">Candlelight OBD does not provide vehicle/VIN recognition yet. Connect uses supported generic signals; choose a vehicle project manually from Profiles if needed.</span>
        {#if canObdIdentityMatches}<span class="status-success">Identified {canObdIdentity?.device.hardware_family} · channel {canObdChannel}</span>{/if}
      {/if}
      {#if sxIdentity}<span class="status-success">Identified {sxIdentity.hardware_family} · {sxIdentity.firmware} · serial {sxIdentity.stable_id}</span>{/if}
      {#if automaticTriggerStatus.armed}<span class="status-success">Automatic trigger armed · {automaticTriggerStatus.config?.signal_id} {automaticTriggerStatus.config?.direction} {automaticTriggerStatus.config?.threshold}</span>{/if}
      {#if recording}<span class="status-recording"><span class="pulse-dot"></span>{automaticRecording ? "Automatic trigger recording" : "Recording live samples"} · {recordingPath}</span>{/if}
      {#if exportPath}<span class="status-success">CSV exported · {exportPath}</span>{/if}
    </div>
  </footer>
</div>
