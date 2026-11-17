# ADR-0006：MCP 合约与能力声明

状态：采纳。来源：§4.3、§9–10。

## 决策

官方 rmcp 通过本地薄适配层实现 stdio tools/resources/prompts；固定 minor、提交 Cargo.lock，升级必须经过协议回放和兼容测试。协议版本实际协商值写脱敏日志。stdout 只含协议，日志到 stderr。

工具名称保持原方案 8 个；op 使用互斥 JSON Schema 分支和服务端强校验。tool annotations 是工具级，无法对同工具内某个 op 单独标 readOnly；混合读写工具采用保守 `readOnlyHint=false`、准确 destructive/openWorld 值，描述中逐 op 说明。未实现能力返回 `UNAVAILABLE_CAPABILITY` 并说明阶段，不能返回假成功；能力探测不应把未实现操作标为可用。

Resources 实现 templates、tags、outputs、jobs、config 的只读视图，Prompts 实现引导生成及批量审阅。资源订阅与通知使用协商版本支持的模型，不能强绑旧版 `resources/subscribe` 或额外引入已废弃 SSE 传输。保留稳定 job_id 和 lo_job 接口，原生 MCP Tasks 可在后续协商支持时适配，避免两套作业事实源。

取消上下文传到作业、子进程和 provider；进度必须真实（LO CLI 无页级事件时按阶段报告，不虚构百分比）。分页/游标与 256 KiB 返回上限适用于列表、文本及表格。HTTP 要在鉴权、租户、配额验收完成后开启。

## 验证

真实客户端进程回放 initialize、非法请求、8 工具 schema、资源/Prompt、错误、取消、幂等、进度及版本降级。项目 E2E 与官方一致性测试分别记录，不能把自测命名为官方 conformance 通过。
