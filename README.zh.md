# lomcp

<div align="center">

**Rust 原生 DOCX 引擎与 MCP 服务，面向可审计的文档自动化**

[![Star on GitHub](https://img.shields.io/github/stars/doiito/libreoffice-mcp?style=flat)](https://github.com/doiito/libreoffice-mcp)

[![Rust](https://img.shields.io/badge/Rust-1.94.1-orange.svg)](https://www.rust-lang.org/)
[![MCP](https://img.shields.io/badge/MCP-stdio-blue.svg)](docs/contracts/mcp-native-v1.md)
[![DOCX](https://img.shields.io/badge/DOCX-native%20OOXML-green.svg)](docs/contracts/document-operations.md)
[![SQL99](https://img.shields.io/badge/SQL-SQL%3A1999%20portable-purple.svg)](docs/contracts/database-portability.md)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Status](https://img.shields.io/badge/status-pre--release-orange)](docs/requirements/matrix.md)

[**English**](README.md) · [**中文**](README.zh.md) · [**日本語**](README.ja.md)

</div>

---

**开发状态：** lomcp 以生产级为目标，但尚未通过完整生产发布门禁。Rust 原生 DOCX 引擎、MCP stdio 服务、持久作业存储、存储后端、默认关闭的 LLM 建议流程以及双架构离线安装器已经实现，并在组件级和真实进程级完成验证；LibreOffice/Firecracker 转换、Word/WPS/LibreOffice 视觉兼容、HTTP 鉴权与租户、性能基准及若干原范围能力仍待完成。当前状态以[需求跟踪矩阵](docs/requirements/matrix.md)和[交付记录](docs/delivery/README.md)为准。

---

## 📖 什么是 lomcp？

**lomcp** 不把 DOCX 当作办公套件背后的黑盒，而是把它当作可被程序精确读写的一等文档格式。确定性模板引擎使用 Rust 实现，不依赖 LibreOffice 或 LLM，并且保留所有不允许修改部件的原始字节。Model Context Protocol（MCP）服务在其上提供持久作业、能力受限工作区、内容寻址产物和可审计编辑操作，让 AI Agent 可以安全处理真实业务文档。

> “先让确定性 Rust 引擎完成文档填充，只在确实需要转换时隔离调用重量级办公运行时。”

### 为什么这样设计？

| 问题 | lomcp 的做法 |
|------|--------------|
| 模板填充通常依赖桌面办公进程 | 纯 Rust OOXML 引擎；分析、填充、读取、编辑和创建都不需要 LibreOffice |
| 简单搜索替换 XML 会破坏无关格式 | 基于真实节点的字节补丁写入，只读部件解压字节严格一致，并带结构守卫 |
| Agent 会重试、断连或批量中途取消 | 持久作业、稳定幂等键、取消、TTL 与重启恢复 |
| 恶意上传可能逃逸工作区 | 能力受限私有目录、不可变 CAS、有界 ZIP/XML 解析和严格包校验 |
| LLM 建议可能悄悄改动文档 | 默认关闭；显式 opt-in、精确标签白名单、风险策略、私有审计和最终确认 |
| 文档存储超出单机容量 | 本地或 S3 兼容存储（RustFS/MinIO），默认 SQLite，支持 PostgreSQL/MariaDB 与可移植 SQL 子集 |

---

## 🔧 亮点速览

### 1. 确定性 DOCX 填充 — 无需 LibreOffice
分析模板，跨任意 Run 分裂定位标签，并用原始字节补丁完成填充。未修改部件保持解压后的精确字节。标签可跨 Run 匹配，支持中文、蛇形、驼峰、点号命名以及自定义分隔符。

### 2. 类型化富值
`lo_fill` 支持 `text`、`text_lines`、`date`、`number`、`bool`、`choice`、`image`、`list` 以及块使用的 `rows`。数值使用精确十进制舍入，不经过二进制浮点。日期支持 ISO 输入和 en-US/en-GB、zh-CN/TW/HK、de-DE、fr-FR 的本地化格式。

### 3. 内容控件与结构化模板
原生支持纯文本、日期、下拉列表、组合框、Office 2010 复选框和图片内容控件（SDT）。显式 `each`/`if` 块支持两层嵌套的行数据与条件，并带结构保护。列表值继承模板编号和段落样式。

### 4. 图片、书签与文档编辑
PNG/JPEG 图片经过校验、规范化，并按几何尺寸和许可元数据注入。书签可生成清单，并依据输入 SHA 与精确原文按部件/名称定位编辑。`lo_document.edit` 执行原子内联编辑和可选 Run 字符格式；`edit_blocks` 支持段落和表格的插入、替换、删除，并支持窄安全子集的跨段书签替换。

### 5. 完整原生文档生命周期
使用类型化段落、样式、列表、表格、页眉、页脚和页面设置创建 DOCX。把逻辑内容和书签读取为不可变、可分页的 NDJSON 快照。打开、列举、保存和另存版本化文件，并进行乐观版本检查。共享模板始终只读，每次填充都生成独立产物。

### 6. 持久作业与工作区
每次原生分析、填充和文档操作都有持久 job ID。`sync`、`auto`、`async` 共用同一个作业；`lo_job` 支持状态、结果、取消和分页列表。工作区提供私有目录、不可变 CAS、租约、幂等、取消所有权、配额和 TTL 清理。

### 7. 可插拔存储与元数据后端
元数据默认使用 SQLite，并通过可移植 SQL:1999 共享子集支持 PostgreSQL 和 MariaDB。文档字节可存放在能力受限的本地存储或 S3 兼容对象存储中，包括 RustFS 和 MinIO，并带恢复围栏与完整性校验。

### 8. 标准 MCP 接口
stdio 服务基于官方 Rust MCP SDK（`rmcp`），提供 8 个可发现工具、资源和 Prompt。能力通过 `lomcp://config` 动态发现；未实现操作明确返回不可用错误，而不是伪装成功。大结果受预算限制，或通过游标分页读取。

### 9. 默认关闭、可审计的 LLM 建议
LLM 执行采用失败关闭策略，默认禁用。管理员启用 Provider 后，`lo_fill.preview` 必须带 `opt_in=true` 和精确标签白名单；高风险值不能自动采用。`lo_fill.generate` 绑定原 preview 作业和已确认值，并带持久预算、私有审计、缓存认领与最终授权。

### 10. 隔离的 LibreOffice 路径
`lo-bridge` 提供有界 worker 池和面向 Firecracker/KVM/Linux 后端的沙箱文档通道与 Rust mTLS 客户端。不启用宿主 `soffice` 回退。在沙箱文档通道和清理验收通过前，`lo_convert` 明确保持不可用。

### 11. 离线双架构分发
当前应用快照以静态 musl 可执行文件构建，支持 x86_64 与 aarch64，并使用 mimalloc。离线安装器校验包完整性、安装到私有目录、检查 schema 兼容性，并在无网络环境下支持升级、回滚、状态查询和卸载。

### 12. 面向 Agent 的示例与统一 Skill
可分发 [Agent Skill](skills/lomcp/SKILL.md)、锁定依赖的 Python MCP SDK 示例、批量工作流脚本、显式 legacy 握手说明以及每个操作的合约，让真实 Agent 无需隐藏宿主路径即可安全接入。

---

## 🏗️ 架构

```mermaid
flowchart LR
    Agent["AI Agent / MCP 客户端"] -->|"stdio JSON-RPC"| Server["mcp-server<br/>8 个工具 · 资源 · Prompt"]
    Server --> Runtime["lomcp-runtime<br/>worker · 持久作业 · LLM 建议"]
    Runtime --> Engine["docx-template<br/>原生 OOXML 引擎"]
    Runtime --> Jobs["job-store<br/>SQLite / PostgreSQL / MariaDB"]
    Runtime --> Workspace["workspace<br/>私有 CAS · 本地 / S3 存储"]
    Runtime --> Suggest["lomcp-suggest<br/>Provider 协议 · 预算 · 审计"]
    Runtime --> Bridge["lo-bridge<br/>LO 池 · 沙箱 mTLS 客户端"]
    Bridge -. "验收前预留" .-> Sandbox["Firecracker/KVM/Linux<br/>LibreOffice 通道"]
    CLI["lomcp-cli<br/>CLI + serve"] --> Server
    CLI --> Engine
    Installer["lomcp-installer<br/>离线安装 / 校验 / 回滚"] --> CLI
```

| Crate | 职责 |
|-------|------|
| `docx-template` | 有界 DOCX 解析、分析、填充、编辑、图片、块、列表与包安全 |
| `mcp-server` | MCP stdio 传输、工具 Schema、资源、Prompt 与能力发现 |
| `lomcp-runtime` | 受监督原生 worker、持久作业编排、维护与 LLM 工作流 |
| `job-store` | 事务性作业/文件元数据、schema 迁移、租约、幂等与私有审计 |
| `workspace` | 能力受限私有目录、不可变 CAS、本地和 S3 兼容存储 |
| `lomcp-config` | CLI、服务与 worker 共享的校验后运维配置 |
| `lo-bridge` | 有界 LibreOffice worker 池与沙箱文档传输 |
| `lomcp-suggest` | LLM Provider 协议、上下文预算、回执与建议策略 |
| `lomcp-cli` | `lomcp` 命令行引擎以及 `lomcp serve --config FILE.toml` |
| `lomcp-installer` | 离线包校验、schema 感知激活与原子安装/回滚 |
| `allocator-policy` | 静态 musl 可执行文件锁定的 mimalloc v2 回收策略 |

---

## 🚀 快速开始

### 环境要求

- 使用 `rust-toolchain.toml` 指定的 Rust 工具链（当前 1.94.1）
- 完整 stdio/工作区流程需要 Linux（Windows 工作区在等价 ACL 和目录持久性完成前会明确拒绝启动）
- 可选：Python 3.11+ 与 `examples/agent-requirements.txt` 中的锁定依赖，用于运行 Agent 示例

### 构建并试用原生引擎

```bash
git clone https://github.com/doiito/libreoffice-mcp.git
cd libreoffice-mcp

cargo build --locked -p lomcp-cli

# 生成合成演示模板、值和本地工作区
python3 examples/create_demo.py /tmp/lomcp-demo

# 不依赖 LibreOffice 完成分析、填充、信息和文本提取
cargo run --locked -p lomcp-cli -- analyze /tmp/lomcp-demo/template.docx
cargo run --locked -p lomcp-cli -- fill \
  /tmp/lomcp-demo/template.docx \
  /tmp/lomcp-demo/values.json \
  /tmp/lomcp-demo/output.docx
cargo run --locked -p lomcp-cli -- info /tmp/lomcp-demo/template.docx
cargo run --locked -p lomcp-cli -- extract-text \
  /tmp/lomcp-demo/template.docx /tmp/lomcp-demo/content.jsonl
```

CLI 拒绝覆盖已有输出。使用 `--options FILE.json` 可配置分隔符、富值默认值、locale、`dry_run` 和资源上限。

### 启动 MCP 服务

```bash
cp config/lomcp.example.toml config/lomcp.toml
# 按需修改工作区根目录和其他运维配置

cargo run --locked -p lomcp-cli -- serve --config config/lomcp.toml
```

`lomcp serve` 通过 stdio 提供 MCP，stdout 只输出 JSON-RPC。把模板放入配置的租户 inbox（例如 `lomcp-data/tenants/local/inbox/`），随后让 Agent 通过 `lomcp://config` 和 `tools/list` 发现实际能力。

### 运行 Agent 示例

```bash
python3.11 -m venv .venv-agent
.venv-agent/bin/python -m pip install --require-hashes -r examples/agent-requirements.txt

.venv-agent/bin/python examples/agent_mcp.py \
  --server target/debug/lomcp \
  --config config/lomcp.toml \
  --template template.docx \
  --records examples/agent-records.example.json
```

批量流程、LLM preview/确认/generate、内联编辑、块编辑、图片注入、列表填充和存储行为见 [examples/AGENT.md](examples/AGENT.md) 与 [lomcp Skill](skills/lomcp/SKILL.md)。

---

## 🧰 MCP 能力面

| 工具 | 操作 | 状态 |
|------|------|------|
| `lo_template` | `list`、`analyze`、`validate` | 已实现 |
| `lo_fill` | `fill`；启用 LLM 后支持 `preview`、`generate` | 已实现 |
| `lo_document` | `info`、`extract_text`、`bookmarks`、`edit`、`edit_blocks`、`create`、`save`、`save_as`、`open`、`list` | 已实现；`merge`/`diff` 预留 |
| `lo_job` | `status`、`result`、`cancel`、`list` | 已实现 |
| `lo_convert` | 通过沙箱运行时转换 | LibreOffice/Firecracker 验收前预留 |
| `lo_spreadsheet` | 表格读写 | 预留 |
| `lo_presentation` | 演示文稿信息/填充 | 预留 |
| `lo_pdf` | PDF 合并/拆分/渲染/水印 | 预留 |

关键资源：

- `lomcp://config` — 脱敏后的生效配置和能力
- `lomcp://templates/{sha256}/tags{?cursor}` — 绑定版本的分页模板标签元数据
- `lomcp://documents/{job_id}/text{?cursor}` — 不可变逻辑文本快照
- `lomcp://documents/{job_id}/bookmarks{?cursor}` — 不可变书签清单
- `lomcp://outputs/{id}?offset=N&length=M` — 有界产物分块
- `lomcp://diagnostics/io` — 有界 I/O 活动诊断（启用时）

协议细节与已知边界见[原生 MCP 合约](docs/contracts/mcp-native-v1.md)和[DOCX 操作合约](docs/contracts/document-operations.md)。

---

## 🗺️ 路线图

**当前 — 原生 DOCX 与 MCP 核心**
- 确定性模板分析/填充、富值、SDT 控件、`each`/`if` 块、图片和列表
- DOCX 创建/读取/编辑/保存生命周期，含书签、内联编辑和块编辑
- 持久作业、私有工作区、SQLite/PostgreSQL/MariaDB 元数据、本地/S3 对象存储
- 默认关闭的可审计 LLM 建议流程，以及 Agent Skill 与示例
- 双架构离线安装器快照

**下一步 — 运行时与兼容性门禁**
- Firecracker/KVM/Linux LibreOffice 文档通道与 `lo_convert` 验收
- 真实 Word/WPS/LibreOffice 打开与视觉保真矩阵
- 大模板与批量任务的性能目标和可复现基准
- 跨 schema 备份恢复与回滚验证

**后续 — 完整原范围**
- HTTP 传输、鉴权、租户、配额与限流
- 表格、演示、PDF 模块、合并/对比与高级控件
- 完整资源通知、审计/指标、孤立文件回收和报告分页
- 覆盖全部需求的生产发布门禁

---

## 📚 文档

| 主题 | 链接 |
|------|------|
| 优化架构与范围 | [docs/architecture/optimized-design.md](docs/architecture/optimized-design.md) |
| 需求与追踪矩阵 | [docs/requirements/matrix.md](docs/requirements/matrix.md) |
| 架构决策记录 | [docs/adr/README.md](docs/adr/README.md) |
| 分批交付记录 | [docs/delivery/README.md](docs/delivery/README.md) |
| 原生 MCP 合约 | [docs/contracts/mcp-native-v1.md](docs/contracts/mcp-native-v1.md) |
| DOCX 操作合约 | [docs/contracts/document-operations.md](docs/contracts/document-operations.md) |
| 内联编辑、块编辑、模板块 | [docs/contracts/inline-edit.md](docs/contracts/inline-edit.md)、[docs/contracts/block-edit.md](docs/contracts/block-edit.md)、[docs/contracts/template-blocks.md](docs/contracts/template-blocks.md) |
| 图片、列表、SDT | [docs/contracts/images.md](docs/contracts/images.md)、[docs/contracts/template-lists.md](docs/contracts/template-lists.md) |
| 文档存储 | [docs/contracts/document-storage.md](docs/contracts/document-storage.md) |
| LLM 建议 | [docs/contracts/llm-suggestions.md](docs/contracts/llm-suggestions.md) |
| 数据库可移植性 | [docs/contracts/database-portability.md](docs/contracts/database-portability.md) |
| 沙箱文档通道 | [docs/contracts/sandbox-document-v1.md](docs/contracts/sandbox-document-v1.md)、[docs/contracts/rust-sandbox-client.md](docs/contracts/rust-sandbox-client.md) |
| I/O 诊断 | [docs/contracts/io-activity.md](docs/contracts/io-activity.md) |
| Agent Skill 与示例 | [skills/lomcp/SKILL.md](skills/lomcp/SKILL.md)、[examples/AGENT.md](examples/AGENT.md) |
| 离线安装与构建 | [deploy/offline/INSTALL.zh-CN.md](deploy/offline/INSTALL.zh-CN.md)、[deploy/offline/BUILD.zh-CN.md](deploy/offline/BUILD.zh-CN.md) |
| 公开仓库发布边界 | [docs/testing/PUBLICATION.md](docs/testing/PUBLICATION.md) |
| 回归策略与运行布局 | [docs/testing/regression-strategy.md](docs/testing/regression-strategy.md)、[docs/testing/runtime-layout.md](docs/testing/runtime-layout.md) |

---

## 🤝 参与贡献

欢迎参与贡献。

- **报告问题：** [GitHub Issues](https://github.com/doiito/libreoffice-mcp/issues)
- **提出改动：** 先创建 issue，说明需求、合约影响与验证计划
- **提交 PR：** fork → 功能分支 → 向 `main` 提交 PR

```bash
bash scripts/verify.sh core   # fmt、clippy、Rust 测试与 Python 门禁
bash scripts/verify.sh docs   # 需求、追踪矩阵与合约门禁
```

请勿提交本地验收报告、用户文档语料、私钥、凭据、开发机路径或内网 IP 地址。仓库发布门禁会检查这些边界。

---

## 📄 许可证

采用以下任一许可证授权：

- Apache License, Version 2.0 — [LICENSE-APACHE](LICENSE-APACHE)
- MIT License — [LICENSE-MIT](LICENSE-MIT)

由你选择。

---

<div align="center">

如果这个项目对你有帮助，欢迎 Star ⭐，一起为 AI Agent 构建可信赖的文档层。

[![GitHub stars](https://img.shields.io/badge/GitHub%20Stars-doiito%2Flibreoffice--mcp-blue?style=social)](https://github.com/doiito/libreoffice-mcp)

</div>
