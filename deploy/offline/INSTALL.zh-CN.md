# 离线安装与 ARM 手工验收

当前制品是已实现应用的可安装快照，包含原生 DOCX MCP 流程。
完整生产服务仍由需求矩阵和发布门禁控制；Firecracker/LibreOffice 集成未验收时不标记生产发布。

## 安装

选择与 `uname -m` 相同的 x86_64 或 aarch64 `.run` 文件。从可信交付渠道核对 SHA256SUMS，
再执行包内完整性验证。摘要用于检测损坏；应通过可信渠道取得摘要，不能把摘要当作签名。
安装器和服务均为静态 Linux ELF，无需 Python、编译器、包管理器或联网下载。
已安装的启动脚本使用系统 `/bin/sh`。建议以专用普通账户运行。

```sh
sha256sum -c SHA256SUMS
chmod 700 ./lomcp-*.run
./lomcp-VERSION-ARCH-REVISION.run verify
mkdir -p /absolute/parent
./lomcp-VERSION-ARCH-REVISION.run install --prefix /absolute/parent/app --state /absolute/parent/state
/absolute/parent/app/bin/lomcp --version
./lomcp-VERSION-ARCH-REVISION.run status --prefix /absolute/parent/app
```

将示例文件名换成实际文件名。prefix 与 state 必须是独立、不重叠的绝对路径，父目录已存在，
路径仅含 ASCII 字母、数字、斜线、下划线、点、连字符，不含父目录跳转或符号链接。
最终目录由安装器创建为 0700；已有目录和文件必须属于当前账户且权限符合私有布局。
不需要 sudo，不修改全局 PATH、证书信任或其他服务。

musl版服务、原生文档worker及安装器采用静态mimalloc；`--version`中的allocator应为mimalloc。
分配器无需额外安装共享库，构建与负载证据保存在版本内的`provenance/allocator.json`。
性能数值只代表登记的文档负载；具体范围及内存取舍见[分配器合约](../../docs/contracts/musl-allocator.md)。

配置在 `state/config.toml`，工作区在 `state/data`，版本在 `app/releases/RELEASE`。
配置中的 `lo_bridge.workers` 是全局 LO 并行上限；修改后重启服务。
Firecracker 角色及 mTLS 证书/令牌另行配置；生产密钥不在安装包中。

## RustFS/S3/MinIO

默认使用本地存储。S3 配置样例在 `app/current/config/lomcp.s3.example.toml`，
存储、MCP 和文档操作合约在 `app/current/docs/contracts/`。
使用 S3 时，先按样例配置服务端点、bucket、独立 prefix 和私有凭据文件，
再启动新工作区。RustFS/MinIO 是外部部署的存储服务，不包含在此应用安装包内；
私有网络可离线访问，安装过程不下载存储服务器。

凭据文件仅允许服务账户访问（0600），不放在 MCP 参数、命令行或公开资源中。
TLS 使用目标系统信任根，管理员预先配置所需 CA；安装器不修改全局信任。
HTTP 仅在明确配置 allow_http=true 时允许。已激活工作区与存储身份持久绑定，
不能通过直接改配置把现有本地工作区切换为 S3。数据库、owner、围栏和未完成 imports 源
与远端对象应作为同一部署备份；详见存储合约。

## Agent 使用

Agent 的 MCP stdio 命令设置为 `/absolute/parent/app/bin/lomcp-serve`。
客户端应保持 stdin/stdout 为协议管道；不要通过 systemd 独立运行 stdio 服务。
统一 Skill 位于 `app/current/skills/lomcp`，复制至 Agent 的 Skills 目录后按其工作流调用。
示例 `app/current/agent/agent_mcp.py` 使用正式 MCP Python SDK。
当前服务使用`initialize`握手，锁定Python SDK调用须设置`mode="legacy"`；包内示例已设置。
SDK读等待需覆盖服务启动预算（默认60秒；示例为75秒），业务作业仍使用独立时限。

可选 Python 示例需要已有 CPython 3.11、venv/pip 和 glibc >= 2.17；这些不是服务安装依赖。
包内 wheelhouse 包含匹配架构的全部锁定依赖及其许可证，离线安装：

```sh
python3.11 -m venv /absolute/parent/agent-env
/absolute/parent/agent-env/bin/python -m pip install --no-index --only-binary=:all: --require-hashes --find-links /absolute/parent/app/current/agent/wheels -r /absolute/parent/app/current/agent/requirements.txt
/absolute/parent/agent-env/bin/python /absolute/parent/app/current/agent/agent_mcp.py --help
```

模板由管理员放入 `state/data/tenants/local/inbox/NAME.docx`，目录 0700、文件 0600。
创建并导入后先分析，再提交批次、轮询作业、读取产物并核对摘要；详见统一 Skill。

## 升级、回滚与卸载

先停止 MCP 服务和调用方并等待在途作业完成。备份 state 后，对新包执行 verify，再以完全相同的
prefix/state 运行 install。新版本校验和启动预检通过后才原子切换 current。
旧版本保留，配置和数据不覆盖。`state_format=1`表示安装目录格式；当前应用包声明并锁定数据库schema v10。
安装器在新版本安装或回滚激活前比较当前与候选包的`metadata_schema_version`，并将候选包声明与程序`--version`中的编译内置版本核对。首次安装在安装目录与state目录分别写入私有schema锁，卸载后仍保留；换安装目录重用原state也必须匹配锁。不同或旧包缺失声明、现存数据缺少state锁均拒绝切换，原current、history和数据保持不变。同schema包修订可继续更新/回滚。
候选应用还会按`state/config.toml`以只读方式核对实际数据库schema：SQLite读取私有`jobs.db`的应用ID和`user_version`，PostgreSQL/MariaDB读取活动`lomcp_schema`记录；连接失败、文件损坏、版本不符均拒绝切换。全新SQLite安装可报告`uninitialized`，已有安装的更新和回滚必须已有匹配版本的数据库。检查不创建数据库、不自动迁移，也不代替跨schema一致备份恢复。安装器在安装、回滚和卸载期间持有与MCP服务相同的私有工作区锁；服务仍在运行时拒绝切换，`status`仍可只读查询。外部数据库和S3的管理员直接写入不受此锁约束，升级前仍须停止这些外部写入方。
候选程序版本预检最多15秒，数据库只读检查最多75秒，输出最多64 KiB；超时或超量输出会终止该候选进程组并拒绝切换。此限制也适用于`status`调用活动程序检查数据库的路径。
`status`会逐件校验活动与前一版本文件，并核对活动版本schema声明、安装记录、state锁、配置文件、数据目录和实际数据库；输出`database_inspection`中的后端、状态与版本。首次安装尚未启动服务时状态为`uninitialized`；卸载后没有活动应用时仍核验双锁，但无应用可执行实际数据库检查。校验失败时返回非零退出码，应先调查数据与安装记录，不要直接修改锁文件绕过检查。
升级前须备份完整部署，旧程序不得直接连接已升级数据库。跨 schema 回滚需要匹配的应用与
数据库/本地恢复源/远端存储整体恢复；当前没有自动跨 schema 回滚命令，且安装器会拒绝不同schema的current切换。
恢复调用方后执行文档验收。回滚同样应先停止调用方：

```sh
./lomcp-VERSION-ARCH-REVISION.run rollback --prefix /absolute/parent/app
./lomcp-VERSION-ARCH-REVISION.run uninstall --prefix /absolute/parent/app
```

卸载仅移除入口和 current，保留所有版本、配置、数据；服务仍在运行时拒绝卸载，不会自动停止进程或删除工作区。
再次 install 可以恢复入口。安装器同时执行时由安装目录独占锁拒绝第二个写入者；工作区锁阻止服务与安装器并发切换。

## ARM 手工记录

自动门禁验证 ARM 编译与真实 ARM Linux QEMU 文档功能，不要求 ARM 实机或额外的 QEMU 安装验收。
用户手动安装时可记录系统架构、包摘要、verify/install/status 输出、MCP 连接及文档产物摘要、
升级/回滚结果。该记录与 QEMU 证据分别保存。QEMU 不作为 LibreOffice 沙箱运行后端。
