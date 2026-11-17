# 文档存储配置与恢复

`storage.backend`支持`local`（默认）及`s3`。S3后端采用父doc-graph同版本的object_store 0.12.5和path-style请求；当前源码的真实RustFS/MinIO生命周期及完整故障恢复门禁已经通过，完整项目发布状态仍以需求矩阵为准。

参考[配置样例](../../config/lomcp.s3.example.toml)。SQLite、私有inbox和执行scratch仍在workspace.root；CAS模板及产物字节以S3为权威，不需要持久本地文档镜像。imports目录只保留未完成导入的临时源，成功清理后为空。Agent只传文档/产物/摘要ID，不传bucket、对象key、URL或凭据。当前stdio使用单租户认证上下文，不把key隔离等同于已开放HTTP多租户认证。

credentials_file相对配置文件定位，必须是服务账号拥有、仅该账号可访问的普通单链接文件（Unix 0600），路径组成部分不得是符号链接。JSON字段仅允许access_key_id、secret_access_key和可选session_token。服务不读取环境AWS凭据、IMDS或容器身份；凭据轮换后重启，不改变后端身份。凭据不进入公开资源、日志或离线包。

endpoint必须是无用户信息、查询、fragment及业务路径的HTTP(S)源。HTTP只由allow_http=true显式允许；TLS使用系统信任根并校验证书。禁用HTTP重定向、环境代理及SDK自动请求重试。连接和请求都有时限，每实例最多16个在途S3操作，网络运行时与文档执行器分离。等待槽位也计时；单次条件写入与随后的核验GET共用storage.timeout_secs，不逐阶段重置。

MCP元数据与资源读取另受32项blocking总额度约束；取消收尾使用专用线程及64项预留额度，查询占满不能挤掉已经承担的取消义务。掉线后的闭包继续登记至实际结束。关闭诊断的io字段仅含固定操作名及计数，不含文档ID、路径或对象key；SHUTDOWN_METADATA_FAILED表示blocking异常或取消收尾失败，SHUTDOWN_TIMEOUT表示共同期限未完成。同步磁盘/SQLite等待不能强制抢占，未完成闭包仍持有工作区锁；关闭失败不表示远端PUT已经回滚。详见[ADR-0024](../adr/0024-async-metadata-isolation.md)。

当前schema v5在v4后端身份/发布日志上增加object_fences、cas_import_sources及escrow_bytes。v1-v4经过严格表/索引及外键检查后事务升级，未知结构拒绝。endpoint/bucket/region/prefix和部署owner持久绑定；已有工作区不能直接切换后端或命名空间。新工作区不能接管其他部署前缀，激活owner丢失会拒绝启动。当前没有本地→S3在线搬迁命令。

对象key由服务构造为<prefix>/tenants/<tenant>/cas/<sha256>及outputs/<out_id>。模板和正常产物只用条件Create；每次fill、edit、save、save_as生成独立对象。共通模板首次绑定后不由MCP重绑，保存版本由SQLite租约事务比较和提交。只有日志证明归属且未登记的产物才可进入恢复围栏；持久文件对象及模板CAS不会被围栏替换。

新增S3产物在写入前记录当前租约、输出ID、SHA和大小，并至少预留256字节用于必要的永久围栏。成功回执、产物/文件revision和日志清除在同一事务提交。提交报错先回查登记，已成功的对象保留；未登记且已确认上传的对象标记aborting后删除。DELETE确认丢失可重做删除确认，空间在确认后释放。SQLite写锁不跨网络IO。

原PUT无法确认时，404不能证明它永不生效。服务先持久记录围栏意图，阻止旧完成和DELETE，再在同一key上安装绑定部署/租户/产物/原SHA的小标记：不存在时条件Create；已观察到完整原对象时以ETag条件Update；已有准确标记时完成。ETag仅是版本条件，原内容仍核对SHA和长度。标记请求有固定次数和总时限，条件失败后再观察，绝不退化为覆盖PUT。

观察到准确标记后，原预留转换为标记实际字节。标记在作业/产物TTL后仍保留；全局最多10000、单租户1000，零长度对象也受限。服务不删除围栏key，迟到的原Create因此不能覆盖标记。空间或数量不足、未知内容、条件操作不受支持、持续网络故障时继续保留归属和预留，不盲目清账。重试领取再次检查预算，旧尝试占用空间导致不足时以STORAGE_CAPACITY终结该次重试，避免超额执行。

新CAS导入先预留远端和临时源的双份空间，事务记录别名、摘要及staging阶段，再把完整字节fsync到私有imports/<sha>，记录ready后才发PUT。上传确认后登记CAS/首次别名，但继续计入临时源；本地删除和目录fsync确认后才清日志、释放临时份额。CAS没有删除操作，恢复可从经过SHA校验的持久源对同一内容key继续条件Create，迟到请求仍只能得到相同字节或前置条件失败。导入与恢复使用Workspace共享锁，普通文档作业仍并行。

启动及周期维护恢复已失去原租约的产物和受共享锁保护的CAS导入；不清扫活跃输出，也不枚举/删除未知prefix对象。CAS在原PUT以前缺失/不完整的staging源可以撤销；ready以后的源和远端同时丢失则保留日志。v4遗留日志没有源字节或原别名时不猜测：操作者可停服后只读查询storage_publications，将确切原始字节以0600放入对应租户inbox/recover_<sha>.docx，再启动。服务核对原摘要/大小并检查新增源预留；恢复CAS但不杜撰未知别名。普通v4文件、引用及正常对象保留。

数据库、S3对象、owner、永久围栏及尚未完成的imports源应作为同一部署备份。该prefix生命周期由服务管理，桶的自动过期规则不得删除固定文件、CAS或永久标记。已退役验收部署可以整体清理其独立bucket；正常GC不能清理围栏。

STORAGE_UNCERTAIN时Agent先查询原job_id，运行中或状态未知时不换键重发。确认原job终态failed后，保留名称/输入SHA/目标revision前置条件，才可用新键作为有界的新执行；原作业仍保留失败结果。导入阶段尚无job_id时，恢复后使用原请求/原键。STORAGE_UNAVAILABLE表示存储请求失败，STORAGE_INTEGRITY表示摘要异常；响应不含SDK原始错误、签名或私有路径。客户端示例保留已验证的终态错误码和job_id。

GET逐块限制累计长度，SDK错误体限制64KiB；完整对象核对SHA256。Range验证区间及总长度，单块最多64KiB，下载完整文件后仍须核对登记SHA，不能用ETag代替。

测试入口保存在项目目录：.venv-agent/bin/python scripts/rustfs_storage_e2e.py --provider rustfs --with-faults（或minio）。只读取指定容器两个命名认证变量，新建随机独立bucket/prefix，清理本轮数据，保持业务容器不变。健康流程直接验证SDK签名及条件Create/Update；故障代理重新签名，只用于控制断连/竞态。真实SIGKILL测试通过项目内exec夹具识别精确PID/二进制/配置后终止自己的进程。v4兼容和数量边界使用明确标注的历史布局/合成元数据夹具。

185项Rust/31项Python的v4历史证据保留在[B3首次存储检查点](../testing/evidence/b3-rustfs-storage.json)；schema v5自动恢复的新检查另行记录，不把旧通过结果当作当前源码证明。当前源码同一二进制对RustFS/MinIO执行健康流程和完整故障链的绑定证据见[当前检查点](../testing/evidence/b3-rustfs-minio-current.json)。TLS/AWS外部部署、完整LO及其余原范围仍受各自发布门禁约束。

前一v5检查点的195项Rust/31项Python、9项Agent辅助测试及同一二进制8套真实MCP结果见[持久恢复检查点](../testing/evidence/b3-durable-object-recovery.json)。累计预算的后续实现与检查见[新记录](../testing/evidence/b3-storage-io-budgets.json)，不将每对象网络时限单独视为总体SLA。

累计时限按[ADR-0022](../adr/0022-storage-io-budgets.md)接入，功能检查通过；首次组合回归中一次EOF非零退出仍待定位，后续通过记录不替代该调查。server.startup_timeout_secs默认60（1–600）覆盖启动存储身份与恢复，maintenance_timeout_secs默认5（1–60）覆盖每轮恢复及GC，shutdown_timeout_secs默认15（1–120）限制关闭任务等待。配置由操作者设置，MCP调用不能放宽。启动到期拒绝就绪；可在确认存储健康后提高启动预算并重启，不得手动删日志或围栏以绕过恢复。维护在行间检查剩余时间，恢复/GC轮换优先次序并分别轮转慢对象，之后继续处理。关闭先取消远端IO，再按一个共同截止时间等待任务；超时以失败退出，未确认对象仍保留日志、CAS源和空间。

这些期限约束可取消的排队、网络和异步任务等待。本地同步fsync/SQLite受操作系统制约，无法强制抢占；CLI不在关闭失败后无限等待Tokio blocking线程。仍被引用的工作区继续持有独占锁，直到任务完成或进程退出；不能将退出成功解释为远端取消了已经收到的PUT。

生命周期错误按[ADR-0023](../adr/0023-service-lifecycle-diagnostics.md)输出固定分类：CLI stderr仍以`code=SERVICE_FAILURE`和固定`message`报告失败，增加`lifecycle.phase`区分startup/tenant/initialize/serving/input/shutdown。关闭错误以SHUTDOWN_TIMEOUT或SHUTDOWN_TASK_FAILED区分期限与任务失败，`lifecycle.shutdown`给出观察时的累计毫秒、正在等待的角色和尚未join的worker/维护任务数及固定阶段分布；等待关闭锁时计数为null，不能猜测。`earlier`保留先发生的协议错误。stderr不包含SDK错误、panic原文、ID、内容、路径或认证值；MCP stdout不增加额外输出。首次EOF异常仍待因果定位，诊断实现不代表它已经修复。
