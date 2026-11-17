# Firecracker文档通道组件验收

在项目目录运行`python3 scripts/build_sandbox_kvm_fixture.py`，默认产物写入`test-runtime/kvm-acceptance/current`；该目录已有候选时用`--output test-runtime/kvm-acceptance/<new-name>`选择新目录，脚本拒绝覆盖已有候选。脚本从锁定overlay重放源码，构建静态mimalloc guest，把它写入复制的最小Linux rootfs并回读核对guest字节，使用Go overlay编译`document_kvm_acceptance_test.go`，输出`build-report.json`与`upload.tar.gz`。它不修改指定sandbox源码或远端服务器。

将`upload.tar.gz`复制到报告中的`remote_directory`，在验收机只解压到该目录。先核对压缩包、kernel和rootfs的SHA-256与`build-report.json`一致。用`sudo -n env LOMCP_DOCUMENT_KVM_CONFIG=<remote_directory>/config.json <remote_directory>/sandbox-document.test -test.run '^TestLOMCPDocumentChannelOnKVM$' -test.v`执行。测试要求独立`lomcp-acceptance-*` cgroup父节点和root权限；它启动真实Firecracker，向只读输入盘提交固定输入，验证guest输出经vsock回传、原输入不变，并清理作业目录与cgroup。

保存测试日志、退出码、镜像/测试二进制摘要到`test-results/sandbox-channel/`，再用独立证据JSON绑定这些文件。该夹具仅验证Go backend与guest文档I/O，不经过MCP、持久broker HTTP API或LibreOffice，不能使`firecracker-lo-parallel`发布门禁变为通过。验收机若与sandbox团队共享，始终使用报告指定的独立目录和cgroup，不操作其他团队的工作树或测试目录。

当前560文件锁的验收包位于`test-runtime/kvm-acceptance/08d2006c`，真实KVM执行及摘要记录在[当前组件证据](../../../docs/testing/evidence/b5-document-kvm-current.json)。旧216文件结果保留在独立历史证据中，不作为当前镜像的通过证明。
