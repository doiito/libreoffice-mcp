# B8：离线安装发布与双架构部署

本页保留各源码检查点的独立制品记录，当前schema v10应用与安装证据见文末及[当前离线索引](../testing/evidence/b8-current-sqlx-offline.json)。历史v5/v6证据不能用于当前数据库版本；B6建议能力现已接入MCP，但完整生产发布仍由Firecracker/LibreOffice、外部DOCX消费者和跨schema恢复等门禁控制。

## 设计

按ADR-0014完成父doc-graph工具链核对、双架构构建、离线制品清单/许可证/摘要、私有配置与数据布局、安装/启动/探针、升级/回滚/卸载和断网验收。完整服务仍包含指定Firecracker/LO角色与Agent/Skill交付，不把基础二进制包替代完整应用。

## 自评审

每架构必须有真实ELF和依赖闭包证据；目标系统在没有构建工具、包仓库和互联网的条件下可以安装启动并完成业务。版本切换不能覆盖数据和配置。验证程序、工具链来源、资源和sandbox运行时都随制品锁定。父目录有其他工作，仅读取参考，不修改父工程发布脚本。ARM按用户随后明确选择，以编译和QEMU功能验证作为自动验收，真机由用户手动安装；不额外设置ARM实机自动发布门槛。

### mimalloc追加设计与自评审（开发前）

按[ADR-0031](../adr/0031-musl-mimalloc.md)将musl服务/worker与安装器接入静态mimalloc，补充实际分配器探针及相同DOCX负载的System/MiMalloc比较。编译依赖、打包证据、许可证、双架构功能与门禁同步更新；只登记实测结果，ARM QEMU不证明实机性能。B6持久预算/审计仍待接入，不因本项构建变更提前开放LLM能力。

## 开发

### 编译器与分析缓存绑定细化（接线前自评审）

双架构/双工具链构建暴露一个版本绑定缺口：只有源码与Cargo.lock不能区分Rust版本、目标架构或编译选项。需把真实rustc -vV、TARGET、PROFILE、target features、encoded Rust flags及workspace Cargo.toml加入引擎修订摘要。这样升级编译器/架构后分析缓存不会被错误复用，worker握手与Agent版本绑定仍来自同一实际构建。构建脚本仅输出摘要，不能将环境内容或路径写到普通日志。该变更按runtime/Agent影响范围验证，再生成两架构制品。

已实现父工具链版本/来源检查、两架构真实静态应用与安装器构建、自包含 `.run` 打包、逐文件 SHA256/模式清单、Rust/Agent 依赖与许可证材料、配置/数据分离、独占安装锁、原子版本切换、启动预检、回滚及保留数据的卸载/重装。包内统一 Skill 与 Agent 示例包含对应架构的全部锁定 CPython 3.11 wheels；服务及安装器不依赖 Python。包记录 production_release=false，完整 Firecracker/LO 闭包与原需求未全部验收前保持应用快照状态。

安装器不解释 tar、脚本 payload 或请求路径：仅接受有界清单中的普通文件。路径/重复项/权限/大小/摘要错误在写入前拒绝；私有目录逐段 nofollow 打开。版本文件写入及目录 fsync 完成、校验并通过候选程序预检后才切换 current。历史先于指针持久化，断电时旧/新指针均可恢复；独立单元测试覆盖两种中断位置。安装器不覆盖管理员配置，不自动修改系统信任或其他服务。

新增维护者触发的双架构 CI，复用预置父工具链和离线缓存，产出两安装包与证据；普通 CI 对锁定 sandbox overlay 独立执行 Go race/vet 及 guest Rust 检查。没有远程仓库运行记录时，仅记录已完成的本地同源验证。

## 测试

实际完成两架构构建及 ELF64/静态依赖检查；ARM 在无网络、无宿主共享目录的真实 ARM Linux QEMU 下执行正式 SDK 握手、三文档并发、幂等重放、分块/整件摘要及独立 XML 检查。按用户要求，ARM 自动门禁只包含编译和 QEMU 功能，实机安装由用户手动执行，不追加 ARM 实机或 QEMU 安装阻塞条件。

x64 在只含 BusyBox/加载器、非 root、只读根文件系统且断网的原生容器中完成真实离线安装、四次 MCP 会话、三文档及保真/摘要、包升级/回滚、失败候选不切换、配置不覆盖、卸载重装后幂等作业/产物保留。五种损坏/截断/路径逃逸/架构错误/重复项包全部在写入前拒绝。升级验收是同一应用二进制的包元数据修订，不代表未来数据库迁移通过。ARM 安装文件另经目标指令集 QEMU user 完整性检查，此项不替代全系统功能门禁。

完整 Firecracker/LO 并行 E2E、运行时离线闭包与其他原需求仍待完成，发布门禁继续失败关闭。具体构建、包及测试摘要见 `docs/testing/evidence/b8-offline-application.json`；使用与手工验收步骤见 `deploy/offline/INSTALL.zh-CN.md`。

## 当前schema v5/S3应用快照更新

按ADR-0014补充设计与事前自评审，保存并重新评审父工具链参考快照；构建后父脚本又更新时，预检实际拒绝，审查完整差分确认仅UDKP启动器PDF线程默认值变化。更新已评审来源锁后重建报告，两架构应用/安装器SHA均不变。其他团队的目录及服务保持不变，未来来源漂移仍拒绝。

当前schema v5永久围栏、CAS源恢复、MCP元数据/取消跟踪及EOF修正已用Rust1.98.1/GCC14.2.0重新构建为x86_64/aarch64完全静态ELF，包内有S3配置、当前MCP/存储/文档操作合约、197项Rust依赖许可证和28项锁定Agent依赖。离线文档只保留包内可解析链接，开发证据引用明确标注为源码参考。安装布局state_format与数据库schema分开说明，删除了“无数据库迁移”的旧说明。

216项Rust、41项根Python、fmt/严格Clippy及工作流actionlint通过。新静态x64二进制通过RustFS/MinIO健康与完整故障链、本地文件生命周期/七模板/内容分页/Agent四套流程；断网非root最小容器完成安装、四次MCP、同schema包升级/回滚、失败候选、卸载重装数据保留及五种恶意包拒绝。ARM真实Linux QEMU默认无网络用例和独立受限guestfwd的RustFS/MinIO用例均执行三文档、幂等/摘要、创建/编辑/保存/另存、内容/书签资源及原件保留；没有ARM真机自动前置条件。

最终包只追加操作文档同步和已审查工具链provenance，逐文件字节/模式及安装器等价证明绑定到已完成的完整业务验收，再执行两架构包自校验；不重复未改变的S3/ARM业务矩阵。来源漂移触发的新构建报告不能直接沿用旧source_revision，记录同时保留更新前后报告与相同ELF摘要。

当前证据见[本轮B8](../testing/evidence/b8-offline-schema-v5.json)，旧B8只代表当时源码。新增aarch64-s3-qemu为独立必选门禁，普通CI含连接器背压/半关闭和包内文档检查，自托管双架构任务执行三种QEMU流程并保存结果。远端GitHub Actions未执行，不写作远端CI通过。

当前仍是应用快照，production_release=false。跨schema完整备份恢复/回滚、目标TLS、历史首次EOF因果、完整Firecracker/LO离线闭包及其他原需求未完成；不把同schema包修订回滚扩大成跨schema恢复通过。

显式each/if后的当前应用快照已刷新，源码修订1c6674fa5f9c12f4bcc2f014395c8f2ce27e6249a79855afeeab3a9494aab667。x64新包完成断网非root只读容器安装/更新/回滚/保留数据及MCP；ARM仅编译、包自校验与真实ARM Linux QEMU功能（含无网和受限RustFS/MinIO），真机安装仍由用户手动执行。实际包为[当前清单](../../test-results/offline-release-blocks/packages.json)，[摘要](../../test-results/offline-release-blocks/SHA256SUMS)，[校验](../../test-results/offline-release-blocks/integrity.json)。注册Rust依赖分别197/196，另各有8个工作区组件与28个Agent wheel；此前摘要中“197项”的口径不应混作两架构总组件数。直接证据见[块及制品检查点](../testing/evidence/b7-template-blocks.json)；旧B8包保留为历史，完整Firecracker/LO及跨schema恢复门禁不变。

图片后的当前应用快照再次按同一父工具链刷新，新增codec仅启用PNG/JPEG；x64/ARM注册Rust闭包分别209/208项，各另有8个工作区组件及28个Agent wheel。新包为[图片制品清单](../../test-results/offline-release-images/packages.json)、[摘要](../../test-results/offline-release-images/SHA256SUMS)、[逐件完整性](../../test-results/offline-release-images/payload-integrity.json)，包含当前图片合约、记录示例与统一Skill。x64实际断网安装及同schema更新/回滚、ARM无网与受限S3 QEMU均用新制品完成；图片像素、故事关系、媒体去重和原件保留进入ARM功能断言。直接证据见[图片与制品检查点](../testing/evidence/b7-native-images.json)。上段块包保留为历史，完整Firecracker/LO与跨schema恢复范围不变。

列表后的最新快照继续保持相同Cargo依赖闭包，新增列表合约、记录示例及Skill参考已逐件核对。x64新包完成断网安装/更新/同schema回滚和MCP；ARM无网/受限RustFS/MinIO QEMU新增正文、页眉页脚、编号/样式不变及源版本保留断言。最新[制品清单](../../test-results/offline-release-lists/packages.json)、[摘要](../../test-results/offline-release-lists/SHA256SUMS)及[负载校验](../../test-results/offline-release-lists/payload-integrity.json)绑定[列表检查点](../testing/evidence/b7-template-lists.json)，此前包保留历史。完整生产与跨schema门禁继续保留。

内联编辑后的最新应用快照按同一工具链构建，包含软控制/局部格式、直接文字填充覆盖、文本唯一身份复制守卫和实际Agent编辑程序。最新[制品清单](../../test-results/offline-release-inline-final/packages.json)、[摘要](../../test-results/offline-release-inline-final/SHA256SUMS)和[完整性](../../test-results/offline-release-inline-final/payload-integrity.json)绑定[内联检查点](../testing/evidence/b4-inline-edit.json)。x64断网安装/同schema更新回滚、ARM无网和受限两后端功能通过；ARM真机用户手工执行。上一ARM候选首次普通批次失败保留未定因，随后同候选复测通过；当前新最终制品独立验证三种QEMU流程，不覆盖初始记录。此前未修正文字填充的制品保留为开发历史，不作为最终交付。

结构编辑后的当前快照仍使用相同父工具链和Cargo依赖闭包，加入块编辑合约/请求示例与Skill。最新[制品清单](../../test-results/offline-release-block-edit/packages.json)、[摘要](../../test-results/offline-release-block-edit/SHA256SUMS)与[负载校验](../../test-results/offline-release-block-edit/payload-integrity.json)绑定[结构编辑检查点](../testing/evidence/b4-block-edit.json)；x64断网安装/同schema更新回滚及ARM无网/受限RustFS/MinIO QEMU完成，ARM真机仍由用户手动安装。此前内联制品保留为历史；旧首次异常的未定因状态、完整Firecracker/LO和跨schema恢复门禁不变。

## mimalloc及计算公平性检查点

按ADR-0031/0032完成设计、自评审、实现和验收。musl应用、worker和安装器静态使用mimalloc0.1.52/sys0.1.49的v2.3.2，配置v2/local_dynamic_tls/no_thp。实际两架构探针、源码归档完整性、内嵌MIT材料与独立安装器verify通过；包分别包含211/210项注册Rust依赖、8个工作区组件及28个Agent wheel。

最终x64七轮、4线程×32文档的同负载比较中，中位耗时System为1.542秒、mimalloc为0.605秒，约2.55倍吞吐；峰值RSS中位数分别21.68/52.57MiB，额外30.88MiB。阈值保持实测前约定，原始默认THP候选的RSS失败记录和二进制保留；隔离计量避免父驱动器RSS高水位污染。该结论不扩展为整个MCP/LO或ARM实机性能。

363项Rust、52项根Python、12项Agent辅助测试，以及21套真实MCP、两套RustFS/MinIO故障、x64断网安装和三套ARM Linux QEMU均通过。慢心跳旧顺序确定性失败、新顺序三项通过，发布租约/取消收尾继续保留。早期候选图片save_as及受限环境初始化超时分别保留；确定性调度缺陷修复不代表所有历史EOF/初始化延迟都已定因。

当前[安装包清单](../../test-results/offline-release-mimalloc-final/packages.json)、[摘要](../../test-results/offline-release-mimalloc-final/SHA256SUMS)和[逐件校验](../../test-results/offline-release-mimalloc-final/payload-integrity.json)绑定[当前检查点](../testing/evidence/b8-musl-mimalloc.json)。CI同步执行分配器/性能门禁，打包拒绝不同源码或摘要的证据；远端Actions未执行。上述历史包仍保留，完整生产发布、LLM持久闭环、Firecracker/LO及跨schema恢复继续受门禁约束。

2026-11-06 sandbox协议同步后，按固定父工具链重新构建x64/ARM64 musl应用，旧mimalloc报告因源码摘要不匹配被打包器拒绝；重跑双架构分配器功能及7轮本机比较后生成新的离线候选。x64新包通过断网最小Linux非root安装、同schema更新/回滚及MCP流程；ARM64新二进制在QEMU系统客体通过无网功能和受限RustFS、MinIO两种S3功能。证据和新候选包摘要见[sandbox集成候选](../testing/evidence/b8-sandbox-integration-candidate.json)。当前MCP应用尚未接入sandbox LO提供者，ARM的安装程序未在QEMU中执行；候选包保持`production_release=false`，完整Firecracker/LO与跨schema恢复门禁不变。

## 历史schema v10应用与stdio互操作检查点

源码修订`7d596946…`按父doc-graph锁定工具链重新构建x64/aarch64静态musl应用与安装器；七轮分配器门禁的相同文档负载中位耗时为System 1.551秒、mimalloc 0.707秒，RSS中位数分别21,880/24,440 KiB，仅代表该负载。两架构新离线包均通过包完整性；x64包在断网最小Linux完成MCP、升级/回滚及数据保留，ARM应用在QEMU完成无网、RustFS和MinIO功能。x64静态包内服务程序进一步完成三数据库、12项对象存储组合和12项LLM故障的[历史完整矩阵](../testing/evidence/b3-database-full-matrix-103abf59.json)，Agent示例两轮及独立Inspector严格stdio协议检查也通过。该检查点摘要见[历史离线索引](../testing/evidence/b8-current-sqlx-offline-7d596946.json)；该包标记`production_release=false`，Firecracker/LibreOffice、外部DOCX消费者和跨schema完整恢复仍须单独验收。

## 历史schema v10持久激活保护检查点

源码修订`dda2637a…`按同一父工具链完成x64/aarch64静态musl应用与安装器重建。应用ELF分别为`f5df8eee…`/`8c32fd9c…`，相对先前候选逐字节不变；安装器新增[ADR-0052](../adr/0052-offline-schema-activation-guard.md)的包/二进制声明核对与安装目录、state目录持久schema双锁。七轮相同DOCX负载中位耗时System 1.667秒、mimalloc 0.716秒，峰值RSS中位数21,528/24,024 KiB；该结果仅代表此负载。

该检查点的两个包内置完整性验证通过。x64包在断网、只读、非root最小Linux中完成真实MCP三文档及五次会话；拒绝不同/未知schema、包与二进制冲突、不兼容历史回滚、卸载后不兼容重装和换前缀重用旧state，原作业与产物仍可重放，同schema升级/回滚/重装通过。相同ARM应用ELF的无网、RustFS、MinIO QEMU文档功能均通过；ARM真机安装由用户手工验证。x64静态服务进一步通过三数据库、12项S3组合、12项LLM故障及ARM QEMU三数据库的[完整矩阵](../testing/evidence/b3-database-full-matrix.json)，Agent示例两轮和独立Inspector严格stdio检查也通过。该历史检查点尚未检测实际数据库版本；后续实现与验收见下方“实际数据库 schema 只读核验”。跨schema一致备份恢复、完整Firecracker/LibreOffice及外部DOCX消费者验收仍未完成。

## 当前安装状态核验与 Agent 连接检查点

源码修订`5240ba88…`在应用ELF仍分别为`f5df8eee…`/`8c32fd9c…`的前提下，为安装器`status`和回滚增加安装记录、活动版本、state锁及私有配置/数据布局核验。x64最终包`e09b9f5d…`在断网最小Linux中完成五次MCP会话、三文档、同schema升级/回滚/重装；分别篡改安装记录、state锁或移走配置时`status`失败。ARM包`10a3700c…`经QEMU user完整性验证，真实ARM Linux QEMU的无网及RustFS/MinIO文档功能重新通过；ARM实机安装仍由用户手工完成。

父项目`deploy/build-release.sh`增加11行默认检索配置后，本项目来源锁先拒绝漂移，逐行审查确认编译器、链接器、musl和离线构建约束未变，再保存[新版只读快照](../testing/evidence/b8-parent-toolchain-review.json)并重建。七轮同DOCX负载中位耗时System 1.658秒、mimalloc 0.696秒，峰值RSS中位数21,732/24,336 KiB；仅代表该负载。最新双架构静态包包含按[ADR-0053](../adr/0053-agent-sdk-legacy-handshake.md)更新的Agent示例与Skill，SDK读等待覆盖服务默认60秒启动预算，业务时限未改。

使用最终x64静态ELF重新执行的[完整矩阵](../testing/evidence/b3-database-full-matrix.json)通过三数据库MCP、六项元数据契约、12项LLM故障、12项数据库×RustFS/MinIO组合、新包断网安装及ARM QEMU三数据库，遗漏组合为空。独立Inspector严格stdio零Schema警告，Agent示例在宿主进程环境完成两轮与两项原始帧攻击；115项根Python、15项Agent辅助及安装器六项Rust测试通过。中途两次SDK初始化超时和受限沙箱中原始帧`process.wait()`超时保留为历史观察，不能把本轮通过写成根因已经排除。确认无文档或测试报告引用后，删除22个旧`.run`中间包，释放765,041,159字节，保留[清理清单](../../test-results/offline-release/cleanup-20261104.json)。当前制品摘要和范围见[离线索引](../testing/evidence/b8-current-sqlx-offline.json)，仍为`production_release=false`。

## OPC关系校验后的双架构快照

源码修订`6e40335e…`纳入`PKG-03`的内容类型、根关系与主文档关系校验。父工具链来源锁先拒绝新脚本漂移；逐行审查确认变更仅涉及UDKP的`nm/rg`管道退出处理及CANN示例配置，不改变本应用编译器、链接器、musl目标或离线构建命令，保存[新审查快照](../testing/evidence/b8-parent-toolchain-review.json)后重建。随后修正数据库截止时间测试的调度余量，最终源码修订`e61e5a39…`再次完成双架构构建；x64/aarch64静态应用仍逐字节相同，分别为`3bc10b07…`/`7317d662…`，两个安装器SHA也未变。新七轮相同DOCX负载中位耗时System 1.751秒、mimalloc 0.761秒，峰值RSS中位数21,524/24,204 KiB；仅代表此负载。原[核心门禁失败记录](../../test-results/core-f10c6535e67d6521a592466902543a7827fe858fdb2c24baa9ea1016d545f394.json)保留，修正后的[正式核心门禁](../../test-results/core-df0632e865348e0fe25f0e0202d0051e6757edb2c4c9fad372bd330db96deb58.json)已通过。

两个新包的`verify`通过，其中ARM安装器在QEMU user模式执行。当前x64静态程序通过七份用户模板、726个书签与不可变源文档检查；Agent示例两轮、独立Inspector严格stdio零Schema警告也通过。ARM真实Linux QEMU完成无网以及受限RustFS/MinIO两种对象存储的文档功能。当前x64静态程序的[完整三数据库矩阵](../testing/evidence/b3-database-full-matrix.json)再次通过：三后端MCP、六项元数据契约、12项LLM故障、12项数据库×对象存储组合、x64断网安装及ARM QEMU三数据库，遗漏组合为空。117项根Python、15项Agent辅助、全工作区Rust测试、格式与严格Clippy也通过。当前双架构包、报告摘要与剩余发布限制以[当前离线索引](../testing/evidence/b8-current-sqlx-offline.json)为准；ARM真机安装仍由用户手工测试，完整Firecracker/LibreOffice与外部DOCX消费者门禁仍未通过，`production_release=false`。

## 实际数据库 schema 只读核验

按[ADR-0054](../adr/0054-offline-live-schema-inspection.md)补充安装器激活门禁：候选应用读取同一私有配置，在不创建或迁移数据库的情况下检查 SQLite 文件的应用 ID 与 `user_version`，或检查 PostgreSQL/MariaDB 中 `lomcp_schema` 的活动版本。安装、回滚在切换 `current` 前核对包声明、编译版本、双锁及实际版本；`status`报告实际后端、状态和版本。首次安装允许尚不存在的 SQLite 工作区，已有安装的更新/回滚必须有已初始化的匹配数据库；工作区 `state` 目录已存在而数据库文件丢失时拒绝。完整跨 schema 一致备份恢复仍保持未完成，故不把此项解释为可跨 schema 回滚。

源码修订`f6b3ff36…`经同一父工具链重建为两架构静态包，x64/aarch64应用SHA分别为`469f6173…`/`92856513…`，包SHA分别为`898a5d58…`/`f58bbd72…`。两个包的内置完整性校验通过，ARM安装器通过QEMU user执行。x64断网最小Linux以真实作业与产物验证：篡改SQLite实际版本后`status`、升级及回滚均拒绝，恢复后同schema更新/回滚和幂等读取继续通过。新静态应用的完整三数据库矩阵通过三种后端的实际schema检查；PostgreSQL/MariaDB活动记录被临时置于非活动状态时均拒绝，恢复后通过。矩阵另通过12项对象存储组合、12项LLM故障和ARM QEMU三数据库；新增共享SQL在SQLite/PostgreSQL/MariaDB真实引擎上通过。ARM无网、RustFS和MinIO QEMU文档功能均通过，实机由用户手工安装。

七轮相同DOCX负载的系统分配器与mimalloc中位耗时分别为1.722秒和0.752秒，峰值RSS分别为21,948/24,120 KiB，只代表该负载。117项根Python、完整Rust工作区测试、格式与严格Clippy、文档/需求门禁、Agent两轮、七份用户模板及独立Inspector严格stdio均通过。并行补验时七模板作业等待、Inspector和受限环境QEMU各曾超时或无法启动，之后在低负载/可启动QEMU的环境中逐项串行通过；不把历史SDK/初始化偶发问题写成已定因。完整报告与制品摘要见[当前离线索引](../testing/evidence/b8-current-sqlx-offline.json)。`production_release=false`保持不变，Firecracker/LibreOffice、外部DOCX消费者及跨schema一致恢复仍未验收。

## 运行中服务与离线版本切换互斥

按[ADR-0055](../adr/0055-offline-quiescent-activation.md)，安装器在安装、回滚和卸载期间持有与MCP服务相同的私有工作区锁。已有数据库而锁文件丢失时拒绝自动重建，避免把被移走锁文件上的活跃服务误判为已停止；`status`保持只读可查询。该锁只保护本应用工作区，不代替外部数据库和对象存储的一致备份恢复。

源码修订`c8fccac7…`按锁定父工具链重建双架构静态包；应用ELF与上一检查点逐字节相同，安装器增加服务锁门禁。x64包SHA为`158862e1…`，aarch64包SHA为`47156381…`，两包完整性验证通过。x64断网、只读、非root最小Linux中的真实MCP会话保持打开时，旧包安装、回滚、卸载均被拒绝且活动版本与历史不变；会话退出后正常回滚和持久作业读取通过。服务锁缺失时`status`与升级均拒绝。ARM应用在QEMU完成无网、RustFS和MinIO文档功能，真机安装由用户手工验证。七轮相同DOCX负载的系统分配器与mimalloc中位耗时为1.945/0.805秒，峰值RSS为21,416/24,024 KiB，仅代表该负载。完整报告摘要见[当前离线索引](../testing/evidence/b8-current-sqlx-offline.json)；跨schema一致恢复及完整Firecracker/LibreOffice等发布门禁保持未完成。

最终[三数据库完整矩阵](../testing/evidence/b3-database-full-matrix.json)绑定新构建和包摘要，三后端MCP、12项数据库×对象存储组合、12项LLM故障、新包断网安装及ARM QEMU三数据库通过，遗漏组合为空。117项根Python、全工作区Rust测试、格式和严格Clippy组成的当前源码[核心门禁](../../test-results/core-182167f6f5578d885db29e01c40e2c573bc37bfce9ef7f108e086bb9c72eb109.json)通过；受限沙箱的首次运行因本机socket `EPERM`失败，同一源码指纹在可用socket的环境重跑通过。完整发布门禁仍为`production_release=false`。

## 候选程序预检资源边界

按[ADR-0056](../adr/0056-bounded-offline-candidate-preflight.md)，安装器执行候选程序版本和数据库 schema 只读预检时分别限时 15 秒和 75 秒，stdout 上限均为 64 KiB；超时或超限终止整个候选进程组。安装器测试覆盖正常、挂起和持续输出候选程序。当前双架构静态 musl 安装器已重建，x64 断网最小 Linux 容器用摘要有效的异常候选包验证拒绝激活、活动版本与历史不变及挂起进程清理；正常更新、回滚与重装仍通过。具体制品与报告摘要以[当前离线索引](../testing/evidence/b8-current-sqlx-offline.json)为准。跨 schema 一致备份恢复需同时覆盖数据库、工作区及本地/RustFS/MinIO 对象，单独由 `DEPLOY-04` 和计划中的 `offline-cross-schema-restore` 运行门禁跟踪，不能以本次预检边界验收代替。完整发布仍为 `production_release=false`。

2026-11-10父工程`deploy/build-release.sh`增加四份CANN诊断/测试材料进入其自身发布包；逐行差分确认编译器、链接器、musl目标与本应用打包输入未变。新脚本摘要和差分收录于[工具链复核证据](../testing/evidence/b8-parent-toolchain-review.json)，更新参考锁后工具链预检通过。旧应用和安装包的源码修订仍是各自历史检查点；本轮Rust客户端模型变化需以新的双架构构建及QEMU功能报告单独验证。
