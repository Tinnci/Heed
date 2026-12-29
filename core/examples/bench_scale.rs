//! Repeatable local scale benchmark for Heed schema 19 (FTS5 + trigram + outbox).
//!
//! Usage:
//!   cargo run --release --locked -p heed-core --example bench_scale -- --count 50000

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use heed_core::application::LocalSearchParams;
use heed_core::db::Database;
use heed_core::model::{FixtureEntry, FixtureSnapshot};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use uuid::Uuid;

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn parse_count() -> usize {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--count"
            && let Some(val) = args.next()
            && let Ok(parsed) = val.parse::<usize>()
        {
            return parsed.max(100);
        }
        if let Some(val) = arg.strip_prefix("--count=")
            && let Ok(parsed) = val.parse::<usize>()
        {
            return parsed.max(100);
        }
    }
    50_000
}

fn stats_ms(samples_us: &mut [u64]) -> Value {
    samples_us.sort_unstable();
    let len = samples_us.len();
    let p50 = samples_us[len / 2] as f64 / 1000.0;
    let p95 = samples_us[((len * 95).div_ceil(100)).saturating_sub(1).min(len - 1)] as f64 / 1000.0;
    let max = samples_us[len - 1] as f64 / 1000.0;
    json!({ "p50_ms": p50, "p95_ms": p95, "max_ms": max, "iterations": len })
}

fn bench<T>(iterations: usize, mut f: impl FnMut() -> T) -> Value {
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let started = Instant::now();
        let _ = std::hint::black_box(f());
        samples.push(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    stats_ms(&mut samples)
}

fn file_size_or_zero(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

fn explain(conn: &Connection, sql: &str) -> Vec<String> {
    let query = format!("EXPLAIN QUERY PLAN {sql}");
    let Ok(mut stmt) = conn.prepare(&query) else {
        return vec!["<prepare failed>".into()];
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(3)) else {
        return vec!["<query failed>".into()];
    };
    rows.filter_map(|r| r.ok()).collect()
}

fn build_entries(
    start_uid: u64,
    count: usize,
    mailbox_tag: &str,
    base_ts: i64,
) -> Vec<FixtureEntry> {
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let uid = start_uid + i as u64;
        let is_cjk = i % 3 == 0;
        let is_seen = i % 4 != 0;
        let subject = if is_cjk {
            if i % 9 == 0 {
                format!("【{mailbox_tag}】软件开发日报 #{uid}")
            } else {
                format!("项目进度同步与版本日报 #{uid}")
            }
        } else if i % 5 == 0 {
            format!("Release milestone update #{uid}")
        } else {
            format!("Weekly engineering sync notes #{uid}")
        };
        let body = if is_cjk {
            format!(
                "今日完成模块测试、软件开发日报归档与性能基线核对，编号 {uid}。后续继续跟踪回归结果。"
            )
        } else {
            format!(
                "Milestone verification completed for batch {uid}. All regression checks passed and artifacts are ready."
            )
        };
        let flags = if is_seen {
            vec!["\\Seen".to_owned()]
        } else {
            Vec::new()
        };
        let msg_id = format!("<msg-{mailbox_tag}-{uid}@bench.local>");
        let in_reply_to =
            (i > 0 && i % 4 == 0).then(|| format!("<msg-{mailbox_tag}-{}@bench.local>", uid - 1));
        entries.push(FixtureEntry {
            uid,
            internal_date: base_ts + i as i64,
            sender: format!("sender-{}@example.test", i % 250),
            subject,
            rfc_message_id: Some(msg_id),
            in_reply_to,
            references_json: None,
            flags,
            body: Some(body),
        });
    }
    entries
}

fn search_params(query: &str, mode: &str) -> LocalSearchParams {
    LocalSearchParams {
        query: query.to_owned(),
        mode: mode.to_owned(),
        sort: "relevance".to_owned(),
        account_id: None,
        mailbox: None,
        sender: None,
        subject: None,
        since: None,
        before: None,
        unread: false,
        limit: 20,
        cursor: None,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let total = parse_count();
    let dir = std::env::temp_dir().join(format!("heed-bench-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir)?;
    let _guard = TempDirGuard(dir.clone());
    let db_path = dir.join("heed.db");

    let inbox_count = (total * 70) / 100;
    let sent_count = (total * 20) / 100;
    let archive_count = total.saturating_sub(inbox_count + sent_count);
    let base_ts = 1_700_000_000_i64;

    let seed_started = Instant::now();
    let mut db = Database::open(&db_path)?;
    for (name, uidvalidity, count) in [
        ("INBOX", 1_u64, inbox_count),
        ("Sent", 2_u64, sent_count),
        ("Archive", 3_u64, archive_count),
    ] {
        if count == 0 {
            continue;
        }
        let entries = build_entries(1, count, name, base_ts);
        let snapshot = FixtureSnapshot {
            account_id: "bench-acct".to_owned(),
            mailbox: name.to_owned(),
            uidvalidity,
            uidnext: count as u64 + 1,
            highest_modseq: Some(count as u64),
            complete: true,
            entries,
        };
        db.sync_snapshot(&snapshot)?;
    }

    // Seed 200 outbox rows to exercise correlated subqueries realistically.
    let seed_ids: Vec<String> = db
        .list_messages(None, 100)?
        .items
        .into_iter()
        .map(|m| m.id)
        .collect();
    for (i, id) in seed_ids.iter().enumerate() {
        db.queue_set_seen(&format!("bench-cmd-{i}"), id, i % 2 == 0, base_ts * 1000)?;
    }
    let seed_ms = seed_started.elapsed().as_millis();

    let iterations = 15;
    let list_messages = bench(iterations, || db.list_messages(None, 50).unwrap());
    let list_messages_scoped = bench(iterations, || {
        db.list_messages_scoped(None, 50, Some("bench-acct"), Some("INBOX"))
            .unwrap()
    });
    let en_lexical = bench(iterations, || {
        db.search_local(&search_params("milestone", "lexical"))
            .unwrap()
    });
    let cjk_trigram = bench(iterations, || {
        db.search_local(&search_params("软件开发日报", "lexical"))
            .unwrap()
    });
    let cjk_short = bench(iterations, || {
        db.search_local(&search_params("日报", "lexical")).unwrap()
    });
    let list_mailboxes = bench(iterations, || db.list_local_mailboxes().unwrap());

    let priority_started = Instant::now();
    let priority_rev = db.rebuild_priority_scores(base_ts + total as i64)?;
    let priority_rebuild_ms = priority_started.elapsed().as_secs_f64() * 1000.0;

    let storage = db.runtime_storage_status()?;
    let db_bytes = file_size_or_zero(&db_path);
    let wal_bytes = file_size_or_zero(&dir.join("heed.db-wal"));

    let ro = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let plans = json!({
        "list_messages": explain(
            &ro,
            "SELECT e.id, e.mailbox_id, e.uid, e.internal_date, e.sender, e.subject, e.flags, e.body IS NOT NULL,
                    (SELECT desired_state FROM operation_outbox o WHERE o.entry_id = e.id
                     AND o.status IN ('pending', 'in_flight', 'outcome_unknown') ORDER BY o.queue_sequence DESC LIMIT 1)
             FROM mailbox_entries e JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE e.active = 1
             ORDER BY e.internal_date DESC, e.id DESC LIMIT 51"
        ),
        "list_messages_scoped": explain(
            &ro,
            "SELECT e.id FROM mailbox_entries e JOIN mailboxes m ON m.id = e.mailbox_id
             WHERE e.active = 1 AND m.account_id = 'bench-acct' AND m.server_name = 'INBOX'
             ORDER BY e.internal_date DESC, e.id DESC LIMIT 51"
        ),
        "search_english_fts": explain(
            &ro,
            "SELECT e.id FROM mailbox_entries e JOIN entries_fts ON entries_fts.rowid = e.rowid
             WHERE e.active = 1 AND entries_fts MATCH '\"milestone\"' LIMIT 21"
        ),
        "search_cjk_trigram": explain(
            &ro,
            "SELECT e.id FROM mailbox_entries e JOIN entries_fts_trigram ON entries_fts_trigram.rowid = e.rowid
             WHERE e.active = 1 AND entries_fts_trigram MATCH '\"软件开发日报\"' LIMIT 21"
        ),
        "search_cjk_short_fallback": explain(
            &ro,
            "SELECT e.id FROM mailbox_entries e
             WHERE e.active = 1 AND (instr(lower(e.subject), lower('日报')) > 0 OR instr(lower(e.body), lower('日报')) > 0)
             LIMIT 21"
        ),
        "list_local_mailboxes": explain(
            &ro,
            "SELECT m.account_id, m.server_name, count(e.id)
             FROM mailboxes m LEFT JOIN mailbox_entries e ON e.mailbox_id = m.id
             GROUP BY m.id ORDER BY m.account_id ASC, m.server_name ASC"
        ),
    });

    let report = json!({
        "count": total,
        "mailboxes": { "INBOX": inbox_count, "Sent": sent_count, "Archive": archive_count },
        "seed_ms": seed_ms,
        "db_bytes": db_bytes,
        "wal_bytes": wal_bytes,
        "sqlite_allocated_bytes": storage["sqlite_allocated_bytes"],
        "sqlite_free_bytes": storage["sqlite_free_bytes"],
        "benchmarks": {
            "list_messages": list_messages,
            "list_messages_scoped": list_messages_scoped,
            "search_english_lexical": en_lexical,
            "search_cjk_trigram": cjk_trigram,
            "search_cjk_short_fallback": cjk_short,
            "list_local_mailboxes": list_mailboxes,
            "rebuild_priority_scores_cold_ms": priority_rebuild_ms,
            "priority_revision": priority_rev,
        },
        "query_plans": plans,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
