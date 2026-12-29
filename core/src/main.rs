use std::error::Error;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use heed_core::application::ReadStore;
use heed_core::db::Database;
use heed_core::imap_source::{
    ImapConfig, fetch_message_body, probe_imap, scan_mailbox, sync_incremental,
};
use heed_core::model::FixtureSnapshot;
use heed_core::priority::{EvaluationFixture, evaluate};
use heed_core::protocol::{read_frame, write_response};
use heed_core::remote_work::configured_timeout;
use heed_core::sent_copy::{
    SentCopyConfig, flush_one as flush_sent_copy, reconcile as reconcile_sent_copy,
};
use heed_core::smtp_source::{SmtpConfig, flush_one};
use heed_core::{content_service, error::CoreError};
use serde_json::{Value, json};

fn main() {
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some("--version" | "-V" | "version")
    ) {
        let info = heed_core::contract::build_info();
        println!(
            "heed-core {}",
            info["display"]
                .as_str()
                .unwrap_or(env!("CARGO_PKG_VERSION"))
        );
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("embed-content") {
        let result = std::env::args_os()
            .nth(2)
            .ok_or_else(|| std::io::Error::other("model directory required"))
            .map_err(|e| -> Box<dyn Error> { e.into() })
            .and_then(|p| heed_core::embedding::child_main(Path::new(&p)));
        if result.is_err() {
            eprintln!("embedding worker failed");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("parse-content") {
        if let Err(error) = heed_core::parse_worker::child_main() {
            let code = error
                .downcast_ref::<heed_core::error::CoreError>()
                .map_or("PARSE_FAILED", |e| e.code());
            eprintln!("{}", json!({"code":code}));
            std::process::exit(1);
        }
        return;
    }
    if let Err(error) = run() {
        eprintln!(
            "heed-core: {}",
            heed_core::redact::redact_url_userinfo(&error.to_string())
        );
        std::process::exit(1);
    }
}

fn emit_metrics_if_requested() {
    if std::env::var("HEED_METRICS_STDERR")
        .ok()
        .is_some_and(|v| heed_core::read_only::is_truthy(&v))
    {
        eprintln!("heed-metrics: {}", heed_core::runtime_metrics::snapshot());
    }
}

fn read_imap_password(from_stdin: bool) -> Result<String, Box<dyn Error>> {
    if from_stdin {
        use std::io::BufRead;
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        if line.is_empty() {
            return Err(CoreError::InvalidArgument("empty password on stdin".into()).into());
        }
        Ok(line)
    } else {
        Ok(std::env::var("HEED_IMAP_PASSWORD")
            .map_err(|_| "HEED_IMAP_PASSWORD must be set for this development command")?)
    }
}

fn read_password_from_fd(fd: i32) -> Result<String, Box<dyn Error>> {
    #[cfg(unix)]
    {
        use std::io::BufRead;
        use std::os::unix::io::FromRawFd;
        if fd < 3 {
            return Err(CoreError::InvalidArgument("--password-fd must be >= 3".into()).into());
        }
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let mut line = String::new();
        io::BufReader::new(file).read_line(&mut line)?;
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        if line.is_empty() {
            return Err(
                CoreError::InvalidArgument("empty password on --password-fd".into()).into(),
            );
        }
        Ok(line)
    }
    #[cfg(not(unix))]
    {
        let _ = fd;
        Err(CoreError::InvalidArgument("--password-fd is supported on Unix only".into()).into())
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let raw_args: Vec<String> = std::env::args().collect();
    let is_server = raw_args
        .get(1)
        .is_some_and(|c| matches!(c.as_str(), "serve" | "serve-shared" | "owner"));
    let mut password_from_stdin = false;
    let mut password_fd: Option<i32> = None;
    let mut smtp_password_fd: Option<i32> = None;
    let mut args = Vec::with_capacity(raw_args.len());
    let mut idx = 0usize;
    while idx < raw_args.len() {
        let arg = &raw_args[idx];
        if idx >= 2 && !is_server && arg == "--password-stdin" {
            password_from_stdin = true;
            idx += 1;
            continue;
        }
        if idx >= 2 && is_server && arg == "--password-fd" {
            let val = raw_args
                .get(idx + 1)
                .ok_or_else(|| CoreError::InvalidArgument("--password-fd requires an fd".into()))?;
            let fd = val
                .parse::<i32>()
                .map_err(|_| CoreError::InvalidArgument("invalid --password-fd".into()))?;
            password_fd = Some(fd);
            idx += 2;
            continue;
        }
        if idx >= 2
            && is_server
            && let Some(val) = arg.strip_prefix("--password-fd=")
        {
            let fd = val
                .parse::<i32>()
                .map_err(|_| CoreError::InvalidArgument("invalid --password-fd".into()))?;
            password_fd = Some(fd);
            idx += 1;
            continue;
        }
        if idx >= 2 && is_server && arg == "--smtp-password-fd" {
            let val = raw_args.get(idx + 1).ok_or_else(|| {
                CoreError::InvalidArgument("--smtp-password-fd requires an fd".into())
            })?;
            let fd = val
                .parse::<i32>()
                .map_err(|_| CoreError::InvalidArgument("invalid --smtp-password-fd".into()))?;
            smtp_password_fd = Some(fd);
            idx += 2;
            continue;
        }
        if idx >= 2
            && is_server
            && let Some(val) = arg.strip_prefix("--smtp-password-fd=")
        {
            let fd = val
                .parse::<i32>()
                .map_err(|_| CoreError::InvalidArgument("invalid --smtp-password-fd".into()))?;
            smtp_password_fd = Some(fd);
            idx += 1;
            continue;
        }
        args.push(arg.clone());
        idx += 1;
    }
    if let Some(fd) = smtp_password_fd {
        if fd < 3 {
            return Err(
                CoreError::InvalidArgument("--smtp-password-fd must be >= 3".into()).into(),
            );
        }
        if password_fd == Some(fd) {
            return Err(CoreError::InvalidArgument(
                "--smtp-password-fd must differ from --password-fd".into(),
            )
            .into());
        }
    }
    if let Some(command) = args.get(1)
        && heed_core::read_only::is_enabled()
        && heed_core::read_only::is_blocked_cli_command(command)
    {
        return Err("read-only mode (HEED_READ_ONLY=1) blocks modifying or sending mail".into());
    }
    match args.as_slice() {
        [_, command, db_path, destination] if command == "backup-db" => {
            if !Path::new(db_path).is_file() { return Err("source database does not exist".into()); }
            let database = Database::open(Path::new(db_path))?;
            database.backup_to(Path::new(destination))?;
            println!("{}", json!({"backup": destination}));
            Ok(())
        }
        [_, command, db_path] if matches!(command.as_str(), "serve" | "serve-shared" | "owner") => {
            start_server(command, Path::new(db_path), None, password_fd, smtp_password_fd)
        }
        [_, command, db_path, config_path] if matches!(command.as_str(), "serve" | "serve-shared" | "owner") => {
            start_server(command, Path::new(db_path), Some(config_path), password_fd, smtp_password_fd)
        }
        [_, command, db_path] if command == "rebuild-priority" => {
            let mut database = Database::open(Path::new(db_path))?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
            let revision = database.rebuild_priority_scores(now)?;
            println!("{}", json!({"source_revision": revision, "model_version": 1}));
            Ok(())
        }
        [_, command, fixture_path] if command == "evaluate-priority" => {
            let fixture: EvaluationFixture = serde_json::from_slice(&std::fs::read(fixture_path)?)?;
            let report = evaluate(&fixture)?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        [_, command, db_path, fixture_path] if command == "sync-fixture" => {
            let fixture: FixtureSnapshot = serde_json::from_slice(&std::fs::read(fixture_path)?)?;
            let mut database = Database::open(Path::new(db_path))?;
            println!(
                "{}",
                serde_json::to_string(&database.sync_snapshot(&fixture)?)?
            );
            Ok(())
        }
        [_, command, db_path, draft_path] if command == "prepare-mail" => {
            let draft: Value = serde_json::from_slice(&std::fs::read(draft_path)?)?;
            let prepared = heed_core::local_application::PreparedLocal::parse("prepare_submission", &draft)?;
            let mut database = Database::open(Path::new(db_path))?;
            let result = heed_core::local_application::LocalService::new(&mut database).execute_prepared(prepared)?;
            println!("{}", result.value);
            Ok(())
        }
        [_, command, db_path, config_path] if command == "sync-imap" => {
            let config: ImapConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
            let password = read_imap_password(password_from_stdin)?;
            let mut database = Database::open(Path::new(db_path))?;
            let report = scan_mailbox(&config, &password, &mut database)
                .map_err(|error| heed_core::sync_error::sync_error_code(error.as_ref()))?;
            emit_metrics_if_requested();
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        [_, command, db_path, config_path] if command == "sync-incremental" => {
            let config: ImapConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
            let password = read_imap_password(password_from_stdin)?;
            let mut database = Database::open(Path::new(db_path))?;
            database.begin_sync_attempt(&config.account_id, &config.mailbox, now_seconds())?;
            let result = sync_incremental(&config, &password, &mut database);
            let outcome = result.as_ref()
                .map_err(|error| heed_core::sync_error::sync_error_code(error.as_ref()));
            database.finish_sync_attempt(
                &config.account_id,
                &config.mailbox,
                now_seconds(),
                None,
                outcome,
            )?;
            let report = result
                .map_err(|error| heed_core::sync_error::sync_error_code(error.as_ref()))?;
            emit_metrics_if_requested();
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        [_, command, config_path] if command == "probe-imap" => {
            let config: ImapConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
            let password = read_imap_password(password_from_stdin)?;
            let raw = serde_json::to_value(probe_imap(&config, &password)?)?;
            let value = heed_core::redact::redact_json(&raw);
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        }
        [_, command, db_path] if command == "sweep-blobs" => {
            println!(
                "{}",
                serde_json::to_string(&run_sweep_blobs(Path::new(db_path), false)?)?
            );
            Ok(())
        }
        [_, command, db_path, flag] if command == "sweep-blobs" && flag == "--apply" => {
            println!(
                "{}",
                serde_json::to_string(&run_sweep_blobs(Path::new(db_path), true)?)?
            );
            Ok(())
        }
        [_, command, db_path, config_path, rest @ ..] if command == "backfill-bodies" => {
            println!(
                "{}",
                serde_json::to_string(&run_backfill_bodies(
                    Path::new(db_path),
                    Path::new(config_path),
                    password_from_stdin,
                    rest
                )?)?
            );
            emit_metrics_if_requested();
            Ok(())
        }
        [_, command, db_path, config_path, rest @ ..] if command == "backfill-headers" => {
            println!(
                "{}",
                serde_json::to_string(&run_backfill_headers(
                    Path::new(db_path),
                    Path::new(config_path),
                    password_from_stdin,
                    rest
                )?)?
            );
            emit_metrics_if_requested();
            Ok(())
        }
        [_, command, db_path, config_path, rest @ ..] if command == "repair-headers" => {
            println!(
                "{}",
                serde_json::to_string(&run_repair_headers(
                    Path::new(db_path),
                    Path::new(config_path),
                    password_from_stdin,
                    rest
                )?)?
            );
            emit_metrics_if_requested();
            Ok(())
        }
        [_, command, db_path, config_path, entry_id] if command == "fetch-body" => {
            let config: ImapConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
            let password = read_imap_password(password_from_stdin)?;
            let database = Database::open(Path::new(db_path))?;
            let reference = database.remote_entry_ref(entry_id, &config.account_id)?
                .ok_or(CoreError::NotFound)?;
            let raw = fetch_message_body(&config, &password, &reference)?;
            let database = Arc::new(Mutex::new(database));
            emit_metrics_if_requested();
            println!("{}", content_service::ingest(&database, &std::env::current_exe()?, entry_id,
                &config.account_id, &reference, &raw)?);
            Ok(())
        }
        [_, command, db_path, entry_id, mime_path] if matches!(command.as_str(), "cache-mime" | "ingest-mime") => {
            use std::io::Read;
            let mut raw = Vec::new();
            std::fs::File::open(mime_path)?.take((heed_core::content::MAX_MIME_BYTES+1) as u64).read_to_end(&mut raw)?;
            if raw.len() > heed_core::content::MAX_MIME_BYTES { return Err(CoreError::ContentTooLarge.into()); }
            let mut database = Database::open(Path::new(db_path))?;
            let context = database.message(entry_id, 0, 1, None)?.ok_or(CoreError::NotFound)?;
            let reference = database.remote_entry_ref(entry_id, &context.account_id)?.ok_or(CoreError::NotFound)?;
            let value = if command == "cache-mime" {
                let changed = database.cache_raw_source(entry_id, &context.account_id, &reference, &raw, now_seconds())?;
                json!({"entry_id":entry_id,"cached":true,"changed":changed,"source_id":heed_core::content::digest(&raw)})
            } else {
                content_service::ingest(&Arc::new(Mutex::new(database)), &std::env::current_exe()?,
                    entry_id, &context.account_id, &reference, &raw)?
            };
            println!("{value}");
            Ok(())
        }
        [_, command, db_path, config_path] if command == "flush-seen" => {
            let config: ImapConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
            let password = read_imap_password(password_from_stdin)?;
            let database = Arc::new(Mutex::new(Database::open(Path::new(db_path))?));
            let control=heed_core::remote_work::RemoteControl::new(configured_timeout(heed_core::seen_service::BATCH_WALL_TIME)?);
            let batch = heed_core::seen_service::run_batch(
                &heed_core::seen_service::SharedSeenStore(&database),
                &heed_core::seen_service::ImapSeenRemote { config: &config, password: &password, control:Some(&control) },
                &config.account_id, &config.mailbox, now_seconds, || control.check().is_err(),
            )?;
            for receipt in batch.operations {
                println!("{}", serde_json::to_string(&receipt)?);
            }
            emit_metrics_if_requested();
            Ok(())
        }
        [_, command, db_path, config_path] if command == "flush-smtp" => {
            let config: SmtpConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
            let password = if password_from_stdin {
                Some(read_imap_password(true)?)
            } else {
                std::env::var("HEED_SMTP_PASSWORD").ok()
            };
            let mut database = Database::open(Path::new(db_path))?;
            while let Some(record) = flush_one(&config, password.as_deref(), &mut database)? {
                println!("{}", serde_json::to_string(&record)?);
                if record.status == "outcome_unknown" {
                    break;
                }
            }
            Ok(())
        }
        [_, command, db_path, config_path] if command == "flush-sent" => {
            let config: SentCopyConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
            let password = read_imap_password(password_from_stdin)?;
            let mut database = Database::open(Path::new(db_path))?;
            while let Some(record) = flush_sent_copy(&config, &password, &mut database)? {
                println!("{}", serde_json::to_string(&record)?);
                if record.sent_copy_status == "outcome_unknown" {
                    break;
                }
            }
            Ok(())
        }
        [_, command, db_path, config_path, command_id] if command == "reconcile-sent" => {
            let config: SentCopyConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
            let password = read_imap_password(password_from_stdin)?;
            let mut database = Database::open(Path::new(db_path))?;
            println!("{}", serde_json::to_string(&reconcile_sent_copy(&config, &password, &mut database, command_id)?)?);
            Ok(())
        }
        _ => {
            Err("usage: heed-core --version|-V|version | serve|serve-shared <database> [imap-config.json] [--password-fd N] | owner <database> [imap-config.json] [--password-fd N] | backup-db <database> <destination> | sweep-blobs <database> [--apply] | cache-mime|ingest-mime <database> <entry-id> <source.eml> | rebuild-priority <database> | evaluate-priority <fixture.json> | sync-fixture <database> <fixture.json> | prepare-mail <database> <draft.json> | probe-imap <config.json> [--password-stdin] | sync-imap <database> <config.json> [--password-stdin] | sync-incremental <database> <config.json> [--password-stdin] | backfill-bodies <database> <config.json> [--limit N] [--max-bytes M] [--max-message-bytes M] [--password-stdin] | backfill-headers <database> <config.json> [--limit N] [--password-stdin] | fetch-body <database> <config.json> <entry-id> [--password-stdin] | flush-seen <database> <config.json> [--password-stdin] | flush-smtp <database> <config.json> [--password-stdin] | flush-sent <database> <config.json> [--password-stdin] | reconcile-sent <database> <config.json> <command-id> [--password-stdin]".into())
        }
    }
}

use heed_core::runtime::{CoreRuntime, SyncConfig};

fn parse_backfill_options(args: &[String]) -> Result<(usize, usize, usize), Box<dyn Error>> {
    let mut limit: usize = 20;
    let mut max_bytes: usize = 20 * 1024 * 1024;
    let mut max_message_bytes: usize = 512 * 1024;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--limit" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| CoreError::InvalidArgument("--limit requires a value".into()))?;
            limit = val
                .parse::<usize>()
                .map_err(|_| CoreError::InvalidArgument("invalid --limit value".into()))?;
        } else if let Some(val) = arg.strip_prefix("--limit=") {
            limit = val
                .parse::<usize>()
                .map_err(|_| CoreError::InvalidArgument("invalid --limit value".into()))?;
        } else if arg == "--max-bytes" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| CoreError::InvalidArgument("--max-bytes requires a value".into()))?;
            max_bytes = val
                .parse::<usize>()
                .map_err(|_| CoreError::InvalidArgument("invalid --max-bytes value".into()))?;
        } else if let Some(val) = arg.strip_prefix("--max-bytes=") {
            max_bytes = val
                .parse::<usize>()
                .map_err(|_| CoreError::InvalidArgument("invalid --max-bytes value".into()))?;
        } else if arg == "--max-message-bytes" {
            i += 1;
            let val = args.get(i).ok_or_else(|| {
                CoreError::InvalidArgument("--max-message-bytes requires a value".into())
            })?;
            max_message_bytes = val.parse::<usize>().map_err(|_| {
                CoreError::InvalidArgument("invalid --max-message-bytes value".into())
            })?;
        } else if let Some(val) = arg.strip_prefix("--max-message-bytes=") {
            max_message_bytes = val.parse::<usize>().map_err(|_| {
                CoreError::InvalidArgument("invalid --max-message-bytes value".into())
            })?;
        } else {
            return Err(CoreError::InvalidArgument(format!(
                "unknown backfill-bodies option: {arg}"
            ))
            .into());
        }
        i += 1;
    }
    if !(1..=200).contains(&limit) {
        return Err(CoreError::InvalidArgument("--limit must be between 1 and 200".into()).into());
    }
    if max_bytes == 0 {
        return Err(CoreError::InvalidArgument("--max-bytes must be greater than 0".into()).into());
    }
    if max_message_bytes == 0 {
        return Err(CoreError::InvalidArgument(
            "--max-message-bytes must be greater than 0".into(),
        )
        .into());
    }
    Ok((limit, max_bytes, max_message_bytes))
}

fn run_backfill_headers(
    db_path: &Path,
    config_path: &Path,
    password_from_stdin: bool,
    args: &[String],
) -> Result<Value, Box<dyn Error>> {
    let mut limit: Option<usize> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--limit" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| CoreError::InvalidArgument("--limit requires a value".into()))?;
            let n = val
                .parse::<usize>()
                .map_err(|_| CoreError::InvalidArgument("invalid --limit value".into()))?;
            if n == 0 {
                return Err(
                    CoreError::InvalidArgument("--limit must be greater than 0".into()).into(),
                );
            }
            limit = Some(n);
        } else if let Some(val) = arg.strip_prefix("--limit=") {
            let n = val
                .parse::<usize>()
                .map_err(|_| CoreError::InvalidArgument("invalid --limit value".into()))?;
            if n == 0 {
                return Err(
                    CoreError::InvalidArgument("--limit must be greater than 0".into()).into(),
                );
            }
            limit = Some(n);
        } else {
            return Err(CoreError::InvalidArgument(format!(
                "unknown backfill-headers option: {arg}"
            ))
            .into());
        }
        i += 1;
    }
    let config: ImapConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
    let password = read_imap_password(password_from_stdin)?;
    let mut database = Database::open(db_path)?;
    let (items, missing_before) =
        database.backfill_header_candidates(&config.account_id, &config.mailbox, limit)?;
    let summary = heed_core::imap_source::fetch_thread_headers_batch(
        &config,
        &password,
        &items,
        |entry_id, in_reply_to, references_json| {
            database.update_thread_headers(entry_id, in_reply_to, references_json)
        },
    )?;
    let remaining_missing = missing_before.saturating_sub(summary.updated);
    Ok(json!({
        "requested": summary.requested,
        "updated": summary.updated,
        "skipped": summary.skipped,
        "remaining_missing": remaining_missing,
    }))
}

fn run_repair_headers(
    db_path: &Path,
    config_path: &Path,
    password_from_stdin: bool,
    args: &[String],
) -> Result<Value, Box<dyn Error>> {
    let mut limit: Option<usize> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--limit" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| CoreError::InvalidArgument("missing value for --limit".into()))?;
            let n = val
                .parse::<usize>()
                .map_err(|_| CoreError::InvalidArgument("invalid --limit value".into()))?;
            if n == 0 {
                return Err(
                    CoreError::InvalidArgument("--limit must be greater than 0".into()).into(),
                );
            }
            limit = Some(n);
        } else if let Some(val) = arg.strip_prefix("--limit=") {
            let n = val
                .parse::<usize>()
                .map_err(|_| CoreError::InvalidArgument("invalid --limit value".into()))?;
            if n == 0 {
                return Err(
                    CoreError::InvalidArgument("--limit must be greater than 0".into()).into(),
                );
            }
            limit = Some(n);
        } else {
            return Err(CoreError::InvalidArgument(format!(
                "unknown repair-headers option: {arg}"
            ))
            .into());
        }
        i += 1;
    }
    let config: ImapConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
    let password = read_imap_password(password_from_stdin)?;
    let mut database = Database::open(db_path)?;
    let (items, missing_before) =
        database.repair_header_candidates(&config.account_id, &config.mailbox, limit)?;
    let summary = heed_core::imap_source::repair_headers_batch(
        &config,
        &password,
        &items,
        |entry_id, subject, sender| database.update_subject_sender(entry_id, subject, sender),
    )?;
    let remaining_missing = missing_before.saturating_sub(summary.updated);
    Ok(json!({
        "requested": summary.requested,
        "updated": summary.updated,
        "skipped": summary.skipped,
        "remaining_missing": remaining_missing,
    }))
}

fn run_backfill_bodies(
    db_path: &Path,
    config_path: &Path,
    password_from_stdin: bool,
    args: &[String],
) -> Result<Value, Box<dyn Error>> {
    use heed_core::imap_source::fetch_message_bodies_batch;

    let (limit, max_bytes, max_message_bytes) = parse_backfill_options(args)?;
    let config: ImapConfig = serde_json::from_slice(&std::fs::read(config_path)?)?;
    let password = read_imap_password(password_from_stdin)?;
    let database = Database::open(db_path)?;
    let (items, missing_before) =
        database.backfill_body_candidates(&config.account_id, &config.mailbox, limit)?;
    let database = Arc::new(Mutex::new(database));
    let exe = std::env::current_exe()?;
    let summary = fetch_message_bodies_batch(
        &config,
        &password,
        &items,
        max_bytes,
        Some(max_message_bytes),
        None,
        |entry_id, reference, raw| {
            content_service::ingest(
                &database,
                &exe,
                entry_id,
                &config.account_id,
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
    )?;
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
}

fn run_sweep_blobs(db_path: &Path, apply: bool) -> Result<Value, Box<dyn Error>> {
    use std::collections::HashSet;

    if apply && heed_core::read_only::is_enabled() {
        return Err(CoreError::ReadOnly.into());
    }
    if !db_path.is_file() {
        return Err("source database does not exist".into());
    }
    let _database = Database::open(db_path)?;
    let ro =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut referenced = HashSet::new();
    let mut stmt = ro.prepare(
        "SELECT id FROM mime_sources
         UNION
         SELECT id FROM attachment_blobs",
    )?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    for id in rows {
        referenced.insert(id?);
    }
    drop(stmt);
    drop(ro);

    let profile_dir = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let layout = heed_core::storage_engine::StorageLayout::new(profile_dir);
    let report = layout.sweep_orphan_blobs(&referenced, !apply)?;
    if apply {
        return Ok(json!({
            "dry_run": false,
            "deleted_count": report.deleted_count,
            "reclaimed_bytes": report.reclaimed_bytes,
            "retained_count": report.retained_count,
            "skipped_entries": report.skipped_entries,
        }));
    }
    Ok(json!({
        "dry_run": true,
        "orphan_count": report.deleted_count,
        "reclaimed_bytes": report.reclaimed_bytes,
        "retained_count": report.retained_count,
        "skipped_entries": report.skipped_entries,
    }))
}

fn close_unused_fd(fd: i32) {
    #[cfg(unix)]
    if fd >= 3 {
        use std::os::unix::io::FromRawFd;
        let _ = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    #[cfg(not(unix))]
    let _ = fd;
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |v| v.as_secs() as i64)
}

fn load_optional_smtp(
    db_path: &Path,
    smtp_password_fd: Option<i32>,
) -> Result<Option<(SmtpConfig, Option<String>)>, Box<dyn Error>> {
    let config_path = std::env::var_os("HEED_SMTP_CONFIG")
        .map(std::path::PathBuf::from)
        .or_else(|| db_path.parent().map(|dir| dir.join("smtp.json")));
    let Some(path) = config_path.filter(|p| p.is_file()) else {
        if let Some(fd) = smtp_password_fd {
            close_unused_fd(fd);
        }
        return Ok(None);
    };
    let config: SmtpConfig = match std::fs::read(&path)
        .map_err(Box::<dyn Error>::from)
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(Box::<dyn Error>::from))
    {
        Ok(config) => config,
        Err(err) => {
            if let Some(fd) = smtp_password_fd {
                close_unused_fd(fd);
            }
            return Err(err);
        }
    };
    let password = match smtp_password_fd {
        Some(fd) => Some(read_password_from_fd(fd)?),
        None => std::env::var("HEED_SMTP_PASSWORD").ok(),
    };
    Ok(Some((config, password)))
}

fn start_server(
    command: &str,
    path: &Path,
    config_path: Option<&str>,
    password_fd: Option<i32>,
    smtp_password_fd: Option<i32>,
) -> Result<(), Box<dyn Error>> {
    let (sync_config, fingerprint) = if let Some(config_path) = config_path {
        let bytes = std::fs::read(config_path)?;
        let config: ImapConfig = serde_json::from_slice(&bytes)?;
        let password = match password_fd {
            Some(fd) => read_password_from_fd(fd)?,
            None => std::env::var("HEED_IMAP_PASSWORD")
                .map_err(|_| "HEED_IMAP_PASSWORD must be set for background synchronization")?,
        };
        let seconds: u64 = std::env::var("HEED_POLL_SECONDS")
            .ok()
            .map(|v| v.parse())
            .transpose()?
            .unwrap_or(60);
        if !(1..=3600).contains(&seconds) {
            return Err("HEED_POLL_SECONDS must be between 1 and 3600".into());
        }
        let timeouts = (
            configured_timeout(Duration::from_secs(300))?.as_secs(),
            heed_core::imap_source::configured_read_timeout()?.as_secs(),
        );
        let fingerprint = owner_config_fingerprint(
            &config,
            seconds,
            timeouts,
            heed_core::read_only::is_enabled(),
        );
        (
            Some((config, password, Duration::from_secs(seconds))),
            Some(fingerprint),
        )
    } else {
        (None, None)
    };
    if command == "serve" {
        let smtp = load_optional_smtp(path, smtp_password_fd)?;
        return serve(path, sync_config, smtp);
    }
    #[cfg(unix)]
    {
        if command == "serve-shared" {
            let password = sync_config.as_ref().map(|(_, p, _)| p.as_str());
            return heed_core::local_owner::proxy(
                path,
                config_path,
                fingerprint.as_deref(),
                password,
            );
        }
        let canonical = heed_core::local_owner::canonical_profile(path)?;
        let smtp = load_optional_smtp(&canonical, smtp_password_fd)?;
        let mut runtime =
            CoreRuntime::open(&canonical, sync_config, true, std::env::current_exe()?)?;
        if let Some((smtp_config, smtp_password)) = smtp {
            runtime = runtime.with_smtp(smtp_config, smtp_password);
        }
        let runtime = Arc::new(runtime);
        let stopping = Arc::clone(&runtime);
        heed_core::local_owner::serve(
            &canonical,
            fingerprint,
            move |frame| runtime.response(frame),
            move || stopping.prepare_shutdown(),
        )
    }
    #[cfg(not(unix))]
    {
        let _ = fingerprint;
        Err("shared core transport is currently available on Unix only; use serve".into())
    }
}

fn serve(
    path: &Path,
    sync_config: SyncConfig,
    smtp: Option<(SmtpConfig, Option<String>)>,
) -> Result<(), Box<dyn Error>> {
    let mut runtime = CoreRuntime::open(path, sync_config, false, std::env::current_exe()?)?;
    if let Some((smtp_config, smtp_password)) = smtp {
        runtime = runtime.with_smtp(smtp_config, smtp_password);
    }
    let runtime = Arc::new(runtime);
    let control_runtime = Arc::clone(&runtime);
    let _control = heed_core::control_channel::start(move |frame| control_runtime.response(frame))?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some(frame) = read_frame(&mut input)? {
        write_response(&mut output, &runtime.response(&frame))?;
    }
    Ok(())
}

/// Computes the shared-owner identity fingerprint using incremental SHA-256 over
/// non-secret fields only so raw credentials are never serialized into memory buffers.
fn owner_config_fingerprint(
    config: &ImapConfig,
    poll_seconds: u64,
    timeouts: (u64, u64),
    read_only: bool,
) -> String {
    use sha2::{Digest, Sha256};

    fn hash_str(hasher: &mut Sha256, value: &str) {
        hasher.update((value.len() as u64).to_be_bytes());
        hasher.update(value.as_bytes());
    }

    let transport = match config.transport {
        heed_core::imap_source::Transport::ImplicitTls => "implicit_tls",
        heed_core::imap_source::Transport::StartTls => "start_tls",
        heed_core::imap_source::Transport::LocalPlaintext => "local_plaintext",
    };

    let mut hasher = Sha256::new();
    hasher.update(b"heed-owner-fp-v2");
    hash_str(&mut hasher, &config.account_id);
    hash_str(&mut hasher, &config.host);
    hasher.update(config.port.to_be_bytes());
    hash_str(&mut hasher, &config.username);
    hash_str(&mut hasher, &config.mailbox);
    hash_str(&mut hasher, transport);
    hasher.update(poll_seconds.to_be_bytes());
    hasher.update(timeouts.0.to_be_bytes());
    hasher.update(timeouts.1.to_be_bytes());
    hasher.update([u8::from(read_only)]);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use heed_core::imap_source::Transport;

    fn sample_config() -> ImapConfig {
        ImapConfig {
            account_id: "work".into(),
            host: "imap.example.test".into(),
            port: 993,
            username: "user@example.test".into(),
            mailbox: "INBOX".into(),
            mailboxes: Vec::new(),
            transport: Transport::ImplicitTls,
        }
    }

    #[test]
    fn owner_fingerprint_is_deterministic_and_sensitive_to_non_secret_fields() {
        let base = sample_config();
        let fp1 = owner_config_fingerprint(&base, 60, (300, 30), false);
        let fp2 = owner_config_fingerprint(&base, 60, (300, 30), false);
        assert_eq!(fp1, fp2);
        assert_eq!(fp1.len(), 64);

        let mut other_mailbox = base.clone();
        other_mailbox.mailbox = "Archive".into();
        assert_ne!(
            fp1,
            owner_config_fingerprint(&other_mailbox, 60, (300, 30), false)
        );
        assert_ne!(fp1, owner_config_fingerprint(&base, 60, (300, 30), true));
        assert_ne!(fp1, owner_config_fingerprint(&base, 120, (300, 30), false));
        let mut other_transport = base;
        other_transport.transport = Transport::StartTls;
        assert_ne!(
            fp1,
            owner_config_fingerprint(&other_transport, 60, (300, 30), false)
        );
    }
}
