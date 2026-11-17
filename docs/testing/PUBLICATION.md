# GitHub 源码发布边界

仓库发布代码、文档、契约和可重复的合成测试；本地验收报告、外部参考源码、用户模板、数据库、生产证书及运行时中间产物不直接上传。`docs/testing/evidence/` 中的公开 JSON 只保存原报告 SHA-256 摘要，是脱敏索引，不是独立验收证明。公开 CI 的源码范围检查使用 `traceability.py --check --public-source` 核对源码及链接结构；完整运行门禁仍须在具备原始报告和指定资源的受控环境运行。缺少真实 Firecracker/LibreOffice 等门禁时不得标记产品完成。

使用 `python3 scripts/prepare_publication.py --destination test-runtime/publication/github-YYYYMMDD` 生成全新发布副本。该程序拒绝符号链接、已存在目标、报告原文、常见私钥文件、真实公网 IP 和已知环境标识。发布副本将上游源码包中的一处站点示例改成 `example.invalid`，并重新计算公开锁与目录摘要；公开源码包因此不是上游签名包，不可用其摘要冒充原始发布版验收。发布前还要审查 Git 暂存区与最终提交树；签名上游包及本项目派生包的责任边界见 [sandbox 发布版集成](../../integration/osv-sandbox/README.md)。
