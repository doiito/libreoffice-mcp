# 当前原生MCP合约与运行边界

入口为`lomcp serve --config FILE.toml`，通过官方rmcp 3.8.0提供stdio协议；固定Cargo.lock。当前协商集合止于2025-11-25，正向E2E验证2025-11-25，原始帧测试验证2024-11-05降级。独立[Inspector stdio门禁](../testing/evidence/b4-inspector-stdio.json)已验证初始化、工具、资源、提示和一次真实工具调用；工具Schema使用单一`type`或`anyOf`分支，避免部分客户端丢失联合类型约束，严格检查零警告。[官方服务器conformance套件](https://github.com/modelcontextprotocol/conformance)当前以HTTP URL运行，尚未作为本stdio服务的验收证据；更新协议、HTTP与资源订阅仍未验收。stdout仅含JSONRPC；stdio绑定调用服务的本地操作者，工具不接受tenant参数。

锁定的Python Agent SDK在连接本服务时显式使用`mode="legacy"`，直接执行当前支持的`initialize`；SDK默认`auto`会先探测本服务尚未声明的现代`server/discover`。选择和故障观察见[ADR-0053](../adr/0053-agent-sdk-legacy-handshake.md)。此设置不改变服务端协议集合，也不绕过正式SDK调用。
默认服务启动预算60秒；Agent连接的SDK读等待为75秒，业务作业的独立轮询/调用时限仍按各流程设置。若管理员提高启动预算，应相应核对客户端读等待和故障诊断门禁。

服务按配置创建`root/tenants/local/inbox`等私有目录。管理员以0700目录/0600普通文件预置DOCX；工具接收inbox文件名、已登记别名、该租户授权内容摘要、out_产物或doc_已保存文件，不能读取任意路径。首次使用文件名会把内容复制到不可变CAS并登记别名。后续同别名指向已登记摘要；更新模板需使用新别名，目前尚无外部导入/别名更新API。上传限额保持50MiB，内部Stored ZIP产物可大于输入。

八个工具均可发现，按独立op分支校验，Schema以实时`tools/list`为准。当前启用`lo_template.list/analyze/validate`、`lo_fill.fill`、`lo_document.info/extract_text/bookmarks/edit/edit_blocks/create/save/save_as/open/list`、`lo_job.status/result/cancel/list`；其他已声明但未实现操作返回`UNAVAILABLE_CAPABILITY`，未知op/参数拒绝。edit支持带输入SHA/原文前置条件的同段范围/书签内联编辑；edit_blocks支持段落/表格及窄安全子集的跨段书签结构替换，均输出独立草稿。创建/保存/另存/打开/列表已接通版本化持久文件；边界详见[文档操作合约](document-operations.md)。`lomcp://config`只输出配置白名单与实际能力，Firecracker文档通道未接通时不得宣称转换可用。LO仅允许指定Firecracker后端，不启用宿主soffice或其他沙箱回退。

所有原生分析/填充有持久job_id，`async`立即返回，`sync/auto`最多等待配置的快路径时间，超出返回同一作业。`lo_job.result`返回分析或填充摘要及产物引用；大报告保存在受限持久结果/审计中，目前尚无完整报告分页API。参数错误使用JSONRPC错误，业务拒绝使用isError及结构化code；普通日志不记录值或模板文字。结果与资源完整序列化后均受256KiB上限约束，过大结果明确失败，不能静默截断当完整结果。

同步查询、资源读取及入队都在受控blocking入口执行，普通在途操作（包括线程池排队）上限32，满时返回CAPACITY。快路径的状态/终态结果查询等待也计入快路径时间；未观察到状态时返回job_id/reused，不杜撰state。查询已接收后连接掉线，实际闭包仍占用额度并被关闭流程跟踪。这个额度限制不替代完整协议入口的请求数及RAM预算。

新入队在返回引用或终态以前持有取消所有权；请求取消或掉线时，析构只投递到事先预留的独立取消队列，不在协议线程等SQLite。最多64项取消义务，包含尚未交付、排队及正在取消的项，满时入队前拒绝。幂等复用的等待请求没有取消原作业的所有权；需要取消原作业应显式调用lo_job.cancel，服务在取消事务完成后才确认。关闭封口、消费者/维护回收、blocking收尾和取消线程退出共用一个截止时间；超时或收尾失败不会因再次close而变成成功。

输入EOF或SDK退出会立即启动运行时关闭，并在同一个关闭时间窗口排空协议。公开blocking等待在shutdown时返回SHUTTING_DOWN，实际操作仍保留计数；SDK不能先额外等待其默认排空时限。协议排空超时为MCP_DRAIN_TIMEOUT，属于失败退出，不代表所有SDK内部任务已回收。正常EOF要求成功退出，受控故障测试才接受指定失败码。

Resources包括配置、模板列表、作业状态、默认分析选项下的`lomcp://templates/{sha256}/tags{?cursor}`、产物元数据与分块数据。标签资源只查当前引擎/政策和完整默认选项匹配的未过期分析，不隐式启动计算；非默认选项的分析以自己的job结果为准。列表采用租户内keyset游标。标签分页含总数、下一游标；缺陷和警告提供计数与有界样本，不能把样本当全部明细。

`lo_document.extract_text`的逻辑内容快照通过`lomcp://documents/{job_id}/text{?cursor}`分页，游标绑定job/输入/产物/版本与记录边界；续读不重新解析DOCX。提取产物类型为application/x-ndjson，产物资源读取持久媒体类型；原有fill产物保持DOCX类型。

书签快照使用`lomcp://documents/{job_id}/bookmarks{?cursor}`和独立b1游标；当前逻辑位置与文本提取一致，显式标注编辑器位置和内联不可编辑原因。跨段业务书签是否属于结构替换安全子集由edit_blocks再次按实际XML验证，不能仅凭名称或清单推断。编辑成功返回DOCX及document.saved=false，不能作为已保存命名文件的证明；前置条件/范围冲突为DOCUMENT_CONFLICT，不支持的编辑为UNSUPPORTED_DOCUMENT，预算失败为OUTPUT_LIMIT，终态不自动重试。

`lomcp://outputs/{id}`先检查租户、成功登记、结果有效期及产物有效期，再返回id/sha256/size_bytes/media_type和分块URI模板。`?offset=N&length=M`要求0≤N<size、1≤M≤65536，返回base64、块摘要及完整文件摘要/长度。分块从private/no-follow目录能力读取并校验文件类型/大小，避免每块重读整个文件；调用方必须按顺序拼接并校验最终sha256。错误范围、重复参数、其他租户和过期产物拒绝。

Prompts保持原名称`lomcp_doc_from_template`、`lomcp_batch_fill_review`。它们提供显式值填充与批量审阅指导，不把LLM或LO未启用能力包装成成功。

原生worker为同一二进制的内部版本化协议模式，环境清空，不获得数据库或工作区参数；并行数共享配置上限。超时/取消/调用方丢弃触发kill并wait，父进程生命线关闭后worker自行退出。该执行器用于受限Rust原生引擎，不能作为LibreOffice沙箱或Firecracker验收证据。

尚需完成：完整报告/资源分页、资源变更通知、MCP调用耗时/状态审计与指标、入口并发/字节预算、孤立文件回收、更多故障/性能/跨平台验收，以及全部原范围功能。工作区在Windows仍拒绝启动，直到ACL和目录持久性实现。

持久文件open/list返回file.id/name/revision及不可变artifact；create生成初始文件，edit只生成草稿，save/save_as需显式调用并核对源SHA及目标版本。模板inbox/别名/CAS不可被这些目标操作覆盖，lo_fill不提交文件版本。schema v3新增原生意图、活跃输入与持久文件引用；版本条件和结果在租约围栏事务内提交，GC排除固定引用。schema v4新增持久后端身份和发布预留，v5增加永久围栏及CAS持久源恢复。字节后端可选local/s3，能力位document_storage_backend与s3_storage反映实际配置；RustFS/MinIO真实MCP验收与完整发布门禁分别记录，见[存储合约](document-storage.md)。

显式循环/条件通过原有analyze/fill开放，能力位native_template_blocks及两层rows/布尔Schema可发现。标签分页携带块位置与scopes；报告版本按是否含块为3/2，不改变数据库schema。边界、缺失/空值、ID/书签及预算见[块合约](template-blocks.md)。

原生图片由native_images及实际image值Schema开放；picture SDT几何、PNG/JPEG规范化、许可审计及追加式包保护见[图片合约](images.md)。普通文本插图需明确EMU尺寸，通用edit的复杂图片结构编辑仍未开放。

列表值和编号继承见[列表合约](template-lists.md)，通过lo_fill及native_lists能力发现使用，不能把列表值当作任意段落编辑。

普通段落/同段书签的软控制与局部字符格式沿用lo_document.edit，新增能力、字段及v2编辑报告见[内联合约](inline-edit.md)。

原子块编辑以lo_document.edit_blocks提供段落/表格前后插入、替换和删除，原输入索引及SHA绑定；发现native_document_block_edit后按[结构编辑合约](block-edit.md)使用。跨段业务书签另要求native_document_structural_bookmark_edit，仅允许同容器安全子集的replace非空块并保留标记；不能扩大成任意复杂控件/图片/范围结构编辑。
# IO诊断资源扩展

当前stdio服务新增按需的`lomcp://diagnostics/io`，由实际`io_diagnostics`能力发现。它不访问数据库或普通IO池，显示有界排队/执行数量、年龄与固定阶段；内容、权限边界及Agent使用见[IO活动合约](io-activity.md)。观测不替代作业状态，也不构成重发/取消/退款授权；HTTP全局诊断须另行授权。
