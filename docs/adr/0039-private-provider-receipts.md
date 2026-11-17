# ADR-0039：同一次Provider请求的有界私有回执

状态：采纳；2026-11-02，编码前设计与自评审。关联ADR-0035、F-06、LLM-03/04/05/06、SEC-06、OBS-03。完整目标继续包括持久检查点/缓存/值级审计、确认与MCP，不以本接口替代这些要求。

## 设计

现有HttpProvider在严格解析、usage读取及Completion解码后丢弃原始envelope；无法为后续持久审计重建真实响应，也不能用重新调用模型补取。先增加Provider::complete_observed：同一次HTTP得到原Result及独立PrivateReceipt。旧complete委托同一个HTTP实现并丢弃私有回执，错误码、usage、退避和调用次数保持原语义。自定义旧Provider默认返回原Result和明确adapter_unobserved，不伪造HTTP原文；通过固定能力枚举可在未来要求审计时事前拒绝无观测适配器。Fake保持明确的录制/回放身份，不冒充HTTP回执。

PrivateReceipt绑定语义request摘要，记录固定来源、可选HTTP状态、完整/前缀截断/不完整/缺失状态和原因。只对200且application/json的正文接收最多256KiB：完整读取时保留逐字节原文；未知长度溢出保留有界前缀且标记truncated；正文读取中断保留已收到前缀并标记incomplete。声明超限在读取前拒绝，非200、认证/重定向/网关错误正文、错误MIME不读取不保存，只留固定缺失原因。传输错误不能保存reqwest错误文本或URL；认证头、HTTP头集合、endpoint及API key不进入回执。

完整envelope即使严格JSON、usage或模型内容无效，也与Result分开保留；已知usage仍由原ProviderFailure传递。完整原文不是缓存或自动采用许可，必须继续通过严格解析、当前策略、已知计费和授权。取消Future不能保证返回部分回执，持久层需记录明确的未完成/未知状态，不伪造已收到响应。

CompletionRequest增加受信audit_prompt入口，输出版本化语义Prompt（system/user/response schema/limits/Prompt版本与摘要/request摘要）。内容来自已脱敏的请求，不包含Provider认证配置；上限64KiB，超限在未来审计预留前拒绝。PrivatePrompt/PrivateReceipt/ProviderObservation不提供Debug、Serialize、Deserialize或Clone；敏感字节通过显式audit访问器读取，持有期间用Zeroizing缓冲并在丢弃时清理。普通Job.result、日志、MCP资源和Agent接口不引用这些私有对象。

不新增SQL或修改schema v6。schema 7必须继续按ADR-0035/0036先补标准逻辑DDL及物理适配清单，再接实际迁移、空间预留和Runner结算后落盘。审计预留须按Prompt/原文/解码/候选值及元数据的实际最坏上界计算，不能假定512KiB必然覆盖重复保存的全部数据。SQLite STRICT只接受其限定物理类型，不能直接把标准逻辑类型文本写入STRICT表；此处不以降低约束来规避多数据库要求（[SQLite官方说明](https://www.sqlite.org/stricttables.html)）。当前不宣称已持久化或已实现缓存。

## 自评审（编码前）

- 同一个HTTP实现只执行一次；禁止complete_observed调用complete而complete又回调默认观察造成递归或重复付费。
- Result和回执独立；拒绝/截断/超额的有效usage不能因保存回执失败或外部消费顺序而丢失。
- HTTP错误正文可能回显凭据，必须在读取前丢弃；不能把错误文本塞进missing_reason。
- 兼容端点可能用200包装已识别的顶层error/type=error信封。它也属于错误正文，分类后不得保留；null error不是错误。若信封仍包含有效usage，必须保留该usage并禁止把丢弃原文当退款。先以真实HTTP反例证明原文未被误存，再修正。
- 256KiB限制覆盖无Content-Length/分块场景，任何前缀都明确不是完整响应。内存中不复制无界正文，精确保存原字节而非JSON重序列化。
- request摘要与Prompt共同绑定，提示必须来自同一个已脱敏请求；不把语义Prompt冒作含认证头的完整HTTP请求。
- 私有类型不提供普通格式化/序列化；显式受信读取不等于MCP授权。默认适配器返回缺失，不能用合成原文把未知能力染绿。
- 编译/行为改变会更新组件身份及Runtime执行摘要，旧组件/Runner/50模板证据按影响刷新；schema/SQL/存储算法未变则复核输入后复用数据库矩阵，不重复无关故障链。

## 验证

真实本地HTTP验证两协议精确字节、一次调用、请求摘要/Prompt脱敏、非200/MIME/声明超限不保存、分块前缀有界、正文中断、拒绝/usage错误/有效超额仍可追溯。编译负例限制Debug/Serialize，自定义旧适配器单次调用与明确缺失。再冻结输入，执行组件/质量、受影响Runner和核心，以及父工具链x64/ARM QEMU；新离线应用和完整审计/MCP仍另行验收。
