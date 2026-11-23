# 真机使用与验收手册

本手册面向 x86_64 Linux 验收机。ARM64 的自动门禁是静态编译与 ARM Linux QEMU 功能测试；ARM64 真机安装由使用者按同一安装步骤手工记录。当前 `.run` 是 `production_release=false` 的应用快照，已实现原生 DOCX 的 MCP、Agent、离线安装与可选 RustFS/S3；**Firecracker 客体中的 LibreOffice、MCP 到持久 broker 的完整连接、真实 LO 并行文档业务及跨数据库 schema 一致恢复尚未验收**。不要把 `/dev/kvm` 可用、sandbox policy 可达或旧版组件夹具通过记为整机通过。以[需求矩阵](../requirements/matrix.md)、[门禁清单](agent-gates.json)和[发布版 sandbox 集成状态](../../integration/osv-sandbox/README.md)判定交付范围。

## 1. 准备与隔离

验收机使用专用普通账户，准备该账户独占的绝对路径，例如 `/srv/lomcp-acceptance`，其父目录应已由管理员创建并授权。安装前保留足够空间容纳安装包、至少两个版本、工作区和生成文档。将验收机地址、SSH 凭据、业务模板、数据库/S3 凭据和私钥只保存在受控环境，不写入仓库、命令行参数或验收报告。不要在其他团队共用的 sandbox 工作树、cgroup 或数据目录中操作。

在验收机执行：

```sh
uname -m                         # x86_64；ARM64 为 aarch64
id
df -h /srv/lomcp-acceptance
test -c /dev/kvm && echo KVM-device-present
test -r /dev/kvm && test -w /dev/kvm && echo KVM-accessible
stat -c '%a %U %G' /dev/kvm
```

最后三项仅为 Firecracker 宿主前置检查。KVM 不可用时仍可验收原生 MCP/离线包，但 Firecracker 项必须记录 `blocked`。真实 sandbox 还需按其发布文档检查 Firecracker、jailer、内核/rootfs、cgroup v2、受控网络与 mTLS；本应用包不包含这些资产，也不安装宿主证书。使用独立验收 CA 和临时证书，不复用过期证书；证书更新后再核对服务端名称、有效期与信任链。

建议记录验收机系统版本、架构、内核、`/dev/kvm` 权限、磁盘余量、测试时间和安装包 SHA256。原始日志与文档留在私有验收目录，公开记录只保留必要的脱敏摘要。

## 2. 选择并传送离线包

在构建/受控项目目录查看 `test-results/offline-release/packages.json`，只选其中与验收机 `uname -m` 相同的**当前** `.run`。同目录可能保存历史包，不能按文件修改时间或通配符任意选包。将所选 `.run`、可信渠道提供的对应 SHA256 行和必要的合成测试脚本传送到验收机独立的 `incoming/`。公开 GitHub 源码不包含本地生成的 `.run`、外部模板、私有测试资产或原始验收报告；需要重建包时参照[离线构建说明](../../deploy/offline/BUILD.zh-CN.md)，不能将 GitHub 检出当作已签名的产品包。

截至2026-11-23本项目工作区的`test-results/offline-release`已缺失；当前不可直接从该目录取包进行真机安装。先按构建说明重新生成当前源码绑定的制品，或从可信备份恢复包与原摘要并重新核验，不能拿历史文件名或报告替代当前制品。

在验收机的 `incoming/` 中，只保留本轮所选包，并将其一行摘要存为 `SHA256SUMS.selected`：

```sh
cd /srv/lomcp-acceptance/incoming
sha256sum -c SHA256SUMS.selected
set -- lomcp-*-x86_64-*.run
test "$#" -eq 1 && test -f "$1" || exit 1
PACKAGE="$PWD/$1"
chmod 700 "$PACKAGE"
"$PACKAGE" verify > /srv/lomcp-acceptance/package-verify.json
python3 -c 'import json; p="/srv/lomcp-acceptance/package-verify.json"; x=json.load(open(p)); assert x["status"] == "verified" and x["bundle"]["architecture"] == "x86_64" and x["bundle"]["production_release"] is False; print(x["status"], x["bundle"]["release"])'
```

ARM64 手工安装时将文件匹配、架构断言都改为 `aarch64`。`verify` 会打印完整逐文件清单，重定向到私有文件即可。SHA256 用于完整性，不代替可信交付或数字签名；报告中的包名、摘要、架构、schema 与运行二进制必须相互对应。

## 3. 安装、配置与状态

以下路径均由专用账户拥有，`prefix` 与 `state` 不重叠、没有符号链接；路径字符限制、权限及完整升级规则见[安装说明](../../deploy/offline/INSTALL.zh-CN.md)。

```sh
APP=/srv/lomcp-acceptance/app
STATE=/srv/lomcp-acceptance/state
"$PACKAGE" install --prefix "$APP" --state "$STATE"
"$PACKAGE" status --prefix "$APP"
"$APP/bin/lomcp" --version
"$APP/bin/lomcp" inspect-metadata-schema --config "$STATE/config.toml"
```

首次安装且尚未运行 MCP 时，SQLite schema 检查可以报告 `uninitialized`；首次服务启动后应变为活动 schema。配置在 `state/config.toml`（0600），工作区在 `state/data`（私有目录）。默认 `database.backend=sqlite`、本地文档存储、`lo_bridge.workers=2`。按需要修改 `workers` 后重启 stdio 服务；该值是未来 LO 进程全局并行上限，**现有原生文档 worker 并行结果不构成 LO 并行证明**。未接通的 sandbox endpoint、证书和令牌不要为了取得“通过”结果而填入虚构值。默认 LLM 关闭，不需要模型密钥。

MCP 使用 stdio：Agent 将 `"$APP/bin/lomcp-serve"` 配为启动命令，由 Agent 持有 stdin/stdout；不要把它当作独立 HTTP 守护进程启动。程序 stdout 仅用于 JSON-RPC，诊断信息不要重定向进协议流。一次工作区只运行一个服务实例。客户端应先读取 `lomcp://config`、发现工具及其 schema，再决定可用操作；`sandbox_document_io=false` 时不要提交 PDF/LibreOffice 转换。

## 4. 原生 DOCX 与 Agent 真机功能测试

可选的 Agent 示例需要验收机已有 CPython 3.11、venv/pip；服务和安装器本身不依赖 Python。离线 wheelhouse 已包含在安装包。以下命令在验收机执行：

```sh
python3.11 -m venv /srv/lomcp-acceptance/agent-env
/srv/lomcp-acceptance/agent-env/bin/python -m pip install --no-index --only-binary=:all: --require-hashes --find-links "$APP/current/agent/wheels" -r "$APP/current/agent/requirements.txt"
/srv/lomcp-acceptance/agent-env/bin/python "$APP/current/agent/agent_mcp.py" --help
```

从公开源码的 `examples/create_demo.py` 和 `examples/agent-records.example.json` 复制这两个**合成**测试输入到验收机；它们不含用户业务模板。在验收机创建合成模板并只把副本导入私有 inbox：

```sh
python3.11 ./create_demo.py /srv/lomcp-acceptance/fixture-generated
install -d -m 700 "$STATE/data/tenants/local/inbox"
install -m 600 /srv/lomcp-acceptance/fixture-generated/template.docx "$STATE/data/tenants/local/inbox/template.docx"
sha256sum "$STATE/data/tenants/local/inbox/template.docx" > /srv/lomcp-acceptance/template.before.sha256
/srv/lomcp-acceptance/agent-env/bin/python "$APP/current/agent/agent_mcp.py" \
  --server "$APP/bin/lomcp" --config "$STATE/config.toml" \
  --template template.docx --records ./agent-records.example.json \
  > /srv/lomcp-acceptance/agent-results.json
cd /srv/lomcp-acceptance
sha256sum -c template.before.sha256
python3 -c 'import json; x=json.load(open("agent-results.json")); r=x["results"]; assert len(r)==3 and len({v["artifact"]["id"] for v in r})==3 and all(v["state"]=="succeeded" for v in r); print("three distinct DOCX artifacts verified")'
```

示例会在一个真实 MCP 会话内分析模板、提交三份独立填充作业、轮询并返回作业 ID/产物 ID/SHA256；不输出填充值。再次以相同模板和记录运行，应复用幂等作业与产物。把 `agent-results.json` 与 SHA256 记录留在私有目录；检查 `state/data/tenants/local/outputs/<产物ID>` 的大小和摘要与结果一致。供人工打开的 DOCX 请复制到独立审阅目录，勿改 inbox 原件或工作区文件。更严格的 MCP 分块下载、块/整件 SHA256 与独立 ZIP/XML 校验可在具备源码和锁定 SDK 的受控验收机运行：

```sh
.venv-agent/bin/python scripts/agent_e2e.py --server "$APP/bin/lomcp"
.venv-agent/bin/python scripts/document_operations_e2e.py --server "$APP/bin/lomcp" --require-rich-content
```

这些脚本使用项目内的独立测试工作区；公开检出缺少用户参考语料时，依赖该语料的检查会跳过，跳过不能记为通过。`lo_document` 已有 `info/extract_text/bookmarks/edit/edit_blocks/create/save/save_as/open/list`，`lo_template` 可分析/验证，`lo_fill` 生成独立新文档；操作请求、前置 SHA、版本条件和分块导出见[DOCX 操作合约](../contracts/document-operations.md)与[统一 Agent Skill](../../skills/lomcp/SKILL.md)。编辑先产生草稿，`save`/`save_as` 才登记命名版本；不得以模板 inbox 别名作保存目标。共通模板应在操作前后逐字节同 SHA。

## 5. 真实模板与外部消费者审阅

只在有使用授权的私有验收环境放置参考模板，不把模板、文件名列表或原文上传 GitHub。受控源码树的 `tests/word_samples` 与 `tests/word_samples.manifest.json` 匹配时，执行：

```sh
.venv-agent/bin/python scripts/word_samples_e2e.py --server "$APP/bin/lomcp"
```

该脚本覆盖七份有/无业务书签的原件，做读取、书签分页、编辑、下载及原件 SHA/结构保护。`_GoBack` 等编辑器位置书签不是业务字段；无业务书签时按经核对的段落/精确原文定位。若已准备固定的 LibreOffice 消费者容器，可按[样本说明](word-samples.md)执行 `scripts/lo_consumer_e2e.py`；它验证外部 LibreOffice 能打开及导出，仍不等于 sandbox 客体中的 LO 已接通。

人工 Word/WPS 审阅应逐份打开**源模板与独立输出**，记录是否出现修复提示、文本/图片/列表/表格/页眉页脚/分页变化及书签可见性。源模板不得重存。需要纳入 `word-samples-consumer` 门禁时，按 `scripts/word_consumer_acceptance.py` 的 v1 JSON 格式在私有 `test-results/external-consumer/word-samples.json` 记录每个 manifest 条目的原始 SHA、所用消费者及 `opened/content_reviewed/formatting_reviewed/bookmarks_reviewed` 四项布尔检查，再运行该校验器；没有实际审阅不得填 `passed`。

## 6. 可选 RustFS、数据库与失败恢复

本地存储和 SQLite 是最简基线。新建独立工作区才能选择 S3；不要把已有本地工作区直接改为 RustFS/MinIO。复制[配置样例](../../config/lomcp.s3.example.toml)并在私有 `state/config.toml` 中设置 endpoint、bucket、独立 prefix、TLS/CA 和服务账户可读的 0600 JSON 凭据文件。凭据不在 Agent 参数、TOML 或日志里。RustFS/MinIO 为外部服务，本 `.run` 不安装它们。配置、身份绑定、恢复与故障边界见[存储合约](../contracts/document-storage.md)。已有 PostgreSQL/MariaDB 部署同样需要私有凭据与实际 schema 检查；业务 SQL 的可移植约束见[SQL99 合约](../contracts/database-portability.md)。

验收恢复时，以同一幂等键重试/查询，检查服务重启后的作业和产物摘要；遇到状态不明的存储写入先按权威作业状态对账，不能换新键盲目再提交。安装、回滚、卸载前停止 Agent 与 stdio 服务，备份整个 `state`、数据库和对象存储命名空间，再用相同 `prefix/state` 执行安装器。服务运行中切换应被拒绝；`status` 仍可只读查询。当前安装器只允许同 schema 版本切换，跨 schema 完整恢复门禁仍为 `planned`，不要用同 schema 回滚替代。

## 7. Firecracker/LibreOffice 验收记录与判定

本项目锁定的 GitHub sandbox 来源是 [`release/2026.11.17`](https://github.com/doiito/agent_sandbox/tree/release/2026.11.17)；同提交的 `v2026.11.17` 是标签。受控项目环境可执行 `python3 scripts/check_sandbox_release.py --check`、`python3 scripts/check_sandbox_github_source.py` 和 `python3 scripts/verify_sandbox_overlay.py` 复核签名发布包/源码兼容性/派生组件。这些检查及历史 KVM 文件 I/O 夹具均**不**证明当前派生版的完整 LO 业务；详情见[集成说明](../../integration/osv-sandbox/README.md)。

`firecracker-lo-parallel` 在[门禁清单](agent-gates.json)中仍为 `planned`，所列 `scripts/firecracker_acceptance.py --require-document-io` 是未实现的目标入口，**现在不要把它当成可运行测试命令**。待 MCP 提供者、签名最小 Linux 客体中的 LO、派生版真实 KVM、离线运行资产及入口全部接通后，至少应在专用 cgroup/目录中验证：两份不同 DOCX 同时转换且 `workers=2` 时活跃 LO 不超过 2；第三份排队并可取消；多个 Agent 会话共享上限；超时/故障后 Firecracker/VMM/cgroup 和临时文档回收；原件不变；PDF/DOCX 下载摘要与人工打开一致；重启后幂等恢复。再将 `workers` 改为 1 重启，证明全局上限确实生效。测试记录必须包含派生源码、客体/kernel/rootfs/LO/Firecracker 摘要、配置、证书信任、输入/输出摘要、并发峰值、退出码与清理结果。当前无法执行这项整机验收，状态应记为 `pending`，不能推断通过。

## 8. 本轮验收结论与清理

逐项记录 `pass/fail/blocked/not-run`、实际命令、退出码、制品/输入/输出 SHA256、验收机架构和证据位置。至少分别判定：包摘要及 `verify`、安装/`status`、三份独立 Agent 文档、模板原件不变、重启幂等、真实模板与外部消费者、RustFS/数据库（若配置）、KVM 前置、Firecracker/LO 并行、跨 schema 恢复。`blocked` 与 `not-run` 不算通过；只有完整发布门禁和需求矩阵全通过才可称为生产验收完成。

保留本轮安装包摘要、必要日志与报告后，可删除已确认无用途的临时副本和失败产物；不要删除原始模板、工作区权威数据、可复用测试程序、当前包及被证据引用的结果。项目内可复用程序保存在 `scripts/`/`tests/`/`examples/` 和 `test-runtime/`，不要只放 `/tmp`。向 GitHub 发布前按[公开发布边界](PUBLICATION.md)审计暂存区，私有数据及原始证据不上传。
