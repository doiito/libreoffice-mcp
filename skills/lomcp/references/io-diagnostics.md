# IO等待诊断

仅当状态查询或关闭异常等待时读取；正常填充不需要额外轮询。先确认`lomcp://config`中的`capabilities.io_diagnostics`，再在已有MCP会话读取`lomcp://diagnostics/io`。当前资源属于stdio操作者，不授权其他服务器的HTTP全局诊断访问。

资源包含schema_version、scope、available和io。available=false表示未取得观测，不证明作业失败；可在已有等待预算内稍后再读。available=true时，io的operations按固定类别计数，activity区分queued、executing以及最老排队/执行毫秒。年龄是整个操作的持续时间，不是当前子阶段时长。建议owner与底层IO可以同时计数，不能据此推算模型请求数或费用。

| 子阶段 | 能说明的等待位置 |
| --- | --- |
| metadata_lock | 等待本进程数据库连接互斥 |
| metadata_sql | 持有连接执行SQL或相关处理，可能包含SQLite锁等待 |
| metadata_commit | 事务提交范围，不能单凭此项断言磁盘故障 |
| remote_admission | 远端IO调度入口/槽位等待 |
| remote_wait | 远端执行与回执等待，也可能包含SDK调度 |
| local_read/local_write/local_sync | 本地文件读取、写入或同步调用范围 |
| async_wait | 异步建议owner仍活跃，其底层IO另有计数 |

这些数据没有job_id、路径、模板内容、SQL或密钥。阶段仅用于说明等待位置；不要把remote_wait直接归因为网络故障，或把metadata_commit归因为SQL错误。仍查询原job的实际状态和结果，保留原幂等键与输入/版本前置条件。未知写入的状态没有确认前，不自动取消、退款或重做文档。
