# ADR-0053：Python Agent 固定当前 MCP 握手模式

状态：接受。2026-11-04。适用于本服务的官方 Python MCP SDK 客户端；独立 Inspector 和专门的协议探测测试保留各自入口。

## 背景

服务端固定 rmcp 协议集合至 2025-11-25，使用 `initialize` 握手。锁定的 Python SDK 默认 `mode="auto"` 先发送新版 `server/discover`，再回退到 `initialize`。当前静态应用 ELF 上，完整数据库门禁和单独 SQLite MCP 流程观察到 SDK `initialize` 超时；独立 Inspector 的直接初始化通过，同一 SQLite 工作流改用 SDK `mode="legacy"` 后通过。已有历史初始化超时仍不能仅凭这一观察完成根因归档。

## 决策

- Agent 示例和调用本服务的业务验收客户端显式传 `mode="legacy"`。此模式由锁定 SDK 提供，直接执行当前服务支持的 `initialize`，仍通过正式 SDK 的工具、资源和提示接口。
- 默认服务启动预算为60秒，SDK客户端读等待应至少覆盖它；当前示例和业务验收使用75秒作为有界上限，文档作业的独立轮询/业务时限保持原值。运维若提高服务启动预算，需同步核对客户端连接等待。
- `sdk_observation_e2e.py` 保留健康 `auto` 探测及受控 `legacy` 超时负例，用于发现 SDK 自身协议行为变化；独立 Inspector 继续验证服务端原始 stdio 互操作。
- 不通过增加业务作业时限、静默重试或跳过初始化来掩盖故障。服务未来支持现代发现协议时，须更新协议合约、Agent 示例、Skill 和双模式互操作门禁后再改变此设置。

## 验收与边界

验证当前静态 ELF 的 SDK `legacy` SQLite MCP 完整文档流程、Agent 示例、断网离线安装、三数据库矩阵及独立 Inspector。先前`auto`及`legacy`在完整矩阵中均出现过初始化超时，说明探测模式不是唯一原因；30秒客户端等待短于60秒服务启动预算是另一处独立不一致。两项客户端修正都不能替代真实故障根因定位、协议一致性全套或 Firecracker/LibreOffice 验收。
