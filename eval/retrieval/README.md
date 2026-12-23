# 独立合成检索评测

11 封合成邮件、16 条冻结查询，包含字面标识符、中文/英文改写、跨语言查询、
正文/文本附件、账户/邮箱过滤和无匹配查询。`queries.json` 的人工可读 qrels 与模型、
查询实现分离：3 为直接相关，1 为上下文相关。禁止为了某个模型的排名调整标注。

```sh
python3 scripts/test-retrieval-metrics.py
python3 scripts/evaluate-retrieval.py --core target/debug/heed-core \
  --output .cache/retrieval-lexical.json
# 先以 local-embeddings feature 构建并显式安装模型，再比较完全相同的冻结标注。
python3 scripts/evaluate-retrieval.py --core target/debug/heed-core \
  --model /absolute/path/models/e5-small --modes lexical substring semantic hybrid \
  --output .cache/retrieval-local-model.json
```

脚本通过真实 Python CLI → framed RPC → core → SQLite 导入并查询临时 profile，
检查发布的输出 Schema，对每个返回 chunk 回读来源位置，并核对 Seen 操作、提交、
交互事件均为零。模型模式启用共享 owner 复用本地推理进程。每份报告保存 corpus、
queries、core 二进制哈希和模型 manifest，以及逐查询排名、延迟、输出字节数。

Recall、MRR、NDCG 在 @1/3/10 计算，按邮件条目去重。无正例查询不混入相关性平均值，
单独统计是否返回候选；公式有已知答案测试。评测不是生产性能、真实邮箱质量或联网互通验收。
11 封语料的 Recall@10 接近饱和，不能单独用来宣称检索质量；必须一起观察 MRR、NDCG、
逐查询错误以及无匹配候选率。延迟是当前本机的小语料测量，不能外推到大邮箱。

冻结文件 SHA-256：

- corpus：`982e13e736ae90bd84da2b130fa9cf0319bc112148a66612eb20f0bf2108153d`
- queries：`3df8bbc6c3ed5f3417ffc77acb3230973131a16aae363224d5a2c9b42985d6af`

报告保存在 `.cache/core-content-verification/`。语义候选当前没有校准拒答阈值，
“无匹配”查询返回候选是已知失败，不能把相似度解释为相关概率。旅行/链接故障改写的
首位排序也未解决。后续需要扩充独立语料和留出的校准集，再评估阈值、reranker 或其他模型。
