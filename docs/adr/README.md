# 架构决策记录

记录日期：2026-10-29。以下 ADR 已完成设计自评审；“采纳”表示设计选择，实施证据见需求矩阵。

| ADR | 决策 |
|---|---|
| [0001](0001-native-template.md) | Rust OOXML 注入与 LO 转换分离 |
| [0002](0002-fidelity-patches.md) | 字节区间补丁、三级部件分类、独立验证 |
| [0003](0003-package-security.md) | 有限资源 OPC 包读取与恶意文档拒绝 |
| [0004](0004-schema-values.md) | 版本化富值、SDT 精确语义、可定位拒绝 |
| [0005](0005-jobs-storage.md) | SQLite 持久作业、幂等、恢复与发布事务 |
| [0006](0006-mcp-contract.md) | 官方 SDK、8 工具及准确能力声明 |
| [0007](0007-lo-runtime.md) | 有界 CLI 执行槽与隔离 profile；可选 sidecar |
| [0008](0008-llm-review.md) | 显式值优先、LLM opt-in 与确认闭环 |
| [0009](0009-workspace-tenancy.md) | CAS、受限文件句柄、HTTP 租户和审计 |
| [0010](0010-validation-delivery.md) | 分层验证、证据门禁与按影响回归 |
# 用户追加需求

- [0011 Agent调用示例、统一Skill及可执行契约门禁](0011-agent-workflows.md)
- [0012 指定Firecracker/KVM/最小Linux沙箱](0012-firecracker-sandbox.md)
- [0013 文档文件通道与回收确认](0013-sandbox-document-channel.md)
- [0014 双架构离线发布与父工程工具链](0014-offline-multiarch-release.md)

- [ADR-0015：最新sandbox、复用测试资产与文档同步](0015-latest-sandbox-and-test-layout.md)
- [ADR-0016：Rust远端文档提供者与持久回收对账](0016-rust-sandbox-provider.md)
- [ADR-0017：原生DOCX读写与版本化文件操作](0017-native-document-operations.md)
- [ADR-0018：真实模板、书签与无书签文本编辑](0018-bookmarks-and-reference-templates.md)
- [ADR-0019：不可变草稿与持久版本化DOCX文件](0019-native-document-lifecycle.md)
- [ADR-0020：RustFS/S3/MinIO文档对象存储](0020-rustfs-object-storage.md)
- [ADR-0021：未确认对象写入的持久恢复](0021-durable-object-recovery.md)
- [ADR-0022：对象存储累计时限与关闭取消](0022-storage-io-budgets.md)
- [ADR-0023：服务生命周期失败分类与关闭诊断](0023-service-lifecycle-diagnostics.md)
- [ADR-0024：异步调度与同步元数据IO隔离](0024-async-metadata-isolation.md)
- [ADR-0025：显式循环/条件块与结构克隆](0025-explicit-template-blocks.md)
- [ADR-0026：原生图片注入、几何与追加式包修改](0026-native-image-injection.md)
- [ADR-0027：有界列表值与模板编号继承](0027-template-list-values.md)
- [ADR-0028：原子内联编辑、软控制与字符格式](0028-rich-inline-document-edit.md)
- [ADR-0029：原坐标原子段落与表格结构编辑](0029-atomic-document-block-edit.md)
- [ADR-0030：LLM建议、预算与持久确认的执行边界](0030-llm-suggestions-and-durable-confirmation.md)
- [ADR-0031：musl应用的静态mimalloc与性能证据](0031-musl-mimalloc.md)
- [ADR-0032：慢元数据IO下的计算与心跳公平性](0032-computation-heartbeat-fairness.md)
- [ADR-0033：持久LLM额度、发送围栏与恢复](0033-durable-llm-budget.md)
- [ADR-0034：Provider Runner的持久计费与运行时所有权](0034-journalled-suggestion-runner.md)
- [ADR-0035：私有响应检查点、版本化缓存与候选值审计](0035-private-suggestion-checkpoints.md)
- [ADR-0036：SQL:1999共享子集与数据库可移植性门禁](0036-sql99-portability.md)
- [ADR-0037：对象空间、发布租约及模板登记的共享SQL](0037-portable-storage-accounting.md)
- [ADR-0038：有界IO阶段观测与独立诊断资源](0038-bounded-io-activity.md)
- [ADR-0039：同一次Provider请求的有界私有回执](0039-private-provider-receipts.md)
- [ADR-0040：私有审计的标准逻辑DDL与受控物理迁移](0040-portable-private-audit-schema.md)
- [ADR-0041：发送前的私有Prompt落盘与空间许可](0041-durable-private-audit-admission.md)
- [ADR-0042：同一费用尝试的私有回执持久化与完整性](0042-durable-private-receipts.md)
- [ADR-0043：审计化生产建议Runner](0043-audited-production-suggestion-runner.md)
- [ADR-0044：私有建议缓存、并发认领与当前策略复核](0044-private-suggestion-cache-claims.md)
- [ADR-0045：建议最终值、来源确认与一次性文档发布授权](0045-final-suggestion-authorization.md)
- [ADR-0046：管理员LLM配置、密钥边界与Runtime预装配](0046-operator-llm-configuration.md)
- [ADR-0047：持久LLM预览、确认与MCP生成闭环](0047-durable-llm-mcp-workflow.md)
- [ADR-0048：跨段书签结构编辑与原生DOCX总门禁](0048-structural-bookmark-document-gate.md)
- [ADR-0049：SQLite、PostgreSQL与MariaDB正式元数据后端](0049-production-database-backends.md)
- [ADR-0050：外部元数据事务串行化与恢复结构核验](0050-external-metadata-serialization.md)
- [ADR-0051：外部数据库TLS、超时与提交确认丢失](0051-external-database-transport-faults.md)
- [ADR-0052：离线安装的数据库 schema 激活门禁](0052-offline-schema-activation-guard.md)
- [ADR-0053：Python Agent 固定当前 MCP 握手模式](0053-agent-sdk-legacy-handshake.md)
- [ADR-0054：离线激活前只读核验实际元数据 schema](0054-offline-live-schema-inspection.md)
- [ADR-0055：离线版本切换须持有工作区服务锁](0055-offline-quiescent-activation.md)
- [ADR-0056：离线候选程序预检的时间与输出上限](0056-bounded-offline-candidate-preflight.md)
