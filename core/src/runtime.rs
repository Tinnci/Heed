//! Profile runtime shared by stdio and local-owner transports.
use crate::analysis_service::AnalysisStore;
use crate::application::ReadService;
use crate::db::Database;
use crate::imap_source::{
    ImapConfig, fetch_message_body_controlled, sync_incremental_shared_controlled,
};
use crate::remote_work::{RemoteTasks, configured_timeout};
use crate::{content_service, error::CoreError};
use serde::Deserialize;
use serde_json::{Value, json};
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{self, RecvTimeoutError, SyncSender, TrySendError},
};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type SyncConfig = Option<(ImapConfig, String, Duration)>;

#[derive(Deserialize)]
struct Request {
    jsonrpc: String,
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdParams {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackgroundIndexingParams {
    mode: BackgroundIndexingMode,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum BackgroundIndexingMode {
    Paused,
    Running,
}

#[derive(Clone)]
struct SyncWake {
    sender: SyncSender<()>,
    sync_requested: Arc<AtomicBool>,
    config: ImapConfig,
    password: String,
}
#[derive(Clone)]
struct SyncControl {
    active: Arc<Mutex<()>>,
    stopping: Arc<AtomicBool>,
}

pub struct CoreRuntime {
    executable: PathBuf,
    db_path: PathBuf,
    database: Arc<Mutex<Database>>,
    worker: Option<SyncWake>,
    body_fetch: Mutex<()>,
    content_slot: Arc<crate::work_scheduler::ContentScheduler>,
    content_stopping: Arc<AtomicBool>,
    content_generation: Arc<AtomicU64>,
    analysis_cancel: Arc<AtomicBool>,
    active_analysis: Arc<Mutex<Option<String>>>,
    embeddings: Arc<Mutex<crate::semantic_service::Engine>>,
    _content_worker: Option<ContentWorker>,
    automatic_content: bool,
    sync_control: Option<SyncControl>,
    sync_thread: Option<thread::JoinHandle<()>>,
    maintenance_slot: Mutex<()>,
    remote_tasks: Arc<RemoteTasks>,
    smtp: Mutex<Option<Arc<(crate::smtp_source::SmtpConfig, Option<String>)>>>,
}
impl Drop for CoreRuntime {
    fn drop(&mut self) {
        self.content_stopping.store(true, Ordering::Release);
        self.analysis_cancel.store(true, Ordering::Release);
        let _ = self.remote_tasks.cancel_all();
        if self.sync_thread.is_some() {
            self.content_stopping.store(true, Ordering::Release);
            // Closing the last wake sender releases a sleeping sync worker.
            self.worker.take();
            if let Some(worker) = self.sync_thread.take() {
                let _ = worker.join();
            }
        }
    }
}
struct ContentWorker {
    sender: Option<mpsc::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Drop for ContentWorker {
    fn drop(&mut self) {
        // Release the worker's database reference before the owner removes its socket.
        self.sender.take();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}
impl CoreRuntime {
    pub fn open(
        path: &Path,
        sync_config: SyncConfig,
        background_content: bool,
        executable: PathBuf,
    ) -> Result<Self, Box<dyn Error>> {
        let database = Arc::new(Mutex::new(Database::open(path)?));
        let remote_tasks = Arc::new(RemoteTasks::default());
        let content_slot = Arc::new(crate::work_scheduler::ContentScheduler::default());
        let content_generation = Arc::new(AtomicU64::new(0));
        let content_stopping = Arc::new(AtomicBool::new(false));
        let analysis_cancel = Arc::new(AtomicBool::new(false));
        let active_analysis = Arc::new(Mutex::new(None));
        let embeddings = Arc::new(Mutex::new(crate::semantic_service::Engine::default()));
        let content_wake = {
            let (sender, receiver) = mpsc::channel();
            let db = Arc::clone(&database);
            let slot = Arc::clone(&content_slot);
            let stopping = Arc::clone(&content_stopping);
            let embedding_worker = Arc::clone(&embeddings);
            let generation = Arc::clone(&content_generation);
            let executable = executable.clone();
            let analysis_cancel = Arc::clone(&analysis_cancel);
            let active_analysis = Arc::clone(&active_analysis);
            let thread = thread::spawn(move || {
                let mut prefer_analysis = true;
                loop {
                    match receiver.recv_timeout(Duration::from_secs(1)) {
                        Err(RecvTimeoutError::Disconnected) => break,
                        _ => {
                            if stopping.load(Ordering::Acquire) {
                                break;
                            }
                            // Avoid even enqueue scans while paused. Claims also
                            // check under the DB mutex to close the pause race.
                            if let Ok(mut database) = db.lock() {
                                let pending = (|| -> Option<bool> {
                                    if database.background_indexing_paused().ok()? {
                                        return Some(false);
                                    }
                                    // Model configuration can create embedding work without
                                    // a queued parser job. Materialize it before checking.
                                    if background_content && cfg!(feature = "local-embeddings") {
                                        database.enqueue_embeddings(now_seconds()).ok()?;
                                    }
                                    Some(
                                        (background_content
                                            && database.background_content_pending().ok()?)
                                            || database.background_analysis_pending().ok()?,
                                    )
                                })()
                                .unwrap_or(false);
                                // Serialize reservation updates with pause/cancel so an
                                // earlier probe cannot restore a cleared reservation.
                                slot.set_background_pending(pending);
                            } else {
                                slot.set_background_pending(false);
                            }
                            if let Some(_guard) = slot.try_background() {
                                if stopping.load(Ordering::Acquire) {
                                    break;
                                }
                                let store = crate::content_ports::SharedContentStore(&db);
                                let analysis_pending = store.pending_analysis().unwrap_or(false);
                                if analysis_pending && (prefer_analysis || !background_content) {
                                    let _ = run_analysis_once(
                                        &db,
                                        &analysis_cancel,
                                        &active_analysis,
                                        &stopping,
                                        true,
                                    );
                                    prefer_analysis = false;
                                    continue;
                                }
                                prefer_analysis = true;
                                if !background_content {
                                    continue;
                                }
                                let expected = generation.load(Ordering::Acquire);
                                let _ = content_service::run_controlled(
                                    &crate::content_ports::BackgroundContentStore(
                                        crate::content_ports::SharedContentStore(&db),
                                    ),
                                    &executable,
                                    &json!({"limit":1}),
                                    &embedding_worker,
                                    &|| generation.load(Ordering::Acquire) != expected,
                                );
                            }
                        }
                    }
                }
            });
            Some(ContentWorker {
                sender: Some(sender),
                thread: Some(thread),
            })
        };
        let sync_control = (background_content && sync_config.is_some()).then(|| SyncControl {
            active: Arc::new(Mutex::new(())),
            stopping: Arc::clone(&content_stopping),
        });
        let mut sync_thread = None;
        let worker = sync_config.map(|(config, password, interval)| {
            let (sender, receiver) = mpsc::sync_channel(1);
            let worker_database = Arc::clone(&database);
            let sync_requested = Arc::new(AtomicBool::new(false));
            let wake = SyncWake {
                sender,
                sync_requested: Arc::clone(&sync_requested),
                config: config.clone(),
                password: password.clone(),
            };
            let control = sync_control.clone();
            let remote_tasks = Arc::clone(&remote_tasks);
            let handle = thread::spawn(move || {
                SyncWorker {
                    database: worker_database,
                    config,
                    password,
                    interval,
                    receiver,
                    sync_requested,
                    remote_tasks,
                    shutdown: control,
                }
                .run()
            });
            if background_content {
                sync_thread = Some(handle);
            }
            wake
        });
        Ok(Self {
            executable,
            db_path: path.to_path_buf(),
            database,
            worker,
            body_fetch: Mutex::new(()),
            content_slot,
            content_stopping,
            content_generation,
            analysis_cancel,
            active_analysis,
            embeddings,
            _content_worker: content_wake,
            automatic_content: background_content,
            sync_control,
            sync_thread,
            maintenance_slot: Mutex::new(()),
            remote_tasks,
            smtp: Mutex::new(None),
        })
    }
    pub fn with_smtp(
        self,
        config: crate::smtp_source::SmtpConfig,
        password: Option<String>,
    ) -> Self {
        *self.smtp.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new((config, password)));
        self
    }
    pub fn prepare_shutdown(&self) -> bool {
        let Some(_slot) = self.content_slot.try_idle() else {
            return false;
        };
        let _sync = if let Some(control) = &self.sync_control {
            let active = match control.active.try_lock() {
                Ok(active) => active,
                Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return false,
            };
            Some(active)
        } else {
            None
        };
        self.content_stopping.store(true, Ordering::Release);
        if let Some(worker) = &self._content_worker
            && let Some(sender) = &worker.sender
        {
            let _ = sender.send(());
        }
        if let Some(worker) = &self.worker {
            let _ = worker.sender.try_send(());
        }
        true
    }
    fn lock_db(&self) -> Result<DbGuard<'_>, CoreError> {
        let started = std::time::Instant::now();
        let guard = self
            .database
            .lock()
            .map_err(|_| CoreError::LocalStoreFailed)?;
        crate::runtime_metrics::observe("db_lock_wait", started.elapsed());
        Ok(DbGuard {
            guard,
            _timer: crate::runtime_metrics::Timer::new("db_lock_hold"),
        })
    }
    pub fn response(&self, frame: &[u8]) -> Value {
        let started = std::time::Instant::now();
        let reply = self.response_inner(frame);
        let outcome = match reply
            .get("error")
            .and_then(|err| err.get("data"))
            .and_then(|data| data.get("code"))
            .and_then(Value::as_str)
        {
            Some("LOCAL_TASK_TIMEOUT" | "REMOTE_TIMEOUT") => {
                crate::runtime_metrics::Outcome::Timeout
            }
            Some("REMOTE_CANCELLED" | "TASK_CANCELLED") => {
                crate::runtime_metrics::Outcome::Cancelled
            }
            _ if reply.get("error").is_some() => crate::runtime_metrics::Outcome::Err,
            _ => crate::runtime_metrics::Outcome::Ok,
        };
        crate::runtime_metrics::observe_outcome("rpc", started.elapsed(), outcome);
        reply
    }
    fn response_inner(&self, frame: &[u8]) -> Value {
        let request = serde_json::from_slice::<Request>(frame).ok();
        if let Some(r) = request.as_ref()
            && r.jsonrpc == "2.0"
            && crate::read_only::is_enabled()
            && crate::read_only::is_blocked_rpc(&r.method)
        {
            return crate::protocol::application_response(
                r.id.clone(),
                Err(CoreError::ReadOnly.into()),
            );
        }
        if request.as_ref().is_some_and(|r| {
            matches!(
                r.method.as_str(),
                "cancel_index_jobs"
                    | "get_runtime_status"
                    | "get_background_indexing"
                    | "set_background_indexing"
                    | "list_mailboxes"
            )
        }) {
            let r = request.unwrap();
            if r.jsonrpc != "2.0" {
                return rpc_error(r.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                let mode = if r.method == "set_background_indexing" {
                    Some(
                        serde_json::from_value::<BackgroundIndexingParams>(r.params.clone())
                            .map_err(|_| {
                                CoreError::InvalidArgument("mode must be paused or running".into())
                            })?
                            .mode,
                    )
                } else {
                    crate::local_application::no_params(&r.params)?;
                    None
                };
                let mut db = self.lock_db()?;
                if matches!(
                    r.method.as_str(),
                    "get_background_indexing" | "set_background_indexing"
                ) {
                    if let Some(mode) = mode {
                        let paused = matches!(mode, BackgroundIndexingMode::Paused);
                        db.set_background_indexing_paused(paused)?;
                        if paused {
                            self.content_slot.set_background_pending(false);
                        }
                    }
                    Ok(
                        json!({"mode":if db.background_indexing_paused()? {"paused"} else {"running"},
                        "automatic_processing":self.automatic_content,
                        "pause_behavior":"finish_current","explicit_runs_allowed":true}),
                    )
                } else if r.method == "cancel_index_jobs" {
                    self.content_slot.set_background_pending(false);
                    let result = db.cancel_index_jobs(now_seconds())?;
                    self.content_generation.fetch_add(1, Ordering::AcqRel);
                    Ok(result)
                } else if r.method == "list_mailboxes" {
                    db.list_local_mailboxes()
                } else {
                    let storage = db.runtime_storage_status()?;
                    let timings = crate::runtime_metrics::snapshot();
                    let sandbox_confined = crate::worker_sandbox::supported();
                    let (health, anomalies) =
                        assess_runtime_health(&storage, &timings, sandbox_confined);
                    let layout = crate::storage_engine::StorageLayout::usage_for_db(&self.db_path)
                        .ok()
                        .map(|usage| {
                            json!({
                                "blobs_bytes": usage.external_blob_bytes,
                                "blobs_files": usage.external_blob_count,
                                "index_db_bytes": usage.index_db_bytes,
                            })
                        });
                    Ok(
                        json!({"health":health,"anomalies":anomalies,"storage":storage,"layout":layout,"timings":timings,"process":crate::runtime_metrics::process_snapshot(),"pdf_available":sandbox_confined,"sandbox_mode":crate::worker_sandbox::worker_mode_label(),"sandbox_confined":sandbox_confined,"read_only":crate::read_only::is_enabled()}),
                    )
                }
            })();
            return crate::protocol::application_response(r.id, result);
        }
        if request
            .as_ref()
            .is_some_and(|r| r.method == "cancel_remote_work")
        {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                crate::local_application::no_params(&request.params)?;
                self.worker.as_ref().ok_or(CoreError::OnlineRequired)?;
                Ok(json!({"cancelled":self.remote_tasks.cancel_all()?}))
            })();
            return crate::protocol::application_response(request.id, result);
        }
        if request.as_ref().is_some_and(|r| {
            r.method == "list_messages"
                && (r.params.get("mailbox").is_some_and(|v| !v.is_null())
                    || r.params.get("account_id").is_some_and(|v| !v.is_null()))
        }) {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct ScopedPage {
                    #[serde(default)]
                    cursor: Option<String>,
                    #[serde(default = "default_page_limit")]
                    limit: usize,
                    #[serde(default)]
                    account_id: Option<String>,
                    #[serde(default)]
                    mailbox: Option<String>,
                }
                fn default_page_limit() -> usize {
                    50
                }
                let params: ScopedPage =
                    serde_json::from_value(request.params.clone()).map_err(|_| {
                        CoreError::InvalidArgument(
                            "parameters do not match the method schema".into(),
                        )
                    })?;
                if !(1..=100).contains(&params.limit) {
                    return Err(CoreError::InvalidArgument("limit must be 1..100".into()).into());
                }
                if let Some(c) = &params.cursor {
                    crate::local_application::identifier(c, "cursor", 2048)?;
                }
                if let Some(a) = &params.account_id {
                    crate::local_application::identifier(a, "account_id", 1024)?;
                }
                if let Some(m) = &params.mailbox {
                    crate::local_application::identifier(m, "mailbox", 1024)?;
                }
                let db = self.lock_db()?;
                let page = db.list_messages_scoped(
                    params.cursor.as_deref(),
                    params.limit,
                    params.account_id.as_deref(),
                    params.mailbox.as_deref(),
                )?;
                Ok(serde_json::to_value(page)?)
            })();
            return crate::protocol::application_response(request.id, result);
        }
        if request
            .as_ref()
            .is_some_and(|r| r.method == "get_rendered_message")
        {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                let params: IdParams =
                    serde_json::from_value(request.params.clone()).map_err(|_| {
                        CoreError::InvalidArgument(
                            "parameters do not match the method schema".into(),
                        )
                    })?;
                crate::local_application::identifier(&params.id, "id", 1024)?;
                let raw = {
                    let db = self.lock_db()?;
                    db.get_raw_mime(&params.id)?
                };
                let rendered = match raw {
                    Some(bytes) => crate::html_render::render_raw_mime_html(&bytes),
                    None => crate::html_render::RenderedMessageHtml::none(),
                };
                Ok(serde_json::to_value(rendered)?)
            })();
            return crate::protocol::application_response(request.id, result);
        }
        if request.as_ref().is_some_and(|r| {
            matches!(
                r.method.as_str(),
                "flush_smtp" | "flush_sent_copy" | "reconcile_sent_copy"
            )
        }) {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| -> crate::application::Result<Value> {
                match request.method.as_str() {
                    "flush_smtp" => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct FlushSmtpParams {
                            command_id: String,
                            confirm_send: bool,
                        }
                        let params: FlushSmtpParams =
                            serde_json::from_value(request.params.clone()).map_err(|_| {
                                CoreError::InvalidArgument(
                                    "parameters do not match the method schema".into(),
                                )
                            })?;
                        crate::local_application::identifier(
                            &params.command_id,
                            "command_id",
                            128,
                        )?;
                        if !params.confirm_send {
                            return Err(CoreError::InvalidArgument(
                                "confirm_send must be true to dispatch SMTP".into(),
                            )
                            .into());
                        }
                        let smtp = self
                            .smtp
                            .lock()
                            .map_err(|_| CoreError::LocalStoreFailed)?
                            .clone()
                            .ok_or(CoreError::OnlineRequired)?;
                        let (smtp_config, smtp_password) = &*smtp;
                        let task = self
                            .remote_tasks
                            .start(configured_timeout(Duration::from_secs(60))?)?;
                        let mut db = self.lock_db()?;
                        let Some(existing) = db.get_submission(&params.command_id)? else {
                            return Ok(Value::Null);
                        };
                        if existing.status != "prepared" {
                            return Ok(serde_json::to_value(existing)?);
                        }
                        let record = crate::smtp_source::flush_one_controlled(
                            smtp_config,
                            smtp_password.as_deref(),
                            &mut db,
                            &task.control,
                        )
                        .map_err(|e| -> Box<dyn Error> { e.to_string().into() })?;
                        Ok(serde_json::to_value(record)?)
                    }
                    "flush_sent_copy" => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct CommandParams {
                            command_id: String,
                        }
                        let params: CommandParams = serde_json::from_value(request.params.clone())
                            .map_err(|_| {
                                CoreError::InvalidArgument(
                                    "parameters do not match the method schema".into(),
                                )
                            })?;
                        crate::local_application::identifier(
                            &params.command_id,
                            "command_id",
                            128,
                        )?;
                        let worker = self.worker.as_ref().ok_or(CoreError::OnlineRequired)?;
                        let sent_cfg = crate::sent_copy::SentCopyConfig {
                            imap: worker.config.clone(),
                            sent_copy_policy: crate::sent_copy::SentCopyPolicy::ManualAppend,
                        };
                        let task = self
                            .remote_tasks
                            .start(configured_timeout(Duration::from_secs(60))?)?;
                        let mut db = self.lock_db()?;
                        if db.get_submission(&params.command_id)?.is_none() {
                            return Ok(Value::Null);
                        }
                        let record = crate::sent_copy::flush_one_controlled(
                            &sent_cfg,
                            &worker.password,
                            &mut db,
                            &task.control,
                        )
                        .map_err(|e| -> Box<dyn Error> { e.to_string().into() })?;
                        Ok(serde_json::to_value(record)?)
                    }
                    _ => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct CommandParams {
                            command_id: String,
                        }
                        let params: CommandParams = serde_json::from_value(request.params.clone())
                            .map_err(|_| {
                                CoreError::InvalidArgument(
                                    "parameters do not match the method schema".into(),
                                )
                            })?;
                        crate::local_application::identifier(
                            &params.command_id,
                            "command_id",
                            128,
                        )?;
                        let worker = self.worker.as_ref().ok_or(CoreError::OnlineRequired)?;
                        let sent_cfg = crate::sent_copy::SentCopyConfig {
                            imap: worker.config.clone(),
                            sent_copy_policy: crate::sent_copy::SentCopyPolicy::ManualAppend,
                        };
                        let mut db = self.lock_db()?;
                        let record = crate::sent_copy::reconcile(
                            &sent_cfg,
                            &worker.password,
                            &mut db,
                            &params.command_id,
                        )?;
                        Ok(serde_json::to_value(record)?)
                    }
                }
            })();
            return crate::protocol::application_response(request.id, result);
        }
        if request
            .as_ref()
            .is_some_and(|r| crate::contract::application_local(&r.method))
        {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                let prepared = crate::local_application::PreparedLocal::parse(
                    &request.method,
                    &request.params,
                )?;
                let mut database = self.lock_db()?;
                crate::local_application::LocalService::new(&mut *database)
                    .execute_prepared(prepared)
            })();
            if result.as_ref().is_ok_and(|r| r.wake_sync)
                && let Some(worker) = &self.worker
            {
                let _ = worker.sender.try_send(());
            }
            return crate::protocol::application_response(request.id, result.map(|r| r.value));
        }
        if request
            .as_ref()
            .is_some_and(|r| r.method == "backup_database")
        {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                crate::local_application::no_params(&request.params)?;
                let _slot = self
                    .maintenance_slot
                    .try_lock()
                    .map_err(|_| CoreError::Busy)?;
                let plan = self
                    .lock_db()?
                    .profile_backup_plan()
                    .map_err(crate::local_application::storage_error)?;
                Ok(json!({"backup":plan.run(crate::maintenance::BACKUP_WALL_TIME)?}))
            })();
            return crate::protocol::application_response(request.id, result);
        }
        if request.as_ref().is_some_and(|r| {
            r.method == "configure_embedding_model"
                || (r.method == "search_content"
                    && matches!(r.params["mode"].as_str(), Some("semantic" | "hybrid")))
        }) {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                let _slot = self.content_slot.try_interactive().ok_or(CoreError::Busy)?;
                if request.method == "configure_embedding_model" {
                    crate::semantic_service::configure(&self.database, &request.params)
                } else {
                    let expected = self.content_generation.load(Ordering::Acquire);
                    crate::semantic_service::search_controlled(
                        &crate::content_ports::SharedContentStore(&self.database),
                        &self.embeddings,
                        &self.executable,
                        &request.params,
                        &|| self.content_generation.load(Ordering::Acquire) != expected,
                    )
                }
            })();
            return crate::protocol::application_response(request.id, result);
        }
        if request
            .as_ref()
            .is_some_and(|r| r.method == "run_index_jobs")
        {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                let _slot = self.content_slot.try_interactive().ok_or(CoreError::Busy)?;
                let expected = self.content_generation.load(Ordering::Acquire);
                content_service::run_controlled(
                    &crate::content_ports::SharedContentStore(&self.database),
                    &self.executable,
                    &request.params,
                    &self.embeddings,
                    &|| self.content_generation.load(Ordering::Acquire) != expected,
                )
            })();
            return crate::protocol::application_response(request.id, result);
        }
        if request.as_ref().is_some_and(|r| r.method == "fetch_body") {
            let request = request.unwrap();
            let Ok(_slot) = self.body_fetch.try_lock() else {
                return json!({"jsonrpc":"2.0","id":request.id,"error":{"code":-32000,"message":"body fetch is busy",
                    "data":{"code":"CORE_BUSY","retryable":true,"suggested_action":"Retry after the current body fetch completes."}}});
            };
            let Some(_content) = self.content_slot.try_interactive() else {
                return crate::protocol::application_response(
                    request.id,
                    Err(CoreError::Busy.into()),
                );
            };
            return handle_fetch_body(
                &self.database,
                request,
                self.worker.as_ref(),
                &self.remote_tasks,
                &self.executable,
            );
        }
        if request
            .as_ref()
            .is_some_and(|r| r.method == "backfill_bodies")
        {
            let request = request.unwrap();
            let Ok(_slot) = self.body_fetch.try_lock() else {
                return json!({"jsonrpc":"2.0","id":request.id,"error":{"code":-32000,"message":"body fetch is busy",
                    "data":{"code":"CORE_BUSY","retryable":true,"suggested_action":"Retry after the current body fetch completes."}}});
            };
            let Some(_content) = self.content_slot.try_interactive() else {
                return crate::protocol::application_response(
                    request.id,
                    Err(CoreError::Busy.into()),
                );
            };
            return handle_backfill_bodies(
                &self.database,
                request,
                self.worker.as_ref(),
                &self.remote_tasks,
                &self.executable,
            );
        }
        if request.as_ref().is_some_and(|r| {
            matches!(
                r.method.as_str(),
                "configure_analysis_model"
                    | "analyze_message"
                    | "answer_message"
                    | "get_analysis_job"
                    | "read_analysis_result"
                    | "cancel_analysis_job"
                    | "run_analysis_jobs"
                    | "get_analysis_status"
            )
        }) {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| -> crate::application::Result<Value> {
                let store = crate::content_ports::SharedContentStore(&self.database);
                match request.method.as_str() {
                    "configure_analysis_model" => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Configure {
                            directory: String,
                        }
                        let params: Configure = serde_json::from_value(request.params.clone())
                            .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
                        crate::local_application::identifier(&params.directory, "directory", 4096)?;
                        let backend =
                            crate::analysis_backend::LocalAnalysisBackend::open(&params.directory)
                                .map_err(|e| crate::analysis_service::backend_error(&e))?;
                        backend
                            .verify(&AtomicBool::new(false))
                            .map_err(|e| crate::analysis_service::backend_error(&e))?;
                        let directory =
                            if params.directory == crate::analysis_backend::APPLE_AFM_DIRECTORY {
                                crate::analysis_backend::APPLE_AFM_DIRECTORY.to_owned()
                            } else {
                                std::fs::canonicalize(&params.directory)
                                    .map_err(|_| CoreError::LocalIoFailed)?
                                    .to_str()
                                    .ok_or(CoreError::InvalidModel)?
                                    .to_owned()
                            };
                        let result = store.configure_analysis_model(
                            &directory,
                            backend.manifest(),
                            now_seconds(),
                        )?;
                        if result["changed"] == true {
                            let active = self
                                .active_analysis
                                .lock()
                                .map_err(|_| CoreError::LocalStoreFailed)?;
                            if let Some(id) = active.as_deref()
                                && store.get_analysis_job(id)?["model_id"] != result["model_id"]
                            {
                                self.analysis_cancel.store(true, Ordering::Release);
                            }
                        }
                        Ok(result)
                    }
                    "analyze_message" => {
                        crate::analysis_service::analyze(&store, &request.params, now_seconds())
                    }
                    "answer_message" => crate::analysis_service::answer_message(
                        &store,
                        &request.params,
                        now_seconds(),
                    ),
                    "get_analysis_job" => crate::analysis_service::get_job(&store, &request.params),
                    "read_analysis_result" => {
                        crate::analysis_service::read_result(&store, &request.params)
                    }
                    "cancel_analysis_job" => {
                        let result = crate::analysis_service::cancel(
                            &store,
                            &request.params,
                            now_seconds(),
                        )?;
                        let active = self
                            .active_analysis
                            .lock()
                            .map_err(|_| CoreError::LocalStoreFailed)?;
                        if active.as_deref() == result["job_id"].as_str() {
                            self.analysis_cancel.store(true, Ordering::Release);
                        }
                        Ok(result)
                    }
                    "run_analysis_jobs" => {
                        crate::local_application::no_params(&request.params)?;
                        let _permit = self.content_slot.try_interactive().ok_or(CoreError::Busy)?;
                        run_analysis_once(
                            &self.database,
                            &self.analysis_cancel,
                            &self.active_analysis,
                            &self.content_stopping,
                            false,
                        )
                    }
                    "get_analysis_status" => {
                        crate::local_application::no_params(&request.params)?;
                        let model = store
                            .analysis_model()?
                            .map(|m| json!({"model_id":m.id,"manifest":m.manifest}));
                        let active = self
                            .active_analysis
                            .lock()
                            .map_err(|_| CoreError::LocalStoreFailed)?
                            .clone();
                        let apple_intelligence = crate::analysis_backend::apple_afm_status();
                        let permission_boundary = if cfg!(target_os = "linux") {
                            "linux_bubblewrap_required"
                        } else if apple_intelligence.as_ref().is_some_and(|s| s.available) {
                            "apple_foundation_models"
                        } else {
                            "unavailable"
                        };
                        let mut status = json!({
                            "experimental": true,
                            "task": crate::analysis_service::TASK,
                            "configured_model": model,
                            "permission_boundary": permission_boundary,
                            "asset_verification": "on_configuration_and_each_execution",
                            "automatic_requests": false,
                            "automatic_processing": self._content_worker.is_some(),
                            "pending": store.pending_analysis()?,
                            "active_job_id": active
                        });
                        if let Some(afm) = apple_intelligence {
                            status["apple_intelligence"] = json!(afm);
                        }
                        Ok(status)
                    }
                    _ => unreachable!(),
                }
            })();
            return crate::protocol::application_response(request.id, result);
        }
        if request
            .as_ref()
            .is_some_and(|r| matches!(r.method.as_str(), "list_conversations" | "get_conversation"))
        {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let store = crate::content_ports::SharedContentStore(&self.database);
            let result = if request.method == "list_conversations" {
                crate::conversation::list(&store, &request.params)
            } else {
                crate::conversation::get(&store, &request.params)
            };
            return crate::protocol::application_response(request.id, result);
        }
        if request
            .as_ref()
            .is_some_and(|r| r.method == "get_scoped_evidence")
        {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = crate::scoped_evidence::read(
                &crate::content_ports::SharedContentStore(&self.database),
                &request.params,
            );
            return crate::protocol::application_response(request.id, result);
        }
        if request.as_ref().is_some_and(|r| {
            matches!(
                r.method.as_str(),
                "get_message_evidence" | "get_message_insights"
            )
        }) {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = crate::evidence::read(
                &crate::content_ports::SharedContentStore(&self.database),
                &request.params,
            );
            let result = if request.method == "get_message_insights" {
                result.and_then(|packet| crate::insights::extract(&packet))
            } else {
                result
            };
            return crate::protocol::application_response(request.id, result);
        }
        if request.as_ref().is_some_and(|r| {
            matches!(
                r.method.as_str(),
                "preview_storage_cleanup" | "apply_storage_cleanup"
            )
        }) {
            let request = request.unwrap();
            if request.jsonrpc != "2.0" {
                return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
            }
            let result = (|| {
                let mut db = self.lock_db()?;
                if request.method == "preview_storage_cleanup" {
                    crate::storage_lifecycle::preview(&mut *db, &request.params, now_seconds())
                } else {
                    crate::storage_lifecycle::apply(&mut *db, &request.params)
                }
            })();
            return crate::protocol::application_response(request.id, result);
        }
        match self.lock_db() {
            Ok(mut guard) => handle_request(&mut guard, frame, self.worker.as_ref()),
            Err(_) => rpc_error(Value::Null, -32603, "database lock poisoned"),
        }
    }
}

struct DbGuard<'a> {
    guard: std::sync::MutexGuard<'a, Database>,
    _timer: crate::runtime_metrics::Timer,
}
impl std::ops::Deref for DbGuard<'_> {
    type Target = Database;
    fn deref(&self) -> &Database {
        &self.guard
    }
}
impl std::ops::DerefMut for DbGuard<'_> {
    fn deref_mut(&mut self) -> &mut Database {
        &mut self.guard
    }
}

/// Called only while the shared expensive-work permit is held.
fn run_analysis_once(
    database: &Arc<Mutex<Database>>,
    cancelled: &AtomicBool,
    active: &Mutex<Option<String>>,
    stopping: &AtomicBool,
    background: bool,
) -> crate::application::Result<Value> {
    let store = crate::content_ports::SharedContentStore(database);
    let model = store.analysis_model()?.ok_or(CoreError::ModelUnavailable)?;
    {
        let _active = active.lock().map_err(|_| CoreError::LocalStoreFailed)?;
        cancelled.store(false, Ordering::Release);
        if stopping.load(Ordering::Acquire) {
            cancelled.store(true, Ordering::Release);
            return Err(CoreError::TaskCancelled.into());
        }
    }
    let started = |id: &str| {
        if let Ok(mut current) = active.lock() {
            *current = Some(id.to_owned());
            // Configuration cancellation targets the old active job under this
            // mutex. A new lease gets a fresh signal, while shutdown cannot be lost.
            cancelled.store(false, Ordering::Release);
            if stopping.load(Ordering::Acquire) {
                cancelled.store(true, Ordering::Release);
            }
        }
    };
    // Even an invalid/replaced manifest produces a durable failure for one job.
    let result = match crate::analysis_backend::LocalAnalysisBackend::open(&model.directory) {
        Ok(backend) if crate::analysis_service::model_identity(backend.manifest()) == model.id => {
            crate::analysis_service::run_next(
                &store,
                &backend,
                cancelled,
                now_seconds(),
                background,
                &started,
            )
        }
        _ => match store.claim_analysis(&model.id, now_seconds(), background)? {
            Some(claim) => {
                started(&claim.job_id);
                store.finish_analysis(&claim, Err("INVALID_MODEL"), now_seconds())
            }
            None => Ok(json!({"processed":false})),
        },
    };
    if let Ok(mut current) = active.lock() {
        *current = None;
    }
    result
}

fn handle_backfill_bodies(
    database: &Arc<Mutex<Database>>,
    request: Request,
    worker: Option<&SyncWake>,
    remote_tasks: &Arc<RemoteTasks>,
    executable: &Path,
) -> Value {
    if request.jsonrpc != "2.0" {
        return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
    }
    if crate::read_only::is_enabled() && crate::read_only::is_blocked_rpc(&request.method) {
        return crate::protocol::application_response(request.id, Err(CoreError::ReadOnly.into()));
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct BackfillParams {
        limit: Option<usize>,
        max_bytes: Option<usize>,
        max_message_bytes: Option<usize>,
    }
    let result: crate::application::Result<Value> = (|| {
        let params: BackfillParams = serde_json::from_value(request.params.clone())
            .map_err(|_| CoreError::InvalidArgument("invalid backfill_bodies parameters".into()))?;
        let worker = worker.ok_or(CoreError::OnlineRequired)?;
        let limit = params.limit.unwrap_or(20);
        let max_bytes = params.max_bytes.unwrap_or(20 * 1024 * 1024);
        let max_message_bytes = params.max_message_bytes.unwrap_or(512 * 1024);
        if !(1..=200).contains(&limit) {
            return Err(
                CoreError::InvalidArgument("limit must be between 1 and 200".into()).into(),
            );
        }
        if max_bytes == 0 || max_message_bytes == 0 {
            return Err(
                CoreError::InvalidArgument("byte limits must be greater than 0".into()).into(),
            );
        }
        let (items, missing_before) = database
            .lock()
            .map_err(|_| CoreError::LocalStoreFailed)?
            .backfill_body_candidates(&worker.config.account_id, &worker.config.mailbox, limit)?;
        let task = remote_tasks.start(configured_timeout(Duration::from_secs(300))?)?;
        let summary = crate::imap_source::fetch_message_bodies_batch(
            &worker.config,
            &worker.password,
            &items,
            max_bytes,
            Some(max_message_bytes),
            Some(&task.control),
            |entry_id, reference, raw| {
                content_service::ingest(
                    database,
                    executable,
                    entry_id,
                    &worker.config.account_id,
                    reference,
                    &raw,
                )?;
                Ok(())
            },
            |entry_id, text, in_reply_to, references_json| {
                let mut db = database.lock().map_err(|_| CoreError::LocalStoreFailed)?;
                if !text.is_empty() {
                    db.update_text_body(entry_id, text)?;
                }
                db.update_thread_headers(entry_id, in_reply_to, references_json)?;
                Ok(())
            },
        )
        .map_err(|e| crate::execution::ExecutionError::remote(e, &task.control))?;
        drop(task);
        let remaining_missing =
            missing_before.saturating_sub(summary.fetched + summary.text_only_fetched);
        Ok(json!({
            "requested": summary.requested,
            "fetched": summary.fetched,
            "text_only_fetched": summary.text_only_fetched,
            "skipped": summary.skipped,
            "skipped_oversized": summary.skipped_oversized,
            "bytes": summary.bytes,
            "remaining_missing": remaining_missing,
            "stopped_reason": summary.stopped_reason,
        }))
    })();
    crate::protocol::application_response(request.id, result)
}

fn handle_fetch_body(
    database: &Arc<Mutex<Database>>,
    request: Request,
    worker: Option<&SyncWake>,
    remote_tasks: &Arc<RemoteTasks>,
    executable: &Path,
) -> Value {
    if request.jsonrpc != "2.0" {
        return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
    }
    if crate::read_only::is_enabled() && crate::read_only::is_blocked_rpc(&request.method) {
        return crate::protocol::application_response(request.id, Err(CoreError::ReadOnly.into()));
    }
    let result: crate::application::Result<Value> = (|| {
        let worker = worker.ok_or(CoreError::OnlineRequired)?;
        let params: IdParams = serde_json::from_value(request.params.clone())
            .map_err(|_| CoreError::InvalidArgument("fetch_body requires an entry id".into()))?;
        crate::local_application::identifier(&params.id, "id", 1024)?;
        let reference = database
            .lock()
            .map_err(|_| CoreError::LocalStoreFailed)?
            .remote_entry_ref(&params.id, &worker.config.account_id)?
            .ok_or(CoreError::NotFound)?;
        let task = remote_tasks.start(configured_timeout(Duration::from_secs(20))?)?;
        let raw = fetch_message_body_controlled(
            &worker.config,
            &worker.password,
            &reference,
            &task.control,
        )
        .map_err(|e| crate::execution::ExecutionError::remote(e, &task.control))?;
        drop(task);
        content_service::ingest(
            database,
            executable,
            &params.id,
            &worker.config.account_id,
            &reference,
            &raw,
        )
    })();
    crate::protocol::application_response(request.id, result)
}

struct SyncWorker {
    database: Arc<Mutex<Database>>,
    config: ImapConfig,
    password: String,
    interval: Duration,
    receiver: mpsc::Receiver<()>,
    sync_requested: Arc<AtomicBool>,
    remote_tasks: Arc<RemoteTasks>,
    shutdown: Option<SyncControl>,
}
impl SyncWorker {
    fn run(self) {
        let Self {
            database,
            config,
            password,
            interval,
            receiver,
            sync_requested,
            remote_tasks,
            shutdown,
        } = self;
        let mut failures = 0u32;
        let mut next_sync = std::time::Instant::now();
        loop {
            let active = if let Some(control) = &shutdown {
                let Ok(active) = control.active.lock() else {
                    break;
                };
                if control.stopping.load(Ordering::Acquire) {
                    break;
                }
                Some(active)
            } else {
                None
            };
            // An intent wake only schedules Seen work. Explicit sync_now and the
            // periodic deadline schedule mailbox scanning independently.
            if sync_requested.swap(false, Ordering::AcqRel)
                || std::time::Instant::now() >= next_sync
            {
                let folders = crate::imap_source::effective_mailboxes(&config);
                let task = match configured_timeout(Duration::from_secs(300))
                    .and_then(|timeout| remote_tasks.start(timeout))
                {
                    Ok(task) => task,
                    Err(_) => {
                        sync_diagnostic(&shutdown, "invalid remote execution budget");
                        break;
                    }
                };
                let mut first_error: Option<String> = None;
                let mut status_failed = false;
                let mut folder_results = Vec::with_capacity(folders.len());
                for folder in folders {
                    if let Some(control) = &shutdown
                        && control.stopping.load(Ordering::Acquire)
                    {
                        break;
                    }
                    let started = now_seconds();
                    let started_ok = database.lock().ok().and_then(|mut db| {
                        db.begin_sync_attempt(&config.account_id, &folder, started)
                            .ok()
                    });
                    if started_ok.is_none() {
                        sync_diagnostic(&shutdown, "IMAP sync status could not start");
                        status_failed = true;
                        break;
                    }
                    let mut folder_config = config.clone();
                    folder_config.mailbox = folder.clone();
                    let result = sync_incremental_shared_controlled(
                        &folder_config,
                        &password,
                        &database,
                        &task.control,
                    );
                    if let Err(error) = &result
                        && first_error.is_none()
                    {
                        first_error =
                            Some(crate::sync_error::sync_error_code(error.as_ref()).to_owned());
                    }
                    folder_results.push((folder, result));
                }
                drop(task);
                if status_failed {
                    break;
                }
                let finished = now_seconds();
                let had_error = first_error.is_some();
                let delay = if had_error {
                    failures = failures.saturating_add(1);
                    Duration::from_secs((5_u64 << failures.min(6)).min(300))
                } else {
                    failures = 0;
                    interval
                };
                next_sync = std::time::Instant::now() + delay;
                let next = finished.saturating_add(i64::try_from(delay.as_secs()).unwrap_or(300));
                let mut finish_failed = false;
                for (folder, result) in &folder_results {
                    let recorded = database.lock().ok().and_then(|mut db| {
                        let outcome = match result {
                            Ok(report) => Ok(report),
                            Err(error) => Err(crate::sync_error::sync_error_code(error.as_ref())),
                        };
                        db.finish_sync_attempt(
                            &config.account_id,
                            folder,
                            finished,
                            Some(next),
                            outcome,
                        )
                        .ok()
                    });
                    if recorded.is_none() {
                        sync_diagnostic(&shutdown, "IMAP sync status could not finish");
                        finish_failed = true;
                        break;
                    }
                }
                if finish_failed {
                    break;
                }
                if let Some(code) = first_error {
                    sync_diagnostic(
                        &shutdown,
                        &format!("IMAP sync failed ({code}); retry scheduled"),
                    );
                }
            }
            if crate::read_only::is_enabled() {
                let delay = next_sync
                    .saturating_duration_since(std::time::Instant::now())
                    .max(Duration::from_millis(100));
                drop(active);
                match receiver.recv_timeout(delay) {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                continue;
            }
            let task = match configured_timeout(crate::seen_service::BATCH_WALL_TIME)
                .and_then(|timeout| remote_tasks.start(timeout))
            {
                Ok(task) => task,
                Err(_) => break,
            };
            let folders = crate::imap_source::effective_mailboxes(&config);
            let mut seen_error: Option<Box<dyn Error>> = None;
            for folder in &folders {
                if task.control.check().is_err()
                    || shutdown
                        .as_ref()
                        .is_some_and(|c| c.stopping.load(Ordering::Acquire))
                {
                    break;
                }
                let mut folder_config = config.clone();
                folder_config.mailbox = folder.clone();
                let seen_result = crate::seen_service::run_batch(
                    &crate::seen_service::SharedSeenStore(&database),
                    &crate::seen_service::ImapSeenRemote {
                        config: &folder_config,
                        password: &password,
                        control: Some(&task.control),
                    },
                    &folder_config.account_id,
                    folder,
                    now_seconds,
                    || {
                        task.control.check().is_err()
                            || shutdown
                                .as_ref()
                                .is_some_and(|c| c.stopping.load(Ordering::Acquire))
                    },
                );
                if let Err(err) = seen_result
                    && seen_error.is_none()
                {
                    seen_error = Some(err);
                }
            }
            drop(task);
            if seen_error.is_some() {
                // Storage failures are not remote retries: stop this executor and
                // retain its durable intent/uncertainty boundary for restart.
                sync_diagnostic(&shutdown, "IMAP Seen storage could not finish");
                break;
            }
            let mut next_seen: Option<i64> = None;
            let mut next_seen_ok = true;
            if let Ok(db) = database.lock() {
                for folder in &folders {
                    match db.next_seen_execution_at(&config.account_id, folder) {
                        Ok(Some(at)) => {
                            next_seen = Some(next_seen.map_or(at, |prev| prev.min(at)));
                        }
                        Ok(None) => {}
                        Err(_) => {
                            next_seen_ok = false;
                            break;
                        }
                    }
                }
            } else {
                next_seen_ok = false;
            }
            if !next_seen_ok {
                break;
            }
            let mut delay = next_sync.saturating_duration_since(std::time::Instant::now());
            if let Some(at) = next_seen {
                delay = delay.min(Duration::from_secs(
                    at.saturating_sub(now_seconds()).max(0) as u64
                ));
            }
            // A backlog yields the owner gate between batches. This small floor also
            // prevents a zero-duration retry loop when a wall-clock deadline is due.
            delay = delay.max(Duration::from_millis(100));
            drop(active);
            match receiver.recv_timeout(delay) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
}

fn sync_diagnostic(shutdown: &Option<SyncControl>, message: &str) {
    use std::io::Write;
    // The detached owner's startup stderr belongs to its first proxy. Runtime
    // diagnostics must survive that client closing its pipe, and must not fill it.
    // Shared clients read the durable sync/operation status instead.
    if shutdown.is_none() {
        let _ = writeln!(io::stderr().lock(), "{message}");
    }
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |value| value.as_secs() as i64)
}

fn handle_request(database: &mut Database, bytes: &[u8], worker: Option<&SyncWake>) -> Value {
    let request: Request = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(_) => return rpc_error(Value::Null, -32600, "invalid request envelope"),
    };
    if request.jsonrpc != "2.0" {
        return rpc_error(request.id, -32600, "jsonrpc must be 2.0");
    }
    if crate::read_only::is_enabled() && crate::read_only::is_blocked_rpc(&request.method) {
        return crate::protocol::application_response(request.id, Err(CoreError::ReadOnly.into()));
    }
    if crate::contract::application_read(&request.method) {
        return handle_agent_read(database, request);
    }
    if crate::contract::content_read(&request.method) {
        return crate::protocol::application_response(
            request.id,
            content_service::read(database, &request.method, &request.params),
        );
    }
    if request.method == "retry_index_job" {
        return crate::protocol::application_response(
            request.id,
            content_service::retry(database, &request.params),
        );
    }
    let result: crate::application::Result<Value> = (|| match request.method.as_str() {
        "hello" => {
            crate::local_application::no_params(&request.params)?;
            Ok(crate::contract::hello(worker.is_some()))
        }
        "sync_now" => {
            crate::local_application::no_params(&request.params)?;
            let worker = worker.ok_or(CoreError::OnlineRequired)?;
            worker.sync_requested.store(true, Ordering::Release);
            match worker.sender.try_send(()) {
                Ok(()) | Err(TrySendError::Full(())) => Ok(json!({"queued":true})),
                Err(TrySendError::Disconnected(())) => Err(CoreError::OnlineRequired.into()),
            }
        }
        _ => Err(CoreError::InvalidArgument("unknown method".into()).into()),
    })();
    if !matches!(request.method.as_str(), "hello" | "sync_now") {
        return rpc_error(request.id, -32601, "method not found");
    }
    crate::protocol::application_response(request.id, result)
}

fn handle_agent_read(database: &Database, request: Request) -> Value {
    crate::protocol::application_response(
        request.id,
        ReadService::new(database).dispatch(&request.method, &request.params),
    )
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Derives a transparent top-level triage verdict and concrete anomaly list from
/// existing storage, timing, and confinement telemetry.
pub fn assess_runtime_health(
    storage: &Value,
    timings: &Value,
    sandbox_confined: bool,
) -> (&'static str, Vec<Value>) {
    let mut anomalies = Vec::new();
    if !sandbox_confined {
        anomalies.push(json!({
            "code": "sandbox_unconfined",
            "severity": "warning",
            "message": "parser worker confinement is unavailable on this platform",
        }));
    }
    if let Some(jobs) = storage.get("jobs").and_then(Value::as_array) {
        let failed_count: u64 = jobs
            .iter()
            .filter(|job| job.get("status").and_then(Value::as_str) == Some("failed"))
            .filter_map(|job| job.get("count").and_then(Value::as_u64))
            .sum();
        if failed_count > 0 {
            anomalies.push(json!({
                "code": "index_jobs_failed",
                "severity": "warning",
                "message": format!("{failed_count} background job(s) in failed state"),
            }));
        }
    }
    let dropped_keys = timings
        .get("dropped_keys")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if dropped_keys > 0 {
        anomalies.push(json!({
            "code": "metrics_keys_dropped",
            "severity": "warning",
            "message": format!("{dropped_keys} metric sample(s) dropped after hitting key limit"),
        }));
    }
    if let Some(samples) = timings.get("samples").and_then(Value::as_object) {
        for (key, sample) in samples {
            let errors = sample.get("errors").and_then(Value::as_u64).unwrap_or(0);
            if errors > 0 {
                anomalies.push(json!({
                    "code": "runtime_errors",
                    "severity": "warning",
                    "message": format!("{key}: {errors} error(s) recorded"),
                }));
            }
        }
    }
    let allocated = storage
        .get("sqlite_allocated_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let free = storage
        .get("sqlite_free_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if allocated >= 16 * 1024 * 1024 && free.saturating_mul(2) > allocated {
        anomalies.push(json!({
            "code": "sqlite_fragmented",
            "severity": "warning",
            "message": format!("SQLite freelist is {free} of {allocated} allocated bytes"),
        }));
    }
    let has_error = anomalies
        .iter()
        .any(|a| a.get("severity").and_then(Value::as_str) == Some("error"));
    let health = if has_error {
        "broken"
    } else if !anomalies.is_empty() {
        "degraded"
    } else {
        "healthy"
    };
    (health, anomalies)
}

#[cfg(test)]
mod health_tests {
    use super::assess_runtime_health;
    use serde_json::json;

    #[test]
    fn clean_runtime_reports_healthy_with_no_anomalies() {
        let storage = json!({
            "sqlite_allocated_bytes": 32 * 1024 * 1024,
            "sqlite_free_bytes": 1024 * 1024,
            "jobs": [{"kind": "parse_mime", "status": "succeeded", "count": 10}]
        });
        let timings = json!({
            "dropped_keys": 0,
            "samples": {"rpc": {"count": 5, "errors": 0}}
        });
        let (health, anomalies) = assess_runtime_health(&storage, &timings, true);
        assert_eq!(health, "healthy");
        assert!(anomalies.is_empty());
    }

    #[test]
    fn detects_each_degraded_anomaly_rule() {
        let storage = json!({
            "sqlite_allocated_bytes": 20 * 1024 * 1024,
            "sqlite_free_bytes": 12 * 1024 * 1024,
            "jobs": [{"kind": "parse_mime", "status": "failed", "count": 2}]
        });
        let timings = json!({
            "dropped_keys": 3,
            "samples": {"rpc": {"count": 5, "errors": 1}}
        });
        let (health, anomalies) = assess_runtime_health(&storage, &timings, false);
        assert_eq!(health, "degraded");
        let codes: Vec<&str> = anomalies
            .iter()
            .filter_map(|a| a["code"].as_str())
            .collect();
        assert_eq!(
            codes,
            vec![
                "sandbox_unconfined",
                "index_jobs_failed",
                "metrics_keys_dropped",
                "runtime_errors",
                "sqlite_fragmented",
            ]
        );
        assert!(anomalies[3]["message"].as_str().unwrap().contains("rpc"));
    }

    #[test]
    fn smtp_and_sent_copy_rpcs_are_blocked_in_read_only_mode() {
        for method in ["flush_smtp", "flush_sent_copy", "reconcile_sent_copy"] {
            assert!(
                crate::read_only::is_blocked_rpc(method),
                "{method} must remain blocked in read-only mode"
            );
        }
    }
}
