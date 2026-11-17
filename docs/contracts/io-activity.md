# IO活动诊断资源

`lomcp://diagnostics/io`是当前stdio操作者的匿名IO观测，不是作业状态接口。先发现`capabilities.io_diagnostics=true`和资源清单。精确URI不接受查询参数、路径、job_id或其他目标。读取只访问有界内存和原子阶段，不读取SQLite/文件/网络、不消耗模型、不占普通blocking许可；登记互斥暂不可得时返回available=false，不能据此判定服务失败。

资源外层schema_version为1，scope固定为stdio_operator，available是布尔值，io在不可用时为null。可用时io使用schema_version=2，保留accepting、in_flight、pending_cancellations、operation_failures、cancellation_failures、operations，并添加activity：

| 字段 | 含义 |
| --- | --- |
| queued / executing | 按固定operation汇总的排队/实际执行数量 |
| oldest_queued_ms | 各排队类别最老操作自登记起的毫秒数 |
| oldest_executing_ms | 各执行类别最老操作自真正开始起的毫秒数 |
| phases | 实际执行操作当前子阶段的聚合数量 |

queued和executing合计等于operations，phases合计等于executing。年龄属于整个操作，并非当前子阶段持续时间；取样不是数据库事务快照。调用者丢弃Future后，实际排队/执行的工作及其额度仍被登记，直到真实完成。最多32项普通blocking、1项取消消费者、256项建议owner，共289项；建议owner另受服务配置并发许可约束。owner和其底层IO可以同时计数，不能推导为网络请求数、模型调用数或费用。取消义务另有64项上限。

operation固定为metadata_query、resource_read、admission、worker_metadata、worker_input、publication、maintenance、cancellation、suggestion_execution。子阶段固定为executing、async_wait、metadata_lock、metadata_sql、metadata_commit、local_read、local_write、local_sync、remote_admission、remote_wait、unknown。SQL阶段覆盖连接持有期间的SQL/相关处理，commit覆盖原事务提交；remote_wait也包含SDK调度/回执等待。某阶段出现并不单独证明根因。

正文不包含租户/作业/文件ID、路径、对象key、SQL及参数、文档、Prompt或凭据。它不能授权重试、取消、退款或释放预留；实际状态仍由lo_job和持久围栏裁决。现有状态等待、关闭、存储预算和并行限制没有放宽。历史发布/关闭时限异常仍需因果证据，不能靠可读的诊断或后续通过宣称已修复。

当前资源仅存在于绑定单一调用操作者的stdio服务。未来HTTP必须另行授权全局诊断，不能将其自动作为租户资源；`/healthz`、Prometheus及HTTP鉴权仍按OBS-02独立验收。本资源不替代完整指标端点。

Agent复用当前MCP会话按需读取一次。stdlib校验器和实际SDK示例位于`examples/lomcp_io_diagnostics.py`及`examples/agent_io_diagnostics.py`；离线应用快照会包含两者和统一Skill参考。独立CLI示例会按指定配置正常启动服务，因此正常恢复/维护可能运行；不应用第二个实例重开现有stdio工作区。此前离线应用包不会因源码更新自动包含新能力。

实现与评审见[ADR-0038](../adr/0038-bounded-io-activity.md)。真实门禁`scripts/io_activity_e2e.py`在SQLite写锁和32项普通IO满载时验证资源可读、严格字段与原请求恢复；S3模式额外验证实际远端等待。失败诊断解析器同时接受旧版快照，拒绝未知标签、矛盾数量及私有扩展字段。
