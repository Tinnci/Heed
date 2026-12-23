use heed_core::analysis_backend::{
    AnalysisError, AnalysisEvidence, AnalysisManifest, ENGINE_REVISION, MODEL_REVISION,
    MODEL_SHA256, TEMPLATE, validate_output,
};
fn manifest() -> AnalysisManifest {
    AnalysisManifest {
        version: 1,
        engine_revision: ENGINE_REVISION.into(),
        engine_sha256: "0".repeat(64),
        model_revision: MODEL_REVISION.into(),
        model_sha256: MODEL_SHA256.into(),
        template: TEMPLATE.into(),
        context_tokens: 4096,
        output_tokens: 512,
        threads: 2,
        deadline_seconds: 120,
        max_output_bytes: 65536,
        memory_bytes: 3 * 1024 * 1024 * 1024,
    }
}
#[test]
fn manifest_rejects_unbounded_or_unknown_identity() {
    assert!(manifest().validate().is_ok());
    for field in [
        "version", "engine", "model", "template", "context", "output", "threads", "deadline",
        "memory", "bytes",
    ] {
        let mut m = manifest();
        match field {
            "version" => m.version = 2,
            "engine" => m.engine_revision = "latest".into(),
            "model" => m.model_sha256 = "0".repeat(64),
            "template" => m.template = "custom".into(),
            "context" => m.context_tokens = 32768,
            "output" => m.output_tokens = 0,
            "threads" => m.threads = 99,
            "deadline" => m.deadline_seconds = 0,
            "memory" => m.memory_bytes = u64::MAX,
            _ => m.max_output_bytes = usize::MAX,
        };
        assert_eq!(
            m.validate().unwrap_err(),
            AnalysisError::InvalidManifest,
            "{field}"
        );
    }
}
#[test]
fn output_requires_exact_schema_and_supplied_citations() {
    let evidence = [AnalysisEvidence {
        id: "p1".into(),
        text: "fact".into(),
    }];
    for bad in [
        r#"{"claims":[{"text":"fact","citations":["invented"]}]}"#,
        r#"{"claims":[{"text":"fact","citations":[]}]}"#,
        r#"{"claims":[],"tool_call":"send"}"#,
        r#"```json {"claims":[]} ```"#,
        r#"{"claims":[]} trailing"#,
    ] {
        assert_eq!(
            validate_output(bad.as_bytes(), &evidence).unwrap_err(),
            AnalysisError::InvalidOutput
        );
    }
    assert!(validate_output(br#"{"claims":[]}"#, &evidence).is_ok());
    assert!(
        validate_output(
            br#"{"claims":[{"text":"fact","citations":["p1"]}]}"#,
            &evidence
        )
        .is_ok()
    );
}
#[test]
#[ignore = "explicit local model installation required; integration smoke is not quality evaluation"]
fn real_offline_model_smoke() {
    use heed_core::analysis_backend::LocalAnalysisBackend;
    use std::sync::atomic::AtomicBool;
    let directory = std::env::var("HEED_ANALYSIS_DIR")
        .expect("set HEED_ANALYSIS_DIR to explicitly installed assets");
    let backend = LocalAnalysisBackend::open(directory).unwrap();
    backend.verify(&AtomicBool::new(false)).unwrap();
    let output = backend
        .generate(
            &[AnalysisEvidence {
                id: "p1".into(),
                text: "Alice requested that Bob review the renewal contract by Friday.".into(),
            }],
            &AtomicBool::new(false),
        )
        .unwrap();
    eprintln!("{}", serde_json::to_string(&output).unwrap());
}

#[test]
fn manifest_file_is_bounded_and_unknown_fields_rejected() {
    use heed_core::analysis_backend::LocalAnalysisBackend;
    let directory =
        std::env::temp_dir().join(format!("heed-analysis-manifest-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("manifest.json"), vec![b' '; 9000]).unwrap();
    assert!(matches!(
        LocalAnalysisBackend::open(&directory),
        Err(AnalysisError::InvalidManifest)
    ));
    let mut value = serde_json::to_value(manifest()).unwrap();
    value["network_endpoint"] = "https://example.com".into();
    std::fs::write(
        directory.join("manifest.json"),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        LocalAnalysisBackend::open(&directory),
        Err(AnalysisError::InvalidManifest)
    ));
    std::fs::remove_dir_all(directory).unwrap();
}
