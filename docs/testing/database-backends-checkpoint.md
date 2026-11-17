# 数据库后端实施检查点

截至2026-11-04。USR-SQL99为partial，ADR-0049/0050/0051及对象存储组合已实施，`database-backends`为active。开发树已经接通三个后端；以下分开保留首轮MCP检查点和后续正确性验收，不能作为完整产品生产发布批准。

| 范围 | 当前证据 |
| --- | --- |
| PostgreSQL 16、MariaDB 10.11完整core-v10及私有DDL | 各30表、29个显式索引、30个外键；实际校验UTF-8、大小写、64位类型及外键拒绝，随机库成功/失败清理 |
| 正式JobStore驱动 | 独立凭据文件、schema初始化、active结构摘要、模板CAS导入、幂等预检查/回放、领取/续租/成功、公共审计、重开、策略/工作区不匹配及结构漂移拒绝 |
| SQLite、PostgreSQL、MariaDB同一官方SDK/MCP工作流 | 每库6个并发提交、幂等、创建/编辑/保存/另存、取消竞争、重启、已保存文件在原作业/Artifact到期后保留 |
| 独立输出核验 | 解析实际DOCX文本，验证精确大数格式化、指定段落修改、未改包部件字节保持、保存/另存ZIP精确相同及共通模板不变 |
| SQL源码门禁 | 60条共享语句；不可变旧债务基线保持原摘要，当前剩余143项/155处；当前逐条固定91项适配/测试/可移植性修正，新增或修改仍失败 |
| 针对性回归 | SQLite作业22、文档生命周期8、发布10项通过；SQL源码/DDL门禁23项、交付门禁35项及严格Clippy通过；此前运行时45项通过 |

首轮真实MCP证据为[`b206940…`](../../test-results/database-backends/b2069407813259e8602f960f264f52308d645bc788cdcbe288023086508e4718.json)，完整物理schema证据为[`cbf2a9…`](../../test-results/database-backends/cbf2a9e4b42b588718004c1b3d0abaa4dcdd6df0c7ef79052408389d6f340ae6.json)。MCP报告绑定同一服务二进制及完整crate源码/SQL/锁文件，执行前后重核摘要；隔离库及0600临时凭据均由脚本持有并清理。原始失败报告保留，后续通过不改写历史失败事实。

本轮修复了两处真实驱动才暴露的问题：`storage_publications.id`同时容纳30字符Artifact ID和64字符CAS摘要，物理DDL必须按表/列使用64字符；所有dedupe `key`引用统一为标准双引号，MariaDB会话启用ANSI_QUOTES。MariaDB二进制排序VARCHAR在协议中被标记为VARBINARY，驱动对该已评审列集合严格按UTF-8解码，实际BLOB仍按二进制处理。参数超出i64或非有限浮点数直接拒绝，SQLSTATE 22数据异常按结构/协议错误处理。

配置与运行边界：外部后端只对专用空数据库建立v10及恢复自身初始化账本，已有SQLite文件跨引擎搬迁尚未提供。当前每个JobStore实例持有一个串行连接；同一已锁Workspace共享一条单活keeper，`max_connections`为2至32且包含keeper，超出物理连接准入立即拒绝，不构成等待式连接池。公网TLS默认为verify-full，明文仅允许显式启用的回环验收。健康检查验证传输和结构摘要，外部后端不宣称SQLite WAL或FULL同步语义。

后续按[ADR-0050](../adr/0050-external-metadata-serialization.md)完成以下专项验收：

| 范围 | 当前专项证据 |
| --- | --- |
| 八个真实独立连接竞争 | [f837c3a…](../../test-results/database-backends/f837c3a5c614df4264923e85e2412785351be3c83553578fda93ac6025341738.json)：全部幂等调用同一作业、恰好一个领取、连续审计序号、全局/租户队列及空间配额、取消/完成、旧租约、CAS、同revision保存及失败发布清理 |
| 独立规范结构与中断恢复 | [df047d3…](../../test-results/database-backends/df047d36941d7491641c6c5942a2acd89674069a1ac8fe8b12e55261e908050e.json)：MariaDB 120个DDL/账本边界、无账本行恢复；PG三个事务DDL回滚边界；未知列/CHECK/视图、Maria引擎/trigger、两个未记账DDL及active自行重签摘要均拒绝 |
| 数据库单活、连接上限与断线围栏 | [1e736b3…](../../test-results/database-backends/1e736b38a0d5b538dfb23a8cb976aae49558a314c7060c9201ac8019a1355af4.json)：实际子进程拒绝第二服务、keeper加业务连接总量受限、终止本测试keeper后旧写入及readiness失败、重开恢复且旧租约失败 |

业务事务先锁store_config父行，再核验keeper连接ID和随机实例proof，随后才能读写业务快照。后继服务恢复也获取同一父行锁，保证已经验证的旧事务先完成；旧owner不自动重连。逐DDL指纹来自独立CLI执行规范DDL的候选采集，经单独审核固定到源码；运行时实际结构不能自行批准。SQL门禁当前固定91项适配语句并核验两份指纹、DDL源与catalog查询摘要，原82项清单保留历史；旧债务现剩143项/155处。当前SQLite生命周期/文档/发布40项、配置11项及Runtime45项回归通过，SQL99负例17项通过。

加入上述实现后，同一新二进制再次通过三后端MCP全流程，并在同次验收重新运行两种外部引擎的竞争、迁移与所有权契约，见[统一报告d4d503c…](../../test-results/database-backends/d4d503cb260c5164c2fe45a0fdbbe94985cc50d94c5de5cf838dd5741ac9377a.json)及[ADR-0050证据索引](evidence/b3-external-metadata-serialization.json)。该报告仍明确保留四项未完成发布范围。

专用MariaDB数据库需使用utf8mb4/utf8mb4_general_ci默认排序及InnoDB默认引擎，与当前规范profile一致；标识列另显式使用utf8mb4_nopad_bin。不要直接复用默认latin1或不同排序的现有数据库，结构验证会拒绝。PG使用UTF8数据库和public schema；连接固定search_path，拒绝额外表/视图/策略/用户trigger等对象。profile不是绕过部署前提的自动迁移器。

曾待关闭的数据库组合范围（现均已执行）：

- 每种数据库与RustFS/MinIO对象发布/恢复故障链已在2026-11-04通过[12例矩阵](evidence/b3-database-s3-matrix.json)；既有SQLite历史v4与全局围栏数量夹具保留原限定范围。
- 含SQLx新依赖的x64/aarch64 musl离线应用安装包、x64断网安装、QEMU三库功能及mimalloc复核均已通过；ARM真机安装由用户手工执行。

传输与期限范围按ADR-0051已有[真实TLS/故障专项](../../test-results/database-backends/6f2423f80fb66f2c0e25876ebe98d7f12ccaa71f6825b519555f9a3d5243634c.json)及[实际MCP EOF专项](../../test-results/database-backends/fc81369b039c0c9de552589c86ff1534c0940709987e903b6a2996732fa8d7b7.json)。两种数据库验证TLS正负例、错误认证、握手/语句时限、启动剩余预算/取消、父行等待及排队连接锁共同截止、重复关闭不延期和实际已提交确认丢失；PG另验证序列化冲突，两种引擎均验证死锁和回滚后连接可用。EOF负例分别约1.004/1.003秒自行退出，返回SHUTDOWN_TIMEOUT，之后重启正常EOF通过。EOF脚本发送两个额外查询；实际保留的在途数量以脱敏诊断为准，不能将发送数量当作已执行数量。

独立TLS容器沿用原引擎镜像ID，使用临时独立CA/证书并finally删除容器和数据卷；原服务未开启TLS的事实保持不变。故障代理只在明确允许的本地明文连接解析COMMIT，TLS验证直接连接实际服务器，错误主机名经透明TLS转发访问同一证书；协议负例拒绝ROLLBACK、缺少ReadyForQuery、仍在事务中或截断/超界帧。MariaDB按typed vendor number修复超时/死锁分类。此传输专项报告当时尚未包含后续对象存储与离线组合，当前完整报告见下文；USR-SQL99仍因旧SQL债务为partial。

同一66f9f9二进制与冻结生产源码的统一回归[报告d25e676…](../../test-results/database-backends/d25e6766e62688a99458ac3e840f35c48d30ef65bb0f03c6b198465e0d813f78.json)通过，包含三后端MCP和每引擎重新执行的竞争、迁移、所有权、TLS及EOF契约。随后仅加强EOF测试夹具，关闭前从实时IO资源确认两个metadata_query确已登记，得到[补充报告30c645c…](../../test-results/database-backends/30c645ccddbb5d38f894fb81598b47ce06ce1f5576c11c3bf05b625b98aa3f9b.json)，生产源码/二进制未变。完整范围与限制见[ADR-0051索引](evidence/b3-external-database-transport.json)。离线构建源码绑定已纳入crate内规范JSON指纹，修改/删除profile会使构建失效；不能沿用新增SQLx和profile之前的旧安装包证据。

LLM组合已有[三引擎报告293b4a5…](../../test-results/database-backends/293b4a5d511941027852a199b5162c8022286d923606a710c4ca064860ad80db.json)：相同私有预览/确认、授权消费、精确10 token计费、重启幂等及独立新缓存作业各通过；每库另有作业额度拒绝、日额度拒绝、已发送HTTP取消与重启未知费用保留、两个独立作业共享一次实际HTTP的四例，共12例。Provider为本地受控服务，未调用付费模型；取消夹具将响应扣到旧进程退出，避免将合法迟到用量结算误判为费用丢失。独立测试库全部清理，模板均保持原字节。范围与限制见[证据索引](evidence/b6-database-llm-workflow.json)。统一数据库脚本已固定重新执行三库健康/重启和12例故障，不能只引用旧报告放行。

此前首轮含SQLx/profile的x64及aarch64应用与安装器完成musl静态编译，ELF无解释器和动态依赖；旧ARM二进制193136仅通过SQLite QEMU功能。此前双架构安装包、x64断网安装与ARM三库QEMU结果见下文。

2026-11-04增量：实际S3加PostgreSQL启动暴露两处整数标志在`CASE WHEN`及恢复`AND`条件中被当作布尔表达式的问题。现在显式比较`=1`，与数据库整数列和SQL:1999共享子集一致；SQL审核清单新增两条固定文本。服务启动诊断仅给出固定的数据库阶段及错误类别，能定位故障且不泄露SQL或凭据。修复后的debug二进制完成PostgreSQL/MariaDB×RustFS/MinIO×直接访问/发布故障/CAS恢复的12例矩阵，早期[矩阵报告2efc83…](../../test-results/database-backends/2efc83ace8fd08d0ac882661589de82ef4079e94b0f6532eff3487593787b2ce.json)保留为检查点，当前报告由[证据索引](evidence/b3-database-s3-matrix.json)指向。每例使用独立库与桶并在结束后清理；直接访问验证三份并行填充及共通模板原字节，故障链验证PUT/DELETE确认丢失、真正SIGKILL、围栏、CAS持久源和迟到对象竞争。三库LLM及12例故障回归也已在完整数据库门禁中再次执行；独立报告[2d133f…](../../test-results/database-backends/2d133fcc48e844b2751533ec33cc8249028490c4c08faf3ba991acff62022b7f.json)保留为详细检查点。

同日此前源码修订`558d2212…`的双架构静态musl应用与安装器完成构建，mimalloc双架构加载统计、相同DOCX功能输出及5轮x64原生比较通过。该受控64文档负载的x64中位耗时由系统分配器的826毫秒降到mimalloc的307毫秒，峰值RSS中位数由14,592KiB升至39,748KiB；只代表该负载。两个许可证闭包校验的自包含安装包生成完成；x64在断网、只读、无编译器的最小Linux容器中完成实际MCP、三文档处理、更新/回滚、异常包拒绝、卸载重装数据保留。ARM64应用在QEMU TCG的最小Linux内分别连接SQLite及临时独立CA的verify-full PostgreSQL/MariaDB，真实MCP与原生worker均通过；ARM真机安装由用户手工执行。摘要与具体限制见[当前离线证据索引](evidence/b8-current-sqlx-offline.json)。此处保留应用快照标识，不宣称Firecracker LibreOffice生产发布。

随后Rust文档客户端为新版sandbox补齐environment/cwd/base64 stdin及扩展能力字段，当前源码修订变为`fe84ea24…`。父工具链再次完成x64/aarch64静态musl应用与安装器构建；新ARM二进制在QEMU真实MCP文档功能通过，新x64二进制的Agent示例两轮通过。七轮mimalloc对比的中位耗时从System 1.529秒降为0.590秒，但峰值RSS为54,852KiB，对照System 21,648KiB，超过预设的`System+32MiB=54,416KiB`上限436KiB。按ADR-0031不追改阈值，分配器门禁失败并阻止本轮新安装包生成；先前包只保留为旧源码快照证据，详见[当前离线证据索引](evidence/b8-current-sqlx-offline.json)。

再后续候选`a615301f…`将mimalloc的`purge_delay=0`在静态musl应用、安装器与比较程序启动工作线程前统一设置，发布门禁核对锁定v2头文件的选项编号。未更改七轮阈值；本轮System中位耗时1.663秒、RSS 22,188KiB，mimalloc为0.717秒、24,292KiB，约2.32倍速度且RSS约1.095倍。双架构新包生成，x64断网最小Linux安装/升级/回滚通过，ARM QEMU功能通过；当前静态x64二进制重新跑完三库、12组S3及离线组合，`full_backend_compatibility=true`、遗漏组合为空。结果分别见[离线证据索引](evidence/b8-current-sqlx-offline.json)和[数据库完整矩阵](evidence/b3-database-full-matrix.json)。首次失败报告被后续单路径重跑覆盖，只保留上述当时读取的指标；新增自动归档机制及回归测试，后续重跑不再覆盖可复核证据。

数据库完整门禁命令为`.venv-agent/bin/python scripts/database_backends_e2e.py --require-complete`，使用项目内锁定Agent SDK。它重新执行全部数据库、对象存储与离线组合后才设置`full_backend_compatibility=true`、清空`pending_release_coverage`；[当前证据索引](evidence/b3-database-full-matrix.json)绑定通过报告、源码、二进制、双架构工作流与临时测试库清理。省略`--require-complete`时仍只报告限定范围，显式保留`full_backend_compatibility=false`和两项未执行组合；不能用它放行发布。早期自动拒绝旧范围的[记录](../../test-results/database-backends/0167b1c101d63a79d4a5eee21f50a38a4ccf3c03fede540061119c72b62387aa.json)保留为历史证据。

同日当前源码修订`7d596946…`修复MCP输入schema的联合类型表示，并在锁定的独立Inspector严格stdio检查中消除全部66条兼容性警告；该证据只覆盖stdio互操作。按父工具链重新构建的x64/aarch64静态musl应用及安装器完成七轮mimalloc门禁，生成新双架构离线包。新x64包通过断网最小Linux安装/升级/回滚；新ARM应用在QEMU的SQLite、RustFS、MinIO及三数据库流程通过。完整后端矩阵先对同源码debug服务通过，再显式指定包内的x64静态二进制重跑，最终[报告4b21c637…](../../test-results/database-backends/4b21c63703bae10f803389d30c689342475de36260cd1ff1019ed1a9acaaf918.json)确认三库、6项元数据契约、双引擎TLS/关闭、3库LLM和12项LLM故障、12项数据库与对象存储组合、x64断网安装及ARM QEMU三库功能，`pending_release_coverage`为空。该矩阵仍不批准Firecracker/LibreOffice或外部DOCX消费者范围，旧SQL债务仍为143项/155处。

复用脚本在`scripts/database_backends_e2e.py`、`scripts/database_schema_contract.py`、`scripts/database_core_schema.py`、`scripts/database_concurrency_e2e.py`、`scripts/database_migration_e2e.py`及`scripts/database_ownership_e2e.py`。统一MCP脚本每次重新执行竞争/迁移/所有权三项专项，不接受仅引用旧报告放行。临时数据仅位于项目`test-runtime/database-backends`的独立高熵目录，不把可复用程序放入/tmp。运行依赖使用项目`.venv-agent`，其MCP SDK由`examples/agent-requirements.txt`锁定。

2026-11-04源码修订`dda2637a…`在应用ELF不变的前提下，为离线安装增加包/二进制schema声明核对和安装目录/state双锁。x64断网验收覆盖不兼容升级、历史回滚、卸载后重装与换前缀复用旧state的拒绝，以及同schema重装后原作业/产物重放；双架构静态包均通过自校验。用当前静态x64服务重新执行完整矩阵，[报告4e6d5189…](../../test-results/database-backends/4e6d5189f285a2ab7c1540cfefd04324ee2c49bc617dace098ba9164f3e47a72.json)通过三数据库、12项S3、12项LLM故障、断网安装及ARM QEMU三数据库，`full_backend_compatibility=true`且遗漏组合为空。[当前数据库索引](evidence/b3-database-full-matrix.json)与[离线制品索引](evidence/b8-current-sqlx-offline.json)绑定报告/构建/包摘要。此结果仍不覆盖实际数据库版本检查、跨schema一致恢复、Firecracker/LibreOffice和外部Word/WPS消费者；SQL:1999遗留仍为143条/155处。

发布矩阵入口现在在启动任何数据库测试前，从当前双架构构建报告选择x64静态交付ELF；显式传入`--server`时，其摘要也必须与当前应用相同。一次未指定`--server`的历史调用误用了`target/debug/lomcp`，在SQLite MCP阶段失败，报告保留但不作为当前包证据。入口修正后须重新执行完整矩阵并绑定本次包摘要。

最终源码修订`5240ba88…`的矩阵使用当前静态ELF，在客户端显式`legacy`握手、75秒SDK读等待（服务默认启动预算60秒）后[报告981722d7…](../../test-results/database-backends/981722d75f536f6b6a9f9fe4052ba3ac9bd84ef696831186e86d65c4d0548f26.json)通过：三数据库MCP、六项元数据契约、两引擎传输/关闭、三库LLM及12项故障、12项数据库×对象存储、最终x64包断网安装和ARM QEMU三库；`pending_release_coverage=[]`。发布门禁在开始前把服务ELF摘要绑定当前构建报告，显式传入旧debug程序的负例被拒。中间[SQLite超时报告0e18…](../../test-results/database-backends/0e18ecbb979860efd55f1deed38d9a51b3525930d017867997593fbc490e5c6c.json)及[MariaDB预算超时报告0f4b…](../../test-results/database-backends/0f4b1d2ba235cea4c5abc05af8c386cdbd1ea05782cdba713fe5d85d257e7333.json)保留；五次脱敏MariaDB单例启动复测通过，但初始化超时的全部根因仍未确认。客户端读等待原30秒短于服务60秒启动预算，现按[ADR-0053](../adr/0053-agent-sdk-legacy-handshake.md)修正；这不改变业务超时或消除完整可靠性门禁。当前[数据库索引](evidence/b3-database-full-matrix.json)与[离线索引](evidence/b8-current-sqlx-offline.json)绑定最终报告及包摘要。

2026-11-05源码修订`1c5954c1…`把DOCX不可变准入与创建/保存写入意图的六条生产SQL移入共享SQL:1999目录；[三引擎契约报告d287b711…](../../test-results/sql99/d287b71121694006061f7df05f41a7581df2d59c94804662e5e212d1309bbbb8.json)验证67条共享语句、各121项案例，遗留债务降至137条/149处。新双架构静态musl包、七轮mimalloc、x64断网安装与真实MCP、ARM QEMU无网及RustFS/MinIO功能均通过；[当前完整矩阵131b21f8…](../../test-results/database-backends/131b21f80bfcfdde84a081b303ea0f396a9392b93a9b06387aafa35863c7bd4f.json)绑定新x64包摘要，三数据库MCP、12项LLM故障、12项数据库×对象存储及ARM QEMU三库全部通过。Agent示例、用户七个模板样本及独立MCP Inspector也用当前ELF复测；具体摘要见[离线证据索引](evidence/b8-current-sqlx-offline.json)。尚需清偿其余SQL债务、跨schema一致备份恢复、Firecracker/LibreOffice并行验收和外部Word/WPS消费者验收，发布门禁保持未通过。

随后源码修订`ca48c318…`仅改变离线安装器的候选程序预检资源边界，x64/aarch64应用ELF与上一检查点相同，双架构安装器和离线包已重新构建。x64断网最小Linux验收新增候选程序挂起、持续输出超过64 KiB的负例，均在激活前拒绝并保持历史与当前版本不变；挂起进程组已清理。[当前离线证据索引](evidence/b8-current-sqlx-offline.json)绑定实际构建、包和验收摘要。[当前完整数据库矩阵f45d724a…](../../test-results/database-backends/f45d724a678ed618eb7cd78721f7dd20e0f88631e04edbc07c43e3dfd3941fbc.json)通过三数据库MCP、12项LLM故障、12项数据库×对象存储、当前x64包断网安装及ARM QEMU三数据库，遗漏组合为空；[数据库索引](evidence/b3-database-full-matrix.json)绑定本次包与报告摘要。跨schema一致恢复和SQL:1999遗留债务仍是独立发布门禁。
