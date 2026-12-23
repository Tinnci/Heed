//! Offline, versioned embedding worker. The owner never loads model weights or gives
//! the worker a profile handle. Model downloads are an explicit separate operation.
use crate::{application::Result, content, error::CoreError, protocol};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};

pub const DIMENSION: usize = 384;
pub const PREPROCESSING: &str = "e5-prefix-window-v1";
pub const MODEL_ID: &str = "c810b571b31b1c090964afcc28534f3fef534d8b4b629f3450c9eca591cc83d3";
const FILES: [&str; 5] = [
    "model.onnx",
    "tokenizer.json",
    "config.json",
    "special_tokens_map.json",
    "tokenizer_config.json",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub model_id: String,
    pub directory: PathBuf,
    pub identity: Value,
}
impl Model {
    pub fn load(directory: &Path) -> Result<Self> {
        let directory = directory
            .canonicalize()
            .map_err(|_| CoreError::InvalidModel)?;
        let mut bytes = Vec::new();
        File::open(directory.join("manifest.json"))
            .map_err(|_| CoreError::InvalidModel)?
            .take(16385)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 16384 {
            return Err(CoreError::InvalidModel.into());
        }
        let v: Value = serde_json::from_slice(&bytes).map_err(|_| CoreError::InvalidModel)?;
        let identity = &v["identity"];
        let id = content::digest(&serde_json::to_vec(identity)?);
        if id != MODEL_ID
            || v["schema_version"] != 1
            || v["model_id"] != id
            || identity["dimension"] != DIMENSION
            || identity["pooling"] != "mean"
            || identity["normalization"] != "l2"
            || identity["preprocessing"] != PREPROCESSING
            || identity["max_tokens"] != 512
            || identity["overlap_chars"] != 64
            || identity["model_name"] != "intfloat/multilingual-e5-small"
            || identity["revision"] != "614241f622f53c4eeff9890bdc4f31cfecc418b3"
            || identity["files"].as_object().map_or(0, |f| f.len()) != FILES.len()
        {
            return Err(CoreError::InvalidModel.into());
        }
        for name in FILES {
            let expected = &identity["files"][name];
            let mut file = File::open(directory.join(name)).map_err(|_| CoreError::InvalidModel)?;
            let size = file.metadata()?.len();
            let cap = if name == "model.onnx" {
                512 * 1024 * 1024
            } else {
                32 * 1024 * 1024
            };
            if expected["bytes"] != size || size > cap {
                return Err(CoreError::InvalidModel.into());
            }
            let mut hash = Sha256::new();
            let mut buffer = [0u8; 65536];
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
            }
            if expected["sha256"] != format!("{:x}", hash.finalize()) {
                return Err(CoreError::InvalidModel.into());
            }
        }
        Ok(Self {
            model_id: id,
            directory,
            identity: identity.clone(),
        })
    }
}

#[cfg(feature = "local-embeddings")]
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    id: u64,
    kind: String,
    text: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub start: usize,
    pub end: usize,
    pub vector: Vec<f32>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    id: u64,
    model_id: String,
    segments: Vec<Segment>,
}

pub fn validate_segments(segments: &[Segment], chars: usize) -> Result<()> {
    if chars == 0 || segments.is_empty() || segments.len() > 32 {
        return Err(CoreError::EmbeddingFailed.into());
    }
    let mut covered = 0;
    for (i, s) in segments.iter().enumerate() {
        let norm: f32 = s.vector.iter().map(|x| x * x).sum();
        if s.start >= s.end
            || s.end > chars
            || s.start > covered
            || s.end <= covered
            || (i == 0 && s.start != 0)
            || s.vector.len() != DIMENSION
            || !s.vector.iter().all(|v| v.is_finite())
            || !norm.is_finite()
            || (norm - 1.0).abs() > 0.01
        {
            return Err(CoreError::EmbeddingFailed.into());
        }
        covered = s.end;
    }
    if covered != chars {
        return Err(CoreError::EmbeddingFailed.into());
    }
    Ok(())
}

pub struct Worker {
    child: Child,
    input: ChildStdin,
    responses: mpsc::Receiver<io::Result<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
    errors: Option<JoinHandle<()>>,
    model_id: String,
    sequence: u64,
}
impl Worker {
    pub fn start(executable: &Path, model: &Model) -> Result<Self> {
        Self::start_controlled(executable, model, &|| false)
    }
    pub fn start_controlled(
        executable: &Path,
        model: &Model,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self> {
        let timing = crate::runtime_metrics::Timer::track("embedding_start");
        if !cfg!(feature = "local-embeddings") {
            return Err(CoreError::ModelUnavailable.into());
        }
        let mut command = Command::new(executable);
        command
            .arg("embed-content")
            .arg(&model.directory)
            .env_remove("HEED_IMAP_PASSWORD")
            .env_remove("HEED_CONTROL_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("RAYON_NUM_THREADS", "2")
            .env("TOKENIZERS_PARALLELISM", "false");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("HEED_") {
                command.env_remove(key);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                command.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    for (resource, n) in [
                        (libc::RLIMIT_AS, 4_u64 * 1024 * 1024 * 1024),
                        (libc::RLIMIT_CORE, 0),
                        (libc::RLIMIT_FSIZE, 0),
                    ] {
                        let limit = libc::rlimit {
                            rlim_cur: n as _,
                            rlim_max: n as _,
                        };
                        if libc::setrlimit(resource, &limit) != 0 {
                            return Err(io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
        }
        let mut child = command.spawn()?;
        let input = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        // Rendezvous prevents an unsolicited child from filling an unbounded queue.
        let (sender, responses) = mpsc::sync_channel(0);
        let reader = thread::spawn(move || {
            loop {
                let result = match protocol::read_frame(&mut stdout) {
                    Ok(Some(b)) => Ok(b),
                    Ok(None) => break,
                    Err(e) => Err(e),
                };
                let failed = result.is_err();
                if sender.send(result).is_err() || failed {
                    break;
                }
            }
        });
        // Drain without retaining model/runtime diagnostics or mail text in the owner.
        let errors = thread::spawn(move || {
            let _ = io::copy(&mut stderr, &mut io::sink());
        });
        let worker = Self {
            child,
            input,
            responses,
            reader: Some(reader),
            errors: Some(errors),
            model_id: model.model_id.clone(),
            sequence: 0,
        };
        let ready: Value = serde_json::from_slice(&receive_controlled(
            &worker.responses,
            Duration::from_secs(45),
            cancelled,
        )?)
        .map_err(|_| CoreError::EmbeddingFailed)?;
        if ready != json!({"ready":model.model_id}) {
            return Err(CoreError::EmbeddingFailed.into());
        }
        timing.finish(crate::runtime_metrics::Outcome::Ok);
        Ok(worker)
    }
    pub fn embed(&mut self, kind: &str, text: &str) -> Result<Vec<Segment>> {
        self.embed_controlled(kind, text, &|| false)
    }
    pub fn embed_controlled(
        &mut self,
        kind: &str,
        text: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<Segment>> {
        let timing = crate::runtime_metrics::Timer::track("embedding_inference");
        if cancelled() {
            return Err(CoreError::TaskCancelled.into());
        }
        validate_input(kind, text)?;
        self.sequence += 1;
        protocol::write_response(
            &mut self.input,
            &json!({"id":self.sequence,"kind":kind,"text":text}),
        )?;
        let bytes = receive_controlled(&self.responses, Duration::from_secs(15), cancelled)?;
        let output: Output =
            serde_json::from_slice(&bytes).map_err(|_| CoreError::EmbeddingFailed)?;
        if output.id != self.sequence || output.model_id != self.model_id {
            return Err(CoreError::EmbeddingFailed.into());
        }
        validate_segments(&output.segments, text.chars().count())?;
        timing.finish(crate::runtime_metrics::Outcome::Ok);
        Ok(output.segments)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Release a reader blocked in rendezvous before joining it.
        let (_, replacement) = mpsc::channel();
        let old = std::mem::replace(&mut self.responses, replacement);
        drop(old);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(errors) = self.errors.take() {
            let _ = errors.join();
        }
    }
}
fn validate_input(kind: &str, text: &str) -> Result<()> {
    if !matches!(kind, "query" | "passage")
        || text.is_empty()
        || text.chars().count() > 1000
        || text.contains('\0')
    {
        return Err(
            CoreError::InvalidArgument("embedding kind or text exceeds bounds".into()).into(),
        );
    }
    Ok(())
}

#[cfg(feature = "local-embeddings")]
pub fn child_main(directory: &Path) -> Result<()> {
    use fastembed::{
        InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel,
    };
    let model = Model::load(directory)?;
    let read = |name| std::fs::read(model.directory.join(name));
    let files = TokenizerFiles {
        tokenizer_file: read("tokenizer.json")?,
        config_file: read("config.json")?,
        special_tokens_map_file: read("special_tokens_map.json")?,
        tokenizer_config_file: read("tokenizer_config.json")?,
    };
    let supplied =
        UserDefinedEmbeddingModel::new(read("model.onnx")?, files).with_pooling(Pooling::Mean);
    let mut engine = TextEmbedding::try_new_from_user_defined(
        supplied,
        InitOptionsUserDefined::new()
            .with_max_length(512)
            .with_intra_threads(2),
    )?;
    let mut tokenizer = engine.tokenizer.clone();
    tokenizer
        .with_truncation(None)
        .map_err(|_| CoreError::InvalidModel)?;
    tokenizer.with_padding(None);
    let mut output = io::stdout().lock();
    protocol::write_response(&mut output, &json!({"ready":model.model_id}))?;
    let mut input = io::stdin().lock();
    while let Some(bytes) = protocol::read_frame(&mut input)? {
        let p: Input = serde_json::from_slice(&bytes)?;
        validate_input(&p.kind, &p.text)?;
        let bounds: Vec<usize> = p
            .text
            .char_indices()
            .map(|(b, _)| b)
            .chain(std::iter::once(p.text.len()))
            .collect();
        let n = bounds.len() - 1;
        let mut windows = Vec::new();
        let mut texts = Vec::new();
        let mut start = 0;
        while start < n {
            let (mut low, mut high) = (start + 1, n + 1);
            while low < high {
                let end = (low + high) / 2;
                let prefixed = format!("{}: {}", p.kind, &p.text[bounds[start]..bounds[end]]);
                let length = tokenizer
                    .encode(prefixed, true)
                    .map_err(|_| CoreError::EmbeddingFailed)?
                    .len();
                if length <= 512 {
                    low = end + 1;
                } else {
                    high = end;
                }
            }
            let end = low - 1;
            if end <= start || (p.kind == "query" && end != n) {
                return Err(CoreError::ContentTooLarge.into());
            }
            // Recheck the final actual token count; tokenizer boundaries need not be monotone.
            let text = format!("{}: {}", p.kind, &p.text[bounds[start]..bounds[end]]);
            if tokenizer
                .encode(text.as_str(), true)
                .map_err(|_| CoreError::EmbeddingFailed)?
                .len()
                > 512
            {
                return Err(CoreError::EmbeddingFailed.into());
            }
            texts.push(text);
            windows.push((start, end));
            if end == n {
                break;
            }
            start = end.saturating_sub(64).max(start + 1);
            if windows.len() >= 32 {
                return Err(CoreError::ContentTooLarge.into());
            }
        }
        let vectors = engine.embed(texts, Some(2))?;
        let segments: Vec<_> = windows
            .into_iter()
            .zip(vectors)
            .map(|((start, end), vector)| Segment { start, end, vector })
            .collect();
        validate_segments(&segments, n)?;
        protocol::write_response(
            &mut output,
            &serde_json::to_value(Output {
                id: p.id,
                model_id: model.model_id.clone(),
                segments,
            })?,
        )?;
    }
    Ok(())
}
#[cfg(not(feature = "local-embeddings"))]
pub fn child_main(_: &Path) -> Result<()> {
    Err(CoreError::ModelUnavailable.into())
}

fn receive_controlled(
    receiver: &mpsc::Receiver<io::Result<Vec<u8>>>,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<u8>> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if cancelled() {
            return Err(CoreError::TaskCancelled.into());
        }
        if std::time::Instant::now() >= deadline {
            return Err(CoreError::EmbeddingFailed.into());
        }
        match receiver.recv_timeout(Duration::from_millis(25)) {
            Ok(result) => return Ok(result?),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(_) => return Err(CoreError::EmbeddingFailed.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_vectors_and_gaps_in_source_coverage() {
        let mut v = vec![0.0; DIMENSION];
        v[0] = 1.0;
        let mut s = vec![
            Segment {
                start: 0,
                end: 100,
                vector: v.clone(),
            },
            Segment {
                start: 36,
                end: 180,
                vector: v,
            },
        ];
        validate_segments(&s, 180).unwrap();
        s[1].start = 101;
        assert!(validate_segments(&s, 180).is_err());
        s[1].start = 36;
        s[1].vector[0] = f32::NAN;
        assert!(validate_segments(&s, 180).is_err());
        s[1].vector[0] = 0.0;
        assert!(validate_segments(&s, 180).is_err());
        assert!(validate_segments(&[], 1).is_err());
        assert!(validate_input("query", &"中".repeat(1001)).is_err());
    }
}
