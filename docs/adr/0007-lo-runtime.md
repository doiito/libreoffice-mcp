# ADR-0007：LO CLI 有界执行槽

状态：采纳。来源：§7、§13、§15。

## 背景与决策

`--convert-to` 是批处理后退出的命令；保留 profile 不等于常驻热进程。将原“进程池”落实为有界执行槽，每个槽持有独立私有 profile/日志，每次转换启动 CLI。预热验证能力及字体缓存；冷/暖缓存指标分开报告，不宣称常驻毫秒调用。需要常驻 UNO 性能时单独实验 sidecar。

参数使用 argv 和目标格式/过滤器白名单，禁止 shell；输入复制到私有 staging，输出不能覆盖输入，验证退出码、存在性、非零尺寸、目标 magic/可读性。POSIX 新 session/process group，取消/超时 TERM、宽限 5s 后 KILL 整组并 wait；Windows soffice.com + Job Object 管子树。日志写受限 per-slot 文件并轮转。锁只清理本服务拥有且确认失活的 profile；不碰用户桌面 profile。独占服务实例锁后可重建私有过期 profile。

默认并发 max(1,min(2,cpu-1))，避免单核为零。任务数 100/600MiB RSS/TTL 触发槽 profile 回收，运行中只标摘流；RSS 测量覆盖进程树。预热失败降级；崩溃恢复与幂等重试由 supervisor/job-store 协作。进程重启 <5s 与长达5s TERM 宽限分别度量，不能把超时收尾算成 crash 快恢复。

路径按配置、平台标准、受信任 PATH/包装器发现；Windows 注册表、Flatpak 和 macOS 按支持级别记录。sidecar 默认关闭，版本握手+方法白名单+启动探测+退避；LOK P2 默认关闭且固定 ABI。转换运行时必须有宏禁用、无网络、CPU/内存/磁盘限额；主服务权限不能替代文档执行沙箱。

## 验证

真实 LO 转换矩阵及独立故障注入，含组杀、假 exit0、锁、满盘、重派。3–5 个有来源的真实模板测 P50/P95/RSS 后定参，禁止以 sleep 的假 worker 数字证明真实性能。
