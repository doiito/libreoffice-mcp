# B4：MCP服务与Agent工作流

## 设计（开发前，2026-10-29）

按ADR-0006/0011接入官方Rust MCP SDK，固定依赖和协议版本。保持原8工具，已实现的op接同一runtime/持久job-store，未实现能力结构化拒绝；Resources和Prompts不声明虚假能力。stdout纯协议，普通日志不记录值/模板文本/密钥。

增加Agent调用示例和随仓库版本发布的统一`skills/lomcp`，使用skill-creator规范编写。示例通过真实stdio MCP握手/工具/资源驱动单文档填充、同模板多文档并发、作业幂等/轮询/取消与错误处理；固定编排可离线运行，后续模型驱动入口不改变服务事实源。Skill负责工具路由、分析复用、风险确认、分页及高效并行操作，框架差异由示例接入代码处理。

CI同时验Skill结构和真实Agent客户端工作流；服务Schema变化导致示例失配必须失败。真实LO批量示例只有在LO集成运行时准备后才计验收，不把无LO的降级响应当转换成功。

## 自评审（开发前，2026-10-29）

- 先发现tools/resources和能力，再调用具体op；不可按名称假定后续P1/P2已经可用。
- 模型不是离线E2E前提，但示例必须调用真实MCP，不能模拟tools/call或直接调用引擎函数冒充Agent接入。
- 统一Skill仅提供所需操作指导，不自动授权外发数据或打开LLM，不为普通文件操作触发。
- 一次分析绑定模板sha和版本，可供多个值集复用；各作业幂等键独立，重试轮询复用job_id。
- 并发窗口不能压过服务共享LO池/队列，取消需传播至实际子进程；超时后的未知状态先查询幂等作业。
- Skill标准验证不证明行为正确，另以真实工作流验证工具契约和产物。正式发布仍要求官方conformance和全部原范围。
- MCP入站必须在SDK的通用JSON Value解码前检查重复键、结构预算和serde_json私有数字对象键，避免arbitrary_precision将伪造对象提前当成数字；字面量文本不应误拒绝。该项要在服务端帧边界设计并做实际原始JSON请求攻击测试，不能只依赖客户端或富值类型在后层的校验。

## 开发

统一Skill已创建于`skills/lomcp`，skill-creator标准校验通过；Agent示例`examples/agent_mcp.py`使用官方Python SDK2.3.0、哈希锁定依赖，在隔离Python3.11环境检查了实际API。实现能力/Schema发现、模板版本绑定、同模板分析复用、精确数字、有界批量填充/转换、幂等作业与轮询/取消、错误及结果限额。8项客户端辅助函数测试通过；这些不是实际MCP服务E2E。

7项交付门禁负例验证需求删除、门禁删除、错误verified声明、Skill引用越界、sandbox替换/输入上限缩减和未实施运行门禁阻止发布。结构门禁已加入CI。`scripts/agent_delivery_gate.py --release`在真实Agent-MCP/Firecracker门禁尚未实施时明确失败，不以结构门禁代替运行门禁。

发布预检现进一步要求`PROD-01`存在，并在执行任何运行门禁前拒绝需求矩阵中全部非`verified`条目。负例把所有运行门禁标为`active`，仍因未验收需求失败，且不执行任何验收命令；删除`PROD-01`同样失败关闭。此约束防止仅改变门禁状态就误标完整生产发布，实际需求完成仍须逐条提交证据。

MCP服务端、实际工具/资源/Prompt和客户端完整正向工作流仍待接入。Agent脚本仅在实际服务支持对应合约时成功，不能以本地CLI或直接引擎调用代替MCP。当前追加要求均保留部分/待验状态。

本检查点workspace 91项Rust测试、7项Python交付门禁负例、8项SDK客户端辅助测试通过；fmt/clippy -Dwarnings与release构建通过。标准Skill校验和固定提交actionlint均通过。直接将现有local CLI交给SDK时真实握手失败，证明没有通过绕过协议获得假成功；该负例不代表MCP正向E2E。当前证据见`docs/testing/evidence/b5-config-agent-foundations.json`。

## 测试

## 第二检查点：真实stdio MCP与Agent正向E2E

`lomcp serve --config`使用精确锁定rmcp 3.8.0，连接同一runtime/job-store。保留8个工具名称，当前启用template分析/校验/列表、fill与job操作；未实施LO/LLM/P1/P2返回明确不可用。逐op参数强校验、业务错误与JSONRPC错误分开，输出完整序列化后按256KiB限制；入站原始帧拒绝重复键/预算超限/私有数字对象伪装，字面量不误拒绝。

Resources已提供脱敏配置、模板列表、默认选项tags页、作业状态、授权产物元数据与64KiB分块导出。Prompts保持原名`lomcp_doc_from_template`和`lomcp_batch_fill_review`。目前无资源订阅/更新通知、完整报告分页和MCP工具调用指标/审计，不提前宣称MCP-02/04/05完整验收。支持协议集合上限2025-11-25，更高协议和官方conformance另验。

真实`agent_e2e.py`使用官方Python SDK并启动示例脚本入口：两次服务进程会话、同模板3文档批量、重启/幂等复用、分页、取消/错误、分块下载sha及独立ZIP/XML、只读部件、2024协议降级、重复键/数字对象伪装拒绝、原始JSON精确大数及普通同名字符串正例。全程零模型调用，不导入原生引擎冒充服务。客户端和测试过程统一AnyIO后端；受限运行环境中的子进程等待异常另以实际进程环境验收，不通过放宽产品超时染绿。

`agent-mcp-e2e`门禁已启用，CI构建真实服务后执行；Firecracker/LO门禁仍planned，发布检查继续明确失败。当前所有新增USR要求保留partial，实际LO并行/产物/回收确认、更多生产行为和完整原范围仍待完成。详见[当前合约](../contracts/mcp-native-v1.md)。

最终当前指纹`e0520dc049549f2ccb5c12eccee2cc0e1d5cb28446598c2a622af5d1dd740140`：fmt/clippy、101项Rust、7项交付门禁及8项SDK辅助测试通过；2个ignored条目均是由父测试显式启动并kill的进程助手。workspace release构建及用release二进制的真实Agent E2E通过，Skill标准检查和固定提交actionlint通过。证据为`docs/testing/evidence/b4-native-mcp-agent.json`，不计官方conformance、远端CI或Firecracker/LO验收。

计划：stdio服务进程与Agent客户端进程E2E；8工具Schema、资源/Prompt、非法参数、幂等、分页、取消；Skill结构/本地引用/工具契约一致性；批量工作流及真实LO并行门禁。

## 原生文档操作检查点（2026-10-30）

按用户优先级转向sandbox集成之外的功能，并在[ADR-0017](../adr/0017-native-document-operations.md)先设计、自评审后实施DOCX读取。`lo_document.info/extract_text`接入现有持久队列、可终止worker、幂等与CAS快照；信息有受限属性/统计/故事样本，提取有逻辑段落/表格/注释来源、长Unicode段落分段及固定JSONL产物。资源游标按job/输入/产物/版本绑定，分页不重新解压DOCX；原件始终不变。新增CLI info/extract-text复用同一引擎和不覆盖的原子发布。

job schema v1→v2受控迁移，保留旧作业、别名、幂等、产物与审计，新增document操作及持久媒体类型。4项有数据旧库测试覆盖迁移、外键/未知结构/未来版本失败回滚、政策不符与并发打开；JSONL和DOCX产物不混淆。内部空枚举解码忽略额外字段的问题由负例发现，已改用严格对象解码，MCP与worker边界一致拒绝未知/重复字段。

137项Rust完整回归、21项Python门禁、fmt/clippy -Dwarnings通过；新增真实Agent-MCP E2E验证52条/7页提取、独立内容oracle、7类非法资源/游标、空快照、来源固定和重启续读，既有Agent填充/幂等/取消/原始协议攻击流程也通过。标准Skill与固定actionlint通过，原生读取门禁加入CI。证据见[原生读取检查点](../testing/evidence/b4-native-document-read.json)。

用户追加的创建、内容编辑、保存及另存是独立文件操作要求，已加入USR-DOCX-EDIT和完整MCP门禁，状态仍未完成；不能用读取或模板fill代替。后续还需直接产物引用、完整文件生命周期/内容操作、当前二进制的双架构离线与数据库备份回滚验收，以及原范围剩余要求。当前操作合约见[DOCX操作](../contracts/document-operations.md)。

最终补强注释身份边界：缺失/空值/超长ID明确拒绝，不把截断ID当作完整来源。该局部修改后定向重验10项读取引擎、clippy及两个真实Agent工作流；未变化的其他Rust实现沿用上述137项完整回归，具体源码差异与最终二进制SHA记录在同一证据中。

## 真实模板及书签/无书签编辑检查点（2026-10-30）

用户提供的7份Word模板按原始SHA和来源登记，包含4份业务书签及3份仅光标书签文档，共726个书签。按[ADR-0018](../adr/0018-bookmarks-and-reference-templates.md)先设计及自评审，再实现bookmarks不可变JSONL及分页、同段业务书签或普通段落UTF-8范围的原子单行文本替换。复杂/跨段落目标披露原因并拒绝，零宽书签支持无Run插入；输入SHA、精确原文与原始坐标互斥检查后输出独立DOCX草稿，源文件和未触及部件不变。

书签按ID配对与顺序/名称验证，编辑器位置不当作字段；被保护文档不会把候选标为可编辑，禁用保护声明保持原字节。编辑复用字节补丁/结构守卫和包安全，产物重开并校验，批量失败无半成品；DOCUMENT_CONFLICT、UNSUPPORTED_DOCUMENT和OUTPUT_LIMIT通过worker与持久作业保留为不自动重试的错误。没有变更job schema v2。CLI提供bookmarks和edit，保持原子发布、dry_run与不覆盖。

最终源码完整回归152项Rust、27项Python门禁与样本检查、fmt/clippy -Dwarnings通过；14项新增引擎测试覆盖Unicode/实体/CDATA/多Run、零宽、复杂/跨段落拒绝、无书签、保护、冲突和10000书签容量。新增真实CLI用例检查实际产物、dry_run、源/目标不覆盖和失败清理。最初受限环境的TLS回环监听被拒绝，已通过批准的本地执行环境完整重验，不弱化产品或测试。

最终二进制通过三个真实SDK-Agent流程：既有填充/协议攻击，既有52条/7页读取与重启，以及7份真实模板的info/内容/书签/编辑/下载/独立ZIP/XML验证。新流程包括3类普通范围、4类书签、真正零书签派生文档、6个提交前非法请求、5个无产物且不重试的失败、幂等意图冲突、书签分页与重启。每份只针对已支持的选定目标验证，不能推断该文件全部复杂范围已受支持。

标准Skill校验、8项Agent辅助测试和固定actionlint通过。统一Skill、合约、样本清单、需求/矩阵及CI同步；14项强制门禁保留，word-samples启用，完整DOCX及Firecracker门禁仍planned，发布检查继续阻止提前结项。证据见[书签与真实模板检查点](../testing/evidence/b4-bookmarks-reference-templates.json)；原生成功不计实际Office打开、视觉、sandbox集成或新二进制离线双架构验收。创建/保存/另存、直接产物输入及完整丰富内容编辑继续实施。

## DOCX文件生命周期与共通模板保护检查点（2026-10-30）

按ADR-0019先设计、自评审，再实现原生类型化DOCX构建器、create/save/save_as/open/list及out_/doc_/授权内容摘要输入。创建含段落/Run格式、标题/列表、表格/合并/两层嵌套、默认页眉页脚、属性和纸张设置，生成实际OPC字节；保存/另存验证原始快照并保持实际ZIP字节，发布独立对象后在租约围栏事务提交版本、文件和结果。

schema v3保存不可变客户端意图、输入引用和待写目标。幂等先于可变文件解析/目标版本检查；并发同版本保存仅一方成功，取消/失败不改文件。当前文件不随job/artifact/audit TTL删除，活跃输入固定源，删除outbox中的对象不能复活。v1和合法v2布局严格迁移，保留旧作业/媒体类型/别名/幂等/审计，未知schema和当前结构漂移拒绝。离线源码指纹覆盖SQL定义及迁移，防止schema-only修改复用旧构建。

用户强调共通模板必须保持不变：lo_fill始终生成独立产物，不更新源inbox/别名/CAS或已保存输入revision，save只接受命名文件doc_ID而非模板别名或路径。真实Agent流程验证3份同模板并行填充和2份已保存来源填充、原字节/摘要/版本不变、源保护和独立下载。

最终完整回归168项Rust、31项Python、fmt/clippy -Dwarnings通过，包含5项创建/快照、8项文档引用/生命周期及共7项迁移测试。4个真实MCP流程覆盖新的创建/编辑/保存/另存/open/list/重启TTL、7份真实模板、既有分页读取及原始协议/精确数字流程；原始攻击回归在受限环境的进程等待观察超时后，使用批准的正常宿主进程环境通过，未改产品/测试超时。标准Skill、8项Agent辅助测试及固定actionlint通过。证据见[生命周期检查点](../testing/evidence/b4-document-lifecycle.json)。

16项强制门禁保留，native-document-lifecycle已启用；完整丰富编辑、Firecracker及用户新增RustFS门禁继续planned。RustFS已按ADR-0020评审父项目object_store 0.12.5实现，记录本机RustFS/MinIO容器镜像/端口/运行状态；原预检记录保留为历史证据；随后已接通可配置local/s3权威字节后端并在真实RustFS/MinIO跑通文件生命周期。新增发布预留、删除确认、后端身份与错误码，并同步Agent Skill；故障验收与当前二进制离线双架构仍按门禁逐项完成，不提前声明生产发布完成。


S3接线后，统一Skill新增实际后端发现、STORAGE_UNCERTAIN/INTEGRITY处理与整文件SHA校验；Agent仍只传服务ID，bucket/对象key/凭据由操作者配置。同一最终二进制的185项Rust/31项Python及8套真实MCP流程见[B3存储检查点](../testing/evidence/b3-rustfs-storage.json)，其中4套为RustFS/MinIO健康与故障流程，4套为默认local回归。CI新增两种固定镜像的存储矩阵，工作流语法和启动命令本机检查通过；尚未触发远端CI。完整门禁仍保留未完成范围。


当前schema v5的Agent示例保留安全的终态error_code及job_id，配合Skill区分状态未知重试与已终态失败后的新执行。195项Rust/31项Python、9项辅助测试和8套同二进制MCP流程见[新恢复检查点](../testing/evidence/b3-durable-object-recovery.json)；旧185项记录为v4历史范围。

列表开发阶段出现一次SDK initialize超时，同一开发制品随后复验及最终静态矩阵通过；PID只读检查未建立残留进程证据。该[未定因观察](../../test-results/template-lists/initialization-timeout.json)保留并映射MCP-04/TEST-07，不等同于既有历史EOF原因，也不作为完整协议一致性或可靠性通过证据。

原子内联编辑按[ADR-0028](../adr/0028-rich-inline-document-edit.md)完成开发前设计与自评审，扩展软控制和局部字符格式，保持原坐标、结构及草稿语义；完整结构编辑仍待后续实施。DOC-EDIT-INLINE已完成该条范围验收：16项新增Rust测试与核心318项Rust/45项根Python、11项Agent辅助检查通过；最终静态制品完成18套MCP、七原始模板富格式、双架构包、x64断网安装/同schema回滚及ARM无网/S3 QEMU（含文字渐变转RGB）。实际Agent编辑入口使用128字节原幂等键，另存使用有界派生键并验证重启复用。完整证据见[内联检查点](../testing/evidence/b4-inline-edit.json)。

ARM RustFS上一候选制品首批普通文档一次失败且初版缺逐job码，现保留[原始观察](../../test-results/arm-qemu-inline-fill/initial-observation.json)并增加脱敏诊断。该候选随后通过两后端完整QEMU流程；文本身份守卫后的新最终制品另外通过无网及两后端流程，不把后续通过作为首次失败定因。完整可靠性、协议及生产门禁仍未完成。

文本节点复制边界已补充xml:id负例并先复现后修正；普通不分段替换保留原身份。当前核心包含该守卫及ARM失败诊断分支，指纹为4deebf750e1c1e353d13046e9145c32d87dcca4c2e4f9651fac3a432dd08d6f5，旧317项记录只作为历史。

段落/表格结构编辑按[ADR-0029](../adr/0029-atomic-document-block-edit.md)先设计与自评审推进，edit_blocks提供原坐标插入/替换/删除及独立草稿，保留公共定义/范围分节。引擎、worker意图绑定、CLI、真实MCP和Agent入口已完成本条范围验收；新门禁native-block-edit为active。完整丰富编辑门禁仍为planned。

结构编辑检查点完成335项Rust/46项根Python、12项Agent辅助、21套固定静态MCP及七用户模板额外结构操作，726书签身份/偏移和所有原件保持。双架构包、x64断网安装/同schema回滚及ARM无网/两后端QEMU均通过。首轮既有池测试的槽位/实际闭包握手问题已定因并仅修正测试，同一生产二进制完成新核心与矩阵；失败记录保留。证据见[当前结构编辑](../testing/evidence/b4-block-edit.json)，前述内联阶段保留历史，完整原目标不因此完成。

2026-11-04增量：先用锁定Node 22.19.0和官方MCP Inspector 2.5.0的独立stdio客户端检查当前服务，严格工具schema发现66条联合类型警告；将可空与数值/字符串联合值改为`anyOf`后，同一独立客户端对8个工具严格检查零警告，并通过初始化、3资源、5资源模板、2 Prompt及真实工具调用。该可复用程序、npm锁文件和CI必选门禁已纳入需求追踪；当前x64静态安装包内服务程序也通过，见[stdio互操作证据](../testing/evidence/b4-inspector-stdio.json)。这证明已检查的stdio互操作范围，HTTP官方一致性、通知/订阅与未开放Office能力仍保留各自门禁。

当前Python SDK的默认`auto`会先探测本服务未声明的现代发现方法；在相同静态ELF的SQLite MCP验收中观察到初始化超时，独立Inspector仍通过。按[ADR-0053](../adr/0053-agent-sdk-legacy-handshake.md)，Agent示例及针对本服务的验收客户端显式使用SDK`mode="legacy"`直接初始化；专门的SDK探测测试保留`auto`正向和受控负例。此项修正不将历史初始化超时归因为唯一原因，完整门禁仍须重跑。

最终静态x64程序的真实Agent示例在正常宿主进程环境通过两次stdio会话、三文档及两项原始帧拒绝，锁定Python SDK继续只用实际MCP。受限沙箱内一次重跑在stdout/stderr均EOF后的`process.wait()`触发原15秒时限，保留失败观察；未提高原始帧退出时限。完整三库矩阵在客户端读等待与服务默认60秒启动预算一致后通过，但历史SDK初始化偶发超时仍列为开放可靠性问题。Agent模式/读等待和统一Skill文案由结构门禁及负例测试锁定，当前结果见[离线证据索引](../testing/evidence/b8-current-sqlx-offline.json)。
