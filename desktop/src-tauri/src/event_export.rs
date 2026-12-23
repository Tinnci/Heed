use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    future::Future,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Event {
    format_version: u32,
    sequence: u64,
    occurred_at: i64,
    entry_id: String,
    kind: String,
}

#[derive(Deserialize)]
struct Page {
    items: Vec<Event>,
    through_sequence: u64,
    next_after_sequence: Option<u64>,
}

#[derive(Serialize)]
pub struct Exported {
    pub path: String,
    pub count: u64,
}

// Drop also removes a partial export if the future is cancelled.
struct PartialFile(PathBuf);
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn create_partial(directory: &Path) -> Result<(PartialFile, File, PathBuf), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let name = format!(
        "events-{stamp}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let path = directory.join(format!("{name}.jsonl"));
    let partial = directory.join(format!("{name}.jsonl.part"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&partial).map_err(|e| e.to_string())?;
    Ok((PartialFile(partial), file, path))
}

fn publish(writer: BufWriter<File>, partial: &Path, destination: &Path) -> Result<(), String> {
    let file = writer.into_inner().map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    // Unlike rename, hard_link refuses an existing destination on all platforms.
    // Unsupported filesystems fail safely, without publishing an incomplete file.
    std::fs::hard_link(partial, destination).map_err(|e| e.to_string())
}

pub async fn export<F, Fut>(directory: &Path, mut fetch: F) -> Result<Exported, String>
where
    F: FnMut(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let (partial, file, destination) = create_partial(directory)?;
    let mut writer = BufWriter::new(file);
    let mut after = 0;
    let mut through = None;
    let mut count = 0;
    loop {
        let mut params = json!({"after_sequence": after, "limit": 500});
        if let Some(bound) = through {
            params["through_sequence"] = json!(bound);
        }
        let page: Page = serde_json::from_value(fetch(params).await?)
            .map_err(|_| "invalid event export page".to_owned())?;
        let bound = *through.get_or_insert(page.through_sequence);
        if page.through_sequence != bound || page.items.len() > 500 {
            return Err("event export snapshot changed".into());
        }
        let mut last = after;
        for event in &page.items {
            if event.format_version != 1 || event.sequence <= last || event.sequence > bound {
                return Err("invalid event export sequence or version".into());
            }
            serde_json::to_writer(&mut writer, event).map_err(|e| e.to_string())?;
            writer.write_all(b"\n").map_err(|e| e.to_string())?;
            last = event.sequence;
            count += 1;
        }
        match page.next_after_sequence {
            Some(next) if next == last && next > after && next < bound => after = next,
            Some(_) => return Err("invalid event export cursor".into()),
            None => break,
        }
    }
    publish(writer, &partial.0, &destination)?;
    Ok(Exported {
        path: destination.to_string_lossy().into_owned(),
        count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            Self(std::env::temp_dir().join(format!(
                "heed-export-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            )))
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn event(sequence: u64) -> Value {
        json!({"format_version":1,"sequence":sequence,"occurred_at":1234,"entry_id":"local-id","kind":"opened"})
    }
    fn run(directory: &Path, pages: Vec<Result<Value, String>>) -> Result<Exported, String> {
        let mut pages = pages.into_iter();
        tauri::async_runtime::block_on(export(directory, |_| {
            std::future::ready(pages.next().unwrap())
        }))
    }

    #[test]
    fn paginates_with_fixed_bound_and_exact_jsonl_fields() {
        let dir = Directory::new();
        let mut calls = 0;
        let result = tauri::async_runtime::block_on(export(&dir.0, |params| {
            calls += 1;
            std::future::ready(Ok(if calls == 1 {
                assert_eq!(params, json!({"after_sequence":0,"limit":500}));
                json!({"items":(1..=500).map(event).collect::<Vec<_>>(),"through_sequence":501,"next_after_sequence":500})
            } else {
                assert_eq!(params, json!({"after_sequence":500,"limit":500,"through_sequence":501}));
                json!({"items":[event(501)],"through_sequence":501,"next_after_sequence":null})
            }))
        })).unwrap();
        assert_eq!(calls, 2);
        assert_eq!(result.count, 501);
        let bytes = std::fs::read_to_string(&result.path).unwrap();
        for (index, line) in bytes.lines().enumerate() {
            assert_eq!(
                serde_json::from_str::<Value>(line).unwrap(),
                event(index as u64 + 1)
            );
        }
        assert!(bytes.ends_with('\n'));
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&result.path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn empty_and_repeated_exports_create_distinct_complete_files() {
        let dir = Directory::new();
        let page = json!({"items":[],"through_sequence":0,"next_after_sequence":null});
        let first = run(&dir.0, vec![Ok(page.clone())]).unwrap();
        let second = run(&dir.0, vec![Ok(page)]).unwrap();
        assert_ne!(first.path, second.path);
        assert_eq!(first.count, 0);
        assert_eq!(std::fs::read(first.path).unwrap(), b"");
    }

    #[test]
    fn failed_rpc_bad_cursor_and_extra_content_remove_partials() {
        let dir = Directory::new();
        let first = json!({"items":[event(1)],"through_sequence":2,"next_after_sequence":1});
        assert!(
            run(
                &dir.0,
                vec![Ok(first.clone()), Err("core unavailable".into())]
            )
            .is_err()
        );
        let changed = json!({"items":[event(2)],"through_sequence":3,"next_after_sequence":null});
        assert!(run(&dir.0, vec![Ok(first), Ok(changed)]).is_err());
        let mut leaked = event(1);
        leaked["subject"] = json!("must never export");
        for bad in [
            json!({"items":[event(1)],"through_sequence":2,"next_after_sequence":0}),
            json!({"items":[leaked],"through_sequence":1,"next_after_sequence":null}),
        ] {
            assert!(run(&dir.0, vec![Ok(bad)]).is_err());
        }
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn publishing_never_overwrites_existing_file() {
        let dir = Directory::new();
        let (partial, file, destination) = create_partial(&dir.0).unwrap();
        std::fs::write(&destination, b"keep").unwrap();
        assert!(publish(BufWriter::new(file), &partial.0, &destination).is_err());
        assert_eq!(std::fs::read(destination).unwrap(), b"keep");
    }
}
