# Firecracker 文档通道 v2（HTTP 路由 /v1）

实现位于指定 sandbox 冻结基线上的锁定 overlay。当前证据覆盖持久 broker、Unix/HTTP 转发和客体文件协议组件；MCP 提供者、LO wrapper/镜像及真实 KVM 业务验收仍待接通。本协议可达或 policy 查询成功不能作为 LO 功能就绪证明。

文档保留既有文件名以维持引用；payload为`osv-document/v2`，内部RPC为v2，HTTP路径仍为/v1。未发布的v1组件检查点仅保留历史证据，v1请求和存储记录不静默迁移。

## 身份与边界

生产入口沿用 TLS 1.3、必须验证的客户端证书及 Bearer token。非 root HTTP API 将凭据经私有 Unix socket 转发；root 重新验证 token 对应的租户、入口和执行/速率政策，并检查 SO_PEERCRED。请求不携带可自选租户或宿主路径。文档 broker 仅允许 production Firecracker/Linux，与普通任务共用同一 Manager、VMM 上限、jailer 身份池和回收机制。

policy返回稳定`broker_id`和`tenant_scope`，均为64位小写十六进制摘要。除policy外，所有文档HTTP操作必须各携带一个`X-Document-Broker-ID`和`X-Document-Tenant-Scope`头；内部RPC也显式携带二者。缺失、重复或格式错误为400；root在任何认领、围栏或文件操作前验证真实实例和认证租户，不符为409。API只转发调用方固定值，不自动查询policy替换。凭据轮换到同一租户不改变scope；换租户或换broker不能作为旧任务的清理证明。

实例随机身份在私有存储内原子持久化，绑定节点机器标识摘要、文档根、Manager运行根和cgroup父路径。正常程序/镜像/证书升级保留身份；复制到其他节点或路径、改变回收域、损坏/不安全身份文件、已有作业但身份缺失均拒绝启动。不能复制活动存储启动第二个broker。

字段名大小写严格，未知字段、重复字段、大小写别名、非法 UTF-8、超限或不完整 JSON 拒绝。控制头最多 256KiB，规范化任务元数据最多 64KiB，持久记录最多 128KiB；文件名为无目录的 ASCII 字母/数字/下划线/连字符/点，不能包含 `..`。

## HTTP 接口

| 方法和路径 | 请求 | 响应 |
|---|---|---|
| GET `/v1/document-policy` | 无正文 | broker_id/tenant_scope、protocol/backend/runtime_revision、输入/输出/分块预算、租户与全局限制中的有效并发上限 |
| POST `/v1/document-jobs` | 文档流 | 新提交202，幂等复用200；`{"status":DocumentStatus,"reused":bool}` |
| POST `/v1/document-jobs/lookup` | `{"idempotency_key":"KEY"}` | 当前绑定的DocumentStatus；不存在或非本租户404 |
| GET `/v1/document-jobs/{id}` | 无正文 | DocumentStatus |
| POST `/v1/document-jobs/{id}/cancel` | 空正文 | 持久取消意图后的DocumentStatus，回收可能仍在进行 |
| POST `/v1/document-jobs/cancel` | `{"idempotency_key":"KEY"}` | 取消已有任务或持久取消围栏后的DocumentStatus |
| GET `/v1/document-jobs/{id}/artifacts/{index}?offset=N&length=M` | 规范非负十进制，length为1..1048576 | 原始二进制分块及摘要/范围头；拒绝重复或额外查询参数 |

所有接口继续使用 Bearer 和租户授权。错误仅返回稳定 `code`：400 INVALID_REQUEST、401 UNAUTHORIZED、404 NOT_FOUND、409 IDEMPOTENCY_CONFLICT/RUNTIME_MISMATCH/SUBMISSION_CANCELLED/BROKER_MISMATCH/SCOPE_MISMATCH、429 BUSY（Retry-After: 1）或503 UNAVAILABLE；不反射路径、凭据、命令、输入或普通诊断。

## 提交流格式

Content-Type 为 `application/vnd.osv.document-stream`。正文是UTF-8 JSON DocumentRequest加一个LF，随后按声明顺序拼接每个输入的原始字节，以HTTP正文EOF结束。JSON之后继续使用同一个buffered reader，不能丢弃预读的二进制字节。不得添加base64、multipart包层或未声明尾部数据。

DocumentRequest字段：

| 字段 | 规则 |
|---|---|
| protocol | `osv-document/v2` |
| broker_id / tenant_scope | 与固定头及root认证作用域相同；提供时不符拒绝。Rust始终显式序列化；root为省略值填入当前已验证作用域后计算请求SHA |
| idempotency_key | 1..128字符，仅匹配`[A-Za-z0-9_.:-]+`；不接受斜线、空格或业务路径 |
| runtime_revision | 可省略由root填充；提供时必须与当前策略查询的64位小写十六进制摘要相同 |
| run | 既有RunRequest的入口/argv/内存/vCPU/超时/禁网参数；禁止携带内联input_files。可选backend和artifact_manifest_sha256必须同时提供，backend须为当前firecracker-linux，摘要须为64位小写十六进制并由Manager核对实际签名清单；不匹配不会启动VM。新增environment最多32项/8192字节、cwd为客体绝对路径、stdin最多16KiB并按Go `[]byte` 的base64 JSON表示；未提供的stdin序列化为null。文档提供者默认不传这些可选执行输入，仍强制network=none。具体argv须由已签名客体和受控MCP提供者共同约束 |
| inputs | 1..4个`{path,size_bytes,sha256}`，每份非空且<=50MiB，总计<=64MiB，路径唯一、摘要为64位小写十六进制 |
| outputs | 1..16个`{path,max_bytes}`，路径唯一、每份上限非零、总预算<=512MiB |

root先持久认领幂等键和磁盘预算，再接收文件；只有所有大小/摘要、结束标记/EOF及文件/目录fsync通过后才提交queued。输入与输出使用root生成的内部文件名和0700/0600目录/文件，不接受宿主路径。默认记录上限1024、每租户256、并行接收8、全局/租户预留8GiB/2GiB；配置可在严格范围内调整，超限明确背压。

已持久提交后连接关闭不取消异步任务；响应丢失时以同一幂等键查询，不生成新键重复启动。幂等复用可在读取上传字节前返回；客户端应先查询稳定键并正确处理提前HTTP响应，不能因发送端断管就忽略已有响应。

runtime_revision绑定broker_id、实际root程序及VMM/jailer二进制、kernel/rootfs、客体协议和执行资源/入口政策。历史结果保留其旧绑定；升级后新请求不能把旧结果作为新版本执行复用。恢复不要求旧入口仍被当前配置允许，因为历史任务绝不被恢复程序重新执行。

## 状态、取消与恢复

DocumentStatus仅包含broker_id、tenant_scope、idempotency_sha256、id、state、request_sha256、runtime_revision、created_at/completed_at、cleanup_confirmed、cancel_requested、submission_fenced、code、duration_ms和已公布的文件清单。idempotency_sha256是稳定键原始UTF-8字节的SHA256；没有普通stdout/stderr、run参数或文档值。

状态从receiving、queued、running进入succeeded/failed/timed_out/cancelled；回收未确认时为cleanup_pending并关闭新准入。成功产物仅在协议/任务身份/摘要及VMM wait、cgroup和临时区回收全部确认后可见。receiving取消关闭接收者；queued取消不启动VM；running先持久取消意图再中断执行，cleanup_confirmed前不能归还执行或预留预算。

没有远端ID、提交响应丢失时，调用按键取消。若任务存在，返回实际取消进度；若尚不存在，持久建立cancel fence并返回cancelled、submission_fenced=true、cleanup_confirmed=true。围栏的request_sha256为空，因为没有执行请求被接受。随后同租户同键提交被SUBMISSION_CANCELLED拒绝。一次404或HTTP连接断开都不能替代该证明；围栏持久化或回收确认失败时，MCP须保留许可并继续对账。

客户端必须在提交前持久保存完整Binding。普通回收证明核对实例、租户、键SHA、历史runtime、请求SHA和已知远端ID；围栏核对实例、租户和键SHA，并验证严格围栏形状。历史记录已回收并过期或程序升级后，新围栏ID/runtime可不同。Rust仅在上述验证和确认终态均通过后构造字段私有的CleanupProof；状态中的布尔值本身不能释放VM容量。

root重启先由独占Manager完成旧VMM/cgroup对账，随后将不确定任务标interrupted、清理不可见文件，保留幂等绑定而不自动重跑。已成功的文件在重启时复验大小/模式/摘要。取消围栏也须跨重启保留。正常终态与围栏按完成时间保留24小时（可配置）；TTL不得低于上传、排队、最长执行和宽限之和。GC使用持久目录改名标记，可恢复删除中断；读取租约关闭前不回收磁盘预算。

## 二进制下载

成功分块响应为200 `application/octet-stream`，Content-Length为M，并附带X-Document-Broker-ID、X-Document-Tenant-Scope、X-Document-Job-ID、X-Artifact-SHA256、X-Chunk-SHA256、X-Artifact-Size、X-Artifact-Offset和受控文件名。客户端核对实例、租户、任务、范围、分块摘要，完整下载后再核对总大小/整件SHA256和预期文件类型。分块不是base64日志，也不改变普通stdout/stderr的1MiB预算。

内部root RPC为`osv-document-launcher/v2`，上传在双方确认认领后传输，结束帧绑定任务ID/请求摘要，客户端半关闭写端后读取提交确认。客体协议为`fc-agent/v2-documents`/`fc-artifact/v1`：先清理客体工作负载，再传输有界清单/二进制、绑定结束帧，宿主持久化后ACK；ACK不代替VMM/cgroup回收证明。

<!-- sandbox-source-catalogue:begin -->
## 实现声明目录（自动生成）

由锁定源码生成。`optional`仅表示JSON序列化的omitempty属性，业务必填规则仍以上文及服务端校验为准。

| 常量 | 当前值（数字为字节或数量） |
|---|---|
| `documentRequestProtocol` | `osv-document/v2` |
| `documentGuestProtocol` | `fc-agent/v2-documents` |
| `documentArtifactProtocol` | `fc-artifact/v1` |
| `documentRPCProtocol` | `osv-document-launcher/v2` |
| `DocumentContentType` | `application/vnd.osv.document-stream` |
| `DocumentBrokerHeader` | `X-Document-Broker-ID` |
| `DocumentTenantHeader` | `X-Document-Tenant-Scope` |
| `documentInputFileLimit` | `52428800` |
| `documentInputTotalLimit` | `67108864` |
| `documentFileLimit` | `536870912` |
| `documentChunkLimit` | `1048576` |
| `documentHeaderLimit` | `262144` |

### DocumentRequest

| JSON字段 | Go类型 | optional |
|---|---|---|
| `protocol` | `string` | false |
| `broker_id` | `string` | false |
| `tenant_scope` | `string` | false |
| `idempotency_key` | `string` | false |
| `runtime_revision` | `string` | true |
| `run` | `RunRequest` | false |
| `inputs` | `[]DocumentFile` | false |
| `outputs` | `[]DocumentOutputSpec` | false |

### RunRequest

| JSON字段 | Go类型 | optional |
|---|---|---|
| `entrypoint` | `string` | false |
| `backend` | `string` | true |
| `artifact_manifest_sha256` | `string` | true |
| `args` | `[]string` | true |
| `environment` | `map[string]string` | true |
| `cwd` | `string` | true |
| `stdin` | `[]byte` | false |
| `memory_mib` | `int` | true |
| `vcpus` | `int` | true |
| `timeout_ms` | `int` | true |
| `network` | `string` | true |
| `input_files` | `[]InputFile` | true |

### DocumentStatus

| JSON字段 | Go类型 | optional |
|---|---|---|
| `idempotency_sha256` | `string` | false |
| `broker_id` | `string` | false |
| `tenant_scope` | `string` | false |
| `id` | `string` | false |
| `state` | `string` | false |
| `request_sha256` | `string` | false |
| `runtime_revision` | `string` | false |
| `created_at` | `time.Time` | false |
| `completed_at` | `*time.Time` | true |
| `cleanup_confirmed` | `bool` | false |
| `cancel_requested` | `bool` | false |
| `submission_fenced` | `bool` | true |
| `code` | `string` | true |
| `duration_ms` | `int64` | false |
| `files` | `[]DocumentFile` | true |

### DocumentPolicy

| JSON字段 | Go类型 | optional |
|---|---|---|
| `broker_id` | `string` | false |
| `tenant_scope` | `string` | false |
| `protocol` | `string` | false |
| `backend` | `string` | false |
| `runtime_revision` | `string` | false |
| `max_input_file_bytes` | `int64` | false |
| `max_input_total_bytes` | `int64` | false |
| `max_output_total_bytes` | `int64` | false |
| `max_chunk_bytes` | `int64` | false |
| `max_concurrent` | `int` | false |

### DocumentFile

| JSON字段 | Go类型 | optional |
|---|---|---|
| `path` | `string` | false |
| `size_bytes` | `int64` | false |
| `sha256` | `string` | false |

### DocumentOutputSpec

| JSON字段 | Go类型 | optional |
|---|---|---|
| `path` | `string` | false |
| `max_bytes` | `int64` | false |

### DocumentChunk

| JSON字段 | Go类型 | optional |
|---|---|---|
| `broker_id` | `string` | false |
| `tenant_scope` | `string` | false |
| `job_id` | `string` | false |
| `index` | `int` | false |
| `file` | `DocumentFile` | false |
| `offset` | `int64` | false |
| `length` | `int64` | false |
| `chunk_sha256` | `string` | false |

### CapabilityReport

| JSON字段 | Go类型 | optional |
|---|---|---|
| `remote_inference_policy` | `*InferenceCapabilities` | true |
| `port_forward_policy` | `*PortPolicy` | true |
| `code_runtime` | `*SignedCodeRuntime` | true |
| `code_languages` | `[]string` | true |
| `template_id` | `string` | true |
| `network_fetch_policy` | `*EgressPolicy` | true |
| `protocol` | `string` | false |
| `backend` | `string` | false |
| `workload` | `string` | false |
| `stage` | `string` | false |
| `guest_result_protocol` | `string` | false |
| `artifact_authenticated` | `bool` | false |
| `artifact_manifest_protocol` | `string` | true |
| `artifact_manifest_sha256` | `string` | true |
| `allowed_entrypoints` | `[]string` | false |
| `methods` | `[]string` | false |
| `features` | `CapabilityFeatures` | false |
| `limits` | `CapabilityLimits` | false |

### CapabilityFeatures

| JSON字段 | Go类型 | optional |
|---|---|---|
| `session_artifacts` | `bool` | false |
| `remote_inference` | `bool` | true |
| `inference_billing` | `bool` | true |
| `port_preview` | `bool` | true |
| `code_contexts` | `bool` | false |
| `network_fetch` | `bool` | false |
| `session_listing` | `bool` | false |
| `session_timeout_update` | `bool` | false |
| `interactive_stdin` | `bool` | false |
| `one_shot_job` | `bool` | false |
| `argv` | `bool` | false |
| `stdout` | `bool` | false |
| `stderr` | `bool` | false |
| `exit_code` | `bool` | false |
| `timeout` | `bool` | false |
| `cancellation` | `bool` | false |
| `input_files` | `bool` | false |
| `stdin` | `bool` | false |
| `environment` | `bool` | false |
| `working_directory` | `bool` | false |
| `streaming_output` | `bool` | false |
| `persistent_workspace` | `bool` | false |
| `sessions` | `bool` | false |
| `background_commands` | `bool` | false |
| `session_environment` | `bool` | false |
| `session_working_directory` | `bool` | false |
| `session_files` | `bool` | false |
| `file_watch` | `bool` | false |
| `recursive_file_watch` | `bool` | false |
| `file_watch_entry` | `bool` | false |
| `network_egress` | `bool` | false |
| `pause_resume` | `bool` | false |
| `snapshots` | `bool` | false |
| `port_forward` | `bool` | false |
| `warm_pool` | `bool` | false |

### CapabilityLimits

| JSON字段 | Go类型 | optional |
|---|---|---|
| `session_artifact_count` | `int` | true |
| `session_artifact_max_bytes` | `int` | true |
| `session_artifact_read_bytes` | `int` | true |
| `session_artifact_entries` | `int` | true |
| `session_artifact_depth` | `int` | true |
| `session_artifact_path_bytes` | `int` | true |
| `preview_grants` | `int` | true |
| `preview_grant_ids` | `int` | true |
| `preview_ttl_ms` | `int` | true |
| `preview_requests` | `int` | true |
| `preview_request_bytes` | `int` | true |
| `port_connections` | `int` | true |
| `port_connection_ids` | `int` | true |
| `port_frame_bytes` | `int` | true |
| `port_max_bytes` | `int` | true |
| `port_timeout_ms` | `int` | true |
| `port_tenant_connections` | `int` | true |
| `code_contexts` | `int` | true |
| `code_execution_ids` | `int` | true |
| `code_source_bytes` | `int` | true |
| `code_output_bytes` | `int` | true |
| `code_event_page` | `int` | true |
| `file_watch_active` | `int` | true |
| `file_watch_history` | `int` | true |
| `file_watch_events` | `int` | true |
| `file_watch_bytes` | `int` | true |
| `file_watch_page` | `int` | true |
| `file_watch_directories` | `int` | true |
| `session_max_lifetime_ms` | `int` | true |
| `session_list_page_max` | `int` | true |
| `command_input_chunk_bytes` | `int` | true |
| `command_input_total_bytes` | `int` | true |
| `command_input_requests` | `int` | true |
| `max_concurrent` | `int` | false |
| `max_arguments` | `int` | false |
| `max_argument_bytes` | `int` | false |
| `max_env_entries` | `int` | true |
| `max_env_bytes` | `int` | true |
| `max_stdin_bytes` | `int` | true |
| `max_input_files` | `int` | false |
| `max_input_bytes` | `int` | false |
| `max_output_bytes` | `int` | false |
| `max_timeout_ms` | `int` | false |
| `min_memory_mib` | `int` | false |
| `max_memory_mib` | `int` | false |
| `max_vcpus` | `int` | false |
| `session_max_ttl_ms` | `int` | false |
| `session_file_max_bytes` | `int` | false |
| `command_history` | `int` | false |
| `command_output_events` | `int` | false |
| `command_output_bytes` | `int` | false |

### CLI选项

完整选项名来自实际入口；生产部署参数见sandbox操作文档。

- `osv-sandboxd`：`--config`、`--doctor`、`--require-production`

- `osv-sandbox-launcher`：`--allowed-uid`、`--config`、`--socket-gid`、`--socket-uid`

<!-- sandbox-source-catalogue:end -->
