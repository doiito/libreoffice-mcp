# 数据库SQL与兼容范围

系统需求[USR-SQL99](../requirements/matrix.md)采用ANSI/ISO SQL:1999（SQL-99）。共享业务SQL必须同时属于标准子集及SQLite、MariaDB、PostgreSQL的已验证功能。标准SQL语法并不替代事务、隔离、类型、排序及驱动行为验证。决策与编码前评审见[ADR-0036](../adr/0036-sql99-portability.md)。

开发树的元数据运行时已接通SQLite（默认）、PostgreSQL和MariaDB；外部后端通过严格的`[database]`配置和独立0600凭据文件选择，不接受含凭据的连接URL，也不回退到SQLite。正式驱动及同一三后端原生MCP文档流程已通过完整数据库矩阵，见[实施检查点](../testing/database-backends-checkpoint.md)。六十条生产语句位于`crates/job-store/sql/portable`，包含配额/预算、空间统计、发布租约、GC队列、CAS/模板登记、私有审计预留/读取/回收、缓存/claim、最终采用授权及私有预览信封，Rust使用`include_str!`直接加载。标准CASE替代布尔数值转换与标量max，NULL比较显式展开，条件INSERT代替冲突扩展；`?`/`?N`逻辑参数由词法适配器转换为驱动占位符，所有业务值由驱动绑定。历史CLI组件契约仍只代表共享SQL组件；它们与正式驱动/MCP验收分开记录。

元数据标志列使用整数0/1，三个后端均以整数参数绑定。SQL条件必须显式写成`?N=1`；`CASE WHEN ?N THEN`和`(?N AND …)`会被源码门禁拒绝。这个约束由实际PostgreSQL加RustFS启动故障确认，并在三库真实MCP、四种数据库/对象存储组合中复验。运行时启动错误只输出固定阶段和类别，不暴露SQL、连接串或凭据。

源码门禁`python3 scripts/sql99_gate.py`用保守语法解析器检查共享语句，未知函数/语法、内插值、附加语句和未受控参数均失败。它只实现当前所需子集，不宣称完整SQL:1999认证。既有162项/176处SQL及schema记录在[不可变债务清单](../testing/sql99-legacy.json)，该清单是迁移债务而非可移植性批准；当前DDL禁止删除/改写，已有内联SQL只允许减少，新增SQL应进入共享目录并扩展三引擎契约。迁移或正式适配器需要更新设计和明确评审，不能运行自动“刷新基线”脚本放行新方言。登记前的分类器评审排除了9项`create`/`rollback`等非SQL字符串，没有新增或批准额外SQL。

当前剩余145项/157处原债务内联SQL和历史DDL；不可变债务基线仍为原162项/176处，没有刷新该基线。ADR-0049/0050逐条审阅并固定89项适配/编译器测试/既有SQL可移植性修正，见[独立清单](../testing/database-adapter-sql.json)；原82项清单保留在[历史记录](../testing/history/database-adapter-sql-0049.json)。每条绑定源码路径、精确字面量摘要及出现次数；适配目录不整体豁免，新增或修改SQL仍失败。外部core-v10 DDL必须与确定性生成器逐字节相同且被Rust迁移实际引用。[ADR-0037](../adr/0037-portable-storage-accounting.md)记录空间/恢复/登记迁移的设计、自评审和并发边界，[ADR-0041](../adr/0041-durable-private-audit-admission.md)将私有审计及受引用保护的GC语句纳入共享目录，[ADR-0044](../adr/0044-private-suggestion-cache-claims.md)继续加入缓存索引、缓存引用及租约claim语句，[ADR-0045](../adr/0045-final-suggestion-authorization.md)加入授权准入/读取/消费/GC及容量语句。条件INSERT在SQLite继续受单条写语句及BEGIN IMMEDIATE串行化保护；外部驱动按ADR-0050在业务事务首条查询取得store_config父行锁，八连接实际竞争验证幂等、配额、领取、审计序号、取消/成功、CAS和同revision保存。对象网络与原生计算在该锁之外执行。

schema 7按[ADR-0040](../adr/0040-portable-private-audit-schema.md)建立私有审计结构，schema 8追加回执校验，schema 9按[ADR-0045](../adr/0045-final-suggestion-authorization.md)追加最终采用授权，schema 10按[ADR-0047](../adr/0047-durable-llm-mcp-workflow.md)从`crates/job-store/sql/schema/private_preview_v10.sql`追加私有预览请求信封；各版本标准逻辑DDL生成三种物理输出，Rust迁移直接加载经重建核对的SQLite文件。专用解析器只接受当前明确实现的类型/键/CHECK子集，未知语法失败；生成文件逐字节核验，不按目录豁免方言债务。`python3 scripts/sql99_schema.py`校验，显式`--write`生成适配器。VARCHAR采用各引擎确定排序，MariaDB使用utf8mb4_nopad_bin；有界二进制映射SQLite BLOB、PostgreSQL bytea、MariaDB BLOB/MEDIUMBLOB并保留长度检查。所有私有二进制均为独立列，不因JSON或base64扩张破坏已声明数据上界。新表和结构迁移不代表完整后端已接通。

`python3 scripts/sql99_schema_contract.py`在真实三引擎独立测试库执行实际生成DDL，各53项验证完整二进制往返、大小边界、64位范围、状态/外键/唯一约束、独立引用、128KiB授权决策体及128KiB私有预览请求体；历史jobs/attempts/llm_days只投影必要键，不冒充完整历史schema已跨库运行。拒绝案例必须命中真实约束错误且保留认证成功的会话标记，连接失败不能通过；finally清理和故意SQL失败清理继续核验。源码/结构门禁同时强制保留该实际三引擎命令，CI上传按摘要保留的成功与失败记录。

引擎门禁`python3 scripts/sql99_engine_contract.py`在真实三引擎执行与Rust相同的67条语句，各121项检查覆盖空集合、大小写/Unicode租户、调用状态、64位token/时间戳/空间、精确上限、sticky限制、NULL/token/期限、围栏/CAS源、幂等GC/文档引用及模板绑定，并验证私有容量、Prompt身份/TTL隔离、根owner恢复、缓存发布/来源/引用、claim领取/续租/精确释放、最终授权准入/加载/消费/清理、私有预览准入/加载/租户隔离/TTL清理及旧attempt/token/owner回收。六条DOCX准入生产SQL（不可变意图的插入/读取、输入引用、创建/保存写入意图及读取）已迁入共享目录；三引擎契约检查Unicode名称、NULL字段、租户与输入引用，历史内联债务降至137项/149处。其表是独立测试库中的普通业务列投影，不是正式完整schema；级联/真正发送事务由Rust验证。Prompt和预览请求查询在CLI以派生关系计数验证可见性，不向报告输出原文，实际BLOB读取另有Rust和DDL二进制契约。MariaDB所有投影统一utf8mb4_nopad_bin并启用会话级ANSI/严格模式，避免旧bin与新nopad_bin在UNION中混用的1271错误；不更改数据库全局配置。本机MariaDB 10.11实测支持临时表重复引用；选择独立普通表测试库是验收结构/清理的设计选择，不是MariaDB的该项限制。

默认复用本机`udkp-postgres`和`dqc-mariadb`容器，可通过`--postgres-container`/`--mariadb-container`选择验收容器。支持PostgreSQL 16.x和MariaDB 10.11.x的已评审版本系列。凭据仅在容器内从已有环境或私有密码文件读取，不进入宿主命令行/日志/报告。验收账号需要创建/删除测试库权限；程序生成严格限定的高熵随机名称，先证明不存在，再建立并在finally删除、核验不存在，不触碰已有业务表。每种引擎还验证实际SQL故意失败后的清理；认证/传输失败不能冒充该故障成功。SQLite使用内存库。缺少引擎或执行失败不跳过。报告在项目`test-results/sql99`，按内容摘要保留每次结果，`result.json`仅是最近一次索引，正式证据引用按内容摘要保留的文件。

| 门禁 | 验证范围 | 发布意义 |
| --- | --- | --- |
| `sql99-source` | 共享SQL子集与不可增长方言债务 | 不能证明引擎运行正确 |
| `sql99-engine-contract` | 三个真实引擎的同源生产语句语义 | 组件结果，不能证明完整后端 |
| `sql99-schema-contract` | 标准逻辑DDL生成物、三引擎实际边界与约束 | 私有schema组件，不是完整历史schema或正式驱动 |
| `database-backends` | 正式配置/驱动、schema迁移、并发租约、幂等、取消重启、租户/配额、文档引用、对象发布与MCP全链路 | 三后端完整矩阵及双架构离线功能已通过，门禁为active；旧SQL债务仍阻止USR-SQL99标为verified，Firecracker/LO和外部DOCX消费者门禁仍阻止完整产品发布 |

数据库专用连接、物理DDL/索引、分页、事务锁与元数据验证须隔离在适配器内，保留当前SQLite WAL/FULL、STRICT、外键和严格迁移检查。SQLite标准差异参见[官方STRICT说明](https://www.sqlite.org/stricttables.html)，MariaDB的ANSI模式范围参见[官方SQL_MODE说明](https://mariadb.com/docs/server/server-management/variables-and-modes/sql_mode)。启用ANSI模式不会自动证明整个应用符合SQL-99。

正式后端的实现边界、秘密/TLS、迁移锁、事务算法、分阶段重构和最终同一MCP验收清单见[ADR-0049](../adr/0049-production-database-backends.md)。当前三后端完整矩阵见[验收检查点](../testing/database-backends-checkpoint.md)；x64离线安装和ARM QEMU功能已通过，ARM实机安装由用户执行。旧SQL债务为143项/155处，继续按不可增长门禁收敛。

外部后端当前限定PostgreSQL 16.x及MariaDB 10.11.x。初始化和恢复按[ADR-0050](../adr/0050-external-metadata-serialization.md)校验独立的逐DDL规范指纹：MariaDB只接受已记录边界或恰好一个已提交但未记账的DDL；多一步、未知列/约束/视图/trigger/引擎和自行重签的active摘要均拒绝。PG事务回滚及两种引擎的active漂移分别验收。生产指纹由源码门禁固定；采集脚本只写候选报告，不能自动批准新指纹。

同一个已锁Workspace的JobStore句柄共享数据库keeper，持有数据库单活锁和随机实例proof锁。`max_connections`为2至32，包含一条keeper及其余业务连接；达到上限立即拒绝新句柄。每个JobStore自身串行使用一条连接，当前不是等待式连接池，也不支持独立服务实例共享一个元数据库。keeper断线后所有旧句柄永久失败关闭；应关闭旧服务、确认退出，再重开Workspace恢复。不可通过对同一失效句柄自动重连恢复写入。数据库重启/网络恢复不等于应用就绪，必须重新通过健康和schema核验。

按[ADR-0051](../adr/0051-external-database-transport-faults.md)，连接时限覆盖握手及会话初始化，超时/网络/协议/解码错误关闭物理连接；COMMIT报错也关闭，绝不自动重放事务。MariaDB错误按类型化vendor number和SQLSTATE分别分类，避免把1969语句超时或1213死锁当成一般不可用。驱动优雅关闭最多500毫秒，未完成则丢弃socket。约束/死锁/序列化冲突的事务必须回滚，真实双连接测试核验只有一个赢家且回滚后的会话仍可使用。

明确传入IoBudget的外部启动、发布恢复和删除API共用剩余单调期限，预算随命令进入驱动线程，连接互斥等待与网络等待均计时；取消检查粒度不超过10毫秒。嵌套预算取共同约束，不能延长期限。Runtime关闭向owner的keeper和全部业务连接发布同一截止时间，截止前保留真实取消/收尾机会，到期后在途SQL和排队连接锁失败关闭，重复close只能缩短期限。事务析构另有最多500毫秒的回滚清理窗口，不获得新的业务执行预算。

真实TLS验收使用同镜像ID的独立临时数据库、独立CA和短期服务器证书；验证会话确实加密、错误CA/主机名、错误认证及禁止明文降级。提交确认丢失代理先完整观察数据库COMMIT成功，再丢弃客户端确认，独立连接证明作业已存在，重启相同幂等键只回放一个作业。实际MCP EOF负例在持有本测试父行锁时约一秒自行非零退出并保留SHUTDOWN_TIMEOUT；解除锁后原工作区能正常重启与EOF。脚本分别为`scripts/database_transport_e2e.py`及`scripts/database_shutdown_e2e.py`，不修改原数据库服务或生产证书。
