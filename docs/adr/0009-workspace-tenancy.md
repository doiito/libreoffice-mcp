# ADR-0009：CAS、工作区与多租户

状态：采纳。来源：§10.5、§11.4–11.5、§12.3、§13、§15。

## 决策

模板以 sha256 存 CAS，名称为别名，缓存按内容+引擎/政策版本。解析和填充使用同一不可变内容，避免 analyze→fill 换文件。MCP 只接内部 ID/受控相对路径，响应不泄露绝对路径。

canonicalize 只能作为预检；实际读写采用受目录句柄限制的 API（Linux openat2 RESOLVE_BENEATH/NO_SYMLINKS 或安全逐组件打开），禁止输入/输出符号链接，原子 create-new/rename 发布。创建路径检验父目录，防不存在输出绕过。私有目录权限0700、文件0600，跨平台有等价访问控制；清理器仅处理已登记内部路径。

配置 TOML+env 覆盖并强校验，脱敏 config Resource 仅返回白名单字段；审计、作业、产物保留期分离。结构化 tracing/metrics 使用固定低基数标签，不把 tag/job_id/PII 放指标标签。健康探针使用缓存能力探测，不发送计费请求。

P1 Streamable HTTP 接入 Bearer/OAuth、TLS，认证后服务端映射 tenant_id，禁止信任调用参数中的租户。物理目录、CAS索引/缓存/作业/审计全按租户隔离；jobs/bytes/tokens日配额+工具令牌桶+连接/请求体限额在执行前强制。MCP Roots 是 Host 授权声明，不可替代服务器沙箱。

## 代价与验收

单靠路径字符串不足以抵御并发替换；跨平台能力须按实现验证。用并发 symlink 置换、路径穿越、租户越权、配额竞争、敏感日志/配置快照作为门禁。
