# B3：工作区、持久作业和生产执行器

### 私有空间、保留及金融事务（2026-11-02）

按ADR-0041设计/自评审，新增私有Prompt与输出空间的同事务预留及受限读取，普通空间统计覆盖私有表，GC保留会话及关联金融账本并按固定截止清理。普通无私有会话作业避免扫描私有Blob；发送前验证实际call身份，已有私有会话作业禁止旧接口降级。未知已发送成本和空间不因普通取消退款；新进程根锁证明旧owner消失后关闭空间。Schema 7和历史DDL不变，四项旧GC语句移入共享标准目录，债务降为150项/162处。

核心449项Rust/92项Python、真实三库各81项SQL及31项DDL通过；父工具链账本/迁移/私有用例x64 51项、ARM QEMU 49项，各18项Runner及34项组件通过。固定当前二进制通过15套健康MCP和两种完整S3故障链。回执/评估写入、私有缓存和MCP闭环继续实施；五项历史时限观察不因本次通过关闭。

准入与保留的直接证据见[私有准入检查点](../testing/evidence/b6-private-audit-admission.json)；它只登记真实受信Rust接口及对应回归，不将尚未接线的审计HTTP链路计为完成。

### 私有审计标准DDL与追加迁移（2026-11-02）

按ADR-0040先设计/自评审，schema 7从受限SQL:1999逻辑结构生成SQLite STRICT、PostgreSQL及MariaDB物理输出。生成物逐字节重建核对；原154项/166处债务及schema 1至6原件不扩大、不改写。真实三引擎各31项DDL契约及17项Rust迁移定向通过，旧库结构不符在追加前拒绝，外键异常回滚DDL和版本后可修复重试。新库和旧库使用同一追加文件，当前重开仍精确校验结构。业务写入/配额/清理及LLM MCP仍未开放，完整回归证据冻结后补充。

最终迁移套件含新增初始化门闩边界共20项；核心436项Rust/92项Python、父工具链x64 42/ARM QEMU 40项账本迁移及各18项Runner通过。固定当前宿主程序合计15套健康MCP及两种完整S3故障链通过，直接证据见[schema 7检查点](../testing/evidence/b6-private-audit-schema.json)。首次ARM并发锁错误、WAL截止分类反例和后续一次RustFS累计启动外层6秒超时均保留；最后一项原因未证实，连同此前四项观察保持open。当前通过不表示完整后端、私有写入或新离线应用发布完成。

### SDK失败取证与缺失回归补齐（2026-11-02）

按ADR-0038补充设计/自评审，新增仅供验收的`observed_sdk.py`：透明代理官方SDK流，同一消息对象、协商、业务参数和期限不变；只保留固定方法、方向、时间与整数错误码，匿名管道stderr仅保留白名单，不落盘原文。失败时在SDK stdio清理前匹配自己的直接子进程并采集固定proc/SQLite摘要。实际SDK 2.3的envelope union及旧RootModel形态均覆盖，未知方法/超长ID/私有值/异常与取消负例通过。

健康auto协商及受控SQLite写锁负例实际通过；负例仅以legacy initialize和100ms请求窗口验证采集器，捕获实际`-32001`与102ms时仍存活、等待锁的服务。此前两次夹具失败保留源码及结果，分别补齐消息形态和受控探测时序；不把夹具修正说成历史生产超时根因。最终84项根Python通过，CI接入受控真实SDK门禁并保留固定字段产物，远端CI未运行。

同一固定候选的缺失范围已通过：RustFS图片、列表、内联/结构编辑及完整故障链；MinIO六套健康流程和完整故障链。与原始通过部分按源码/二进制绑定合并，共21套健康流程、两种完整故障链。初始失败文件未改写；最后只增加错误码/捕获时间的诊断分支，AST核对流转发与成功路径不变，仅刷新采集器负例和Python，不重复业务流程或Cargo全集。Rust源码/锁/SQL/Prompt指纹及双架构测试输入仍相同，复用415项Rust与x64/ARM QEMU各103项。详见[补充证据](../testing/evidence/b3-sdk-observations.json)。原三次发布/关闭观察与初始图片SDK初始化观察共四项继续open；完整原目标、正式后端、LLM MCP、离线刷新和LO/消费者验收仍未完成。

### 有界IO诊断检查点（2026-11-02）

按[ADR-0038](../adr/0038-bounded-io-activity.md)事先设计、自评审后实现有界IO阶段/排队年龄与stdio内存资源。普通blocking、专用取消及建议owner最多289项，快照区分排队/执行，固定阶段覆盖元数据锁/SQL/提交、本地IO和远端等待；不保留私有目标或内容。实际blocking闭包持有登记直至结束，调用者取消不制造空闲；线程作用域嵌套/panic/复用清理，建议owner不跨await携带线程局部作用域。诊断try_lock失败明确返回不可用，不占普通IO许可，HTTP租户授权须独立设计。

最终415项Rust/74项根Python、384例属性设置、fmt/严格Clippy通过。初次核心的socket负例被受限执行环境拒绝，原日志保留；同一输入授权执行通过，未修改业务代码或断言。父工具链静态x64与ARM QEMU分别执行103项真实作用域、IO、Runner、作业/空间/迁移检查。local/RustFS/MinIO真实MCP分别证明SQLite写锁与32项普通IO满载时仍能读取观测，释放后原请求完成；两S3后端额外观测remote_wait。本地实际SDK示例通过；统一Skill、合约、打包文件清单和普通/离线CI同步，但没有刷新历史离线安装包。

同一固定候选的9套既有本地工作流通过；RustFS健康生命周期/模板块通过后，图片流程在原30秒SDK initialize窗口失败，因此本轮完整故障矩阵没有完成。保留原失败与未执行范围，不通过重跑覆盖；此前三次发布/关闭异常同样继续open。新增失败采集仅在原8秒状态断言失败后额外尝试一次0.4秒内存观测，其脱敏/超时负例通过，本轮尚未在实际旧类超时中取得新快照。无因果证据，不把磁盘压力或构建负载写成超时原因。SQL和schema/锁文件未变，逐件核对三库同源输入后复用57项/引擎结果，不重复无变化的引擎矩阵。详见[本轮证据](../testing/evidence/b3-io-activity.json)；整体目标和可靠性要求未完成。

用户随后要求清理无用生成文件：在构建完成并取得Cargo锁后移除增量和旧离线依赖中间产物，项目约61GiB降至36GiB。最终程序、模板、离线依赖、验收记录均保留，未知可执行文件触发保守停止；[清理复核](../../test-results/maintenance/cleanup-review-20261102.json)不改变原有失败记录。文件删减未改业务输入，不再次全量回归。

### 存储SQL共享化检查点（2026-11-02）

按ADR-0037完成空间统计、发布租约、GC队列和CAS/别名登记共享化，连同前轮共十二条生产SQL。标准CASE、显式NULL比较、派生表相关名与条件INSERT替代对应方言；SQLite单语句/BEGIN IMMEDIATE的串行化、容量预留和共通模板首次绑定语义保留。相对前轮迁出8项/10处内联SQL，当前剩余154项/166处；不可变债务基线没有更新。schema v6、历史DDL和Cargo.lock逐字节不变，正式多数据库驱动与完整后端门禁继续planned。

三种实际引擎各57项同源SQL检查通过，包含成功/故意SQL失败后的隔离测试库清理。新增八连接模板导入与GC竞争验证首次绑定不变和每产物仅排队一次；父工具链静态x64与ARM QEMU各74项存储/迁移检查通过。最终核心410项Rust、67项Python、384例属性设置、fmt及严格Clippy通过；新增超时诊断仅读取固定状态/计数和有界stderr摘要，脱敏/数据库缺失负例通过。工作流通过actionlint，远端CI未执行。

同一固定宿主开发二进制完成13套健康流程与两后端完整故障链。第一次RustFS完整链在原8秒状态等待中失败；诊断后的定向检查又捕获publishing作业及未释放预留，另一计时探针捕获1秒关闭预算等待maintenance/recovering_publications。后续原预算探针及两种完整链通过，**没有建立这三次时限异常的根因或修复证据**，继续作为open可靠性观察记录，不能把后续通过写成已修复。已通过的七套健康流程在仅故障诊断模块变化后按输入差分复用，未重复不相关成功流程；原始失败报告、源码与每次后续结果均独立保留。

初始设计将MySQL临时表重复引用限制套用于MariaDB，经本机10.11实际双引用临时表验证已纠正，保留探针与清理证明。随机独立普通表测试库是验收隔离/结构测试选择，不是MariaDB语法要求。完整证据见[存储SQL检查点](../testing/evidence/b3-sql99-storage.json)。USR-SQL99仍partial，N-02等可靠性要求仍未完成；没有刷新离线应用包、正式多数据库后端或LO/sandbox验收，整体目标保持未完成。

2026-11-02继续实施：按[ADR-0037](../adr/0037-portable-storage-accounting.md)事先设计、自评审后，迁移空间计量、恢复租约、删除队列与CAS/别名登记SQL。重点检查NULL比较、安装中围栏只收正差、当前发布不重复计费、模板首次绑定及事务隔离。引擎测试使用随机隔离命名空间，并验证成功/失败清理；生产schema和既有安全约束保持不变。完整多后端工作继续，不把投影表验收当作服务后端完成。

### SQL:1999可移植性检查点（2026-11-02）

按ADR-0036先设计与自评审后，将真实生产调用中的三项全局/租户计数、调用状态计数、作业/日预算更新共六条SQL迁入共享目录，采用标准CASE、COALESCE和绑定参数。原事务、租约、sticky预算以及schema v6均保留，Cargo.lock未变；当前schema与冻结v6逐字节相同。剩余162项/176处既有SQL/schema作为不可增长迁移债务登记，禁止新增或改写未评审方言；登记前分类器剔除9项非SQL字符串，不增加任何批准SQL。

最终408项Rust、63项根Python、fmt/严格Clippy通过；三种实际引擎SQLite 3.50.2、PostgreSQL 16.14、MariaDB 10.11.18各通过21项同源SQL契约。父工具链Rust 1.98.1/GCC 14.2静态编译的x64与ARM QEMU各通过72项作业、文档引用、对象发布、预算及schema迁移测试，十个程序按SHA保留项目内不可变副本。相同固定宿主开发二进制通过local/RustFS/MinIO各一套实际MCP生命周期，覆盖并行三份新文档、模板原件/版本保留、保存/另存、重启、TTL及GC；两后端测试bucket已回收。证据见[SQL99检查点](../testing/evidence/b3-sql99-portability.json)。

系统需求USR-SQL99、矩阵、ADR、合约和普通/离线CI同步，31项门禁中26项active、5项planned。源码和真实三引擎契约门禁均为active，删除/替换、债务增长、历史DDL删除/改写、提前verified等负例已覆盖；工作流通过actionlint，远端CI未执行。最初沙箱阶段容器调用未完成的失败报告保留，不计SQL兼容性结论。

当前正式元数据后端仍仅SQLite；临时投影表和CLI受控测试值不代表正式MariaDB/PostgreSQL驱动、完整schema迁移/并发恢复/MCP后端实现完成。`database-backends`发布门禁保持planned，USR-SQL99仅partial。完整网络故障链保留旧Runner的明确绑定证据，本轮未重复；新离线应用/安装包、正式TLS、真实LO和其他原范围仍待验收，不改写历史mimalloc应用快照。

2026-10-31追加的计算/续租公平性按[ADR-0032](../adr/0032-computation-heartbeat-fairness.md)先设计和自评审，再抽出生产协调函数。旧分支顺序确定性失败；关闭优先、计算其次、心跳最后的修复通过三项专用测试和363项Rust/52项Python全局回归，当前双架构真实流程见[验收证据](../testing/evidence/b8-musl-mimalloc.json)。原始图片等待及初始化超时保留，不宣称全部历史延迟已定因。

## 设计（开发前，2026-10-29）

2026-11-02补充：按[ADR-0036](../adr/0036-sql99-portability.md)约束新增业务SQL为SQL:1999共享子集，逐步迁出现有SQLite专用语句。先将配额/预算共享语句接入实际SQLite调用，并在本机三个真实数据库执行同源语句；现有DDL保持冻结。源码债务门禁、三引擎语义门禁和完整后端发布门禁分别跟踪，后者在正式适配器及并发/恢复全链路通过前保持planned。

上轮已新增生产约束PROD-01，并完成原生组件51个本地测试；当前证据未包含工作区/作业/MCP。上轮为实质进展，本轮没有待接管的存活任务句柄。按ADR-0005/0009实施B3，不以CLI或假worker替代真实执行。

### 工作区及边界

- 新增`workspace` crate：目录句柄能力API、私有根、单实例锁、租户ID/内容摘要/产物ID强类型、CAS、缓存、临时文件及不可覆盖发布。根由管理员配置，输入仅来自专用inbox或受限字节上传；不允许工具通过路径读取数据库、缓存或其他租户。租户ID来自认证上下文，B3仅提供其强类型和物理隔离，HTTP认证在B8验收。
- 布局：`root/state/jobs.db`；`root/tenants/{tenant}/{inbox,cas,cache,staging,outputs}`。CAS以sha256保存输入，别名清单在SQLite，原文件名仅元数据。读取重新计算摘要，解析和填充使用同份不可变字节。分析缓存键包含引擎源码/锁文件修订、完整选项和模板sha，不能只用0.1版本字符串。
- 使用cap-std/cap-fs-ext限定目录句柄并显式禁止跟随符号链接；目录逐段打开，文件create-new，拒绝特殊文件，限制实际读写大小。Unix目录0700、文件0600，根须属于服务用户；Windows等价ACL和持久性列入对应平台验收，不能将Linux证据泛化。管理员或同UID进程本身拥有磁盘权限，不把其主动篡改私有根当作远程租户隔离；仍对服务入口的symlink/路径竞争做攻击测试。
- 数据库只在管理员所有的私有state目录打开，固定文件名、SQLite NOFOLLOW/PRIVATECACHE/FULLMUTEX、禁URI。WAL+FULL同步、外键、trusted_schema=OFF、busy_timeout、大小上限及版本化迁移。SQLite文件系统应是本机持久卷；不宣称WAL可部署到NFS或多主机共享盘。

### 作业与发布事务

- `job-store` crate：短BEGIN IMMEDIATE事务串行化领取/提交/取消/发布。状态queued→running→succeeded/failed/cancelled→expired，queued可取消。每次领取生成不可复用lease token并递增attempt；heartbeat、进度、失败及成功都匹配tenant/job/token/state，租约过期后旧worker不能复活或发布。
- 默认最多2次尝试（初次+1重试）。重试仅接受明确可重试错误；请求错误不重试。任务超时在持久状态记录，执行器用单调时钟控制实际运行上限。启动持有根单实例锁后可证明旧服务已退出，恢复旧owner作业；运行中仅恢复过期lease，不重派仍有有效心跳的任务。
- 规范JSON、工具/op、租户、输入sha、schema/引擎/政策/Prompt修订共同确定请求摘要。幂等绑定单独存表，24h同key复用原job，同key异payload冲突；过期绑定允许新job，不覆盖旧结果。ULID作业ID可排序。
- 先写私有stage、校验并fsync，再不可覆盖发布文件，最后同事务登记artifact、result和succeeded。取消/lease失效若先胜出，成功事务被拒绝并回收该尝试独有产物。文件先发布但事务未提交的崩溃窗口只留下私有孤立文件，不产生可下载结果；启动/后台清理回收。
- 默认结果24h、产物7d、审计90d分别计时；结果过期立即禁止下载，文件按产物保留期清理。清理使用内部ID和登记状态，不接受任意路径。存储预算/队列背压在事务内预留，不能依赖仅在内存检查。
- 操作记录、尝试、审计与模板别名/分析缓存索引持久化。审计只通过租户上下文读取；最终值/来源保存在受限审计，普通日志不含payload、值、模板文本或密钥。LLM上下文/Prompt/原响应审计在B6扩展，不能提前宣称N-05全部完成。

### 执行器与服务衔接

- 新增`lomcp-runtime`组合workspace/job-store/docx-template。真实native fill/analyze由同一应用二进制的内部worker模式执行，输入为有界版本化stdio帧（选项、值、模板字节），输出为有界结果帧。子进程不接收工作区路径或数据库句柄，不直接登记/发布产物。
- worker使用清理后的环境、独立stdin/stdout、stderr不包含业务值。父进程持有stdin生命线直到任务结束；父进程退出关闭管道，worker监控线程终止自身，避免父进程kill-9后孤儿计算持续占用资源。协议/引擎修订握手不匹配即失败。
- 有界worker数量和I/O预算；超时/取消终止并wait子进程。数据库租约和取消状态是最终裁决，进度只报告真实阶段，不编造页数。默认native fill300s，长操作始终有持久job；sync/auto仅等待快路径上限，超出返回同一个job引用，不重做任务。
- B4 stdio工具、Resources及取消/进度将直接使用该runtime；MCP E2E、LO进程组/沙箱、HTTP租户鉴权仍分别验收。新基础设施必须提供真实进程/文件/SQLite测试，不以sleep假任务证明文档功能。

### 配置及可观测性

TOML+明确env覆盖，未知字段及越界值拒绝；server/workspace/fidelity/llm/lo_bridge保留原方案默认值。未实现的可选模式不能接受后悄悄忽略，返回明确配置错误或能力未实现。配置公开视图白名单输出，不含绝对路径/密钥/原值。生命周期指标使用固定低基数operation/status和实际耗时；MCP/LO/LLM指标在对应能力接入后补齐，不把job调用冒充MCP调用。

## 自评审（开发前，2026-10-29）

2026-11-02补充自评审：标准SQL不能替代隔离、类型、排序和驱动差异验证；不通过删除SQLite安全约束或更新历史schema制造兼容。空集合聚合、64位额度、精确上限与sticky超额必须在三引擎同测。数据库容器中仅使用会话临时表。源码门禁通过不代表后端实现完成，USR-SQL99继续受完整后端发布门禁阻断。

- canonicalize后再按字符串open不能解决TOCTOU，采用受限目录句柄；数据库固定私有位置并加NOFOLLOW，不能把调用方文件路径传给SQLite。
- 文件和SQLite不能做跨资源原子提交，因此先持久文件后事务可见，孤立文件恢复是设计的一部分，不能先标成功再写文件。
- cancel与finish竞争必须由同一SQLite事务序列裁决；artifact ID按尝试唯一，清理旧worker不能删新worker产物。
- spawn_blocking不能停止正在运行的Rust模板计算；采用真实子进程，超时、取消、父进程退出均有终止路径。故障stub仅测试supervisor边界，真实成功路径必须运行原生模板引擎。
- 租约token必须围住所有更新，不能只围住领取；单靠Running状态或PID都可能误认新worker。重启恢复需要根实例锁或租约证据，不能盲目回收活跃任务。
- 幂等和容量预留必须在数据库事务内；提交并发、跨连接领取、取消竞态、已完成结果/绑定TTL分离都需测试。SQLite WAL/FULL不是网络共享存储方案。
- 测试注入时钟验证TTL，不等待24h；进程测试用握手/数据库状态确认活跃后再kill，不把观察超时当进程死亡。
- 缓存必须绑定引擎源码及配置修订；命中缓存也不取消fill的当前输入校验。JSON需保留精确数字及唯一键边界，不能经错误的中间表示降低值Schema。
- Windows权限/目录持久化与真实Office/LO仍有独立证据缺口。本批Linux通过不代表跨平台或完整系统达到生产交付。

## 开发

### 子进程细化设计与自评审（2026-10-29，接线前）

固定worker/v1协议使用24字节头、精确JSON元数据和二进制文档，分别限制16MiB元数据、50MiB输入、512MiB内部产物；不把解压后重写的DOCX强行限制到原上传大小。来源引擎/runtime源码与Cargo.lock参与修订摘要，服务和worker不匹配即拒绝。父进程保留stdin生命线，worker计算期间独立线程监测EOF；父进程退出不留下继续计算的worker。Unix关闭core、限制文件句柄和常规文件写入，Linux限制2GiB地址空间，worker不启动其他进程。

共享执行器在独立owner任务中持有并行许可，调用方future被abort也必须触发取消、kill、wait后才释放。测试成功路径用实际引擎；挂起/损坏worker仅用于故障注入，不能作为文档能力验收。固定数量的持久队列消费者接入该执行器，250ms检查租约/取消，过期提交由SQLite fencing阻止。取消与发布竞争仍按数据库事务结果裁决。

后续MCP接线采用rmcp 3.8.0精确锁定，先仅声明已验证的2024-11-05至2025-11-25协议集合。SDK前的原始帧检查拒绝重复键、深度/节点超限和私有数字对象伪装；结果与列表以256KiB为上限，文档下载使用产物分页资源，不向上下文内嵌大文件。完整Resources通知/Prompts/新协议版本另行验证，不能因SDK支持就声明全部支持。

第一检查点已实施`lomcp-workspace`和`lomcp-job-store`，尚未实施本批runtime/MCP衔接：

- 根及各层目录逐段nofollow打开；租户、sha256、inbox名称、out_ULID、job_ULID均为校验后强类型。Unix目录0700/文件0600，拒绝非服务UID、公开权限、inbox硬链接、符号链接和特殊文件；非阻塞打开避免FIFO阻塞。根实例锁由工作区和租户目录句柄共同持有，不能提前释放。
- CAS重新计算sha并复验去重目标，stage文件fsync后通过不可覆盖硬链接发布，目标目录fsync后删除stage并同步目录。分析缓存仅提供不可覆盖的有界存储接口，版本化失效逻辑待runtime接入。产物receipt绑定租户与根实例，不能拿另一租户或另一根的receipt登记成功。
- SQLite bundled锁定版本；WAL/FULL、外键、trusted_schema关闭、DEFENSIVE及DQS关闭、大小限制和事务迁移。显式StorePolicy持久化，连接配置不一致拒绝打开，后续配置迁移需独立实现。只在拿到写锁后读取时钟检查lease，避免等待锁后用旧时间误接收过期提交。
- 事务内幂等/队列/存储预算；精确JSON词法数字、递归唯一键、对象排序、字节/深度/节点预算。数字不同拼写视为不同请求，避免浮点规范化丢失精度。运行领取、心跳、完成、失败、取消均受token/owner/有效期约束；旧owner启动恢复，最多2次尝试。新的连接不会恢复同实例有效作业。
- 产物先发布后成功事务可见；24h结果、7d文件、90d审计分别计时。下载元数据查询要求同租户且成功未过期；清理通过持久outbox，实际unlink和目录fsync之后才释放登记容量。审计按job分页/编号，Debug不输出JSON内容。作业存储健康检查读取实际连接的持久性参数和quick_check。

平台边界：当前workspace仅启用Unix能力路径，Windows因为尚无等价ACL/目录持久化实现，明确返回UnsupportedPlatform，不能通过静默跳过权限检查进入服务。macOS已纳入CI配置，但本地只有Linux证据。

剩余本批工作：真实native子进程、父进程生命线/timeout/cancel传播、调度器/3s快慢通道、配置TOML/env、分析缓存失效、孤立stage/CAS/产物回收、周期清理、指标/日志及与文档引擎真实联通。现在的store进程崩溃测试不代表这些执行器能力已完成。

## 测试

第一检查点Linux定向测试：workspace 8项、job-store生命周期19项、真实进程崩溃2项，均通过；另有1个ignored测试是由父测试显式启动、等待事务提交握手后kill的子进程助手，不是未执行的验收案例。连续kill-9后最多1次重派、仍有效lease重启立即恢复、同实例多连接不误恢复均有证据。

共享接口/锁文件变化后执行一次`CARGO_HOME=/tmp/lomcp-cargo-home bash scripts/verify.sh core`：fmt/clippy -Dwarnings及workspace 80项测试通过，指纹`6af896b151a046ad700b5d25067d828783a0d065b537650994fd4d79c185b11a`。原引擎384个属性用例仍包含在3组属性测试中。证据记录为`docs/testing/evidence/b3-storage-core.json`。源码未变化的文档回填只做traceability，不反复执行原生门禁。

2026-10-30原生文档读取接线按ADR-0017将schema提升到v2，新增document作业及受限产物媒体类型。精确识别支持的v1表/索引定义、校验政策后事务升级；创建新表/复制/删除旧表/重命名/恢复索引，外键复查后提交并重新启用外键。未知结构、未来版本、损坏外键、政策不符均失败关闭，失败保留原版本和数据。4项有数据旧库及并发迁移检查通过，原有存储生命周期/故障测试保留；详见[原生文档证据](../testing/evidence/b4-native-document-read.json)。该schema升级尚不构成新离线包的备份/回滚验收，旧v1二进制不能直接打开v2库。

测试曾发现cap-std的Linux O_PATH目录句柄不能直接fsync，已改为在目录能力内重开`.`读句柄后fsync，并通过真实磁盘测试。store连接若使用64位无符号SQLite数值不兼容新版本rusqlite，已采用范围检查后的i64转换，禁止溢出或负数转成巨额容量。

同指纹源码的workspace release构建通过，CLI和两个新增rlib的sha256已写入本检查点证据。SQLite C依赖的首次debug/release编译受本机只读系统ccache限制，均按沙箱规则取得对应编译授权后完成；没有绕过审批或改变系统缓存设置。

后续仍按影响范围增加runtime真实模板任务及进程退出/超时/取消/重启测试，再在源码变更后执行相应完整回归。MCP、实际文档worker、外部消费者及远程三平台CI均尚未验证。

## 第二检查点：真实原生执行器与服务接线

已新增`lomcp-runtime`，同一二进制内部worker用有界二进制帧执行实际引擎；元数据中的值使用RawValue保留数字词法并避免JSON字符串二次转义。引擎/runtime源码、构建脚本和锁文件参与版本摘要。执行许可由独立owner任务持有，超时/取消/调用方future丢弃均kill并wait后才释放。生命线EOF与真实父进程SIGKILL覆盖阻塞输出中的实际worker，使用内核管道POLLHUP证明退出，避免/proc在PID命名空间中造成空断言。

固定数量消费者接通持久队列、CAS装载、心跳/阶段、受fencing控制的发布和失败重派。取消与成功竞争仍由SQLite事务决定；提交过程中调用方消失时，未交付的提交receipt会取消新建作业，避免enqueue提交窗口的遗漏。服务退出等待消费者回收后释放根锁。定时维护驱动租约恢复、TTL和产物删除outbox。默认分析按输入/引擎/政策/完整选项匹配复用未过期持久结果；填充仍重读并复验不可变CAS。

新增store轻量status读取及租户内keyset列表，轮询不解析多MiB结果；提供产物ID→作业的授权查询。产物分块读取限制64KiB、目录能力/nofollow/文件类型及大小，整体摘要由客户端拼接后验证；发布、结果有效期和租户授权仍先查store。

真实队列/引擎/ZIP/XML测试覆盖幂等、摘要/产物内容、重启复用、租户不可见、queued/running取消与清理前不解锁。故障fixture仅测试挂起、损坏帧和崩溃，不作为文档成功证据。仍待：孤立stage/CAS/output回收、入口总字节预算、完整指标/故障报告、部署及跨平台权限。不能把本检查点的原生运行证明当LO/Firecracker或全部B3生产门禁完成。

## 依据

2026-10-29查阅：[cap-std](https://docs.rs/cap-std/latest/cap_std/)、[cap-fs-ext](https://docs.rs/cap-fs-ext/latest/cap_fs_ext/)、[rusqlite](https://docs.rs/rusqlite/latest/rusqlite/)、[SQLite连接标志](https://www.sqlite.org/c3ref/open.html)、[WAL范围](https://www.sqlite.org/wal.html)、[FULL同步](https://www.sqlite.org/pragma.html#pragma_synchronous)。最终实现以锁定依赖源码及实际测试为准。


## 版本化文件与远端存储扩展（开发前评审及实施检查点）

按ADR-0019把持久命名文件与临时作业/产物区分：schema v3追加文件、原生意图、活跃输入及写入目标，在提交事务中固定源，在完成租约围栏事务中比较名称/版本并提交文件与结果。当前文件对象不随job/artifact TTL删除，输入进入删除outbox后不允许复活，配额只在真实删除后释放。v1/v2严格布局和有数据迁移、同版本保存竞争、取消、租户、源固定及TTL均单独验证；原件只读与填充独立产物为用户明确约束。

用户随后要求RustFS/S3/MinIO，按ADR-0020参考父udkp-store的object_store 0.12.5集成路线。已接通workspace权威S3字节后端和schema v4持久身份/发布预留，导入先计费、Create不可变发布、完整摘要校验、有界GET/Range、私有凭据、删除确认与取消围栏；真实RustFS及MinIO的MCP生命周期首轮通过。故障/恢复和当前源码双架构离线闭包继续按独立门禁验收，详见[存储合约](../contracts/document-storage.md)。不能把首轮健康路径通过写成完整生产发布。


### RustFS/S3集成检查点（2026-10-30）

已实现真实可配置字节后端；导入先预留空间、模板首次绑定后只读、产物在有效租约内预留后条件创建，S3模式读取/下载使用远端权威对象。schema v4持久绑定endpoint/bucket/region/prefix及部署owner，旧v1/v2/v3有数据升级保留文件和引用；私有凭据文件不进入公开资源、日志或离线包。GET/Range逐块限制，SDK错误体也限制64KiB，关闭重定向、环境代理及自动PUT重试。

取消、失败与GC继续持有空间，直到后端签发删除确认。完成事务报错先回查登记，已经成功的产物保留；未登记的已确认对象先持久标记aborting再删除，完成事务拒绝该状态。确认丢失后重启能区分“原PUT未知”与“已确认PUT的删除未知”，不把任何404一概视为清账证明。

最终核心185项Rust、31项Python通过，fmt/Clippy无警告。相同最终二进制通过RustFS和MinIO各一套真实MCP生命周期及受控代理故障恢复，以及默认local的文件生命周期、七份参考模板、内容分页与Agent/协议回归；独立S3客户端核对实际对象、摘要、长度和条件创建。故障覆盖取消围栏、清理失败、PUT/DELETE确认丢失、延迟落盘、GC失败重试、内容损坏和部署身份/owner异常。测试bucket和CI命令冒烟容器已清理，原业务容器保持运行。正式证据见[存储检查点](../testing/evidence/b3-rustfs-storage.json)。

2026-11-03以当前源码同一二进制重新执行RustFS/MinIO完整健康及故障矩阵，两套后端均通过并清理随机隔离bucket；模板块、图片、列表、内联和结构编辑也分别以实际MCP/S3对象核对。`rustfs-storage`运行时门禁转为active，当前摘要绑定见[新检查点](../testing/evidence/b3-rustfs-minio-current.json)。历史EOF和首次ARM无逐作业诊断观察继续保留为独立调查，不扩大本条通过范围到AWS、客户TLS、Firecracker或真实LibreOffice。

在v4检查点仍不能声明完整生产发布：当时未知PUT在对象始终不可见时保留日志/配额并拒绝启动，尚未提供自动永久围栏回收；本机S3验收使用HTTP，不替代正式TLS/AWS验收；新增依赖及schema v4尚未重建最新双架构离线包。实际父工具链检查因build-release.sh摘要漂移而失败，不能只改锁定摘要绕过评审。RustFS完整发布门禁继续planned，功能CI已增加两种按RepoDigest固定的独立容器检查；远端GitHub Actions尚未执行。沙箱工作按用户优先级保持集成冻结，完整LO和丰富编辑等原范围继续跟踪。


### 未确认写入自动恢复：开发前设计与自评审

按[ADR-0021](../adr/0021-durable-object-recovery.md)实施schema v5，分别使用永久产物围栏和CAS持久临时源恢复。先冻结schema v4，再推进迁移、字节回执、配额及实际MCP故障门禁；不把旧的安全拒绝当作自动恢复通过。开发前审查特别覆盖迟到标记不能删除、当前租约不被回收、共通模板不可覆盖、临时源双份计费和重试预算。


### schema v5恢复检查点（2026-10-30）

已接通永久产物围栏及CAS持久临时源。未知产物即使始终未到达也能由标记封闭，迟到原Create被拒绝；原内容先到则使用完整SHA和ETag条件Update。标记意图先持久化并阻止完成/DELETE，观察到准确标记后才转换空间。数量限制覆盖全局10000/租户1000，重试领取检查保留空间，CAS源和远端双份预算只在清理确认后释放。Workspace锁保护跨连接导入，维护不会因一条删除失败跳过其他恢复。

195项Rust/31项Python、fmt/Clippy以及9项Agent辅助测试通过。同一最终二进制的两种S3后端健康/故障流程与4套默认local回归全部通过；包括SDK直接认证条件Update、原Create与标记竞态、CAS在上传后登记前真实SIGKILL、删除inbox后的源恢复、临时清理失败计费、v4布局恢复及数量边界。精确终止的进程由项目内exec夹具记录PID，并核对exe及config；没有终止业务进程。所有临时bucket已清理，参考模板原件保留。

证据见[持久恢复](../testing/evidence/b3-durable-object-recovery.json)。v4兼容是冻结schema恢复夹具，不称为实际旧二进制进程升级；数量上限使用合成历史元数据，直接SDK条件Update使用明确安装中状态夹具。代理不作为签名兼容证明，签名兼容由直接连接检查支撑。未知写入自动恢复范围已推进，完整发布仍待累计恢复/关闭预算、最新双架构离线制品和目标TLS等门禁；父构建引用漂移未被静默修改。


### 累计IO预算设计与实现（2026-10-30）

按[ADR-0022](../adr/0022-storage-io-budgets.md)先设计、自评审后实施，不修改schema v5。启动身份与恢复、每轮维护恢复/GC分别共用单调截止时间；槽位等待、条件写入与核验也计入同一操作预算。关闭取消全工作区IO并在共同期限内回收任务，完成的JoinHandle及时移除，关闭被取消后仍保留未完成句柄；CLI使用脱敏生命周期错误码，不追加无限blocking线程等待。内存游标分别推进恢复及GC，两类维护交替优先，失效对象不会永远挡住后续工作。

新增测试覆盖16个在途槽位占满、等待超时不发请求、单独取消释放槽位、累计阶段时限、共享导入锁与关闭超时中止。真实MCP故障检查使用独立原始协议peer发送EOF，成功路径不依赖SDK清理/杀进程；真实未确认PUT、迟到落盘、配额/围栏保留及重启均走服务路径。初始化预算需包含实际本地准备耗时；验收采用5秒启动、2秒维护、1秒关闭与10秒S3操作上限，以验证生命周期预算优先。最终冻结结果见[累计预算检查点](../testing/evidence/b3-storage-io-budgets.json)，旧证据不覆盖。首次正式组合回归中EOF非零退出仍待查；后续20次定向EOF和双后端故障链未复现，不将其写成已修复。

同步本地文件系统/SQLite无法被IO取消抢占，超时应失败报告；这不是磁盘故障下硬实时退出证明。完整发布仍保留当前源码的双架构离线制品、目标TLS、LO集成和其余需求。


### 服务生命周期诊断（2026-10-30，进行中）

先按ADR-0023设计、自评审，再将Runtime任务角色/阶段、关闭失败快照和MCP服务生命周期错误接线至CLI固定stderr结构。rmcp外层JoinError和QuitReason::JoinError分别验证，不能忽略内部失败；输入帧错误与转发IO/panic分开，关闭失败保留此前协议错误。诊断不改变数据库权威、关闭时限和配额恢复。测试夹具持续排空stderr，保存有界固定字段，未知文本仅保留摘要；原EOF异常继续跟踪，后续依实际捕获结果推进。


### 生命周期与执行器隔离检查点

ADR-0023已完成固定错误阶段、关闭任务快照及有界脱敏stderr采集，SDK内外层任务失败不会映射成成功。按ADR-0024将执行器输入绑定/分析缓存/计算与发布心跳移出异步线程，Arc共享租约且心跳Skip避免补发积压。208项Rust、35项Python和严格Clippy通过；两后端受控写锁在一秒左右按失败退出，重启同一作业只重试一次并仅保存一份文件；正常EOF仍要求成功。

[本轮证据](../testing/evidence/b3-service-lifecycle.json)明确保留完整故障矩阵未通过、宿主高I/O压力及历史EOF待查。MCP同步查询/取消析构和后台元数据关闭跟踪继续实施，不把执行器隔离当作全部接线完成。schema v5及依赖锁未变化，最新双架构离线发布、TLS和LO集成仍未验收。

### MCP元数据、取消所有权及EOF接线检查点

按ADR-0024第二步设计与事前自评审，完成32项有界blocking登记、64项预留取消义务、独立取消线程及OwnedSubmission回执。查询、文件列表、快路径、内容/产物资源及提交均经过同一受控入口；掉线只解除等待，实际闭包继续占用额度。幂等复用等待没有隐式取消原作业的权利，显式lo_job.cancel仍等事务完成。关闭失败和取消收尾异常保持可观察，重复close不能洗成成功。

新增负例发现SDK默认EOF排空先于Runtime关闭的漏洞，保留失败记录后修正为并行启动、共用时间窗口；协议排空超时单独失败。216项Rust、36项根Python、9项Agent辅助及严格Clippy通过。最终同一二进制通过RustFS/MinIO健康与完整故障链和本地四套MCP回归，锁负例保留两个未返回查询并约一秒失败；解除故障重启同一作业成功且只有一份保存文档。正式证据见[元数据接线](../testing/evidence/b3-metadata-io.json)。

新受控问题已修正，首次历史EOF仍open；此前1648429c二进制的进度断言失败不被改写。schema v5及依赖锁不变，最新双架构离线、TLS、LO及全部原范围尚未交付，发布门禁继续拒绝未实施项。

### 三数据库正式驱动与原生MCP检查点（2026-11-03）

按ADR-0049开发前设计与自评审，开发树已连接SQLite、PostgreSQL及MariaDB，后端配置、秘密保护、schema初始化/active摘要、共享访问层及同一官方SDK/MCP文档生命周期通过分范围验收。每后端6项并发提交、幂等、创建/编辑/保存/另存、取消竞争、重启和原作业到期后文档固定引用保留均核验实际DOCX；外部驱动负例拒绝策略/工作区不匹配和active结构漂移。

实现修复CAS发布身份宽度及MariaDB保留字KEY引用，新增适配SQL按精确清单门禁审核，原SQL债务基线不变。当前范围/输入摘要/实际证据及未完成的竞争、迁移中断、TLS故障、RustFS/LLM组合与双架构离线闭包见[检查点](../testing/database-backends-checkpoint.md)和[证据索引](../testing/evidence/b3-database-backends-checkpoint.json)。USR-SQL99保持partial；完整发布命令新增不可删除的`--require-complete`，剩余范围会实际返回incomplete/非零，`database-backends`继续planned。

### 外部元数据竞争与中断恢复（2026-11-03）

按ADR-0050开发前设计与自评审，实现业务事务首条数据库父行锁、规范逐DDL物理结构指纹及数据库keeper/proof单活。八连接屏障竞争覆盖幂等、精确配额、租约、审计和同revision保存；MariaDB120个DDL/账本恢复边界与PG事务回滚、结构漂移及自行重签拒绝均通过。实际子进程验证独立服务冲突，配置连接总数包含keeper，终止本测试keeper后旧写入与readiness失败，重启恢复且旧租约无法提交。

同一新二进制再次运行三后端MCP，并重新执行两外部引擎上述专项，全部通过；证据绑定见[ADR-0050索引](../testing/evidence/b3-external-metadata-serialization.json)。SQLite40项、配置及Runtime56项、SQL99负例25项和严格Clippy通过。原SQL债务基线保持不变，原82项适配清单归档，当前89项逐条固定。TLS/累计预算及提交确认丢失、RustFS/LLM组合和SQLx双架构离线闭包仍独立跟踪，USR-SQL99和完整发布状态未提前关闭。

### 外部数据库传输、提交确认与期限（2026-11-03）

按ADR-0051设计及自评审，独立同镜像TLS容器完成真实会话加密、错误CA/主机名/认证及禁止明文降级验收，现有数据库服务未改动。修复MariaDB SQLSTATE与vendor number混用；连接初始化共用时限，坏连接失败关闭，驱动析构/回滚有短上界。协议夹具先收到实际COMMIT成功再丢弃确认，独立连接证明确已落库，重启同一幂等键只有一个作业；负例不接受ROLLBACK、截断帧或事务未结束作为成功提交证据。

启动/恢复API的IoBudget进入驱动线程，共同约束连接、SQL和互斥等待；真实父行等待验证取消及剩余期限。owner共享的动态关闭期限由Runtime发布，已在途SQL和排队调用都能到期退出，重复关闭不能延期。两引擎实际死锁及PG序列化冲突核验恰好一个赢家和回滚后会话可用。实际MCP EOF受控写锁负例约一秒自行失败退出，诊断为SHUTDOWN_TIMEOUT，原工作区重启后正常EOF通过。

组件/Runtime58项、SQLite生命周期40项、协议证据负例3项及严格Clippy通过。当前输入摘要及限制见[ADR-0051证据](../testing/evidence/b3-external-database-transport.json)；完整发布仍需外部数据库与RustFS/MinIO、私有LLM/预算及双架构离线组合验收，USR-SQL99保持partial。

### 完整数据库组合及当前双架构应用快照（2026-11-04）

按统一发布门禁重新执行三库MCP、六项外部元数据契约、TLS/关闭故障、三库LLM与12项实际HTTP故障，以及PostgreSQL/MariaDB×RustFS/MinIO的12项直接访问、发布与CAS恢复。真实组合暴露两处整数标志被当作布尔条件的SQL错误，已用显式`=1`修正并加入SQL99静态拒绝规则；启动诊断仅报告固定阶段与类别。当前debug二进制的[完整数据库报告](../testing/evidence/b3-database-full-matrix.json)通过，且同一门禁绑定当前x64/aarch64静态musl构建、mimalloc负载比较、许可证闭包安装包、x64断网安装和ARM QEMU三库MCP功能。`database-backends`现为active。

业务SQL遗留债务仍有143条记录、155次出现，因此USR-SQL99保持partial，SQL99门禁禁止在债务未清时将其标记verified。双架构包为应用快照，Firecracker LibreOffice并行和Word/WPS人工消费者验收仍是完整产品发布门禁；ARM真机安装由用户手工执行。详细范围及证据见[数据库实施检查点](../testing/database-backends-checkpoint.md)和[当前离线证据](../testing/evidence/b8-current-sqlx-offline.json)。
