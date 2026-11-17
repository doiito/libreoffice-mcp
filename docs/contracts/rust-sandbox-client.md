# Rust sandbox文档客户端

实现入口为`lo_bridge::document::Client`，设计与事前自评审见[ADR-0016](../adr/0016-rust-sandbox-provider.md)，远端字段和路由以[Go文档通道合约](sandbox-document-v1.md)为准。本组件已经过实际TLS网络和Go broker验证；当前MCP主服务尚未接入office持久作业，不因客户端可用而声明LO能力就绪。

## 配置与凭据

使用现有`[sandbox]`配置：backend固定firecracker-linux；endpoint仅HTTPS源地址，不含用户信息、路径、查询或fragment；CA、客户端证书/私钥及Bearer文件均为管理员配置的绝对路径。逐层nofollow打开，文件为普通、单硬链接、属主为root或当前服务用户；所有材料禁止组/其他用户写，私钥和token还必须禁止组/其他用户读。CA/证书/私钥各最多256KiB，token文件最多4KiB，内容最多2048个ASCII可见字符，可有一个末尾LF。非Unix平台凭据ACL尚未实施，客户端拒绝启动。

客户端只启用TLS1.3及配置中的独立CA和客户端身份，不使用平台信任库、环境代理、重定向、自动重试、自动解压或Cookie。私钥和token读取缓冲析构时清零，Authorization标为sensitive；错误仅含固定枚举，不附带URL、路径、原始响应、参数或凭据。轮换配置后重建客户端，不能假定已有TLS连接自动使用新证书。

## 调用责任

当前payload为`osv-document/v2`，HTTP路径保留/v1。`policy`只读取文档协议政策及稳定broker/认证租户身份；新作业显式调用`with_scope(policy.scope())`固定来源。重启或配置轮换后的旧作业必须使用已持久保存的scope，不能重新发现后替换。未固定的客户端仅允许发现，任何作业操作在发出HTTP前返回Unpinned。`discover`还要求production/firecracker-linux、签名制品清单、允许的入口、完整文档方法及readyz；返回值只证明通道条件，不证明镜像中的LO wrapper真实可用。主服务开放LO前仍须完成受控wrapper探测、持久作业绑定及实际KVM验收。

调用方在`submit`前必须持久记录稳定键、`Binding::from_request`生成的实例/租户/键SHA/请求摘要/预期运行版本和占用状态，收到远端ID后追加保存。Request使用明确的内存/vCPU/超时/禁网值，绑定后端和签名清单摘要；参数仅供内部受控提供者构造，不作为MCP任意argv入口。输入由调用方在工作区/调度器预算内取得，Upload使用共享不可变Bytes，客户端再核对名字、大小和SHA。正文为有界JSON头加64KiB分段原始字节，单份50MiB、总64MiB，无base64膨胀。

共享clone分别限制16个控制调用和16个上传/下载调用，满额返回Busy；上传饱和不占控制许可。这是HTTP调用预算，不能代替`lo_bridge.workers`或远端Manager的VM上限。默认连接5秒、控制/分块10秒、上传120秒总期限；只在显式上传请求覆盖总期限，不能用控制读时限意外截断正常大文件上传。

每个作业操作显式携带并复验固定的broker/tenant作用域；lookup/cancel_key额外核对稳定键SHA，按ID操作额外核对返回ID。作业所有者以完整持久Binding调用`cleanup_proof`，只有绑定匹配且确认清理的终态才能生成字段私有的CleanupProof。普通终态核对历史runtime/请求SHA/已知ID；同源同键持久围栏允许使用新的runtime/ID，但必须符合严格未提交形状。结构正确的布尔值本身不能释放容量。成功时用`validate_outputs`核对受控输出规格，再下载。每块最多1MiB，核对单值头、实例/租户/任务/文件名/范围/长度/分块SHA；整件下载再校验总SHA，输出必须写到未发布的私有staging，任何错误删除部分文件，fsync并验证目标格式后才发布。

Transport、NotFound、Busy、超时或future丢弃均不能作为远端VM停止证明。原键lookup或cancel_key用于响应丢失后的对账，围栏结构须含cancelled、cancel_requested、submission_fenced、cleanup_confirmed、空请求摘要、零执行时长及SUBMISSION_CANCELLED。不得自动更换键/重试VM。BROKER_MISMATCH或SCOPE_MISMATCH须保留旧占用并修复原实例/租户的对账通道；禁止对新来源重新固定后宣称旧任务已回收。协议及客户端的身份接线已实现，本地数据库和MCP office执行器的持久接线仍待完成，LO能力继续保持不可用。

## 验证与交付

四项编译后模型/大小测试对照实际Go声明目录；十二项传输/身份测试覆盖凭据、CA/主机名/客户端身份、严格JSON、认证/错误、超时/断连/禁止重定向重试、未固定来源、错误键/实例/租户、密封回收证明、能力发现与产物绑定。跨语言程序通过Go HTTP→Unix→持久broker传输50MiB、验证特殊Unicode参数的Go规范化SHA、幂等、二进制产物和迟到提交围栏，执行器显式为fixture。当前结果以项目内test-results及对应正式证据绑定为准；v1历史结果不作v2通过证明。

最新Go能力报告的可选推理策略、端口策略、推理计费、预览和端口限制也由Rust严格模型接收，Go声明目录新增字段会使模型测试失败，需同步评审后才能重跑互通门禁。文档提供者仍独立检查其所需的production/Firecracker/文档路由和资源上限；这些新增能力不自动开放给MCP。

双架构入口`scripts/verify_document_client_arch.py`沿用父工程Rust1.98.1/GCC14.2.0，核对真实静态ELF；x64本地及ARM64 QEMU用户态各执行同样16项测试，ARM真机由用户手工安装测试。源码指纹包含编译时引用的Go声明目录，防止使用未绑定的旧合约结果。组件不提供QEMU形式的LO执行回退。新依赖与主服务接通后须重新构建完整离线制品，历史B8应用快照保留其原始源码和二进制绑定。

客户端源代码、公开测试凭据与重建程序都在项目中；普通CI运行跨语言流程，双架构离线CI运行客户端架构门禁。真实LO、完整离线运行时、Office兼容性及原始v1/P1/P2需求继续分别验收。
