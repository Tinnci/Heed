# Architecture review reference

The original review and its follow-up sequence are [archived](archive/README.md). Current responsibilities and invariants live in [mail core architecture](../MAIL_CORE_DESIGN.md); implementation evidence lives in [core status](CORE_REFACTOR_PROGRESS.md).

The initial findings drove bounded RPC reads, separate search revisions, the opt-in shared owner, application/transaction ports, isolated MIME/model work and typed adapter errors. The later [six follow-ups](ARCHITECTURE_FOLLOWUPS.md) add independent control, complete schemas and confined text-PDF extraction.

Remaining concerns are SMTP forced interruption, platform equivalence, long priority rebuild locks, storage lifecycle, scale measurements and independent retrieval/analysis quality. Existing small synthetic tests establish correctness cases, not general product quality or release readiness.
