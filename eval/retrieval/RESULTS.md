# 固定本地模型检索结果

2026-10-10，11 封合成邮件、16 条冻结查询。实际 CLI、全部返回 chunk 来源回读和无远端副作用检查通过。

| 模式 | MRR@1 | MRR@3 | MRR@10 | NDCG@10 |
| --- | --- | --- | --- | --- |
| lexical | 0.467 | 0.467 | 0.467 | 0.467 |
| substring | 0.467 | 0.467 | 0.467 | 0.447 |
| semantic | 0.800 | 0.833 | 0.861 | 0.875 |
| hybrid | 0.867 | 0.900 | 0.917 | 0.918 |

唯一无匹配查询：词法/substring 不返回候选，semantic/hybrid 返回候选，尚无校准拒答阈值。
旅行和链接故障改写的首位结果仍不准确。小型语料 Recall@10 已接近饱和，不能代表生产质量。

模型 ID：`c810b571b31b1c090964afcc28534f3fef534d8b4b629f3450c9eca591cc83d3`。
评测二进制 SHA-256：`afb8ad92d0de0c1972236d0ffbfd12504216cdc0485a1f899c5424c103f8569e`。
冻结 corpus SHA-256：`982e13e736ae90bd84da2b130fa9cf0319bc112148a66612eb20f0bf2108153d`。
冻结 queries SHA-256：`3df8bbc6c3ed5f3417ffc77acb3230973131a16aae363224d5a2c9b42985d6af`。

逐查询 JSON 证据在 `.cache/core-content-verification/retrieval-local-model.json`，对应二进制保存于
`.cache/bin/heed-core-local-embeddings`。方法和后续评测要求见 [README](README.md)。
