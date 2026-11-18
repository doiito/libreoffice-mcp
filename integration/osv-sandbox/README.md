# sandbox 正式发布版文档通道集成

GitHub 集成来源固定为 [agent_sandbox 的 `release/2026.11.17` 分支](https://github.com/doiito/agent_sandbox/tree/release/2026.11.17)（提交 `1a612a5a6c2521eb2687b6545a94521a2da0ebad`）。用户给出的 `tree/v2026.11.17` 是同一提交的标签，不是分支。当前公开签名发布包的源码身份为 GitHub 提交 `1a612a5a6c2521eb2687b6545a94521a2da0ebad`；本项目已测试的文档通道派生基线仍固定在此前完成资格检查的本地提交 `27159328803932227dd872be8009e5d2a4634faa`。两套提交和签名身份分别核验，不能混用。上游源码和已签名归档均未被本项目修改。此前按开发工作树捕获的版本和 KVM 证据保留在历史记录，不能用于证明当前派生版本。

`github-release-source.json` 固定 GitHub URL、分支、标签、提交及逐文件差异白名单；`check_sandbox_github_source.py` 校验检出身份、干净工作树、标签/分支一致性，以及 2,534 项锁定构建输入。比对结果：1,361 项相同，13 项是审查过的公开发布、隐私和可重现构建材料变更，另有 5 项新增隐私门禁文件；1,160 项离线构建输入或私有发布证明未在 GitHub 检出中，由本项目摘要锁定的旧基线归档补齐；公开 GitHub 检出本身并不含这些构建输入。`api/`、`cmd/`、`internal/`、`linux-guest/`、`runtime-allocator/` 源码无差异，因此当前文档通道的运行时接口匹配。GitHub 检出本身不能独立重建离线发布包；新分支提交或任何运行时差异都应关闭门禁，重新审查、重基并重跑派生验收。

`document-channel-base.tar.gz` 冻结 2534 个发布源码及构建输入，包含 Go/Cargo vendor、固定 protoc/Go 插件、API 契约和发布资格材料。`document-channel.patch` 承载可审核的文本变更；`document-channel-extra.tar.gz` 承载追加的离线 Cargo 包和生成的二进制 protobuf 描述符。锁文件逐项记录来源、内容、文件模式、压缩包摘要和派生文件摘要。物化器拒绝路径穿越、链接、重复成员、超限展开、摘要不符及模糊补丁；输出按三份摘要寻址，并在测试前后复核。

```sh
mkdir -p test-runtime
git clone --depth 1 --branch release/2026.11.17 https://github.com/doiito/agent_sandbox.git test-runtime/sandbox-github-v2026.11.17
git -C test-runtime/sandbox-github-v2026.11.17 fetch --depth 1 origin tag v2026.11.17
python3 scripts/check_sandbox_github_source.py --write-evidence
python3 scripts/apply_sandbox_overlay.py --destination test-runtime/sandbox-development/release-work
python3 scripts/verify_sandbox_overlay.py --result test-results/sandbox-channel/release-2026.11.17.json
python3 scripts/check_sandbox_release.py --check
```

公开签名包与 GitHub 分支提交一致，`check_sandbox_release.py` 用公开发布清单和公钥逐架构验签，并要求派生基线与 GitHub 运行时逐文件兼容。发布版原有 48 个原生 gRPC 方法和字段编号保持兼容；文档通道使用独立、有界、双向身份固定的 REST/HTTP 流接口。Go OpenAPI 生成器合并 7 条文档路由后为 55 条路由、86 个 schema。`RunResultOutput.cleanup_confirmed` 只追加为 protobuf 字段 17。固定版本的生成器、编译描述符和已发布 ABI 检查均纳入正式重放。不能把上游签名包当成本项目派生代码的签名包。

正式重放执行 Go 全包竞态测试、vet、命令构建、REST/gRPC 契约检查，以及 guest 库和 `agent-init` 的格式、严格 Clippy、离线测试。CI 冷缓存先在独立模块目录按锁定 `go.mod` 和 Go 校验和数据库预取模块，并按 Cargo.lock 获取 Rust 依赖，再在关闭 Go 代理的回放阶段校验模块并运行 vendor 构建。该发布源码的 `go.mod` 指定 Go 1.24.2；CI 和本地回放都固定此版本，避免不同 Go ServeMux 行为改变路由契约结果。上游正式源码未包含三个仅用于其内部验证的 guest bin 源文件，因此本项目验证实际集成的库和 `agent-init` 目标。Rust 客户端另做与 Go 持久 broker 的真实 mTLS/50MiB 互通，并在 x64 与 ARM64 QEMU 下运行静态客户端测试。报告在 `test-results/sandbox-channel/`、`test-results/document-client/`，摘要与签名包绑定见 [发布版集成证据](../../docs/testing/evidence/b5-sandbox-release-integration.json)。

后续上游发布升级应从对应的干净发布源码运行 `scripts/rebase_sandbox_overlay.py --source <release-source>`，逐处审核冲突，再调用 `scripts/adopt_sandbox_snapshot.py`。源集合或摘要变化会使当前锁失败关闭；本项目不追随未发布的开发工作树。

当前证据覆盖签名上游包和派生组件，不覆盖派生版真实 KVM、LibreOffice 客体、MCP 到 broker 的完整链路、并行文档业务或本项目的双架构离线发布。旧版真实 KVM 组件结果见 [历史锁定版证据](../../docs/testing/evidence/b5-document-kvm-current.json)，不能继承到本次发布版适配。接口细节见 [文档通道契约](../../docs/contracts/sandbox-document-v1.md) 与 [ADR-0013](../../docs/adr/0013-sandbox-document-channel.md)。
