# B6：LLM建议与确认

## 持久MCP预览、确认与Agent生成闭环（2026-11-03）

按[ADR-0047](../adr/0047-durable-llm-mcp-workflow.md)先完成设计和编码前自评审，再把管理员策略、私有请求、审计化Runner与ADR-0045最终授权接成持久作业。schema v10新增四向绑定的私有preview请求信封及SQL:1999逻辑DDL/三引擎适配；`lo_fill.preview`显式opt-in、固定不可变模板并执行无Artifact作业，`lo_fill.generate`只允许自动低风险或经确认的最终值。能力按管理员Provider实际配置动态声明，公开资源不泄露endpoint、model或密钥变量名。

实际stdio MCP E2E启动真实`lomcp serve`、SQLite和本机观察型HTTP Provider，并调用发布的Agent示例：唯一一次网络请求后，相同工作流幂等重放零新增调用；低风险自动生成、高风险自动拒绝及人工确认/用户改值均通过；两个输出是独立DOCX，原模板字节和SHA不变；最终授权随Artifact发布原子消费，私有回执已记录，hints未进入公开audit，`opt_in=false`在建Job前拒绝。Agent辅助测试14项及统一Skill官方校验通过，无付费云调用。直接证据见[持久MCP闭环检查点](../testing/evidence/b6-llm-mcp-workflow.json)。

`llm-suggestions-mcp`门禁现为active，F-06、LLM-01至LLM-09、SEC-06、OBS-03和TEST-06在各自行验收范围内转为verified。该结论不包含schema v10双架构离线包、外部HTTPS/付费模型质量、Firecracker/LibreOffice并行或可选MariaDB/PostgreSQL生产后端；这些独立门禁继续阻止项目结项。

## 管理员LLM配置与启动密钥边界（2026-11-03）

按[ADR-0046](../adr/0046-operator-llm-configuration.md)先完成设计和编码前自评审，再扩展严格`[llm]`配置。管理员现在可固定Provider协议/endpoint/model/格式、Prompt版本、风险规则、请求/作业/每日预算及私有审计保留和容量；请求方不能覆盖。TOML只保存密钥环境变量名，纯配置验证不读密钥；启用时Runtime在创建工作区、数据库和worker之前解析密钥并构造Provider，缺失或非法即拒绝启动。关闭状态可安全预配Provider。公开配置白名单不含endpoint、model、Provider或密钥变量名。

新增`llm-operator-config`主动门禁，覆盖签入示例可解析、未知/危险字段和所有边界拒绝、纯Provider校验、启动失败零工作区副作用、合法Provider受信读取及公开视图脱敏。完整HTTP协议测试仍使用本机回环Fake服务，不调用付费云模型。在该检查点，Runtime已预装配Provider但持久路由尚未完成，故能力仍为`llm=false`；该历史状态随后由本页顶部ADR-0047检查点推进。验证记录见[管理员配置检查点](../testing/evidence/b6-operator-llm-configuration.json)。

## 最终建议授权与一次性文档发布（2026-11-03）

按[ADR-0045](../adr/0045-final-suggestion-authorization.md)先完成设计和编码前自评审，再追加schema 9授权表及受信Runtime闭环。JobStore从已校验的私有Prompt、Provider回执、候选评估和当前策略重建建议，客户端不能自行声明LLM来源。自动模式只采用当前可自动放行的精确候选；确认模式把精确采用记为`llm`、人工修改记为`user`。授权与新fill作业及原生输入pin同事务创建，父Runtime复核worker报告，Artifact登记、授权一次性消费与作业成功再在同一发布事务完成；普通成功接口不能旁路。

DOCX引擎增加仅内部可达的文本建议帧，来源优先级固定为显式用户值、operator default、LLM建议、未填。模板始终作为只读输入，新作业只生成新CAS/Artifact。5项JobStore事务、2项DOCX来源测试、43项Runtime目标及1项真实native子进程E2E已通过；E2E验证最终报告的LLM provenance/Prompt/job盖章、幂等提交及共享模板字节不变。父工具链静态程序在x64执行74项账本/迁移/私有事务，在ARM QEMU执行72项，其中两架构均实际执行5项最终授权；生产Runner两架构各执行23项。56条同源生产SQL在SQLite、PostgreSQL 16和MariaDB 10.11各执行108项契约，schema 9三引擎各执行46项结构契约。

全量回归先发现schema契约测试仍断言旧34项，修正为46项后又发现LLM基础值帧被误计为行嵌套层级，导致两个既有两层Rows测试失败；改为独立`row_depth`后20项块填充及最终全量通过。失败报告均保留，未通过放宽深度或删除测试放行。该历史步骤只开放受信Rust嵌入API，当时MCP仍声明`llm=false`；实际MCP/Agent及Skill随后由ADR-0047完成，新离线包及完整数据库后端仍在各自门禁中。没有修改另一团队sandbox，也没有调用付费模型。最终回归及检查点见[最终建议授权证据](../testing/evidence/b6-final-suggestion-authorization.json)。

## 私有建议缓存与并发认领（2026-11-03）

按[ADR-0044](../adr/0044-private-suggestion-cache-claims.md)先设计和编码前自评审，再在schema 8既有表上实现受信Runtime缓存闭环。JobStore自行派生tenant作用域缓存键；同键唯一claim先于额度和网络，绑定job attempt/lease token/owner并随heartbeat同事务续期。等待者有界、可取消且不建立调用。付费成功的私有回执、当前评估、网络引用、缓存索引和claim删除原子提交；失败保留费用且不重发HTTP。命中只复用已校验解码响应，始终重跑当前Policy并写新的cache来源评估，不复用历史采用决定、不收费，也不授权最终文档。

新增5项SQLite事务用例覆盖claim转移/精确释放/续租、跨租户、原子发布回滚、零费用命中和篡改拒绝。生产Runner新增三项真实HTTP并发用例，证明两个相同作业只发送/计费一次、旧评估被破坏后命中仍按当前策略重评、取消等待者零调用/零费用。双架构实际执行结果为组件各34项、Runner各23项、账本x64 69项和ARM QEMU 67项；ARM进程自重执行helper仍只编译。48条同源生产SQL在SQLite/PostgreSQL 16/MariaDB 10.11各执行100项契约。核心最终通过488项Rust、93项Python、格式及严格Clippy；首次回归发现共享SQL断言仍为旧38并保留失败记录，修正为48后通过。

直接证据见[私有缓存检查点](../testing/evidence/b6-private-suggestion-cache.json)。该检查点没有修改sandbox、调用付费云模型、发布新离线应用或开放MCP；其后的最终授权、管理员配置和MCP/Agent闭环见本页更新记录。

## 生产审计Runner接线（2026-11-03）

按[ADR-0043](../adr/0043-audited-production-suggestion-runner.md)先完成设计和编码前自评审，再扩展通用Accounting审计协议。离线内存账户明确保持disabled；生产Runtime Journal固定required，从同一CompletionRequest构造私有Prompt，与费用同事务预留，并且只调用一次`complete_observed`。不可观测Provider在读取账本、预留或付费前拒绝，不能以旧`complete`结果伪造回执。

Runner顺序已固定为网络许可、一次观察、usage结算或unknown、策略评估、私有回执/评估保存，最后才返回候选或进入下一次重试。生产评估数据含固定schema、政策revision/摘要、组件构建摘要和候选；临时序列化缓冲使用Zeroizing，存储信封再绑定tenant/job/batch/回执。取消和超时在unknown后记录`not_sent`或`interrupted`，已经收到的回执即使随后取消也会完成结算和保存。保存失败不退款、不重发HTTP、不返回候选；Provider可重试错误也必须先保存当前attempt。

实现后自评审补正了三个边界：执行身份由`durable-run/v1`提升为v2并纳入审计策略；发送许可后但Provider竞态尚未建立的分支不能误报`interrupted`；策略评估的临时JSON不得以普通Vec遗留。测试专用故障SQL继续隔离在`tests/support`，未扩张生产SQL债务。冻结应用源码修订41bfa6…通过核心474项Rust、93项根Python、格式与严格Clippy，其中3项ignored均为被父测试显式启动/终止的子进程helper。建议组件x64与ARM QEMU各34项、生产Runner各20项实际执行通过；账本输入未变，复核固定程序和日志后复用x64 64项/ARM 62项。没有调用付费云模型，也没有重跑未变的SQL三引擎、OOXML或S3/MCP矩阵。直接证据见[生产审计Runner检查点](../testing/evidence/b6-audited-production-runner.json)。这是MCP闭环完成前的历史Runner检查点。

## 私有回执与评估持久化（2026-11-02）

按[ADR-0042](../adr/0042-durable-private-receipts.md)先设计与自评审，追加schema 8校验表，不改写历史DDL。受信原进程句柄在独立费用结算/unknown之后保存回执及评估，事务将发送前预留转换为实际字节。相同记录幂等、矛盾内容拒绝覆盖；SQL失败不退款、不重新请求模型。读取校验完整回执及绑定作业/批次/回执的评估信封，核对实际BLOB计量，取消后可保留迟到证据但不恢复作业。

发送前预留未来校验/评估两个行位；原有500224字节最坏上界包含全部元数据。v7尚无合法生产回执，迁移不为未知已记录响应补造校验。逻辑及物理schema 7文件加入固定摘要保护，新增单行VALUES语法同时验证列数、标量类型与三引擎执行，不能放宽SQL债务基线。Unicode转义error键的新增负例先失败，修正后保留前后证据。

最终冻结85146f…，核心471项Rust及93项根Python、fmt和严格clippy通过，含11项新私有回执用例、22项迁移与8项新私有类型编译负例。三库逐引擎执行38条共享SQL的87项契约和34项DDL检查。账本/迁移/私有事务x64通过64项、ARM QEMU通过62项，ARM进程重执行仅编译；原生SIGKILL由x64实际验证。两架构Runner各19项全部发现并执行，包括两协议真实HTTP到SQLite的usage先结算、写入故障及同一回执保存重试。未变的账本及Provider/50模板组件核对独立输入、固定程序和日志后复用，组件各34项；没有再次调用付费模型。

首次ARM旧150ms测试预期费用4437但读到0，缺少实际发送阶段快照，原记录保留为第六项时限观察。修正夹具先观察真实HTTP握手，再推进测试时钟150ms；另外的真实SQLite锁用例仍验证发送前超时不发送、费用0。未调大生产时限或降低测试并发。runtime的dev依赖仅启用已有Tokio test-util，Cargo.lock字节及注册包集合不变。此夹具和构建身份改变后重新完成核心、双架构Runner与新固定服务程序回归；修正前结果不冒作最终制品通过。

最终宿主GNU/System开发程序32d97c…完成15套健康MCP流程和RustFS/MinIO各自完整故障链，包含schema 8实际升级与共通模板只读；尚未发布新的musl离线应用。全部证据见[私有回执检查点](../testing/evidence/b6-private-receipts.json)。生产审计Runner、缓存、最终确认、管理员配置与MCP在该时点尚未接通；这些后续项现已由页首检查点闭合，离线发布及完整v1/P1/P2继续跟踪，下文均为历史检查点。

## 私有Prompt与发送前空间许可（2026-11-02）

按[ADR-0041](../adr/0041-durable-private-audit-admission.md)先设计及自评审，新增真实SQLite的审计预留入口、私有Prompt类型及受限读取。token账本/日额度、固定保留期会话、Prompt及未来回执/解码/评估容量在同一事务提交；容量错误完整回滚。最坏64KiB Prompt下新增会话及调用共500224逻辑字节，包含未来引用成本，不用base64。发送前复核真实call请求摘要、私有记录/摘要/保留期及额度；私有作业拒绝旧接口降级，包括先取得旧句柄再启用审计的竞争。取消已发送调用继续保留空间，根锁证明旧owner消失时才释放未来容量，不退款未知费用。

普通工作区统计包含六张私有表的实际及预留字节，普通TTL/金融账本清理保留私有会话，过期读立即拒绝，再按引用顺序清理。新增共享标准SQL包括DELETE，债务基线与schema 7文件不改写。首次MariaDB契约在新旧验收投影的UNION遇到排序规则1271，定位后仅将隔离测试投影统一为已评审utf8mb4_nopad_bin，原大小写/Unicode和所有业务语句保留。首次隐私断言错误要求全部普通事件payload为空，已改为LLM事件无原文且所有事件不含私有canary，保留已有排队元数据合约。

回执/候选评估写入、额度实际结算/转移、缓存/最终确认及Runner/MCP接线继续实现；新入口目前仅受信Rust可调用，未开放LLM服务，也不发布新离线包。完整验证结果冻结输入后登记，下文schema 7结构和旧schema 6为各自历史检查点。

最终冻结043a2d…核心449项Rust（新增9项私有事务用例及4项类型编译负例）/92项根Python通过；三十一条共享SQL在三个真实引擎各81项通过，既有DDL各31项重新核验。父工具链x64执行51项账本/迁移/私有事务及34项组件、18项Runner，ARM QEMU分别49/34/18，进程重执行仍仅x64实际验证。旧锁文件按既有SHA重建核对，仅增加已有zeroize包的job-store依赖边，没有新增注册包；由于编译身份变化，组件/50模板按新输入刷新。固定宿主程序5a0ea1…一次完成15套健康MCP和两种完整S3故障链，没有复用旧二进制覆盖当前存储改动。私有审计HTTP Runner仍未接线，不能把旧模式HTTP测试或当前MCP健康流程冒作已实现完整审计；五项既有时限观察继续open。

直接证据见[私有准入检查点](../testing/evidence/b6-private-audit-admission.json)。后续保存回执/评估时必须重算并核验实际BLOB计量，在同事务转移未来空间至Blob/引用，不能提前释放额度后再写；完整回执读取也须验证相关计量与数据完整性。

## 标准DDL及schema 7前置步骤（2026-11-02）

按[ADR-0040](../adr/0040-portable-private-audit-schema.md)先设计及自评审，增加标准逻辑DDL和可重建的SQLite/PostgreSQL/MariaDB物理输出。SQLite实际开库由冻结schema 6及同一追加DDL建立/迁移至7，旧文件与SQL债务基线不改。真实三引擎各31项DDL契约已通过，包含Prompt/原始回执/解码/评估的完整二进制边界、26类约束负例和独立引用；实际17项Rust迁移定向通过。完整核心、静态目标及schema影响MCP回归在冻结输入后登记。

六张私有表当前没有公开写入口。实际空间预留/回执检查点、并发缓存/策略复核、TTL清理与最终值确认继续实施；LLM MCP能力仍关闭。不能把空表迁移当作这些业务功能完成，也没有发布新离线应用包。下文schema 6为ADR-0039的历史检查点。

新增真实反例分别证明并修正非200/未知HTTP状态仍能关联正文，以及SQLite含NUL的字符长度检查不能限制实际字节的问题；合法中文边界仍可存储。首次ARM并发开库出现未标明阶段的DatabaseBusy，增加每工作区独立、遵守原IoBudget的初始化门闩后该原用例通过；其后原50ms WAL用例又暴露局部截止与调用者截止的错误分类竞态，改为独立5秒锁上限并优先检查原IoBudget，没有延长协议/测试时间。失败程序/日志和源码范围均保留，最初一个辅助快照误用目录后已分离，重建的旧物理DDL经既有SHA验证且明确标注来源。最终冻结b59b90…核心436项Rust/92项Python及严格格式/Clippy通过，双架构与MCP选择回归另行登记实际结果。

最终父工具链x64执行42项账本/迁移及18项Runner，ARM QEMU执行40项账本/迁移及18项Runner；ARM的进程重执行只编译，真实SIGKILL恢复由x64执行。建议组件编译输入未变，核对摘要复用各34项及50模板报告。固定宿主程序a63266…合计通过15套健康MCP及两种完整S3故障链，包含v4受控升级到7；已通过的前缀按同一程序和未改生产夹具复用，未重复Agent及健康流程。两个验收适配问题分别为遗漏CLI默认参数及未识别既有Python→exec崩溃启动器，均在该子会话前拒绝。其后RustFS累计启动预算出现一次外层6秒超时，定向和完整后续流程按原时限通过不构成因果修复；当前共五项历史时限观察继续open。新增原始子进程采集器仅作为项目内复现工具，两项真实字节/取消自测在授权环境通过；首轮受限环境挂起与主动终止单独保留，不计为通过。直接证据见[标准DDL与私有结构检查点](../testing/evidence/b6-private-audit-schema.json)。

## 私有Provider回执前置步骤（2026-11-02）

按[ADR-0039](../adr/0039-private-provider-receipts.md)先设计/自评审，补齐此前被HttpProvider丢弃的原始envelope。新观察接口与旧complete使用同一次HTTP，独立保留原Result和有界私有回执，支持精确字节、完整/截断/中断/明确缺失及请求身份。错误正文和认证资料不保存；语义Prompt来自同一已脱敏请求，私有对象不进入普通格式化/序列化。数据上界与实际复制量将用于schema 7的持久空间预留，不能无依据认定512KiB覆盖全部回执和候选审计。

真实HTTP定向8项已通过，包含双协议、一次请求、错误正文/MIME丢弃、精确大小边界、半途断开、拒绝/无效usage/已知超额和默认旧适配器。首轮编译修正Zeroizing Vec前缀长度表达式的借用冲突；首次HTTP检查在受限环境被禁止监听，本地TCP授权后原参数通过。后续按冻结输入进行核心、50模板、受影响Runner和父工具链双架构/QEMU验证。schema/SQL/数据库及对象存储算法未改，复核同源输入后复用对应旧矩阵。

初轮429项核心及双架构组件33项/Runner18项通过后，补充真实200错误信封反例，确认回显凭据正文可能进入私有回执；修复为识别顶层非null error或type=error后丢弃正文，仍保留有效usage，null error成功响应独立验证。定向9项通过，原失败与修复前源码均保留；按新实际代码刷新影响检查，不复用初轮结果冒作最终通过。父构建脚本1f34ee…→06bab0…漂移仅为其生成UDKP TOML的OCR设置，已保存全diff并用解析结果证明可执行shell/工具链部分相同；本项目不导入那些OCR配置，更新引用后仍拒绝未来漂移。

最终冻结源码2c6cea…通过430项Rust（含6项禁止私有对象Debug/Serialize的编译负例）及84项根Python、格式和严格Clippy。父工具链x64原生和aarch64 QEMU各执行34项组件及18项持久Runner测试，50模板策略报告仍为20类高风险零自动采用。实际程序按SHA保存在项目目录；使用CARGO_INCREMENTAL=0控制构建缓存增长。SQL及三引擎夹具输入一致，复用每引擎57项的既有实际验证；未重新声称当前二进制通过S3或新离线发布。直接证据见[私有回执检查点](../testing/evidence/b6-private-provider-receipts.json)。

该步骤不是持久审计完成：schema 7标准逻辑DDL/物理适配、预留/落盘、版本化缓存、候选/最终值审计、管理员配置与MCP闭环继续实施。当前schema仍为6，llm=false，其他团队sandbox不修改。

## 设计

按[ADR-0008](../adr/0008-llm-review.md)及[ADR-0030](../adr/0030-llm-suggestions-and-durable-confirmation.md)完成开发前设计和自评审。完整范围包括上下文、规则/提示注入、预算、Prompt资产、OpenAI兼容/Anthropic/Fake Provider、持久缓存/计费与值级审计，以及实际MCP preview/generate和人工确认后的确定性fill。

按依赖顺序实施组件、持久编排、MCP闭环，证据分开登记。组件阶段不开放服务能力，不以Fake回放替代真实云模型质量与整套生产交付；持久预算/未知消耗、租约、来源绑定和90天审计完成前preview/generate保持不可用。现有显式填充与公共模板不变。

## 自评审

私有检查点、缓存与候选值审计按[ADR-0035](../adr/0035-private-suggestion-checkpoints.md)先设计和自评审：费用与空间先预留、不可变回执与审计引用分离、缓存命中重验风险、TTL/租户/发布围栏。最终值与来源确认、管理员配置和实际MCP仍属完整B6范围。

Runner接线按[ADR-0034](../adr/0034-journalled-suggestion-runner.md)先完成设计与自评审：单一异步计费接口、受跟踪执行所有权、回执结算区间与网络取消分离，沿用元数据IO和关闭排空机制；本步骤不开放MCP。

先验证严格响应、标签关联、高风险零直通与完整预算；再完成持久计费/未知消耗和审计，最后开放实际MCP。低层适配与Fake回放不代表完整功能可用；错误体/凭据不能进入公开日志。事前风险与验证计划保留在ADR-0030。

## 组件实现与验证

独立`lomcp-suggest`完成不可变DOCX上下文、120→60窗口/优先级/合批、全部发送字段模式脱敏、严格响应Schema、证据绑定/冲突处理、高风险确认、Prompt semver/SHA、完整协议预算，以及OpenAI兼容/Anthropic/Fake Provider。已知usage包括拒绝时结算；未知消耗保留预留；超额回执完整记账并停用自动采用。组件合约见[说明](../contracts/llm-suggestions.md)。

实际回归通过360项Rust、47项根Python及12项Agent辅助测试，包含25项建议组件测试。父项目Rust1.98.1/GCC14.2.0构建两架构静态测试程序，x64实际执行、aarch64由QEMU执行，各25项通过。50份项目自编DOCX和登记Fake响应覆盖20类高风险，自动采用为0；5份assumed占10%，均须确认。这些是策略回归，不是付费模型质量验收。报告绑定编译源码、编译器、目标、profile、flags、Prompt与fixture摘要；该阶段历史证据见[组件检查点](../testing/evidence/b6-llm-components.json)，当前独立组件的输入绑定见后文持久预算检查点。

首轮组合回归在Clippy的collapsible_if处失败，失败记录保留；修正为let-chain后完整回归和两个目标重新通过。新增4个注册依赖完成锁定归档/缓存源码完整性、许可证和声明MSRV核对；不将该检查称为漏洞扫描或新应用SBOM。CI已接入50模板门禁和静态双架构/QEMU检查，远端Actions尚未执行。

## 后续持久编排与MCP

持久预算步骤先按[ADR-0033](../adr/0033-durable-llm-budget.md)完成设计与自评审，再实现schema 6的日/作业/调用账本。先提交预留与发送许可，有效usage完整结算且幂等，unknown保留全额；超额只预览、取消/失租关闭调用和产物双围栏共用事务。发生过网络许可的作业不自动重派，未发送作业仍可安全重派一次。空间与保留行数均有界，短TTL清理不重置当天日额度。

核心390项Rust与52项根Python通过；账本/迁移目标在x64静态执行36项、ARM QEMU执行34项，ARM进程重执行测试只编译，SIGKILL恢复由x64实际验证。原有Provider/50模板组件的输入未改，按独立编译摘要复用既有证据，不做无效重复回归。固定同一宿主开发二进制完成9套本地MCP、RustFS/MinIO各6套业务和两套完整故障链，包含v4旧库受控恢复到v6；12项Agent辅助测试通过，22份持久报告绑定同一SHA。当前验证不冒充musl应用包或LLM MCP闭环，直接证据见[持久预算检查点](../testing/evidence/b6-llm-durable-budget.json)。

首轮Rust检查纠正u64与SQLite有符号整数的显式转换及一处Clippy冗余单元表达式；构造损坏v5库的负例先因外键生效而未进入迁移，修正夹具后证明DDL/版本回滚。ARM首次并发迁移出现BUSY，另以真实读事务复现调用方50ms预算却等待默认5秒的WAL初始化期限缺陷；修复为只对WAL pragma有界等待/检查取消，三项直接回归通过，原ARM并发迁移也通过。未声称那个未标明阶段的BUSY只能由50ms缺陷引起；前后记录均保留。

## Provider Runner持久接线

按ADR-0034完成统一异步Accounting与Runtime Journal，实际Provider调用使用同一SQLite账本，不再叠加进程内计费。受跟踪任务持有执行槽和取消ticket，外层Future被丢弃时继续处理已收到的usage；模型网络取消、租约续租与元数据结算分开。续租/外部取消/shutdown/panic及元数据排空均进入既有运行时机制，模型身份绑定非秘密配置、计划、策略、模板/引擎摘要和限制。MCP及管理员LLM配置/作业分派尚未接通。

自评审增加两个真实HTTP反例：单独输出token超限但总量未超预留、瞬时错误携带非法usage，修复前均失败。修复后完整结算或保留unknown、停止后续调用并持久收紧已有LLM作业为仅预览。全量回归又发现内存信用桶跨逻辑作业复用被永久标记的问题，保留原测试并修复：匿名内存桶的作业限制由RunOutput保存，生产Journal继续按JobId持久收紧。没有删除断言或改用内存代替持久日额度。

最终核心408项Rust/52项Python通过，包含18项新增运行时用例；父工具链x64和ARM QEMU各执行全部18项。共享建议组件各25项、账本/迁移x64 36项和ARM 34项以及50模板质量报告全部按当前输入刷新。固定同一宿主开发二进制通过9套本地MCP、两种S3各6套业务和完整故障链，12项Agent辅助测试及22份持久报告通过；测试程序另按SHA保存不可变副本。直接证据见[Runner接线检查点](../testing/evidence/b6-llm-runner.json)，未借用先前390项账本或363项安装快照作为当前源码验收。

该早期组件检查点之后，版本化租户缓存、受限90天值级审计、来源绑定、显式/default合并及MCP preview/generate已按后续ADR完成。新离线应用包仍未重建；普通显式填充及共通模板只读约束不变。

整体B6需求仅登记部分证据；策略质量、组件双架构、账本和Runner四项独立门禁分别验证，完整LLM生产MCP门禁保留planned。360项Rust/47项Python属于最初组件检查点，390项属于账本步骤；静态mimalloc应用快照的363项Rust/52项Python见[B8检查点](../testing/evidence/b8-musl-mimalloc.json)，不代表开发树schema v6已发布新的离线应用包。
