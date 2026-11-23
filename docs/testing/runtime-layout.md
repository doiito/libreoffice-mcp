# 可复用测试程序与环境

复用程序、环境、适配副本和依赖缓存保存在本项目目录，不依赖/tmp中的唯一副本。
源码脚本保存在`scripts/`、`tests/`、`examples/`；sandbox扩展的规范来源是锁定基线、patch与来源清单。

| 项目路径 | 用途 |
|---|---|
| `.venv-agent` | 锁定MCP Python SDK、客户端辅助测试及实际Agent E2E |
| `test-runtime/acceptance-binaries/<sha256>/lomcp` | 已核对摘要的固定历史验收二进制；完整数据库发布门禁从当前构建报告自动选取x64静态ELF，显式`--server`也必须匹配，避免误用旧debug程序 |
| `test-runtime/tools/actionlint` | 离线工作流静态检查工具；记录实际版本/摘要，不依赖/tmp唯一副本 |
| `docs/testing/reference/parent-toolchain/<sha256>` | 已评审父工具链文本快照及后续差分，原父目录不修改 |
| `test-results/offline-build` | 当前schema v10双架构静态应用/安装器及`application-build.json`，旧参考报告单独保留 |
| `test-results/offline-release` | 当前schema v10双架构离线安装包、`packages.json`与摘要；正式索引指向当前两个包，历史引用的包保留 |
| `test-results/arm-qemu-functional` | 当前ARM Linux QEMU无网络、RustFS与MinIO功能记录 |
| `test-runtime/sandbox-overlays` | 按基线/补丁摘要定位的可复用sandbox源码；每次执行先复验所有文件，拒绝篡改、缺文件、额外文件或符号链接 |
| `test-runtime/sandbox-updates` | 最新工作树的开发合并副本；当前副本由document-channel-lock.json的development_worktree和各目录rebase.json标识，不直接修改用户原目录 |
| `test-runtime/sandbox-history` | 重基前开发副本，防止迁移时丢失已有实现 |
| `test-runtime/go-cache` | Go构建缓存 |
| `test-runtime/ccache` | 固定工具链与TLS/ring的C编译缓存，不依赖/root中的可写缓存 |
| `test-runtime/cargo-home` | 本地官方Cargo注册表缓存；不复制凭据文件 |
| `test-runtime/sandbox-channel-target` | 客体Rust检查与测试构建 |
| `test-runtime/sandbox-offline-fixtures` | 最新sandbox离线包测试使用的真实静态测试程序；按源码、编译器/平台/选项指纹缓存并核对摘要，避免每例重编同一程序 |
| `test-runtime/assets/agent-wheels` | 两架构的全部hash锁定CPython 3.11依赖 |
| `test-runtime/assets/arm-qemu` | 已固定摘要的ARM Linux QEMU系统测试资产 |
| `test-runtime/document-client` | 按sandbox/Go编译器/夹具指纹保存的跨语言源码与真实Go测试程序 |
| `test-runtime/document-client-target` | 父工程工具链构建的双架构静态Rust客户端测试程序 |
| `test-runtime/tools/qemu-aarch64-static` | ARM客户端功能测试工具；记录实际工具摘要与版本 |
| `test-runtime/native-document-lifecycle-runs` | 实际MCP创建/编辑/保存/另存及共通模板只读验证的隔离数据目录 |
| `test-runtime/word-sample-runs` | 七份真实参考模板MCP测试的独立一次性数据；复用脚本和原件在scripts及tests/word_samples |
| `scripts/observed_sdk.py` | 验收专用官方SDK透明流观察；固定方法/时间/错误码和stdio清理前只读摘要，原文不落盘 |
| `test-runtime/sdk-observation-runs` | SDK健康启动及受控SQLite写锁负例的一次性数据；实际门禁脚本为scripts/sdk_observation_e2e.py |
| `test-runtime/database-backends` | 正式数据库驱动/MCP验收的独立工作区与0600临时凭据；仅持有测试期间，退出清理。复用脚本在scripts/database_backends_e2e.py等项目源码 |
| `test-results` | 执行记录、安装包、诊断日志和验收结果 |

生成环境和缓存不进入源码发布，但测试程序的源码、锁文件、重建命令与门禁必须随项目交付。
系统生成的单次作业目录、Unix socket、测试数据和临时验收证书可使用临时目录；不能把复用程序只保存在那里。
历史证据保留当时实际执行路径，不能改写成未执行过的新路径；新验证记录使用项目内环境。

## 磁盘清理

用户于2026-11-02要求删除已经确认无用途的生成文件。可复用测试程序、离线下载依赖与工具链继续保存在项目；过时Cargo增量对象和旧离线构建的依赖中间产物可以重建，不需永久保留。清理前必须结束相关构建并独占对应profile的`.cargo-lock`，仅处理明确的生成目录；不清理源码、原始模板、最终ELF/安装器、安装包、数据库容器和验收记录，也不改其他项目。

本次使用项目内`test-runtime/tools/cleanup-unused-build-cache.py`和`cleanup-offline-intermediates.py`，删除63,071个native debug增量文件及108个旧离线构建中间目录。约25GiB被移除的缓存块计量包含部分仍由最终程序引用的硬链接，不等于精确物理释放量；`du`实测项目约61GiB降至36GiB，最终共享文件系统可用约50GiB。旧mimalloc目录出现未被保留清单覆盖的可执行文件时，守卫拒绝继续，该目录保持未清理；不为节省空间猜测其用途。失败原报告和[清理复核](../../test-results/maintenance/cleanup-review-20261102.json)分别保留，复核确认源码/模板和173个最终文件/构建记录的摘要未变。历史证据引用的中间缓存今后可能不存在，不能要求中间文件常驻来证明当时的验证；保留的最终程序和验收材料不受影响。

2026-11-03的后续清理先用`prune-superseded-debug-artifacts.py`生成并人工复核不可变计划，再删除213个已有同编译身份新版本替代的debug文件；[执行记录](../../test-results/maintenance/superseded-debug-cleanup-20261103T032329845817.json)确认受保护程序和源码摘要未变化，释放3,500,974,080字节。内容寻址验收副本由`prune-unreferenced-acceptance-binaries.py`独立管理：只接受“目录名等于唯一普通文件SHA-256”的目录，扫描维护中的源码、文档、测试与正式证据引用，计划到执行之间任何引用或文件变化都会拒绝删除；[执行记录](../../test-results/maintenance/unreferenced-acceptance-cleanup-20261103T032652717188.json)删除145个无引用副本、释放3,299,024,896字节，并保留25个有引用副本。两轮合计释放约6.33GiB分配空间，项目占用约29GiB降至23GiB；离线依赖、模板、安装包、正式证据和当前双架构构建缓存未清理。

后续交付点检查生成目录占用，在实际构建结束后删除确认无用的中间文件，不在构建或测试使用时并发删除。缓存删除本身不改变业务实现；通过摘要和输入指纹复核，不因此重复整套业务回归。遇到未知内容则保留并记录，禁止笼统删除整个`test-results`或`test-runtime`。

2026-11-07再次清理前确认本项目没有运行中的Cargo、Rust、Go编译。执行`python3 scripts/prune_build_cache.py`先预览明确的缓存目录，再执行`python3 scripts/prune_build_cache.py --apply`。本轮只删除debug的依赖对象/增量对象/示例/构建脚本缓存、旧离线构建target、sandbox及客户端构建target、Go缓存和三个sandbox合并工作树内的guest target，共50,493,816,832分配字节（约47.0GiB）；保留`target/debug/lomcp`、锁定sandbox源码、当前及候选工作树、固定验收二进制、安装包、测试日志和证据。逐项记录见[本轮清理报告](../../test-results/maintenance/build-cache-prune.json)。共享文件系统同时有其他活动，报告中的`df`前后差值不能全部归因于本项目清理。需要再次编译时由现有脚本在项目目录重建缓存。

2026-11-23再次盘点时，`test-results`在清理开始前仅有维护记录，先前离线安装包与原始验收报告已不在该目录；本轮未删除这些文件。当前真机验收必须先按源码重新构建或从可信备份恢复本轮对应的包和摘要，不能直接引用历史报告声称包仍可用。清理预览只列出`sandbox-channel-target`、`document-client-target`和`go-cache`三处可重建缓存，确认无本项目编译进程后执行`python3 scripts/prune_build_cache.py --apply`，移除7,827,664,896分配字节；报告为`test-results/maintenance/build-cache-prune-20261123T061759700342Z.json`。共享文件系统空闲量同时变化，不把全部增量归因于本项目。固定验收程序、离线依赖、锁定sandbox副本和发布仓库继续保留；缺失原始验收报告时不能仅凭当前源码引用扫描判定历史程序无用。

2026-11-10采用560文件sandbox新锁且正式重放通过后，仅删除四个无文档/证据引用的失败或被替代的三方合并候选，保留当前development_worktree、规范补丁、锁及旧版history。合计移除55,353,344个分配字节；逐目录记录见[候选清理报告](../../test-results/maintenance/sandbox-merge-candidate-prune.json)。

当前版KVM组件通过后，已把静态guest保留为`test-runtime/kvm-acceptance/08d2006c/artifacts/agent-init`并核对与构建报告摘要一致，再删除专用`cargo-target`中可重建的111,104,000个分配字节。内核、rootfs、验收包、测试程序、日志与原构建报告继续保留；见[构建中间产物清理记录](../../test-results/maintenance/kvm-build-intermediates-prune.json)。

2026-11-03用户再次要求节省磁盘后，第一轮只删除5,543个增量文件及31个单次测试ELF，共6,554,640,384分配字节（约6.10GiB），记录为[incremental](../../test-results/maintenance/incremental-cleanup-20261103T082753953218.json)和[ELF](../../test-results/maintenance/one-shot-test-cleanup-20261103T082854715793.json)。三后端验收稳定后再次删除4,671个增量文件及16个单次测试ELF，共4,972,064,768分配字节（约4.63GiB），记录为[incremental](../../test-results/maintenance/incremental-cleanup-20261103T111129855323.json)和[ELF](../../test-results/maintenance/one-shot-test-cleanup-20261103T111154919431.json)。两轮合计约10.73GiB可重建生成文件；共享盘其他任务同步占用，分配块删除计量与瞬时df差值分别记录。

`test-runtime/tools/prune-one-shot-test-executables.py`先生成待复核计划，再以`--apply <计划>`删除；只接受debug/deps内单链接普通ELF且必须匹配唯一Cargo test指纹。计划到执行的源码、模板、锁文件、当前服务二进制或候选元数据变化均拒绝删除。保留当前验收二进制、已引用的内容寻址验收副本、全部离线依赖/安装包、复用测试源码和验收证据；测试ELF需要时可由Cargo重建。

## 环境重建与验证

```sh
python3.11 -m venv .venv-agent
.venv-agent/bin/python -m pip install --no-index --only-binary=:all: --require-hashes --find-links test-runtime/assets/agent-wheels/x86_64 -r examples/agent-requirements.txt
.venv-agent/bin/python -m unittest discover -s examples/tests -p 'test_*.py'
.venv-agent/bin/python scripts/agent_e2e.py --server test-results/offline-build/target/x86_64-unknown-linux-musl/release/lomcp
python3 scripts/verify_sandbox_overlay.py
python3 scripts/verify_document_client.py
python3 scripts/verify_document_client_arch.py
python3 scripts/sync_sandbox_contract.py --check
python3 -m unittest discover -s integration/osv-sandbox/tests -p 'test_*.py'
```

新CI可显式传`verify_sandbox_overlay.py --allow-dependency-downloads`在独立目录按锁定 `go.mod` 和 Go 校验和数据库预取模块，并按 Cargo.lock 获取 Rust 依赖，随后以 `GOPROXY=off` 和锁定 vendor 运行组件回放；普通检查不自动下载。冷缓存仍执行 `go mod verify`，不能把缺模块当作验证通过。该 sandbox release 的 Go 回放固定 1.24.2；脚本在工具链版本不符时提前拒绝，CI 使用固定提交的 setup-go 安装同一版本。
脚本默认使用项目内Go缓存、Cargo缓存及客体target，可复用程序与缓存清理相互独立，缺失时按来源重建。

更新指定sandbox时先用`snapshot_sandbox.py`取得完整且两次核对一致的最新构建源，包括guest本地`runtime-allocator`、信任根和共享协议夹具；`test_snapshot_sandbox.py`防止这些离线构建输入再次遗漏，并拒绝符号链接构建输入。之后做三方合并、自评审与受影响验证，最后用`adopt_sandbox_snapshot.py`更新锁定归档。保留上游生产配置校验、离线加载器及其他新功能。仅Git HEAD未变不能说明工作树未更新；精确版本以source_tree_sha256及归档/补丁摘要为准。上游仍在变动时，`verify_sandbox_overlay.py --component-only`和`verify_document_client.py --frozen-snapshot`可复核锁定副本，默认完整门禁仍检查实时上游并拒绝漂移。

最新快照还收录Go集成测试所启动的SDK探针、OpenAPI及部署schema输入；文档端点的`api/contracts/document-extension.json`由受控补丁收集并进入可复现源码。正式组件门禁设置`PYTHONDONTWRITEBYTECODE=1`，防止测试生成的`__pycache__`破坏物化源码摘要。上游契约变化后先用`scripts/extend_sandbox_openapi.py`生成待评审文档扩展，再运行Go合约测试和`check-api-contract.py`，不能只改生成JSON。

文档同步门禁从实际Go声明生成[协议目录](../contracts/sandbox-document-v1.catalog.json)，核对HTTP路由、版本/大小常量、公开字段、CLI选项及本表路径。实现变化必须同步ADR、合约、操作说明、需求矩阵和门禁；生成目录通过不代表真实KVM/LO验收通过。

合约Markdown中的“实现声明目录”也由同一源码生成，门禁同时核对字段、大小及CLI选项；只更新JSON目录不能绕过正文检查。评审手写语义后运行`python3 scripts/sync_sandbox_contract.py --write`更新生成段落，再执行`--check`。14项sandbox集成测试覆盖陈旧字段/限制/选项、缺少取消围栏接口、协议版本错误、合并冲突与快照构建输入闭包，以及生成时保留手写正文和操作说明的回归。

跨语言夹具源码位于`integration/osv-sandbox/fixtures`，客户端驱动和真实TLS/HTTP测试位于`crates/lo-bridge`。公开测试证书可由项目内脚本重建，不用于生产信任；测试退出前等待并检查Go子进程结果。双架构客户端门禁验证编译和实际QEMU功能，不引入ARM真机安装门槛。

S3累计时限的复用程序为`scripts/s3_budget_cases.py`，同一套检查也由`s3_fault_e2e.py`执行并纳入RustFS/MinIO CI。直接运行`.venv-agent/bin/python scripts/s3_budget_cases.py --provider rustfs`可定向诊断；只使用新建隔离bucket。raw MCP EOF检查自行启动并等待自己的服务进程，成功路径不发终止信号，不依赖SDK清理进程来证明关闭完成。

生命周期采集在`scripts/service_diagnostics.py`，只保留固定字段及有界摘要，不保存未知stderr原文。`s3_budget_cases.py --diagnostic-shutdown`是受控SQLite写锁负例；仅可销毁数据库/文档数据使用系统临时目录，以隔离测试准备与共享项目磁盘压力，复用程序、SDK、认证材料及记录仍在项目。完整S3故障入口也包含该负例。正常准备按60秒启动预算，故意测试累计启动中止时仍使用5秒；1秒关闭时限不放宽。
