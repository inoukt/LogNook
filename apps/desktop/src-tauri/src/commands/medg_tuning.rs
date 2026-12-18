use super::connect_with_diagnostics;
use crate::AppState;
use lognook_core::{ConnectionCapabilities, MEDG_TUNING_SIGNAL_IDS, MedgTuningLogAdapter};
use tauri::State;
use tauri_plugin_dialog::DialogExt;

#[tauri::command]
pub async fn follow_medg_tuning_log(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<ConnectionCapabilities>, String> {
    let selected = app
        .dialog()
        .file()
        .set_title("Follow the running MEDG logger")
        .add_filter("MEDG live CSV", &["csv"])
        .blocking_pick_file()
        .map(|file| file.into_path().map_err(|error| error.to_string()))
        .transpose()?;
    let Some(path) = selected else {
        return Ok(None);
    };
    let signal_ids = MEDG_TUNING_SIGNAL_IDS
        .iter()
        .map(|id| id.to_string())
        .collect();
    connect_with_diagnostics(
        &state,
        "medg_tuning_log".into(),
        signal_ids,
        |engine, ids| {
            engine
                .connect_adapter(Box::new(MedgTuningLogAdapter::new(path)), ids)
                .map_err(|error| error.to_string())
        },
    )
    .map(Some)
}
