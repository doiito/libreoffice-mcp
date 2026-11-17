# 离线制品构建与门禁

发布编译器沿用父 doc-graph 的 Rust 1.98.1、GCC 14.2.0 和两架构 musl 工具链。
`parent-toolchain.json` 锁定四份真实参考文件；来源或版本改变会失败，不能自动漂移。
开发工具链仍是 `rust-toolchain.toml` 中的 1.94.1，应用发布构建显式使用 1.98.1。

当前交付索引 `docs/testing/evidence/b8-current-sqlx-offline.json` 指向已验的 schema v10
应用快照。每次修改安装器、包内容或应用源码后，须重新构建、打包并更新对应验收索引；
历史包只证明其登记的源码版本。

准备联网依赖是独立操作。先准备经锁文件校验的 Cargo 缓存、Python 3.11 wheelhouse、
QEMU 测试 OS、容器基础镜像，再开始断网构建/安装验收。安装器没有下载逻辑。

```sh
python3 scripts/fetch_agent_wheels.py --arch all
python3 scripts/offline_release.py check-toolchain
python3 scripts/verify_suggestion_budget_arch.py
python3 scripts/verify_suggestion_runner_arch.py
python3 scripts/offline_release.py build --arch all
python3 scripts/verify_musl_allocator.py
python3 scripts/package_offline.py
.venv-agent/bin/python scripts/arm_qemu_functional.py
.venv-agent/bin/python scripts/arm_qemu_functional.py --s3-provider all
.venv-agent/bin/python scripts/offline_acceptance.py --arch x86_64 --require-native
```

构建命令支持 `--parent`；也可用 `LOMCP_DOC_GRAPH_SOURCE` 指定只读父源码目录。
GCC 默认目录、Rust target 和 ELF 校验规则不能被环境变量降级。
打包器拒绝过期构建、变更的二进制、缺失许可证、Cargo 归档摘要不符、wheel 闭包不全或摘要不符。
应用和安装器均为目标架构的真实静态 ELF；包包含文件清单、依赖清单及许可证、工具链来源、
统一 Skill、Agent 示例和对应架构的 CPython 3.11 wheelhouse。生产证书和私钥不打包。

`test-results/offline-release/packages.json` 和 `SHA256SUMS` 指向本次的两个安装文件。
不要将目录中的历史 `.run` 文件混入新交付。当前包明确记录 production_release=false：
完整 Firecracker/LibreOffice 服务及原需求全部验收前，仅作为可安装应用快照保留。

ARM 自动门禁只验证编译和 QEMU 功能，实机安装由用户手动执行；没有 ARM 真机或额外的 QEMU
安装发布门槛。x64 在没有 Python/编译器/包管理器的断网最小容器中安装，真实 SDK 从外部 stdio
调用服务，验证三文档处理、幂等恢复、产物摘要、失败候选版本、包更新、回滚和卸载后重装。
更新验收使用同一应用二进制的包元数据修订，不能据此声称已验证未来数据库迁移。

完整生产发布须执行 `scripts/agent_delivery_gate.py --release`；该命令先拒绝任何未实施运行门禁、缺失的`PROD-01`或需求矩阵中任何非`verified`条目，再执行运行验收。不能仅把最后的运行门禁改成`active`来绕过未完成的原需求；
planned 门禁会在执行任何命令前拒绝发布，普通结构检查通过不等于发布通过。

musl应用、原生worker及安装器使用锁定静态mimalloc。打包器要求双架构实际探针与相同文档负载的System/MiMalloc比较报告，拒绝与当前源码、锁文件、应用或安装器不匹配的证据；详细流程、许可证和性能范围见[分配器合约](../../docs/contracts/musl-allocator.md)。该报告不代替应用功能和安装验收。

## CI 运行器

普通 CI 校验需求、Skill、Rust 及实际原生 MCP 工作流；受影响的 sandbox overlay 有独立 Go race/vet、
guest Rust fmt/clippy/test。`offline-application.yml` 为维护者触发的双架构交付任务，使用
`self-hosted, Linux, X64, lomcp-offline-builder` 运行器；不会把不可信 PR 自动交给自托管机器。
运行器应预置上述父源码与编译器、两目标标准库、Cargo 缓存、Docker、CPython 3.11/venv/pip、
QEMU system aarch64、xorriso/cpio。`LOMCP_OFFLINE_INPUTS` 指向运行器工作区外的只读输入缓存，
包含 `offline-wheels/{x86_64,aarch64}`、`arm-qemu-assets`、`cargo-home/registry`及`qemu-aarch64-static`。工作流只复制Cargo注册表资产，不复制凭据；将输入复制到项目内的
`test-runtime/assets/agent-wheels`与`test-runtime/assets/arm-qemu`，
从本地 wheelhouse 创建锁定 SDK 环境，通过后上传当前安装包和证据。

ARM S3 门禁另要求本机已运行 RustFS（默认 rustfs-server，127.0.0.1:9900）和 MinIO
（默认 label-studio-1220-minio-1，127.0.0.1:9000）；镜像与服务由运行器提前准备，工作流不联网拉取。
可用 LOMCP_TEST_RUSTFS_CONTAINER/LOMCP_TEST_MINIO_CONTAINER 指定容器名，端口保持上述本机映射。
夹具仅读取对应两个命名凭据字段，使用新建随机 bucket 并在结束后清理，不改变既有业务对象。

Rust客户端依赖固定reqwest0.13.5/rustls0.23.46/ring0.17.14，关闭默认平台CA、代理、重定向与自动重试；必须把更新后的Cargo.lock对应全部依赖预置到离线缓存。新增`scripts/verify_document_client_arch.py`沿用同一父工具链，检查两个静态架构的真实TLS/协议测试；ARM使用QEMU用户态执行，记录工具与程序SHA。此检查补充已有ARM Linux系统内的应用功能检查，不代替完整服务包和真实Firecracker/LO验收。

本地复用的SDK为`.venv-agent`，源码副本/编译缓存和系统测试资产布局见`docs/testing/runtime-layout.md`；
测试程序不以/tmp为唯一来源。历史证据保留原执行路径，新执行记录使用迁入项目后的入口。

QEMU 测试资产来自 Alpine 3.24.3 aarch64 官方发布；文件名与 SHA256 固定在
`scripts/arm_qemu_functional.py`。这是应用测试系统，不是 LO sandbox。默认用例无网络，也不共享宿主目录。
独立 S3 用例使用 restrict=on 的用户网络、单条本机端口 guestfwd 和无默认路由的客体，
透明转发不重签名；实际 ARM SDK 直接验证 RustFS/MinIO，并由独立客户端核对远端字节。
两类结果分别保存为 result.json 与 result-rustfs/result-minio.json，不混称无网络 S3 测试。
这些系统镜像不随应用安装包交付。容器验收基础镜像按其本地 RepoDigest 固定到本次证据。

本地已实际执行的记录不等于远程 GitHub Actions 运行记录；没有连接到远程仓库时不填写远程 CI 通过。

RustFS/S3后端固定object_store 0.12.5及独立reqwest 0.12.28，sandbox客户端继续使用0.13.5；两者TLS配置分别评审。
父build-release.sh漂移曾触发预检失败；已保存并重新评审当前四份来源快照，编译器/目标约束保持不变，
只更新已评审来源摘要，未来漂移仍拒绝。详见 docs/testing/evidence/b8-parent-toolchain-review.json。

当前schema v5永久围栏、CAS源恢复、MCP取消/EOF修正已重新构建为两个静态架构的应用快照，
通过x64断网安装与实际MCP、ARM无网络文档功能及两后端S3功能。最新记录见
docs/testing/evidence/b8-offline-schema-v5.json，旧B8证据保留旧源码范围。
包同时包含S3配置、当前操作合约和完整依赖许可证。备份必须覆盖object_fences及未完成imports源；
state_format是安装布局版本，不代替数据库schema版本。当前包的`metadata_schema_version`在打包时与JobStore源码核对，激活预检还与候选程序内置版本核对；安装目录和state目录各有持久schema锁。x64断网安装门禁含不兼容/未知/包与二进制声明冲突、卸载重装及换安装前缀的负例。跨schema一致备份恢复/升级、目标TLS及完整Firecracker/LO离线闭包仍未完成。

`status`在返回成功前还核对活动版本声明、安装记录、state锁、私有配置与数据目录；
候选应用通过`inspect-metadata-schema --config`只读检测SQLite实际文件头或PostgreSQL/MariaDB
活动ledger，安装器在激活前核对实际版本。对应负例在x64断网安装及三数据库矩阵执行；
此检查不启动数据库迁移，不能代替跨schema一致备份恢复验收。

安装器还必须与MCP服务共用工作区`service.lock`。x64断网验收会保持真实MCP会话打开，
分别要求安装旧包、回滚和卸载失败且活动版本/历史不变；会话关闭后才允许正常操作。
已初始化数据库而锁文件丢失时不得自动重建。`status`可在服务运行时只读查询。

候选程序的`--version`预检限时15秒，实际数据库只读检查限时75秒，stdout最多64 KiB；
安装器以独立进程组执行，超时或超量输出时终止进程组、保持活动版本和历史不变。
x64断网门禁用摘要有效的挂起/持续输出包验证此边界及子进程清理，见[ADR-0056](../../docs/adr/0056-bounded-offline-candidate-preflight.md)。
