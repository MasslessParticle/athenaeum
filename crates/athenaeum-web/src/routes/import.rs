// Import routes: a night's frames from a card or folder into the library. Thin mirrors of `commands/import.rs` in the
// Tauri shell; logic in `athenaeum_core::api::import`. Every path is held to the allowed roots.

use std::sync::Arc;

use athenaeum_core::api::import as api;
use athenaeum_core::api::{ApiError, PathPolicy};
use athenaeum_core::events::ProgressEmitter;
use athenaeum_core::import::models::{ImportEdit, ImportOptions, ImportPlanPage, ImportRun};
use athenaeum_core::services::ServiceContext;
use axum::{extract::State, http::StatusCode, response::Response, Json};
use serde::Deserialize;

use super::api_err;
use super::scan_roots::allowed_roots_policy;
use crate::events::SseProgressEmitter;
use crate::WebAppState;

type Answer<T> = Result<Json<T>, (StatusCode, String)>;

async fn blocking<T: Send + 'static>(
    state: &WebAppState,
    work: impl FnOnce(&Arc<ServiceContext>, &PathPolicy) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, (StatusCode, String)> {
    let ctx = state.ctx.clone();
    let policy = allowed_roots_policy(&state.allowed_paths);
    tokio::task::spawn_blocking(move || work(&ctx, &policy))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("import task panicked: {e}")))?
        .map_err(api_err)
}

fn emitter(state: &WebAppState) -> Arc<dyn ProgressEmitter> {
    Arc::new(SseProgressEmitter::new(state.event_tx.clone()))
}

/// `POST /api/list_imports`
#[tracing::instrument(skip_all, err(Debug), level = "debug")]
pub async fn list_imports(State(state): State<WebAppState>) -> Answer<Vec<ImportRun>> {
    blocking(&state, |ctx, _| api::list_imports(ctx)).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanImportSourceArgs {
    pub source_path: String,
    pub library_path: Option<String>,
}

/// `POST /api/scan_import_source`
#[tracing::instrument(skip_all, err(Debug))]
pub async fn scan_import_source(
    State(state): State<WebAppState>,
    Json(args): Json<ScanImportSourceArgs>,
) -> Answer<ImportRun> {
    let emitter = emitter(&state);
    blocking(&state, move |ctx, policy| {
        api::scan_import_source(ctx, emitter, policy, &args.source_path, args.library_path.as_deref())
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetImportPlanArgs {
    pub run_id: i64,
    pub group_id: Option<String>,
    pub offset: i64,
    pub limit: i64,
    pub failed_only: Option<bool>,
}

/// `POST /api/get_import_plan`
#[tracing::instrument(skip_all, err(Debug), level = "debug")]
pub async fn get_import_plan(
    State(state): State<WebAppState>,
    Json(args): Json<GetImportPlanArgs>,
) -> Answer<ImportPlanPage> {
    blocking(&state, move |ctx, _| {
        let failed_only = args.failed_only.unwrap_or(false);
        api::get_import_plan(ctx, args.run_id, args.group_id.as_deref(), args.offset, args.limit, failed_only)
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditImportItemsArgs {
    pub run_id: i64,
    pub item_ids: Option<Vec<i64>>,
    pub group_id: Option<String>,
    pub edit: ImportEdit,
}

/// `POST /api/edit_import_items`
#[tracing::instrument(skip_all, err(Debug))]
pub async fn edit_import_items(
    State(state): State<WebAppState>,
    Json(args): Json<EditImportItemsArgs>,
) -> Answer<ImportPlanPage> {
    blocking(&state, move |ctx, policy| {
        api::edit_import_items(ctx, policy, args.run_id, args.item_ids.as_deref(), args.group_id.as_deref(), &args.edit)
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetImportOptionsArgs {
    pub run_id: Option<i64>,
    pub options: ImportOptions,
}

/// `POST /api/set_import_options`
#[tracing::instrument(skip_all, err(Debug))]
pub async fn set_import_options(
    State(state): State<WebAppState>,
    Json(args): Json<SetImportOptionsArgs>,
) -> Answer<Option<ImportPlanPage>> {
    blocking(&state, move |ctx, policy| api::set_import_options(ctx, policy, args.run_id, &args.options)).await.map(Json)
}

/// `POST /api/get_import_options`
#[tracing::instrument(skip_all, err(Debug))]
pub async fn get_import_options(State(state): State<WebAppState>) -> Answer<ImportOptions> {
    blocking(&state, |ctx, _| api::get_import_options(ctx)).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRunArgs {
    pub run_id: i64,
}

/// `POST /api/start_import`
#[tracing::instrument(skip_all, err(Debug))]
pub async fn start_import(State(state): State<WebAppState>, Json(args): Json<ImportRunArgs>) -> Answer<ImportRun> {
    let emitter = emitter(&state);
    blocking(&state, move |ctx, policy| api::start_import(ctx, emitter, policy, args.run_id)).await.map(Json)
}

/// `POST /api/cancel_import`. Answers `null`: `httpApi.invoke` reads every answer as JSON.
#[tracing::instrument(skip_all, err(Debug))]
pub async fn cancel_import(State(state): State<WebAppState>, Json(args): Json<ImportRunArgs>) -> Answer<()> {
    let emitter = emitter(&state);
    blocking(&state, move |ctx, policy| api::cancel_import(ctx, emitter, policy, args.run_id)).await.map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeImportArgs {
    pub run_id: i64,
    pub retry_failed: bool,
}

/// `POST /api/resume_import`
#[tracing::instrument(skip_all, err(Debug))]
pub async fn resume_import(State(state): State<WebAppState>, Json(args): Json<ResumeImportArgs>) -> Answer<ImportRun> {
    let emitter = emitter(&state);
    blocking(&state, move |ctx, policy| api::resume_import(ctx, emitter, policy, args.run_id, args.retry_failed))
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreviewArgs {
    pub run_id: i64,
    pub item_id: i64,
}

/// `POST /api/get_import_preview`: a stretched JPEG of a frame that is still in the source, through the renderer and
/// memory cache of `get_frame_preview`.
#[tracing::instrument(skip_all, err(Debug), level = "debug")]
pub async fn get_import_preview(
    State(state): State<WebAppState>,
    Json(args): Json<ImportPreviewArgs>,
) -> Result<Response, (StatusCode, String)> {
    let one = api::PREVIEW_GATE.lock().await;
    let path = blocking(&state, move |ctx, policy| api::import_preview_path(ctx, policy, args.run_id, args.item_id)).await?;
    // A task of its own holds the gate: a client that goes away does not let the next render start beside this one.
    tokio::spawn(async move {
        let _one = one;
        super::images::render_path_jpeg(&state, path, Some("preview".into())).await
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("preview task panicked: {e}")))?
}

#[cfg(test)]
mod tests {
    use crate::events::SseEvent;
    use crate::routes::build_router;
    use crate::routes::tests::test_state_with_catalog;
    use crate::WebAppState;
    use axum::body::{to_bytes, Body, Bytes};
    use axum::http::{header, Request, StatusCode};
    use axum::Router;
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tokio::sync::broadcast::Receiver;
    use tower::ServiceExt;

    const W: usize = 96;
    const H: usize = 64;

    /// A light with stars in it, no two the same, as FITS or XISF, mono or with a Bayer pattern.
    fn write_light(path: &Path, seq: usize, bayer: bool) {
        use athenaeum_core::fits_writer::{Card, CardValue};
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut data: Vec<f32> = (0..W * H).map(|i| 0.05 + 0.001 * ((i * 7 + seq) % 11) as f32).collect();
        for star in 0..12 {
            let (cx, cy) = (8 + star * 7, 8 + (star * 23 + seq * 5) % (H - 16));
            for y in cy - 4..=cy + 4 {
                for x in cx - 4..=(cx + 4).min(W - 1) {
                    let d2 = (x as f32 - cx as f32).powi(2) + (y as f32 - cy as f32).powi(2);
                    data[y * W + x] += 0.7 * (-d2 / 3.0).exp();
                }
            }
        }
        let text = |s: &str| CardValue::Str(s.into());
        let mut cards = vec![
            ("IMAGETYP", text("LIGHT")),
            ("OBJECT", text("M31")),
            ("FILTER", text("Ha")),
            ("DATE-LOC", text("2026-12-12T22:00:00")),
            ("EXPTIME", CardValue::Real(60.0)),
        ];
        if bayer {
            cards.push(("BAYERPAT", text("RGGB")));
        }
        let cards: Vec<Card> = cards.into_iter().map(|(k, v)| Card::new(k, v).unwrap()).collect();
        if path.extension().unwrap() == "xisf" {
            athenaeum_core::fits_writer::xisf_writer::write_xisf_f32(path, W, H, 1, &data, &cards).unwrap();
        } else {
            athenaeum_core::fits_writer::write_fits_f32(path, W, H, 1, &data, &cards).unwrap();
        }
    }

    /// The router over a fresh catalog, allowed to see `card` and `library` only.
    struct Host {
        app: Router,
        events: Receiver<SseEvent>,
        root: PathBuf,
        _dir: tempfile::TempDir,
    }

    impl Host {
        fn new() -> Self {
            let (mut state, dir): (WebAppState, _) = test_state_with_catalog(None);
            let (tx, events) = tokio::sync::broadcast::channel(4096);
            state.event_tx = tx;
            let root = dir.path().to_path_buf();
            for name in ["card", "library", "private"] {
                std::fs::create_dir(root.join(name)).unwrap();
            }
            state.allowed_paths = ["card", "library"].map(|n| root.join(n).canonicalize().unwrap()).to_vec();
            Self { app: build_router(state, None), events, root, _dir: dir }
        }

        fn path(&self, name: &str) -> String {
            self.root.join(name).to_string_lossy().into_owned()
        }

        async fn send(&self, command: &str, args: Value) -> (StatusCode, String, Bytes) {
            let request = Request::builder()
                .method("POST")
                .uri(format!("/api/{command}"))
                .header("content-type", "application/json")
                .body(Body::from(args.to_string()))
                .unwrap();
            let answer = self.app.clone().oneshot(request).await.unwrap();
            let kind = answer.headers().get(header::CONTENT_TYPE).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            (answer.status(), kind, to_bytes(answer.into_body(), usize::MAX).await.unwrap())
        }

        /// What `httpApi.invoke` does with an answer: JSON, or a failure.
        async fn call(&self, command: &str, args: Value) -> Value {
            let (status, _, body) = self.send(command, args).await;
            assert_eq!(status, StatusCode::OK, "{command}: {}", String::from_utf8_lossy(&body));
            serde_json::from_slice(&body).unwrap_or_else(|e| panic!("{command} answers no JSON: {e}"))
        }

        async fn refused(&self, command: &str, args: Value) -> StatusCode {
            let (status, _, body) = self.send(command, args).await;
            assert!(!status.is_success() && !body.is_empty(), "{command}: {status}");
            status
        }

        /// The import events up to and with the next `import-complete`.
        async fn until_complete(&mut self) -> Vec<(String, Value)> {
            let mut seen = Vec::new();
            loop {
                let event = tokio::time::timeout(Duration::from_secs(60), self.events.recv()).await.expect("no end").unwrap();
                if event.event_name.starts_with("import-") {
                    let end = event.event_name == "import-complete";
                    seen.push((event.event_name, event.data));
                    if end {
                        return seen;
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn a_night_goes_from_the_card_into_the_library() {
        let mut host = Host::new();
        let files = ["night/L_1.fits", "night/L_2.xisf", "night/L_3.fits"];
        for (n, file) in files.iter().enumerate() {
            write_light(&host.root.join("card").join(file), n, n == 2);
        }
        let original = |host: &Host, n: usize| std::fs::read(host.root.join("card").join(files[n])).unwrap();
        let before = [0, 1, 2].map(|n| original(&host, n));

        assert_eq!(host.call("list_imports", json!({})).await, json!([]));
        assert_eq!(host.call("get_import_options", json!({})).await["libraryPath"], Value::Null);
        let run = host.call("scan_import_source", json!({ "sourcePath": host.path("card"), "libraryPath": host.path("library") })).await;
        assert_eq!(run["status"], "scanning");
        let id = run["id"].clone();
        let seen = host.until_complete().await;
        assert_eq!(seen.last().unwrap(), &("import-complete".into(), json!({ "runId": id, "status": "ready" })));
        let steps: Vec<_> = seen[..seen.len() - 1].iter().map(|(_, p)| p["step"].as_str().unwrap()).collect();
        assert!(steps.first() == Some(&"listing") && steps.contains(&"reading"), "{steps:?}");

        let overview = json!({ "runId": id, "groupId": null, "offset": 0, "limit": 0 });
        let page = host.call("get_import_plan", overview).await;
        let group = &page["groups"][0];
        assert_eq!((&group["count"], &group["tickableCount"], &group["knownKinds"]), (&json!(3), &json!(3), &json!(["new"])));
        let items = host.call("get_import_plan", json!({ "runId": id, "groupId": group["id"], "offset": 0, "limit": 10 })).await;
        let item = |file: &str| items["items"].as_array().unwrap().iter().find(|i| i["relPath"] == file).unwrap()["id"].clone();

        for file in files {
            let (status, kind, jpeg) = host.send("get_import_preview", json!({ "runId": id, "itemId": item(file) })).await;
            assert_eq!((status, kind.as_str()), (StatusCode::OK, "image/jpeg"), "{file}: {}", String::from_utf8_lossy(&jpeg));
            assert!(jpeg.starts_with(&[0xFF, 0xD8]) && jpeg.len() > 500, "{file}");
        }
        assert_eq!(std::fs::read_dir(host.root.join("card/night")).unwrap().count(), 3, "nothing is left beside the files");
        assert_eq!(host.refused("get_import_preview", json!({ "runId": id, "itemId": 9999 })).await, StatusCode::NOT_FOUND);

        let edit = json!({ "runId": id, "itemIds": [item(files[2])], "edit": { "selected": false } });
        assert_eq!(host.call("edit_import_items", edit).await["run"]["counts"]["selected"], 2);
        let mut options = page["run"]["options"].clone();
        options["timeZone"] = Value::Null;
        options["followUp"] = json!({ "group": false, "matchCalibration": false, "analyze": false });
        let page = host.call("set_import_options", json!({ "runId": id, "options": options })).await;
        assert_eq!((&page["run"]["options"], &page["blockers"]), (&options, &json!([])));
        assert_eq!(host.call("get_import_options", json!({})).await, options);

        assert_eq!(host.call("start_import", json!({ "runId": id })).await["status"], "copying");
        let seen = host.until_complete().await;
        assert_eq!(seen.last().unwrap().1, json!({ "runId": id, "status": "done" }));
        assert!(seen.len() > 1 && seen[..seen.len() - 1].iter().all(|(_, p)| p["phase"] != "scanning" && p["step"].is_null()));

        let runs = host.call("list_imports", json!({})).await;
        assert_eq!((&runs[0]["status"], &runs[0]["summary"]["copied"]), (&json!("done"), &json!(2)), "{runs}");
        for n in [0, 1] {
            let name = Path::new(files[n]).file_name().unwrap();
            let copy = host.root.join("library/Lights/M31/2026-12-12/Ha").join(name);
            assert_eq!(std::fs::read(&copy).unwrap(), before[n], "{}", files[n]);
        }
        assert!(!host.root.join("library/Lights/M31/2026-12-12/Ha/L_3.fits").exists());
        assert_eq!([0, 1, 2].map(|n| original(&host, n)), before);
        assert_eq!(host.refused("start_import", json!({ "runId": id })).await, StatusCode::CONFLICT);
        assert_eq!(host.refused("resume_import", json!({ "runId": 9999, "retryFailed": true })).await, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_second_copy_goes_through_the_routes() {
        let mut host = Host::new();
        write_light(&host.root.join("card/L_1.fits"), 1, false);
        // Not allowed, though its name begins like that of a folder that is.
        std::fs::create_dir(host.root.join("card2")).unwrap();
        let args = json!({ "sourcePath": host.path("card"), "libraryPath": host.path("library") });
        let run = host.call("scan_import_source", args).await;
        host.until_complete().await;
        let mut options = run["options"].clone();
        options["followUp"] = json!({ "group": false, "matchCalibration": false, "analyze": false });
        options["secondCopyPath"] = json!(host.path("card2"));
        let set = |options: &Value| json!({ "runId": run["id"], "options": options });
        assert_eq!(host.refused("set_import_options", set(&options)).await, StatusCode::FORBIDDEN);

        // Inside the library, which is allowed and still no place for it: told as the second folder's blocker.
        std::fs::create_dir(host.root.join("library/inside")).unwrap();
        options["secondCopyPath"] = json!(host.path("library/inside"));
        let page = host.call("set_import_options", set(&options)).await;
        assert_eq!(page["secondBlockers"].as_array().unwrap().len(), 1, "{page}");
        assert_eq!(page["blockers"], page["secondBlockers"]);
        let start = json!({ "runId": run["id"] });
        assert!(host.refused("start_import", start.clone()).await.is_client_error());
        options["secondCopyPath"] = Value::Null;
        assert_eq!(host.call("set_import_options", set(&options)).await["blockers"], json!([]));

        // A run made when more was allowed.
        let db = rusqlite::Connection::open(host.root.join("catalog.db")).unwrap();
        let stored = options.to_string().replace("\"secondCopyPath\":null", &format!("\"secondCopyPath\":{}", json!(host.path("card2"))));
        db.execute("UPDATE import_runs SET options = ?1", [stored]).unwrap();
        assert_eq!(host.refused("start_import", start).await, StatusCode::FORBIDDEN);
        db.execute("UPDATE import_runs SET status = 'interrupted', started_at = created_at", []).unwrap();
        let resume = json!({ "runId": run["id"], "retryFailed": false });
        assert_eq!(host.refused("resume_import", resume).await, StatusCode::FORBIDDEN);
        assert_eq!(std::fs::read_dir(host.root.join("card2")).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_cancel_answers_json_and_a_strange_path_is_forbidden() {
        let mut host = Host::new();
        write_light(&host.root.join("card/L_1.fits"), 1, false);
        write_light(&host.root.join("private/L_1.fits"), 1, false);
        for (source, library) in [("private", "library"), ("card", "private"), ("card", "library/../private")] {
            let args = json!({ "sourcePath": host.path(source), "libraryPath": host.path(library) });
            assert_eq!(host.refused("scan_import_source", args).await, StatusCode::FORBIDDEN, "{source} {library}");
        }
        for field in ["libraryPath", "secondCopyPath"] {
            let args = json!({ "runId": null, "options": { field: host.path("private") } });
            assert_eq!(host.refused("set_import_options", args).await, StatusCode::FORBIDDEN, "{field}");
        }

        let args = json!({ "sourcePath": host.path("card"), "libraryPath": host.path("library") });
        let id = host.call("scan_import_source", args).await["id"].clone();
        host.until_complete().await;
        assert_eq!(host.call("cancel_import", json!({ "runId": id })).await, Value::Null);
        assert_eq!(host.until_complete().await, [("import-complete".into(), json!({ "runId": id, "status": "cancelled" }))]);
    }
}
