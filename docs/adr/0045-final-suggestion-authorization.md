# ADR-0045：建议最终值、来源确认与一次性文档发布授权

状态：采纳，2026-11-03完成编码前设计、自评审、受信Runtime/JobStore实现及聚焦验证。接续ADR-0030/0035/0040/0042/0043/0044，关联F-06、LLM-03、LLM-04、LLM-05、LLM-06、LLM-08、SEC-06与OBS-03。本步骤建立受信持久层、原生DOCX provenance和发布围栏；在实际MCP路由、管理员配置、Agent示例和统一Skill的LLM流程完成前，外部能力仍保持关闭。

## 问题与边界

现有私有评估证明“某一批候选曾由当前Runner校验”，但它明确不是采用授权。客户端提交`confirmed=true`、`source=llm`或重新提交相同文本都不能证明最终文档采用了哪条建议，也不能阻止客户端把任意值伪装成LLM值。预览作业在用户确认前通常已经终态，最终DOCX由另一个填充作业生成，因此授权不能依赖仍存活的预览租约，也不能让预览作业直接发布产物。

本决策只允许由受信Runtime把客户端的“采用/修改”意图与持久私有评估合并。普通MCP填充请求仍只有用户值通道；本地CLI和公开worker协议即使能生成带`llm`字样的报告，也不能获得数据库发布授权。安全边界是父Runtime对报告的复核及JobStore同事务消费，不是子进程报告自身。

## 设计

### 两个作业和不可变输入

`lo_fill.preview`完成后按普通无产物成功路径进入终态，私有session、回执及每批当前策略评估继续按原固定保留期保存。`lo_fill.generate`必须创建新的`fill`作业，输入使用预览作业相同租户和相同模板SHA；模板只读，输出始终是新的CAS/Artifact，不允许借建议授权执行`save`覆盖共通模板。授权创建与填充作业、原生输入pin和幂等绑定在一个`IMMEDIATE`事务中完成，队列消费者不可能看到“有作业、无授权”的中间状态。

授权请求包含预览job、模式及每个被确认标签的最终文本。模式为`automatic`时，最终文本必须逐字等于当前持久评估中的非高风险、无需确认且`automatic_eligible=true`候选；预览作业有sticky `preview_only`时拒绝自动模式。模式为`confirmed`时，等于候选的最终文本记为`llm`并带显式确认，修改后的文本一律记为`user`；客户端不能自行选择来源。空值、重复标签、评估中不存在的标签、无候选值、非法Unicode和超限文本固定拒绝。未选择的候选不进入文档。

授权时重新读取每个私有ref，并通过原始Blob/Prompt/回执校验和、ref到payload的绑定信封、租户、批次、请求摘要、TTL和成功状态复核评估；网络ref与缓存ref走同一验证。所有批次必须使用调用时受信Runtime提供的当前policy revision/SHA与component SHA，Prompt版本必须一致。策略或组件变化要求重新预览，不能把旧`automatic_eligible`沿用到新版本。跨批重复标签或相互冲突候选视为损坏，不做last-write-wins。

schema 9追加`llm_private_fill_authorizations`。每行以`(job_id,tenant)`唯一，复合外键同时绑定新填充job和源预览session，保存预览执行摘要、模板SHA、完整建议集摘要、调用方授权请求摘要、当前策略/组件、Prompt版本、模式、最终值摘要、有界私有decision body、固定创建/过期时间、`authorized|consumed`状态及消费报告摘要。decision body由JobStore构造并带版本、绑定和SHA，不接受物理SQL或调用方信封。它只保存最多500个文本决策且总长不超过128KiB，纳入私有全局/租户/作业行数与字节配额及正常存储配额。

幂等request hash增加授权请求摘要；同一key只有普通请求、预览job、模式、策略身份和全部最终值均相同时才复用。复用时还必须存在完全匹配的授权行，不能把普通fill作业升级成授权作业或反向降级。授权的过期时间不超过源私有session的固定期限，配置变化不追溯延长。

### 值通道与来源优先级

DOCX引擎增加受信的第三值帧，只接受文本：`llm`帧最低，随后是operator default，最后是显式user，因此解析顺序严格为`explicit > default > llm > unfilled`。普通`fill_template_values`继续只有user/default，公开MCP schema没有provenance字段。Runtime的`WorkerRequest`字段改为私有，公开构造器只能创建普通请求；只有crate内部构造器能加入授权派生的LLM JSON。子worker无数据库、路径或凭据，仍受既有资源限制。

父Runtime在执行前以当前fill租约读取不可克隆、不可序列化且无`Debug`的授权句柄，从中复制有界LLM文本给worker。worker报告必须保持`prompt_version`和`job_id`为空；父进程随后验证模板SHA以及每个填充项。授权为`llm`的标签，其所有实际填充位置必须具有`provenance=llm`和精确value SHA；修改值必须由普通values通道填充并全部为`provenance=user`；任何未授权的`llm`来源、缺失标签、混合来源或摘要不符均在写Artifact前拒绝。验证通过后父进程写入真实Prompt版本和job ID，再生成报告摘要及不可伪造的消费句柄。

`succeed_native_authorized`在既有发布事务内重新核对租约、租户、输入、授权状态/TTL、最终Canonical JSON内报告摘要和消费句柄，然后才登记Artifact、提交可选文档写入、把授权改为`consumed`并令作业成功。任何一步失败全部回滚；普通`succeed`/`succeed_native`遇到授权行固定失败，消费句柄也不能用于其他job、attempt、tenant或报告。这样不会出现“产物已发布但来源授权未消费”或“授权已消费但Artifact未登记”。

### 保留、恢复和可移植SQL

取消、失败或worker丢失不消费授权；只要未过期，新attempt可重新读取同一授权。成功消费不可重复发布。GC先删除已到期且无活跃填充作业的授权，再清理ref/session/blob；授权存在时同时固定源预览session和填充job，普通job GC不得撞外键。公开结果只含最终填充报告与固定计数，不含Prompt、证据、未采用候选或私有decision body；受信审计API后续可按租户读取。

逻辑DDL和全部新业务SQL继续限制为ANSI/ISO SQL:1999共享子集，通过生成器产出SQLite、PostgreSQL和MariaDB物理DDL。schema 1至8及其适配文件冻结，schema 9只追加迁移；真实三引擎验证覆盖约束、租户/外键、状态转换、TTL/GC和共享语句，但仍不把当前SQLite运行时冒称为完整多数据库后端。

## 编码前自评审

- 只在最终请求保存`confirmed=true`不能证明候选身份；必须从私有评估重建候选并逐值比对。
- 把原预览job改成生成job会让人机等待跨越租约并混淆取消/重试；必须使用两个作业和持久外键。
- 只验证“最终值哈希在候选集合中”会丢失标签绑定；摘要必须同时绑定标签、值、批次、评估payload和完整建议集。
- 只信任评估信封而不复算底层回执payload，会让数据库损坏通过同时篡改checksum和候选隐藏；授权读取必须复用完整回执校验链。
- 自动模式不能因缓存命中、已付费或低风险名称而默认放行；必须使用当前策略重新产生的精确`automatic_eligible`，sticky预算限制仍有效。
- 用户修改建议后继续标`llm`会伪造来源；只有精确采用才是LLM，修改值必须在普通显式值通道出现并由报告证明为User。
- default覆盖LLM时不能仍声称建议已采用。若授权选择的LLM标签最终被default/user覆盖，报告复核必须失败；调用方应把该决策记录为user或不选择。
- 仅隐藏Rust字段不足以保护本地worker协议；真正发布围栏必须在父进程和数据库，子进程报告不具授权能力。
- 在发布前消费授权会让Artifact写失败后无法重试；在发布后另事务消费又会留下未授权Artifact。消费必须与Artifact/作业成功同事务。
- 授权行不计空间或不参与GC会破坏既有硬配额/外键清理；新增行和decision body必须进入两套空间查询，并明确清理顺序。
- 授权只绑定preview job而不绑定模板输入，可能把建议用于另一模板；输入SHA必须同时由源job、fill job、worker报告三方一致证明。
- schema 9若改写v7/v8生成文件会破坏已发布迁移；生成器必须冻结旧摘要并把新DDL作为独立来源。

## 验证计划

先验证DOCX纯函数：三层优先级、LLM仅文本、所有出现位置provenance和值摘要、普通API无法产生LLM。再验证JobStore：v8→v9及新库、三引擎DDL、私有ref完整性、自动/确认/修改决策、跨租户/模板/策略/TTL、幂等、配额、取消重试、普通成功旁路拒绝、授权消费与Artifact故障回滚、GC固定关系。最后验证真实native子进程和Runtime：授权值不进入公开请求，worker报告篡改/缺失/额外LLM拒绝，模板原件不变，成功新产物的最终报告来源正确。

影响范围稳定后运行相关crate、格式、严格Clippy、SQL99静态与三真实引擎契约、既定核心回归；只有组件/迁移或静态目标输入摘要变化时重跑x64和ARM QEMU建议/原生worker门禁。本步骤不触碰另一团队sandbox，也不重复RustFS/LibreOffice真实验收。MCP、Agent/Skill、配置和离线发布在此基础验证通过后继续实现并单独开门禁。

## 实施与聚焦验证结果

schema 9、标准逻辑DDL及三种物理适配已追加，历史schema 1至8摘要保持不变。JobStore实现私有候选完整校验、自动/确认决策、128KiB有界授权信封、配额/TTL/GC、幂等准入、普通发布旁路拒绝及同事务消费；Runtime只从受信策略对象派生策略/组件身份，并在父进程复核和盖章报告。DOCX引擎新增内部LLM文本帧，公开普通填充接口不获得该来源能力。

聚焦测试已验证5项JobStore授权事务、2项DOCX来源/优先级及1项真实native子进程全链路；后者证明输出为新Artifact、采用值为`provenance=llm`、Prompt/job盖章正确且共通模板CAS字节不变。Runtime全目标43项通过。父工具链静态程序在x64执行74项账本/迁移/私有事务，在ARM QEMU执行72项，其中两架构均实际执行5项最终授权；生产Runner两架构各执行23项。56条同源生产SQL在SQLite、PostgreSQL 16及MariaDB 10.11各执行108项契约；schema 9在三引擎各执行46项DDL/边界/负例契约。

最终核心通过93项Python、格式、严格Clippy、完整workspace Rust及Doc-tests。首轮回归发现schema契约断言仍为旧计数，第二轮发现新增LLM基础帧被误计入行嵌套深度；均保留失败报告，分别同步门禁断言并改为独立`row_depth`计数，20项块填充测试及最终全量回归随后通过。完整结果登记在[b6-final-suggestion-authorization.json](../testing/evidence/b6-final-suggestion-authorization.json)，不会把受信嵌入API冒称为已开放MCP能力。
