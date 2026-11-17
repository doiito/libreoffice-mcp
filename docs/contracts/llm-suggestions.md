# LLM建议组件与服务接入状态

`lomcp-suggest`组件、持久预算、私有审计回执、版本化租户缓存、最终值/来源授权、管理员Provider配置及持久MCP作业均已接通。管理员启用并成功装配Provider时，服务动态声明`llm=true`并开放`lo_fill.preview/generate`；禁用时准确声明`llm=false`且只开放显式`fill`。Agent必须以实际发现的Schema和能力位为准，不能从静态文档推断可用性。设计、自评审和验收见[ADR-0047](../adr/0047-durable-llm-mcp-workflow.md)。

## Runner与运行时接线

`run::preview_accounted`通过单一异步Accounting接口领取/发送/结算，不在同一次执行中叠加内存与持久账目。原`run::preview`和Budget保留用于组件/离线回放。`Runtime::preview_suggestions`是接收已领取Lease、已准备Plan/Policy及额度的受信Rust嵌入入口，不是MCP请求Schema；生产MCP由`submit_suggestion_preview`从管理员快照构造持久作业、Plan/Policy和审计边界，并由`submit_suggestion_generate`建立最终授权。请求不能提交这些受信对象。

## 持久MCP预览与生成

`lo_fill.preview`要求`opt_in=true`、精确且不含通配符的标签白名单、可选受限hints/优先级以及稳定幂等键。admission先解析并固定不可变模板内容，再将私有请求和无产物Fill作业原子保存。schema v10私有信封四向绑定tenant、preview job、输入SHA和请求摘要；公开Job正文、普通audit和错误不含hints。worker认领后从固定源重建DOCX上下文并执行审计化Runner；成功结果只包含有界建议、风险、证据等级和自动资格，不产生Artifact。

`lo_fill.generate`引用成功的同租户preview job及同一模板，提交`automatic|confirmed`决策和最终字符串值。自动模式只允许逐字采用当前`automatic_eligible=true`的低风险候选；确认模式允许用户修改，逐字候选记为`llm`，修改值记为`user`。服务从私有记录和当前策略重建授权，不信任公开preview中的风险或来源；最终报告逐位置验证后，在独立Artifact发布事务中一次性消费授权。源模板从不覆盖，每次成功都生成新DOCX。

preview无文档产物不等于“不持久化”：Job状态、费用账目及受容量/期限控制的私有Prompt、请求和回执必须持久化以支持恢复、审计和防重复付费。相同preview/generate幂等意图返回原作业；不同意图冲突拒绝。Agent流程和错误恢复见[统一Skill参考](../../skills/lomcp/references/llm-suggestions.md)及[可运行示例](../../examples/agent_llm_suggestions.py)。

## 管理员配置与密钥边界

按[ADR-0046](../adr/0046-operator-llm-configuration.md)，`[llm]`固定启用开关、Prompt版本、风险规则、上下文/输出/作业/每日额度、请求期限及私有审计保留和容量；`[llm.provider]`固定协议、endpoint、model、响应格式、token字段、超时及密钥环境变量名。MCP请求不能覆盖这些值。配置默认关闭；关闭时已写入的Provider非秘密字段仍严格验证，但不读取密钥，便于安全预配。

密钥值不得写入TOML，只能由`api_key_env`命名的环境变量提供。`HttpConfig::validate`是配置层和执行层共用的纯校验事实源；启用时Runtime在创建工作区、数据库或worker之前解析一次密钥并构造`HttpProvider`，缺失或非法即拒绝启动。公开配置使用字段白名单，不包含endpoint、model、密钥变量名或Provider对象。示例见[`config/lomcp.example.toml`](../../config/lomcp.example.toml)。能力位还要求完整持久路由存在，不能只由`enabled=true`越过。

## 最终采用授权与DOCX来源

按[ADR-0045](../adr/0045-final-suggestion-authorization.md)，`Runtime::submit_suggested_fill`只接收普通无保存目标的原生fill、源预览JobId、`automatic|confirmed`模式、最终标签值以及受信`Policy`对象。Runtime自行固定当前策略revision/摘要及组件构建摘要，JobStore从私有Prompt、回执、校验和及评估信封重建候选；客户端不能提交`source=llm`、策略身份或授权信封。

自动模式只允许逐字采用当前低风险、无需确认且可自动采用的建议；sticky仅预览预算会拒绝自动采用。确认模式中逐字采用记为`llm`，人工修改记为`user`。授权与新fill作业、输入pin、幂等摘要原子创建，普通成功接口不能发布该作业；父Runtime验证worker报告并盖入Prompt版本/job ID，JobStore再在Artifact发布事务中一次性消费授权。模板输入始终只读，输出始终是新CAS/Artifact。

DOCX内部值优先级为`explicit user > operator default > llm > unfilled`，LLM通道只接受文本。授权要求每个最终出现位置的来源和值摘要完全一致；default/user覆盖、额外LLM来源、缺失标签、模板SHA变化或报告篡改都会在Artifact登记前失败。公开MCP schema和普通worker构造器没有该内部通道；已开放的generate只能通过引用preview建立受信授权，客户端仍不能伪造该通道。

执行绑定租户、输入/引擎摘要、实际计划/Prompt、非秘密Provider配置、策略/编译版本及限制。自定义Provider未提供身份时拒绝持久执行，HttpProvider的身份不包含key内容。并行执行槽沿用server.max_concurrency，由受跟踪任务持有至真正结束；LO并行上限仍由其既有配置控制。

调用方丢弃Future只发出取消信号，运行时继续持有执行、结算已收到的有效usage并关闭调用。元数据通过现有IoExecutor执行，续租与网络同时轮询，服务关闭等待执行/元数据/取消队列排空；panic或排空失败不能计作成功。外层等待上限为执行期限加5秒，达到上限不等于底层IO已结束。输出token上限与完整预留分别核验，非法usage不作为瞬时错误重试，已知费用完整保留；仅预览决定在返回候选前持久收紧。零网络时不伪造计费调用。

Runner接线按[ADR-0034](../adr/0034-journalled-suggestion-runner.md)先设计与自评审，完整验证执行`python3 scripts/verify_suggestion_runner_arch.py`。该门禁只证明运行时/Provider/SQLite流程；实际MCP另由`python3 scripts/llm_suggestions_e2e.py`验证，二者都不能替代云模型质量或当前离线应用包验收。

当前接线与各层影响回归证据见[Runner检查点](../testing/evidence/b6-llm-runner.json)；先前账本检查点只代表其当时修订。纯组件的内存信用余额可跨逻辑作业复用，每轮仅预览保留在RunOutput；生产Journal按真实JobId持久收紧，不能将二者的状态范围混用。

## 持久预算组件

`lomcp-job-store`的schema 6新增日/作业/调用账本，设计和事前评审见[ADR-0033](../adr/0033-durable-llm-budget.md)。`reserve_suggestion_call`先在当前租约下提交预留；`mark_suggestion_sent`消费不可克隆的预留句柄、先提交发送许可，再返回发送句柄。调用方只有拿到该句柄后才能发送。跨UTC日的未发送预留须释放并重新领取。生产路径只从可信服务TOML派生策略，MCP参数不能覆盖。

`settle_suggestion_call`按有效usage完整结算，相同回执幂等、矛盾回执拒绝；未知调用保留全部预留。取消/失租释放未发送预留，将已允许发送且无回执的调用记为unknown。发送许可因新出现的预算围栏而拒绝时，未发送预留在返回拒绝前原子释放。发生过任何发送许可的作业不自动重派，防止响应尚未持久保存时重复付费。原进程晚到usage可登记费用，不能恢复取消的作业；重启后旧句柄拒绝。管理员预算和审计上限由持久MCP路由转换为每作业策略，客户端不能提交替代值。

日/作业额度在首次领取时冻结，超额完整记录且降为仅预览；日超额标记不会被后续退款清除。待结算调用禁止完成，预算仅预览时同时阻止准备发布和最终产物注册。元数据受现有全局/租户空间、独立保留行数及SQLite物理上限约束；当日累计不因短TTL清理作业而重置。账本摘要/计数与schema v7-v10的私有Prompt、回执、评估、最终授权和预览请求共同形成生产审计链。

聚焦验证命令为`cargo test -p lomcp-job-store --locked`；静态x64和ARM QEMU执行`python3 scripts/verify_suggestion_budget_arch.py`。真实SIGKILL/重启在原生x64执行；ARM执行实际SQLite、多线程和迁移测试，进程重执行测试仅编译，避免要求宿主注册binfmt。

组件和预算历史检查点见[持久预算检查点](../testing/evidence/b6-llm-durable-budget.json)；当前MCP闭环见[ADR-0047证据](../testing/evidence/b6-llm-mcp-workflow.json)。`llm-durable-budget`与`llm-suggestions-mcp`均为active，仍与当前离线应用发布门禁分开。

## 组件输入与上下文

`context::from_template`复用安全包读取与标签分析，不改写输入。`Input`要求`opt_in=true`和非空、精确匹配的`tag_whitelist`，当前不接受`*`。上限500个标签；同名标签聚合各出现位置，最多64处，每处最多32个兄弟标签，截断另有标志。窗口按Unicode字符限制到前后各120，合批可缩为60；优先级可由调用方显式传入。

上下文包含部件、**从1开始**的分析段落编号、标题、实际样式名及可证明的直接标题级别/节。这里的编号不是`lo_document.extract_text`的零基编辑坐标。样式关系按包内实际URI解析；无法证明的元数据留空，当前不推导样式继承。普通无格式标签和原生纯文本SDT可参与低风险文本建议；日期等控件、格式化值、行/块作用域保留人工处理。

`Plan::prepare`在序列化前统一脱敏hints及所有上下文字段。手机号、身份证、邮箱及脱敏占位符不能变成建议值；包含敏感模式的标签不会作为Schema字段发出。模式脱敏不保证发现任意自由文本中的全部个人信息，数据外发仍须遵守用户授权。

## Prompt、格式与证据

Prompt资产当前只登记`1.0.0`，注册表同时固定system文件及SHA256；未知版本、`latest`和摘要漂移拒绝。后续增加版本后才能完成多版本回滚验收，不能覆盖历史文件冒充回滚。

模型只可返回白名单内的字符串`values`、字符串`evidence`及`uncertain`标签列表。重复JSON键、富类型、额外字段、尾随文字、markdown、非法XML字符、越权标签、矛盾状态及超过32KiB的内部JSON均拒绝。Provider声明的grade不可信；grade由本地策略计算。

`context_hit`要求证据是**实际发送的脱敏后内容**中的原文片段，且能证明标签或受限名称别名与值的绑定。值在同一段出现不等于绑定成立；多个出现位置的候选冲突降为`uncertain`。风险匹配使用NFKC、小写及去格式控制的副本，保留真正标签和值。内置中文/英文风险规则可扩展、不能移除；高风险始终需要确认。`assumed`默认不能自动采用。

## 协议、预算与取消

支持OpenAI兼容Chat Completions和Anthropic Messages；格式显式选择`json_schema`、`json_object`或`prompt_json`，Anthropic不接受`json_object`。OpenAI默认`max_completion_tokens`，管理员可显式选择兼容旧服务的`max_tokens`；不在失败后自动放宽格式或参数。模型、完整endpoint和密钥环境变量名必须由管理员通过服务TOML提供，无默认付费模型。Agent只有在实际发现动态能力及`preview/generate` Schema后才能调用，不能把“配置文件存在”误解为服务可用。

默认HTTPS，显式本机HTTP例外只接受数字回环IP。禁用重定向、环境代理和隐式请求重试；错误正文和传输异常不进入公开错误。外层envelope最多256KiB，解码后的内容另受32KiB限制。完成原因、角色、拒绝、工具调用、usage和唯一文本输出均验证；HTTP200本身不代表成功。

默认单次上下文预算8192、40标签/批、输出预留2048、作业总预算32768。估算包含两个支持协议中更大的序列化数据、完整动态Schema、系统提示、协议余量及输出预留，是保守字节计数，不是模型精确tokenizer。先按优先级缩短窗口，再分批；装不下的标签保持未填。硬上限为100标签/批、64批、32768单次预算及1000万作业/内存账户token。

每次调用前预留完整预算。有效usage按回执结算，包括拒绝和可解析但无效的完成；已发出但消耗未知的错误、取消、超时保留全额预留。报告的实际usage超过预留时仍记录全部已知消耗，余额饱和为0，不截断账目；结果降为仅预览。内存预算不保证精确费用或跨重启额度。最多重试2次，共享不超过300秒的执行期限；遵守Retry-After，缺失或无效的429等待提示不盲目重试。模型输出/Schema无效、拒绝、截断不重试。

## 验证与后续交付

本机HTTP测试实际收发两种协议，覆盖认证、格式、重定向、响应上限、拒绝、usage、重试和发送后取消。50份自编DOCX和登记响应测试规则与确认策略，包含20类高风险、5种文档结构；不代表真实云模型、HTTPS部署、MCP或真实Office兼容性验收。质量报告绑定编译输入、编译器、目标、profile、flags、fixture及Prompt摘要；ARM通过实际静态测试程序的QEMU执行验证。

持久LLM作业分派和实际MCP/Agent确认闭环已经验证；最新已验安装快照见[mimalloc检查点](../testing/evidence/b8-musl-mimalloc.json)，它仍对应schema v5。开发树schema v10的服务验证不能冒称新离线应用已经构建、断网安装或在ARM QEMU运行。测试命令见[组件说明](../../crates/lomcp-suggest/README.md)。

schema 7私有表、schema 8回执校验表、schema 9最终采用授权表与schema 10私有预览请求分别见[ADR-0040](../adr/0040-portable-private-audit-schema.md)、[ADR-0042](../adr/0042-durable-private-receipts.md)、[ADR-0045](../adr/0045-final-suggestion-authorization.md)及[ADR-0047](../adr/0047-durable-llm-mcp-workflow.md)。标准逻辑DDL生成逐版本物理输出，已发布历史DDL由固定SHA保护，不能重生成来批准修改。SQLite额外限制含NUL文本的实际UTF-8字节数；新库和历史库使用同一追加迁移链。

## 私有Provider回执接口

按ADR-0039，受信Rust调用方可用`Provider::complete_observed`从同一次请求取得原Result及独立PrivateReceipt。HTTP适配器声明`ReceiptSource::HttpJson`；旧自定义Provider和现有Fake默认`Unobserved`，只调用原complete一次并明确缺失，不合成HTTP原文。旧complete仍走同一个HTTP实现，返回类型、usage和错误/重试规则保留。

按[ADR-0041](../adr/0041-durable-private-audit-admission.md)，`reserve_audited_suggestion_call`接收受信`PrivateAuditPolicy`及同一Provider语义Prompt，在金融预留同事务保存Prompt及未来空间，旧预留API不能降级发送。新会话/调用的逻辑字节上界仍为500224，并预留两个未来行位用于校验和评估引用。`private_suggestion_prompt`绑定tenant/job/call及固定审计期限，核验摘要与实际BLOB计量。私有数据不在MCP资源、普通Job.result或通用audit中。

`persist_private_suggestion_receipt`要求原进程的`SentSuggestionCall`；调用方必须先独立执行`settle_suggestion_call`或明确unknown。成功回执需要已知usage、完整原文、解码内容与`PrivateAuditEvaluation`；保存事务将预留原子转换为实际Blob/引用占用，写入失败不回滚费用、不重发网络。相同回执和评估幂等，矛盾内容拒绝覆盖；取消后可记录迟到回执但不恢复作业。`private_suggestion_audit`仅供受信本地读取，校验整个回执及绑定到同一作业/批次/回执的评估信封；TTL到期拒绝读取。只有ADR-0045的独立fill作业授权可以发布采用后的产物，私有预览会话自身仍禁止产物发布。

只接收200且application/json的最多256KiB正文。完整回执保存逐字节envelope；未知长度超限保存有界前缀并标记Truncated；正文中断为Incomplete。非200、错误MIME、声明超限和未收到响应分别明确缺失，不保留错误正文、头、endpoint、认证或SDK错误文本。原文完整与结果成功是两个维度：拒绝、无效usage或超额的完整JSON仍可追溯，有效usage继续由原失败类型传递；任何状态都不是缓存、退款、重发、生成或采用授权。

200包装的非null顶层error或type=error也属于已识别错误信封，正文丢弃并标记ErrorEnvelope；其中有效usage仍保留，不因丢弃原文退款。error:null的正常响应继续保留。这条边界用真实HTTP反例先失败后修复，普通模型拒绝仍是独立的模型回执。

`CompletionRequest::audit_prompt`返回最多64KiB的版本化已脱敏语义Prompt，绑定请求及Prompt版本/摘要；不是完整HTTP请求。PrivatePrompt、PrivateReceipt和ProviderObservation均不提供普通Debug/Serialize/Deserialize/Clone，敏感字节以Zeroizing缓冲持有，通过显式audit访问器读取。取消网络Future不保证产生最终回执，持久层须记录未知/未完成。

按[ADR-0043](../adr/0043-audited-production-suggestion-runner.md)，生产Runtime Journal固定要求`http_json`观察能力，并在任何预留或付费前拒绝`unobserved`适配器。每个attempt使用审计Prompt与费用同事务预留，唯一一次`complete_observed`后先结算usage或unknown，再保存固定结局及版本化策略评估；只有保存成功的完整成功回执能进入`RunOutput`。保存失败保留费用、终止执行且不重发HTTP；重试错误也必须先保存本attempt。取消/超时在Provider竞态建立前保存`not_sent`，进入竞态后保守保存`interrupted`，不把被丢弃的流冒充已送达或有界前缀。

生产Runner、管理员Provider、私有预览请求及最终授权已由持久MCP/Agent检查点连成闭环。能力只在配置启用且完整路由存在时开放；后续DDL/SQL继续受SQL:1999与三数据库门禁约束。

## 私有缓存与并发认领

按[ADR-0044](../adr/0044-private-suggestion-cache-claims.md)，生产执行身份提升为`durable-run/v3`并声明`private-claims/v1`缓存协议。JobStore在tenant作用域内从execution摘要、batch及request摘要派生`private-suggestion-cache/v1`键；键绑定输入/引擎、完整Plan/Prompt、脱敏上下文、标签/hints、Provider/model非秘密身份、策略/组件版本、额度和审计边界。调用方不能提交任意缓存摘要，密钥及原文不进入键、日志或普通结果。

同键在任何额度预留或HTTP之前以唯一claim串行化。等待者只做有界、可取消轮询，不建立调用、不计费；claim与job attempt、lease token、owner及lease期限绑定并随heartbeat同事务续期，取消、失败、恢复或GC精确清理。成功网络回执、当前评估、网络引用、缓存索引和claim删除原子提交；保存失败保留已结算费用且不重发HTTP。缓存损坏、摘要/租户/请求/校验和/有效期不匹配固定失败，不静默退回付费调用。

命中只复用校验后的私有解码响应，每次都由当前`Policy`重新解析、风险分类和证据绑定，并为当前作业写`ref_source='cache'`的新评估；历史`automatic_eligible`或采用决定不可信。命中不创建`llm_call`、费用为零，但仍受当前租约、私有容量、sticky仅预览和最终授权约束。输出只暴露`cache_hits`、`cache_waits`计数。缓存候选可通过ADR-0047的持久MCP路由进入ADR-0045受信授权；开发树路由通过不等于已经进入历史离线应用包。
