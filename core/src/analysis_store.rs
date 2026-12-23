//! Durable analysis transactions. Worker execution is outside the profile mutex.
use super::Database;
use crate::{
    analysis_backend::{AnalysisManifest, AnalysisOutput},
    analysis_service::{self, *},
    application::Result,
    error::CoreError,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::sync::MutexGuard;

pub(super) fn migrate(c: &Connection) -> Result<()> {
    c.execute_batch("BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS analysis_models(id TEXT PRIMARY KEY,directory TEXT NOT NULL,manifest_json TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS analysis_state(id INTEGER PRIMARY KEY CHECK(id=1),model_id TEXT REFERENCES analysis_models(id),revision INTEGER NOT NULL DEFAULT 0);
        INSERT OR IGNORE INTO analysis_state(id) VALUES(1);
        CREATE TABLE IF NOT EXISTS analysis_jobs(
            id TEXT PRIMARY KEY,request_id TEXT NOT NULL UNIQUE,payload_hash TEXT NOT NULL,receipt_json TEXT NOT NULL,
            profile_id TEXT NOT NULL,entry_id TEXT NOT NULL REFERENCES mailbox_entries(id),source_id TEXT NOT NULL REFERENCES mime_sources(id),
            source_version INTEGER NOT NULL,parser_version INTEGER NOT NULL,task TEXT NOT NULL,
            model_id TEXT NOT NULL REFERENCES analysis_models(id),packet_id TEXT NOT NULL,evidence_json TEXT NOT NULL,
            status TEXT NOT NULL CHECK(status IN ('queued','running','succeeded','failed','cancelled','obsolete')),
            attempts INTEGER NOT NULL DEFAULT 0,lease_token TEXT,last_error TEXT,created_at INTEGER NOT NULL,started_at INTEGER,finished_at INTEGER);
        CREATE INDEX IF NOT EXISTS analysis_jobs_pending ON analysis_jobs(status,created_at,id);
        CREATE INDEX IF NOT EXISTS analysis_jobs_by_source ON analysis_jobs(source_id);
        CREATE TABLE IF NOT EXISTS analysis_artifacts(id TEXT PRIMARY KEY,job_id TEXT NOT NULL UNIQUE REFERENCES analysis_jobs(id),
            evidence_json TEXT NOT NULL,output_json TEXT NOT NULL,created_at INTEGER NOT NULL);
        PRAGMA user_version=14; COMMIT;")?;
    Ok(())
}
pub(super) fn migrate_tasks(c: &Connection) -> Result<()> {
    c.execute_batch("BEGIN IMMEDIATE;")?;
    let has_task_json = {
        let mut stmt = c.prepare("PRAGMA table_info(analysis_jobs)")?;
        stmt.query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .any(|name| name == "task_json")
    };
    if !has_task_json {
        c.execute_batch(r#"ALTER TABLE analysis_jobs ADD COLUMN task_json TEXT NOT NULL DEFAULT '{"kind":"summary"}';"#)?;
    }
    c.execute("UPDATE analysis_jobs SET status='obsolete',lease_token=NULL,last_error='TASK_CHANGED',finished_at=coalesce(finished_at,CAST(strftime('%s','now') AS INTEGER)) WHERE task='email_summary_v1' AND status IN ('queued','running')",[])?;
    c.execute_batch("PRAGMA user_version=15; COMMIT;")?;
    Ok(())
}
fn obsolete_queued(c: &Connection, now: i64) -> Result<()> {
    c.execute("UPDATE analysis_jobs AS j SET status='obsolete',lease_token=NULL,finished_at=?1,last_error='CONTENT_CHANGED' WHERE status='queued' AND (task NOT IN (?2,?3) OR model_id IS NOT (SELECT model_id FROM analysis_state WHERE id=1) OR NOT EXISTS(SELECT 1 FROM mailbox_entries e JOIN entry_sources s ON s.entry_id=e.id JOIN mime_sources src ON src.id=s.source_id CROSS JOIN search_state p WHERE p.id=1 AND p.profile_id=j.profile_id AND e.id=j.entry_id AND e.active=1 AND s.source_id=j.source_id AND s.revision=j.source_version AND src.parser_version=j.parser_version))",params![now,TASK,QUESTION_TASK])?;
    Ok(())
}
fn fresh(c: &Connection, id: &str) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM analysis_jobs j JOIN mailbox_entries e ON e.id=j.entry_id AND e.active=1 JOIN entry_sources s ON s.entry_id=e.id JOIN mime_sources src ON src.id=s.source_id JOIN analysis_state st ON st.id=1 JOIN search_state profile ON profile.id=1 WHERE j.profile_id=profile.profile_id AND j.id=?1 AND j.task IN (?2,?3) AND j.source_id=s.source_id AND j.source_version=s.revision AND j.parser_version=src.parser_version AND j.model_id=st.model_id)",params![id,TASK,QUESTION_TASK],|r|r.get(0))?)
}
fn replay(c: &Connection, request: &str, payload: &str) -> Result<Option<Value>> {
    let row: Option<(String, String)> = c
        .query_row(
            "SELECT payload_hash,receipt_json FROM analysis_jobs WHERE request_id=?1",
            [request],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(hash, receipt)| {
        if hash != payload {
            return Err(CoreError::IdempotencyConflict.into());
        }
        Ok(serde_json::from_str(&receipt)?)
    })
    .transpose()
}
fn job(c: &Connection, id: &str) -> Result<Value> {
    let mut value=c.query_row("SELECT id,request_id,task,model_id,packet_id,status,attempts,last_error,created_at,started_at,finished_at,task_json FROM analysis_jobs WHERE id=?1",[id],|r|Ok(json!({"job_id":r.get::<_,String>(0)?,"request_id":r.get::<_,String>(1)?,"task":r.get::<_,String>(2)?,"model_id":r.get::<_,String>(3)?,"packet_id":r.get::<_,String>(4)?,"state":r.get::<_,String>(5)?,"attempts":r.get::<_,i64>(6)?,"last_error":r.get::<_,Option<String>>(7)?,"created_at":r.get::<_,i64>(8)?,"started_at":r.get::<_,Option<i64>>(9)?,"finished_at":r.get::<_,Option<i64>>(10)?,"experimental":true,"task_payload":r.get::<_,String>(11)?}))).optional()?.ok_or(CoreError::NotFound)?;
    let task_payload = value["task_payload"]
        .as_str()
        .ok_or(CoreError::InvalidAnalysisOutput)?;
    value["task_payload"] = serde_json::from_str(task_payload)?;
    value["freshness"] = json!(if fresh(c, id)? { "current" } else { "stale" });
    Ok(value)
}
impl Database {
    pub fn recover_analysis_jobs(&mut self) -> Result<()> {
        self.connection.execute("UPDATE analysis_jobs SET status=CASE WHEN attempts<3 THEN 'queued' ELSE 'failed' END,lease_token=NULL,last_error='ANALYSIS_INTERRUPTED' WHERE status='running'",[])?;
        Ok(())
    }
    pub fn analysis_configure_model(
        &mut self,
        directory: &str,
        manifest: &AnalysisManifest,
        now: i64,
    ) -> Result<Value> {
        manifest.validate().map_err(|_| CoreError::InvalidModel)?;
        if directory.is_empty() || directory.len() > 4096 {
            return Err(CoreError::InvalidArgument("invalid model directory".into()).into());
        }
        let id = model_identity(manifest);
        let tx = self.connection.transaction()?;
        tx.execute("INSERT INTO analysis_models(id,directory,manifest_json) VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET directory=excluded.directory",params![id,directory,serde_json::to_string(manifest)?])?;
        let changed=tx.execute("UPDATE analysis_state SET model_id=?1,revision=revision+1 WHERE id=1 AND model_id IS NOT ?1",[&id])?>0;
        obsolete_queued(&tx, now)?;
        tx.commit()?;
        Ok(json!({"model_id":id,"changed":changed,"experimental":true,"automatic_requests":false}))
    }
    pub fn analysis_model(&self) -> Result<Option<ConfiguredAnalysisModel>> {
        let row:Option<(String,String,String)>=self.connection.query_row("SELECT m.id,m.directory,m.manifest_json FROM analysis_models m JOIN analysis_state s ON s.model_id=m.id WHERE s.id=1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        row.map(|(id, directory, json)| {
            Ok(ConfiguredAnalysisModel {
                id,
                directory,
                manifest: serde_json::from_str(&json)?,
            })
        })
        .transpose()
    }
    pub fn analysis_replay(&self, request: &str, payload: &str) -> Result<Option<Value>> {
        replay(&self.connection, request, payload)
    }
    pub fn analysis_submit(
        &mut self,
        request: &str,
        payload: &str,
        packet: &Value,
        expected_model: &str,
        now: i64,
    ) -> Result<Value> {
        self.analysis_submit_task(
            request,
            payload,
            packet,
            expected_model,
            &AnalysisTask::Summary,
            now,
        )
    }
    pub fn analysis_submit_task(
        &mut self,
        request: &str,
        payload: &str,
        packet: &Value,
        expected_model: &str,
        task: &AnalysisTask,
        now: i64,
    ) -> Result<Value> {
        task.validate()?;
        let encoded = serde_json::to_string(packet)?;
        if encoded.len() > MAX_PACKET_BYTES {
            return Err(CoreError::ResponseTooLarge.into());
        }
        let text = |name: &str| -> Result<&str> {
            packet[name].as_str().ok_or_else(|| {
                CoreError::InvalidArgument(format!("missing evidence {name}")).into()
            })
        };
        let entry = text("entry_id")?;
        let source = text("source_id")?;
        let profile = text("profile_id")?;
        let packet_id = text("packet_id")?;
        let version = packet["source_version"]
            .as_i64()
            .ok_or(CoreError::ContentChanged)?;
        let parser = packet["parser_version"]
            .as_i64()
            .ok_or(CoreError::ContentChanged)?;
        let tx = self.connection.transaction()?;
        if let Some(receipt) = replay(&tx, request, payload)? {
            return Ok(receipt);
        }
        let model: Option<String> =
            tx.query_row("SELECT model_id FROM analysis_state WHERE id=1", [], |r| {
                r.get(0)
            })?;
        let model = model.ok_or(CoreError::ModelUnavailable)?;
        if model != expected_model {
            return Err(CoreError::ContentChanged.into());
        }
        obsolete_queued(&tx, now)?;
        let pending: i64 = tx.query_row(
            "SELECT count(*) FROM analysis_jobs WHERE status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?;
        if pending >= MAX_PENDING {
            return Err(CoreError::Busy.into());
        }
        let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM mailbox_entries e JOIN entry_sources s ON s.entry_id=e.id JOIN mime_sources src ON src.id=s.source_id CROSS JOIN search_state st WHERE e.id=?1 AND e.active=1 AND s.source_id=?2 AND s.revision=?3 AND src.parser_version=?4 AND st.id=1 AND st.profile_id=?5)",params![entry,source,version,parser,profile],|r|r.get(0))?;
        if !valid {
            return Err(CoreError::ContentChanged.into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let receipt = json!({"job_id":id,"request_id":request,"state":"queued","task":task.id(),"model_id":model,"packet_id":packet_id,"experimental":true});
        tx.execute("INSERT INTO analysis_jobs(id,request_id,payload_hash,receipt_json,entry_id,source_id,source_version,parser_version,task,model_id,packet_id,evidence_json,status,created_at,profile_id,task_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'queued',?13,?14,?15)",params![id,request,payload,serde_json::to_string(&receipt)?,entry,source,version,parser,task.id(),model,packet_id,encoded,now,profile,serde_json::to_string(task)?])?;
        tx.commit()?;
        Ok(receipt)
    }
    pub fn background_analysis_pending(&self) -> Result<bool> {
        Ok(self.connection.query_row("SELECT EXISTS(SELECT 1 FROM analysis_jobs j JOIN analysis_state st ON st.id=1 WHERE j.status='queued' AND j.attempts<3 AND st.model_id IS NOT NULL)",[],|r|r.get(0))?)
    }
    pub fn analysis_claim(
        &mut self,
        model: &str,
        now: i64,
        background: bool,
    ) -> Result<Option<ClaimedAnalysis>> {
        if background && self.background_indexing_paused()? {
            return Ok(None);
        }
        let tx = self.connection.transaction()?;
        let current: Option<String> =
            tx.query_row("SELECT model_id FROM analysis_state WHERE id=1", [], |r| {
                r.get(0)
            })?;
        if current.as_deref() != Some(model) {
            return Err(CoreError::InvalidModel.into());
        }
        // A single model worker per profile, even for callers outside CoreRuntime.
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM analysis_jobs WHERE status='running')",
            [],
            |r| r.get(0),
        )?;
        if active {
            return Err(CoreError::Busy.into());
        }
        obsolete_queued(&tx, now)?;
        let row:Option<(String,String,String,String,String)>=tx.query_row("SELECT id,model_id,evidence_json,task,task_json FROM analysis_jobs WHERE status='queued' AND attempts<3 AND model_id=?1 ORDER BY created_at,id LIMIT 1",[model],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
        let claim=row.map(|(job_id,model_id,encoded,task_id,task_json)|->Result<_> {let task:AnalysisTask=serde_json::from_str(&task_json)?;task.validate()?;if task.id()!=task_id {return Err(CoreError::ContentChanged.into())}let lease_token=uuid::Uuid::new_v4().to_string();tx.execute("UPDATE analysis_jobs SET status='running',attempts=attempts+1,lease_token=?2,started_at=?3,last_error=NULL WHERE id=?1",params![job_id,lease_token,now])?;Ok(ClaimedAnalysis{job_id,lease_token,model_id,evidence:serde_json::from_str(&encoded)?,task})}).transpose()?;
        tx.commit()?;
        Ok(claim)
    }
    pub fn analysis_finish(
        &mut self,
        claim: &ClaimedAnalysis,
        output: std::result::Result<&AnalysisOutput, &str>,
        now: i64,
    ) -> Result<Value> {
        let tx = self.connection.transaction()?;
        let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM analysis_jobs WHERE id=?1 AND status='running' AND lease_token=?2 AND model_id=?3 AND task=?4 AND task_json=?5)",params![claim.job_id,claim.lease_token,claim.model_id,claim.task.id(),serde_json::to_string(&claim.task)?],|r|r.get(0))?;
        if !valid {
            return Ok(
                json!({"processed":true,"job_id":claim.job_id,"state":job(&tx,&claim.job_id)?["state"],"accepted":false}),
            );
        }
        let state = if !fresh(&tx, &claim.job_id)? {
            "obsolete"
        } else {
            match output {
                Ok(_) => "succeeded",
                Err("TASK_CANCELLED") => "cancelled",
                Err(_) => "failed",
            }
        };
        let error = if state == "obsolete" {
            Some("CONTENT_CHANGED")
        } else {
            output.as_ref().err().copied()
        };
        if state == "succeeded" {
            let output = output.expect("successful analysis output");
            let evidence: String = tx.query_row(
                "SELECT evidence_json FROM analysis_jobs WHERE id=?1",
                [&claim.job_id],
                |r| r.get(0),
            )?;
            let packet: Value = serde_json::from_str(&evidence)?;
            let input = analysis_service::model_evidence(&packet)?;
            crate::analysis_backend::validate_output(&serde_json::to_vec(output)?, &input)
                .map_err(|_| CoreError::InvalidAnalysisOutput)?;
            let encoded = serde_json::to_string(output)?;
            if encoded.len() > 65536 {
                return Err(CoreError::ResponseTooLarge.into());
            }
            let artifact = crate::content::stable_id(&[
                &claim.job_id,
                &crate::content::digest(evidence.as_bytes()),
                &crate::content::digest(encoded.as_bytes()),
            ]);
            tx.execute("INSERT INTO analysis_artifacts(id,job_id,evidence_json,output_json,created_at) VALUES(?1,?2,?3,?4,?5)",params![artifact,claim.job_id,evidence,encoded,now])?;
        }
        tx.execute("UPDATE analysis_jobs SET status=?2,lease_token=NULL,last_error=?3,finished_at=?4 WHERE id=?1",params![claim.job_id,state,error,now])?;
        tx.commit()?;
        Ok(json!({"processed":true,"job_id":claim.job_id,"state":state,"accepted":true}))
    }
    pub fn analysis_job(&self, id: &str) -> Result<Value> {
        job(&self.connection, id)
    }
    pub fn analysis_result(&self, id: &str) -> Result<Value> {
        let job = job(&self.connection, id)?;
        let row: Option<(String, String, String)> = self
            .connection
            .query_row(
                "SELECT id,evidence_json,output_json FROM analysis_artifacts WHERE job_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let mut result = json!({"job_id":id,"state":job["state"],"task":job["task"],"task_payload":job["task_payload"],"freshness":job["freshness"],"artifact_id":null,"evidence":null,"output":null,"experimental":true});
        if let Some((artifact, evidence, output)) = row {
            result["artifact_id"] = json!(artifact);
            if job["freshness"] == "current" {
                result["evidence"] = serde_json::from_str(&evidence)?;
                result["output"] = serde_json::from_str(&output)?;
            }
        }
        Ok(result)
    }
    pub fn analysis_cancel(&mut self, id: &str, now: i64) -> Result<Value> {
        let tx = self.connection.transaction()?;
        // Prove existence before returning a cancellation acknowledgement.
        job(&tx, id)?;
        tx.execute("UPDATE analysis_jobs SET status='cancelled',lease_token=NULL,last_error='TASK_CANCELLED',finished_at=?2 WHERE id=?1 AND status IN ('queued','running')",params![id,now])?;
        let result = job(&tx, id)?;
        tx.commit()?;
        Ok(result)
    }
}
fn lock<'a>(
    store: &'a crate::content_ports::SharedContentStore<'_>,
) -> Result<MutexGuard<'a, Database>> {
    store
        .0
        .lock()
        .map_err(|_| CoreError::LocalStoreFailed.into())
}
impl AnalysisStore for crate::content_ports::SharedContentStore<'_> {
    fn configure_analysis_model(&self, d: &str, m: &AnalysisManifest, n: i64) -> Result<Value> {
        lock(self)?.analysis_configure_model(d, m, n)
    }
    fn analysis_model(&self) -> Result<Option<ConfiguredAnalysisModel>> {
        lock(self)?.analysis_model()
    }
    fn replay_analysis(&self, r: &str, p: &str) -> Result<Option<Value>> {
        lock(self)?.analysis_replay(r, p)
    }
    fn submit_analysis(&self, r: &str, p: &str, e: &Value, m: &str, n: i64) -> Result<Value> {
        lock(self)?.analysis_submit(r, p, e, m, n)
    }
    fn submit_task_analysis(
        &self,
        r: &str,
        p: &str,
        e: &Value,
        m: &str,
        t: &AnalysisTask,
        n: i64,
    ) -> Result<Value> {
        lock(self)?.analysis_submit_task(r, p, e, m, t, n)
    }
    fn pending_analysis(&self) -> Result<bool> {
        lock(self)?.background_analysis_pending()
    }
    fn claim_analysis(&self, m: &str, n: i64, b: bool) -> Result<Option<ClaimedAnalysis>> {
        lock(self)?.analysis_claim(m, n, b)
    }
    fn finish_analysis(
        &self,
        c: &ClaimedAnalysis,
        o: std::result::Result<&AnalysisOutput, &str>,
        n: i64,
    ) -> Result<Value> {
        lock(self)?.analysis_finish(c, o, n)
    }
    fn get_analysis_job(&self, id: &str) -> Result<Value> {
        lock(self)?.analysis_job(id)
    }
    fn read_analysis_result(&self, id: &str) -> Result<Value> {
        lock(self)?.analysis_result(id)
    }
    fn cancel_analysis_job(&self, id: &str, n: i64) -> Result<Value> {
        lock(self)?.analysis_cancel(id, n)
    }
}
