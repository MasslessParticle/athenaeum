// Import commands: a night's frames from a card or folder into the library. Thin wrappers over
// `athenaeum_core::api::import`; the Axum mirror is `routes/import.rs`. All of them run in `spawn_blocking`: a plan
// hashes files and asks paths on drives that may be slow or gone.

use std::sync::Arc;

use athenaeum_core::api::import as api;
use athenaeum_core::api::{ApiError, PathPolicy};
use athenaeum_core::events::ProgressEmitter;
use athenaeum_core::import::models::{ImportEdit, ImportOptions, ImportPlanPage, ImportRun};
use athenaeum_core::services::ServiceContext;
use tauri::{AppHandle, Manager, State};

use super::AppState;
use crate::tauri_events::TauriProgressEmitter;

async fn blocking<T: Send + 'static>(
    state: &State<'_, AppState>,
    work: impl FnOnce(&Arc<ServiceContext>) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, String> {
    let ctx = state.ctx.clone();
    tokio::task::spawn_blocking(move || work(&ctx))
        .await
        .map_err(|e| format!("import task panicked: {e}"))?
        .map_err(|e| e.to_string())
}

fn emitter(app: AppHandle) -> Arc<dyn ProgressEmitter> {
    Arc::new(TauriProgressEmitter(app))
}

/// Every import, newest first. `level = "debug"`: the screen asks every few seconds.
#[tauri::command]
#[tracing::instrument(skip_all, err, level = "debug")]
pub async fn list_imports(state: State<'_, AppState>) -> Result<Vec<ImportRun>, String> {
    blocking(&state, |ctx| api::list_imports(ctx)).await
}

/// Makes a run for a source folder and reads it in the background: `import-progress`, then `import-complete`.
#[tauri::command]
#[tracing::instrument(skip_all, err)]
pub async fn scan_import_source(
    app: AppHandle,
    state: State<'_, AppState>,
    source_path: String,
    library_path: Option<String>,
) -> Result<ImportRun, String> {
    let emitter = emitter(app);
    blocking(&state, move |ctx| {
        api::scan_import_source(ctx, emitter, &PathPolicy::AllowAll, &source_path, library_path.as_deref())
    })
    .await
}

/// The plan of a run with one page of its frames. `level = "debug"`: asked per page while scrolling.
#[tauri::command]
#[tracing::instrument(skip_all, err, level = "debug")]
pub async fn get_import_plan(
    state: State<'_, AppState>,
    run_id: i64,
    group_id: Option<String>,
    offset: i64,
    limit: i64,
    failed_only: Option<bool>,
) -> Result<ImportPlanPage, String> {
    blocking(&state, move |ctx| {
        api::get_import_plan(ctx, run_id, group_id.as_deref(), offset, limit, failed_only.unwrap_or(false))
    })
    .await
}

/// Ticks, unticks or corrects frames or a whole group; answers the plan's overview.
#[tauri::command]
#[tracing::instrument(skip_all, err)]
pub async fn edit_import_items(
    state: State<'_, AppState>,
    run_id: i64,
    item_ids: Option<Vec<i64>>,
    group_id: Option<String>,
    edit: ImportEdit,
) -> Result<ImportPlanPage, String> {
    blocking(&state, move |ctx| {
        api::edit_import_items(ctx, &PathPolicy::AllowAll, run_id, item_ids.as_deref(), group_id.as_deref(), &edit)
    })
    .await
}

/// Saves the options for the next import and, with a run, changes that run's.
#[tauri::command]
#[tracing::instrument(skip_all, err)]
pub async fn set_import_options(
    state: State<'_, AppState>,
    run_id: Option<i64>,
    options: ImportOptions,
) -> Result<Option<ImportPlanPage>, String> {
    blocking(&state, move |ctx| api::set_import_options(ctx, &PathPolicy::AllowAll, run_id, &options)).await
}

/// The options the next import starts with.
#[tauri::command]
#[tracing::instrument(skip_all, err)]
pub async fn get_import_options(state: State<'_, AppState>) -> Result<ImportOptions, String> {
    blocking(&state, |ctx| api::get_import_options(ctx)).await
}

/// Starts copying a reviewed run in the background.
#[tauri::command]
#[tracing::instrument(skip_all, err)]
pub async fn start_import(app: AppHandle, state: State<'_, AppState>, run_id: i64) -> Result<ImportRun, String> {
    let emitter = emitter(app);
    blocking(&state, move |ctx| api::start_import(ctx, emitter, &PathPolicy::AllowAll, run_id)).await
}

/// Stops a run or gives up one that stopped part-way; its end is told by `import-complete`.
#[tauri::command]
#[tracing::instrument(skip_all, err)]
pub async fn cancel_import(app: AppHandle, state: State<'_, AppState>, run_id: i64) -> Result<(), String> {
    let emitter = emitter(app);
    blocking(&state, move |ctx| api::cancel_import(ctx, emitter, &PathPolicy::AllowAll, run_id)).await
}

/// Goes on with a run that stopped part-way, or tries an ended run's failed files again.
#[tauri::command]
#[tracing::instrument(skip_all, err)]
pub async fn resume_import(
    app: AppHandle,
    state: State<'_, AppState>,
    run_id: i64,
    retry_failed: bool,
) -> Result<ImportRun, String> {
    let emitter = emitter(app);
    blocking(&state, move |ctx| api::resume_import(ctx, emitter, &PathPolicy::AllowAll, run_id, retry_failed)).await
}

/// A stretched JPEG of a frame that is still in the source, as raw bytes, through the blink viewer's renderer.
#[tauri::command]
#[tracing::instrument(skip_all, err, level = "debug")]
pub async fn get_import_preview(
    app: AppHandle,
    state: State<'_, AppState>,
    run_id: i64,
    item_id: i64,
) -> Result<tauri::ipc::Response, String> {
    let _one = api::PREVIEW_GATE.lock().await;
    let path = blocking(&state, move |ctx| api::import_preview_path(ctx, &PathPolicy::AllowAll, run_id, item_id)).await?;
    // A task of its own, so that a renderer that panics on a broken file answers instead of leaving the call hanging.
    tokio::spawn(async move {
        crate::commands_rustafits::read_fits_image_bytes(path, Some("preview".into()), app.state::<AppState>()).await
    })
    .await
    .map_err(|e| format!("preview task panicked: {e}"))?
    .map(tauri::ipc::Response::new)
}
