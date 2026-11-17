# sandbox 正式发布版文档通道集成

上游基线是正式发布源码的干净 Git 提交 `27159328803932227dd872be8009e5d2a4634faa`，对应正式标签 `v2026.11.17`。上游源码和已签名归档均未被本项目修改。此前按开发工作树捕获的版本和 KVM 证据保留在历史记录，不能用于证明当前派生版本。

`document-channel-base.tar.gz` 冻结 2534 个发布源码及构建输入，包含 Go/Cargo vendor、固定 protoc/Go 插件、API 契约和发布资格材料。`document-channel.patch` 承载可审核的文本变更；`document-channel-extra.tar.gz` 承载追加的离线 Cargo 包和生成的二进制 protobuf 描述符。锁文件逐项记录来源、内容、文件模式、压缩包摘要和派生文件摘要。物化器拒绝路径穿越、链接、重复成员、超限展开、摘要不符及模糊补丁；输出按三份摘要寻址，并在测试前后复核。

```sh
python3 scripts/apply_sandbox_overlay.py --destination test-runtime/sandbox-development/release-work
python3 scripts/verify_sandbox_overlay.py --result test-results/sandbox-channel/release-2026.11.17.json
python3 scripts/check_sandbox_release.py --check
```

发布版原有 48 个原生 gRPC 方法和字段编号保持兼容；文档通道使用独立、有界、双向身份固定的 REST/HTTP 流接口。Go OpenAPI 生成器合并 7 条文档路由后为 55 条路由、86 个 schema。`RunResultOutput.cleanup_confirmed` 只追加为 protobuf 字段 17。固定版本的生成器、编译描述符和已发布 ABI 检查均纳入正式重放。不能把上游签名包当成本项目派生代码的签名包。

正式重放执行 Go 全包竞态测试、vet、命令构建、REST/gRPC 契约检查，以及 guest 库和 `agent-init` 的格式、严格 Clippy、离线测试。上游正式源码未包含三个仅用于其内部验证的 guest bin 源文件，因此本项目验证实际集成的库和 `agent-init` 目标。Rust 客户端另做与 Go 持久 broker 的真实 mTLS/50MiB 互通，并在 x64 与 ARM64 QEMU 下运行静态客户端测试。报告在 `test-results/sandbox-channel/`、`test-results/document-client/`，摘要与签名包绑定见 [发布版集成证据](../../docs/testing/evidence/b5-sandbox-release-integration.json)。

后续上游发布升级应从对应的干净发布源码运行 `scripts/rebase_sandbox_overlay.py --source <release-source>`，逐处审核冲突，再调用 `scripts/adopt_sandbox_snapshot.py`。源集合或摘要变化会使当前锁失败关闭；本项目不追随未发布的开发工作树。

当前证据覆盖签名上游包和派生组件，不覆盖派生版真实 KVM、LibreOffice 客体、MCP 到 broker 的完整链路、并行文档业务或本项目的双架构离线发布。旧版真实 KVM 组件结果见 [历史锁定版证据](../../docs/testing/evidence/b5-document-kvm-current.json)，不能继承到本次发布版适配。接口细节见 [文档通道契约](../../docs/contracts/sandbox-document-v1.md) 与 [ADR-0013](../../docs/adr/0013-sandbox-document-channel.md)。
