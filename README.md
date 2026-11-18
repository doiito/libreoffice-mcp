# lomcp

以 Rust 直接填充 DOCX，LibreOffice 作为独立的转换运行时。原始方案保存在 `proposal/LibreOffice-MCP服务Rust实现技术方案.md`，不覆写历史基线。

- [优化方案](docs/architecture/optimized-design.md)：原方案评审、修订决策及完整交付边界。
- [需求跟踪矩阵](docs/requirements/matrix.md)：功能、非功能、SLA、阶段能力及验证证据。
- [ADR](docs/adr/README.md)：架构决策与权衡。
- [实施记录](docs/delivery/README.md)：每批需求的设计、自评审、开发、测试和剩余工作。
- [回归策略](docs/testing/regression-strategy.md)：按变更影响选择验证，发布前补齐外部兼容性门禁。
- [真机使用与验收手册](docs/testing/real-machine-guide.zh-CN.md)：离线安装、Agent/DOCX 操作、模板审阅、KVM 前置与未完成门禁的记录方法。

当前实现状态以需求矩阵和实施记录为准。单元测试通过不能替代 Office 兼容性、真实模板、性能或 MCP 一致性验收。

双架构应用已接入静态mimalloc并修复慢IO下的计算/续租公平性，历史通过证据见[mimalloc检查点](docs/testing/evidence/b8-musl-mimalloc.json)。开发树的[LLM建议服务](docs/contracts/llm-suggestions.md)已完成持久Runner、私有租户缓存、最终建议授权、管理员Provider配置以及真实MCP/Agent preview→确认→generate闭环；能力按实际配置动态声明，共通模板始终只读并生成新Artifact。当前schema v10源码已完成双架构静态构建，ARM QEMU功能通过；本轮通过原定七轮mimalloc内存与耗时门禁，双架构新离线包已生成并完成x64断网安装与ARM QEMU功能验收。完整产品生产发布仍受Firecracker/LO及外部文档消费者门禁约束。

`lomcp serve --config FILE.toml`现已通过官方Rust MCP SDK接通原生分析/填充、持久SQLite作业和可终止文档子进程，同时保留本地CLI。原生引擎支持文本/CDATA跨Run、六类SDT（含图片）、显式each/if块及富值/图片渲染、只读部件审计和结构守卫。当前可用工具、资源、分块产物下载和已知边界见[原生MCP合约](docs/contracts/mcp-native-v1.md)。

独立MCP Inspector现以锁定的Node/Inspector版本，通过真实stdio进程严格检查8个工具的输入schema、资源/Prompt发现及一次工具调用；[验证证据](docs/testing/evidence/b4-inspector-stdio.json)与[CI门禁](docs/testing/agent-gates.json)同步。该检查覆盖stdio互操作，不代表HTTP服务一致性或LibreOffice业务验收。

工作区提供目录能力隔离、CAS复验、私有发布、租约/幂等/取消竞争、配额与独立TTL；执行器支持有界并行、超时/取消、父进程生命线和周期清理。真实Agent E2E覆盖示例入口、批量填充、服务重启复用、分页/分块下载、协议攻击和独立文档校验。孤立文件回收、完整资源通知/审计/指标及其余原范围仍需完成，不能据此宣称PROD-01达成。工作区在Windows仍拒绝启动，直至等价ACL和目录持久性完成。

[配置样例](config/lomcp.example.toml)、[Agent客户端示例](examples/AGENT.md)和[统一Skill](skills/lomcp/SKILL.md)与需求门禁一起发布。`lo_bridge.workers`共享调度基础已实现；指定Firecracker/KVM/最小Linux sandbox已扩展[持久文档API](docs/contracts/sandbox-document-v1.md)，并通过broker/传输组件检查。MCP真实LO提供者和客体验收仍待接通，`--pdf`明确返回不可用。完整生产发布门禁同时拒绝未实施运行验收及任一未验收需求，完整状态见USR需求与交付记录。

已实现[异步Rust mTLS文档客户端](docs/contracts/rust-sandbox-client.md)及v2实例/租户/幂等键绑定，通过实际Go broker的50MiB跨语言流程、双架构静态编译及ARM64 QEMU TLS/协议测试。MCP持久远端绑定和LO客体尚待接线，现有离线应用快照不声称包含本轮未开放的服务能力。

DOCX已开放`lo_document.info/extract_text/bookmarks/edit/edit_blocks/create/save/save_as/open/list`：原生信息/逻辑内容与书签分页、带输入SHA/精确原文条件的同段内联编辑、段落/表格结构编辑，以及同容器窄安全子集的跨段业务书签替换，写入均生成独立草稿或显式版本。用户提供的[7份真实模板](docs/testing/word-samples.md)覆盖4份业务书签和3份无业务书签文档；五类文本状态控件、图片控件和显式模板块通过`lo_fill`产生独立文档，共通模板原件保持不变。当前原生DOCX组合门禁已经实际聚合读取、创建/保存/另存、富文本、结构、书签、图片、控件和样本流程；它不替代真实LibreOffice及Word/WPS视觉验收。RustFS/S3/MinIO已接入可配置文档字节后端，当前源码已在真实RustFS和MinIO上通过健康及完整故障链；配置、凭据、恢复规则和证据见[文档存储](docs/contracts/document-storage.md)，未确认写入具备永久产物围栏和CAS持久源恢复。完整操作状态与请求示例见[DOCX操作合约](docs/contracts/document-operations.md)。

已按父 doc-graph 的 Rust 1.98.1/GCC 14.2.0 工具链为当前schema v10源码构建 x86_64 与 aarch64 静态应用/安装器。当前应用快照已生成自包含离线安装包，x64 通过断网最小 Linux 安装、实际 MCP 文档处理、更新/回滚和数据保留测试；安装器还会核对包、二进制及安装目录/state的持久schema锁，断网负例覆盖不兼容升级、回滚、卸载重装与换前缀复用。ARM 通过真实 ARM Linux QEMU 文档功能及临时独立CA的PostgreSQL/MariaDB连接验证，真机安装由用户手动测试。当前构建的ARM QEMU、x64 Agent和断网安装均已复核；mimalloc固定七轮门禁在启动回收策略后通过。使用见[离线安装与 ARM 手工验收](deploy/offline/INSTALL.zh-CN.md)，构建与 CI 见[离线构建门禁](deploy/offline/BUILD.zh-CN.md)，当前和历史制品证据见[离线证据索引](docs/testing/evidence/b8-current-sqlx-offline.json)。包包含统一 Skill、Agent 示例、锁定依赖及许可证、S3配置和操作合约；完整 Firecracker/LO 服务及跨schema一致恢复仍待验收。

```bash
python3 examples/create_demo.py /tmp/lomcp-demo
cargo run --locked -p lomcp-cli -- analyze /tmp/lomcp-demo/template.docx
cargo run --locked -p lomcp-cli -- fill /tmp/lomcp-demo/template.docx /tmp/lomcp-demo/values.json /tmp/lomcp-demo/output.docx
cargo run --locked -p lomcp-cli -- info /tmp/lomcp-demo/template.docx
cargo run --locked -p lomcp-cli -- extract-text /tmp/lomcp-demo/template.docx /tmp/lomcp-demo/content.jsonl
bash scripts/verify.sh core
```

CLI不会覆盖已有文件，`--options options.json` 可配置分隔符、富值defaults、locale、dry_run及资源上限。values文件接受旧字符串map，也接受v2富值map或`{"schema_version":2,"values":{...}}`；v1 envelope只接受字符串，重复键/未知字段/版本/非法类型拒绝。

富值支持text、text_lines、date、number、bool、choice、image、list及块使用的rows。图片值与几何/许可规则见[图片注入合约](docs/contracts/images.md)，可运行批量记录见[图片示例](examples/agent-image-records.example.json)。number可传十进制字符串或JSON数字，使用精确十进制舍入；例如`{"type":"number","value":"1200000.005","format":"#,##0.00"}`。日期支持ISO输入和年/月/日、月份名/星期及引号字面量格式；数值支持分组、固定/可选小数、货币字面量、百分比和负数格式。当前文字月份/分组locale为en-US/en-GB、zh-CN/TW/HK、de-DE、fr-FR及对应语言代码，未知格式/locale返回错误。

SDT支持plain/date/dropdown/combobox/Office2010 checkbox/picture，原生字段名取alias或tag。单行plain禁止换行，多行plain使用br，TextLines仅在普通段落拆段并继承pPr/rPr；复杂字段/绘图/书签/分节/SDT容器的TextLines仍须后续扩展。命名SDT内不能同时放文本标签。没有标签的其他SDT内容原样保留。

输入最大50MiB，单部件64MiB，总解压400MiB，默认标签/缺陷报告上限10000项；输出使用Stored ZIP，体积可能大于压缩输入，后续性能批次再优化压缩。原生引擎的本地验收不替代Office兼容性、MCP E2E和生产部署验收。

复用测试程序、SDK和缓存保存在项目目录，入口见[测试运行布局](docs/testing/runtime-layout.md)。已锁定 [sandbox GitHub 发布分支](https://github.com/doiito/agent_sandbox/tree/release/2026.11.17)及正式签名发布版 `v2026.11.17` 的 2534 个源码/构建输入；公开源码与签名包源码的运行时兼容性由[GitHub 来源门禁](integration/osv-sandbox/README.md)单独核对，保留上游签名归档验证和源码原样性检查，并重放 Go 竞态/vet/构建、guest 格式/严格 Clippy/测试、REST/gRPC 契约及 Rust→Go mTLS 大文件互通；x64 与 ARM64 QEMU 的静态客户端组件测试也通过。派生版本的真实 Firecracker/KVM、LibreOffice 与 MCP 并行业务验收仍未完成，见[发布版集成说明](integration/osv-sandbox/README.md)和[验收状态](docs/testing/evidence/b5-sandbox-release-integration.json)。GitHub 源码发布会脱敏原始验收报告和模板，边界见[公开发布说明](docs/testing/PUBLICATION.md)。

sandbox 正式版已发布；本项目的派生组件集成通过，最终真实环境与应用发布门禁仍保留。开发树及当前应用快照的job schema为v10，在v6预算账本上追加v7私有审计表、v8回执校验表、v9最终采用授权表与v10私有预览请求，旧v1-v9库受控事务升级，历史DDL不改写。标准逻辑DDL与物理适配见[ADR-0040](docs/adr/0040-portable-private-audit-schema.md)，Prompt/空间预留见[ADR-0041](docs/adr/0041-durable-private-audit-admission.md)，费用先结算的私有回执及评估保存见[ADR-0042](docs/adr/0042-durable-private-receipts.md)。生产受信Runtime已按[ADR-0043](docs/adr/0043-audited-production-suggestion-runner.md)强制使用同一次HTTP观察、审计预留及费用先结算的私有保存，按[ADR-0044](docs/adr/0044-private-suggestion-cache-claims.md)完成版本化租户缓存、并发认领和当前策略复核，按[ADR-0045](docs/adr/0045-final-suggestion-authorization.md)完成最终值/来源授权与一次性Artifact发布，按[ADR-0046](docs/adr/0046-operator-llm-configuration.md)完成管理员Provider配置和启动密钥边界，并按[ADR-0047](docs/adr/0047-durable-llm-mcp-workflow.md)接通持久MCP/Agent预览确认闭环。跨schema的完整部署备份恢复与回滚须另行验收。预算账本接口见[ADR-0033](docs/adr/0033-durable-llm-budget.md)。

列表值按模板段落继承编号与样式，使用边界见[列表合约](docs/contracts/template-lists.md)。

DOCX内联编辑及可运行Agent请求见[内联合约](docs/contracts/inline-edit.md)和[编辑示例](examples/agent_document_edit.py)。

DOCX段落/表格插入、替换、删除及受限跨段书签替换使用`lo_document.edit_blocks`，分别通过`native_document_block_edit`和`native_document_structural_bookmark_edit`发现；详见[结构编辑合约](docs/contracts/block-edit.md)。完整验收状态以需求矩阵为准。

业务SQL按ANSI/ISO SQL:1999共享子集演进，需求为USR-SQL99；[兼容合约](docs/contracts/database-portability.md)说明SQLite、MariaDB、PostgreSQL的范围和适配边界。开发树已接通严格配置与正式驱动，默认SQLite；三个真实后端已通过同一原生MCP创建/填充/编辑/保存/另存、并发提交、幂等、取消竞争、重启及文档引用保留检查。60条共享业务SQL、三引擎语义/私有DDL契约及不可增长债务门禁继续保留。外部数据库已通过八连接竞争、MariaDB 120个DDL/账本恢复边界、独立结构漂移拒绝、跨进程单活与keeper断线围栏专项验收；按[ADR-0050](docs/adr/0050-external-metadata-serialization.md)实现数据库父行锁、规范结构指纹和有界连接准入。[ADR-0051](docs/adr/0051-external-database-transport-faults.md)继续完成真实TLS正负例、提交确认丢失、死锁/序列化及累计启动/共同关闭期限专项。三库LLM私有预览/确认、重启缓存及额度/取消/并发请求组合，以及外部数据库与RustFS/MinIO的12种直接访问及发布/CAS故障组合均已通过。[完整数据库门禁](docs/testing/evidence/b3-database-full-matrix.json)已在同次运行中重验当前应用快照的双架构离线包、x64断网安装和ARM QEMU三库功能；`database-backends`现为active。剩余旧SQL债务保持USR-SQL99为partial，完整产品发布仍受Firecracker/LO及外部DOCX消费者验收约束，详见[实施检查点](docs/testing/database-backends-checkpoint.md)。

stdio操作者可按需读取有界内存资源`lomcp://diagnostics/io`，区分普通IO排队、元数据锁/SQL/提交、本地文件与远端等待。资源在普通IO满载时仍可读，不含文档/路径/租户/SQL内容；阶段只是观测，仍以原作业状态和幂等键处理结果。具体合约、实际SDK示例和统一Skill见[IO活动说明](docs/contracts/io-activity.md)。这项源码能力尚未进入历史离线应用包。

同一候选的21套原生/S3健康流程与两种完整受控故障链已补齐，SDK失败采集及实际写锁负例见[补充证据](docs/testing/evidence/b3-sdk-observations.json)。四项历史时限异常仍未定因；后续通过不作为已修复证明，整体系统仍按原范围继续实施。
