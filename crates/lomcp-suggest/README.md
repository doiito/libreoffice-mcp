# lomcp-suggest

文档建议的独立组件：从不可变DOCX读取有界上下文，按精确白名单脱敏、合批，调用OpenAI兼容Chat或Anthropic Messages协议，并由本地策略重新判定证据、风险与确认要求。

组件不发布文档，也不独立提供持久日预算、缓存、审计或MCP入口。`run::Budget`保留进程内信用余额，可被多个逻辑作业复用；每轮作业限制与仅预览决定保留在RunOutput。`run::preview_accounted`使用统一异步Accounting，生产Journal由lomcp-runtime接到真实JobStore，不能以进程内余额替代持久日额度。服务中的`llm`能力在完整持久编排完成前保持关闭。完整范围及开发前评审见[ADR-0030](../../docs/adr/0030-llm-suggestions-and-durable-confirmation.md)和[ADR-0034](../../docs/adr/0034-journalled-suggestion-runner.md)，组件约定见[合约](../../docs/contracts/llm-suggestions.md)。

调用顺序为`context::from_template` → `Plan::prepare` → `run::preview`。普通请求必须提供opt_in和精确标签白名单；Provider的地址、模型、协议和密钥来源由操作者配置。`automatic_eligible`只表示组件策略结果，不构成修改文件或绕过服务持久预算的授权。

项目内测试使用实际本机HTTP协议和FakeProvider回放，不调用付费模型：

```sh
cargo test --locked --offline -p lomcp-suggest
python3 scripts/llm_quality_gate.py
python3 scripts/verify_llm_component_arch.py
python3 scripts/verify_suggestion_runner_arch.py
```

50个项目自编DOCX案例及固定响应验证规则回归；它们不是实际云模型质量基准，也不使用用户的7份共通模板作为可修改测试输入。跨架构脚本使用父项目锁定工具链，实际执行x64静态测试和ARM64 QEMU测试。
## 私有回执

受信调用方可用`request.audit_prompt()`及`Provider::complete_observed()`取得同一次请求的语义Prompt和私有响应。公开的固定状态区分完整、前缀、中断、缺失；敏感对象不提供普通Debug/Serialize，通过显式audit访问器读取。HTTP适配器最多保留256KiB原文，不保存HTTP错误正文或200包装的已识别API错误信封；有效usage继续沿原结果结算。旧自定义适配器/Fake默认Unobserved，不伪造HTTP原文。

本接口尚未持久化，不激活缓存、90天审计或LLM MCP。真实本地HTTP边界测试：`cargo test --locked --offline -p lomcp-suggest --test provider_receipts`；完整合约见`docs/contracts/llm-suggestions.md`。
