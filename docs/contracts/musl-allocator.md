# musl分配器与构建证据

Linux musl的`lomcp`和`lomcp-install`静态使用mimalloc作为Rust全局分配器，文档worker复用同一`lomcp`二进制。非musl开发目标使用System。版本身份可用`lomcp --version`或安装器`--version`查看`allocator`字段；普通MCP输出不增加分配器日志。

依赖精确锁定mimalloc0.1.52、libmimalloc-sys0.1.49，启用v2/local_dynamic_tls/no_thp，归档内实现为mimalloc2.3.2。与父工程采用同一v2系列；本项目为完全静态musl显式选择TLS模型，并关闭本进程的透明大页以控制文档负载驻留量，不修改主机全局设置。无共享mimalloc运行时依赖。Rust分配与SQLite等C库的malloc约定分开，外部LO/Firecracker进程由对应构建负责。

构建顺序：

```sh
python3 scripts/offline_release.py build --arch all
python3 scripts/verify_musl_allocator.py
python3 scripts/package_offline.py
```

自定义构建目录时，把同一`--build-report`传给三个阶段；打包器可通过`--allocator-report`选择对应报告。默认报告在`test-results/musl-allocator/result.json`。打包前检查当前源码、Cargo.lock、检查器、构建记录、应用/安装器摘要和实际分配器统计；缺失或过期证据拒绝。包内`provenance/allocator.json`保留本轮证据，SBOM和许可证包含Rust包装层及内嵌C实现的MIT材料。

探针只对测试进程设置MIMALLOC_SHOW_STATS/MIMALLOC_VERBOSE，检查两个架构的实际分配器身份和非零保留统计；这些变量不是普通MCP参数。统计中的reserved/committed与操作系统峰值RSS含义不同，性能比较记录每个子进程的实际峰值RSS，不拿虚拟保留量当作物理驻留量。

System与MiMalloc测试程序共享项目自编业务DOCX及创建、分析、填充、info、提取流程，覆盖重复标签、分裂Run、表格、页眉页脚和跨线程释放。静态musl应用、安装器和MiMalloc对照程序均在启动工作线程前设置锁定v2分配器的`purge_delay=0`；发布门禁核对该选项在锁定头文件中的ABI编号。相同输入和线程/作业数必须产生完全一致的内容摘要；七轮交错执行记录中位耗时和峰值RSS。固定退化门槛为耗时≤System×1.10，RSS≤max(System×1.25，System+32MiB)。这只覆盖该负载和当前x64主机，不能换算所有文档或完整服务的加速比例；ARM QEMU仅验证功能。

应用功能、MCP、存储、独立输出、x64断网安装和ARM QEMU仍执行各自门禁。分配器通过不代表剩余LLM、Firecracker/LO或跨schema恢复范围完成。设计及事前评审见[ADR-0031](../adr/0031-musl-mimalloc.md)。

本轮运行时还修复慢元数据IO下的计算/续租公平性，发布前的租约和取消围栏继续执行。可复现调度缺陷与历史超时的因果范围分别记录于[ADR-0032](../adr/0032-computation-heartbeat-fairness.md)。
