# ADR-0047：持久LLM预览、确认与MCP生成闭环

状态：采纳并验证，2026-11-03完成编码前设计、自评审、实施和影响回归。接续ADR-0030/0033/0039/0040/0041/0042/0043/0044/0045/0046，关联F-06、LLM-01至LLM-09、SEC-06、OBS-03、TEST-06及Agent示例/Skill门禁。本决策开放受管理员配置控制的`lo_fill.preview/generate`；不代表当前开发树已经进入双架构离线应用包，也不改变Firecracker/LibreOffice和正式多数据库后端的独立发布门禁。

## 问题与边界

此前Provider、预算、私有Prompt/回执、版本化缓存、最终值来源授权和管理员配置均已有受信Rust接口，但Agent不能通过MCP建立可恢复的建议作业。把同步组件直接包装成工具会丢失租约、取消、幂等、空间配额和重启语义；把hints或原始模型响应写入普通作业正文又会突破私有审计边界；允许客户端提交`source=llm`、策略摘要或Provider参数会绕过最终授权。

预览必须是持久作业，但不生成文档Artifact。生成必须引用成功的同租户预览，重新验证固定模板、当前策略和私有候选，然后沿用ADR-0045的一次性发布授权。共通模板始终只读，每次成功生成独立Artifact。

## 设计

schema v10追加`llm_private_preview_requests`。该表只保存经完整性信封保护的私有语义请求，绑定tenant、preview job、输入SHA、请求摘要和期限；公开Job正文只保存私有摘要与版本化执行上下文，不保存hints。新逻辑DDL作为SQL:1999共享源生成SQLite、PostgreSQL和MariaDB适配，历史v1-v9 DDL不改写；空间统计、容量许可和GC同时计入私有请求。

`lo_fill.preview`要求显式`opt_in=true`、1至500个精确标签、受限hints和标签内优先级。Runtime先固定不可变模板输入，再与私有请求、无产物Fill作业和幂等意图原子入队。worker在认领后从固定输入重建上下文/Plan，调用既有审计化Runner；成功只公开有界建议、风险和自动资格，不登记Artifact。重启、租约续期、取消、预算和缓存继续使用持久Runtime语义。

`lo_fill.generate`只接收模板、preview job、`automatic|confirmed`决策和最终字符串值。自动模式只允许逐字采用当前低风险且`automatic_eligible=true`的候选；确认模式中逐字候选记为`llm`，修改值记为`user`。Runtime从当前管理员配置派生策略和执行身份，不接受客户端Provider、Prompt、预算、provenance或审计标识。最终作业通过既有私有授权和逐位置报告验证后，在Artifact发布事务中一次性消费授权。

公开能力按运行时实际配置动态声明：只有管理员启用且Provider成功装配时，`llm=true`且`lo_fill`含`fill/preview/generate`；禁用时为`llm=false`且只含`fill`。公开配置不泄露endpoint、model、密钥值或密钥变量名。CLI配置覆盖解析只忽略配置指定的那一个Provider密钥环境变量；其他未知`LOMCP_*`仍拒绝，防止用环境变量绕过严格配置。

Agent示例必须先发现能力和工具Schema，显式opt-in并提交精确标签；只自动采用服务明确标记为可自动采用的值，对高风险和不确定值要求确认。preview和generate分别使用完整payload派生的稳定幂等键，普通输出不包含hints或建议值。统一Skill发布相同确认、恢复、密钥传递和模板不可变规则。

## 自评审（编码前）

- 预览若复用普通公开Job正文，hints会进入通用审计、错误和诊断；必须使用容量受控的私有表与不实现Debug/Serialize/Clone的敏感类型。
- 只把私有摘要作为幂等输入不足以证明模板未变；现有document intent和输入pin仍须绑定原模板解析意图及实际内容SHA。
- preview不能登记空Artifact来伪装成功；Job结果必须明确是建议预览，并由generate引用其成功状态。
- generate若信任公开预览结果，客户端可修改风险或来源；公开结果只用于人机展示，持久层必须从私有Prompt、回执、评估和当前策略重建授权。
- 人工修改后的值不能继续标成模型值；确认模式逐标签比较，修改值走普通用户通道，逐字候选才走内部LLM通道。
- Provider密钥环境变量会被通用`LOMCP_*`覆盖解析误判；只能豁免严格配置已命名的单个变量，不能放宽未知环境变量拒绝规则。
- MCP SDK默认环境白名单不一定传递自定义密钥变量；示例只允许按名称显式继承，绝不接受命令行密钥值。
- 并发重放不得再次付费；相同幂等意图返回原preview/generate作业，冲突输入固定拒绝。
- SQL新增表必须同时进入物理迁移、空间配额、GC、三引擎生成DDL和共享语句契约，不能只在SQLite测试中出现。

## 验证计划

JobStore覆盖私有请求落盘/读取、四向绑定、篡改、过期、容量、幂等和公开审计无泄漏；Runtime覆盖admission、重启认领、取消、Runner成功/失败、无Artifact预览及最终授权；MCP覆盖严格Schema、动态能力、稳定错误和结果结构。执行格式、严格Clippy、三个受影响crate完整测试、SQL:1999源码与三个真实数据库的DDL/共享语句契约、Agent示例辅助测试和统一Skill校验。

生产MCP E2E启动实际`lomcp serve`、SQLite工作区和本机回环OpenAI兼容HTTP Provider，验证认证Header、唯一网络调用、私有hints无公开泄漏、低风险自动采用、高风险自动拒绝/人工确认、用户改值来源、幂等重放、一次性授权、模板字节不变和独立产物。回环Provider不计付费云质量验收；50模板离线质量与双架构组件门禁继续独立执行。

## 实施与验证

JobStore已升级到schema v10，新增私有预览信封、portable SQL、迁移、容量统计和GC；Runtime以持久Fill作业执行无产物预览，并通过当前操作员策略建立最终生成授权。MCP Server开放严格`preview/generate` schema和动态能力，稳定映射建议冲突及预算确认错误。Agent示例、请求样本、统一Skill LLM参考和真实MCP脚本已同步。

聚焦Rust测试通过JobStore私有预览4项、Runtime 44项及Server 6项，并通过三个crate完整测试和doctest。官方Python MCP SDK驱动的真实E2E只产生一次本地Provider请求，相同Agent工作流重放不重复付费；自动低风险和确认高风险分别生成不同DOCX，原模板SHA保持不变，两个最终授权均在发布事务中变为consumed，私有回执已记录且hints未出现在公开audit。`opt_in=false`在建Job前失败。Agent辅助测试14项及官方Skill校验通过，没有付费云调用，也没有修改另一团队sandbox。

`llm-suggestions-mcp`由planned转为active。LLM MCP闭环本身验证完成；当前schema v10的x64/aarch64离线应用构建、断网安装/QEMU功能、Firecracker/LibreOffice并行、正式TLS和MariaDB/PostgreSQL可选生产后端仍由各自门禁控制，不能据此宣布整个项目完成。
