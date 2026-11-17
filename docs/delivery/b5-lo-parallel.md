# B5：LibreOffice有界并行与真实转换

## 设计（开发前，2026-10-29）

用户明确要求同时处理多个文档，并行上限由配置文件设置。按ADR-0007/0011实施`[lo_bridge].workers`共享执行池，默认max(1,min(2,cpu-1))，管理员可配置1..64；server请求并发与LO运行槽分别限流，脱敏配置公开有效上限。配置错误拒绝启动，变更重启生效，请求不能覆盖。队列有界，同一Pool的所有clone/会话共享许可。

每个LO操作有独立私有profile/输入/输出/临时区，argv白名单构造；输入复制为内部固定文件名，输出只能读预期文件，不接受请求提供任意磁盘路径。LO CLI每次任务执行后退出，不宣称常驻UNO池。进程树终止并wait、临时区安全回收后才归还槽。配置任务数、RSS和TTL控制槽profile回收，运行中不误删。

按用户后续明确指定，当前沙箱设计由ADR-0012覆盖：复用`osv_sandbox`的Firecracker/KVM/最小Linux生产路径，每任务独立microVM、只读root/input盘、可写scratch、禁网/降权/cgroup及持久lease。先前bubblewrap后端代码已删除，不提供回退。MCP Host的跨平台支持和实际Linux客体分别验收。

超时/取消TERM→宽限→KILL整个进程树并wait；即使调用方future被drop，也由持有许可的reaper收尾，不提前释放容量。 stdout/stderr有界并脱敏，不把文档文本写普通日志。预热使用真实微型转换；每个输出验证退出码、存在/非空、大小、magic/容器可读性和期望类型。

Agent通过共享MCP服务提交批量作业，服务限额最终裁决；示例和Skill使用脱敏配置与有界提交窗口，而非为每个文档建立独立服务池。

## 自评审（开发前，2026-10-29）

- 同一profile会把任务汇到已有LO实例，必须使用独立profile并验证真实重叠，不能只增加异步线程。
- 每请求新建Semaphore或未来drop就释放permit都会超限。许可须覆盖实际进程生命期、产物校验及清理。
- 排队取消不占运行槽；排队数量另有上限，不能无界保存上传字节。
- 隔离目录/argv无法代替执行沙箱；宏开关无法代替禁网与文件系统隔离，沙箱失效必须拒绝执行。
- 假exit0、无产物、产物类型不符、SIGTERM忽略/派生子进程都要明确失败并释放容量。真实LO测试和故障fixture证据分开。
- 池上限可大于默认CPU估算，但资源预算/部署内存应按上限配置，实际吞吐需真实基准，不能保证线性提速。

Rust提供者接线前设计与自评审见[ADR-0016](../adr/0016-rust-sandbox-provider.md)：异步mTLS传输、严格跨语言模型、提交前持久绑定、按键取消围栏和重启后先对账后准入。依赖闭包变化后重新验证双架构离线制品；不把现有原生快照计作新提供者的发布证据。

## 开发

已实现`lomcp-config`严格TOML/显式env覆盖入口、`lo-bridge::ExecutionPool`共享调度基础和工作区内部任务目录生命周期。workers配置1..64，排队容量和字节预算分别约束；clone共享状态、取消/调用方丢弃/失败/异常后容量恢复。该组件尚不代表文档提供者已接入。

测试发现许可先释放而槽ID尚未归还会造成瞬时Supervisor错误，已修正清理对象的析构顺序，并新增2000次快速任务交接回归。4项配置测试和5项调度测试通过，含1/2/4并发、取消和资源保留。

固定Debian/LO7.4.7-deb12u14构建材料已准备（镜像`d4d65ef03563721faecb1b04c18550bd83557c1b0e0bb08b628eceee7f4eac87`），后续用于添加sandbox PID1/LO wrapper并生成最小Linux rootfs，不作为独立容器执行后端。

用户指定验收机已SSH只读检查：KVM、Firecracker/jailer1.16.1、cgroup v2及必要管理权限存在。未修改远端业务或关闭全局swap；全局swap当前启用，生产doctor须如实报告。独立验收CA/临时证书已获用户授权并在本机私有临时目录生成，校验证书链及server/client用途；正式证书待用户后续提供。

按事前 ADR-0013，已将用户目录的真实工作树以逐文件摘要和归档冻结，并在本项目内交付可复现 overlay，未修改原目录。扩展基础包括50MiB流式输入文件复制、客体普通文件到独立二进制产物流、清单/作业绑定摘要与fsync后ACK、有界客体输出，以及管理器对VM wait/cgroup/目录回收失败保留容量、关闭新准入。Go race/vet及guest九项Rust测试通过，证据见 `docs/testing/evidence/b5-document-channel-components.json`。这只是组件基础，不是已就绪的HTTP文档通道或真实VM验收。

在ADR-0013追加接线设计和事前自评审后，已实现持久root broker、独立Unix/HTTP大文件API、策略/运行版本查询、幂等认领、上传/磁盘/记录/每租户预算、按ID与按键取消、持久取消围栏、状态与二进制分块查询、历史产物摘要复验及TTL/GC中断恢复。新请求绑定实际控制器、VMM/jailer、kernel/rootfs和资源/入口政策，升级后保留旧结果而拒绝按新版本复用。root重新验证API转发的凭据，任意宿主路径/大小写字段别名/非法UTF-8等拒绝。

21组broker/传输/管理器检查及显式启动的SIGKILL辅助进程覆盖50MiB真实流式传输、多个不同文档在1/2/4 worker配置下的重叠与上限、幂等竞争、租户/Unix peer、取消保留许可、丢响应时的取消围栏、文件损坏/状态和审计失败、跨进程恢复及GC。另有HTTP连接和慢上传背压检查，确保查询/取消不共用执行或上传许可。执行器fixture与真实VM严格分开；补丁重放后全部Go包race/vet、命令构建及guest九项Rust检查通过，该批源码、基线与补丁摘要见[broker组件证据](../testing/evidence/b5-document-broker.json)。

用户要求跟随最新指定sandbox后，已从实际工作树重取完整源码并三方重基，保留新生产配置路径检查、require-production、离线mkfs加载器、capabilities接口及v2/jobs的后端/签名清单选择器。选择器拒绝在启动前确认清理，不占用执行许可；文档入口认证错误保持合约中的稳定code。每次本机检查先后核对上游源集合/摘要，Git HEAD相同不替代内容验证。复用副本/SDK/缓存已迁入项目目录，guest采用独立workspace；协议目录、操作路径及需求门禁同步。

首轮按ADR-0016完成异步Rust mTLS客户端、严格模型/Go目录匹配、私有凭据读取、分离的有界HTTP许可、流式上传和绑定/摘要下载。实际Rust→TLS→Go API→Unix→持久broker检查通过50MiB及Go特殊字符规范化请求SHA、幂等和取消围栏；主服务尚未开放LO。当时x64与ARM64静态构建及各13项真实TLS/模型测试通过，ARM在项目内QEMU用户态工具中实际执行。上游离线版本切换更新也已保留；当前操作责任见[Rust客户端合约](../contracts/rust-sandbox-client.md)。

[v1客户端历史证据](../testing/evidence/b5-rust-document-client.json)绑定当时63份上游构建文件、归档/补丁、Rust客户端源码及两架构真实程序摘要；保留租约fsync、孤儿/cgroup-only回收和清理失败准入/ready检查。合并时统一清理失败状态，回收未确认不归还VM容量或公开输出。当时共享锁文件变化后一次完整117项Rust回归、18项Python门禁、实际Agent MCP流程通过；后续仅Go安全更新与重基脚本变化定向检查，未重复未变化的主Rust实现。9项源码/合约/真实Git重基检查通过；该证据不作当前v2通过证明。

2026-10-30按ADR-0016追加设计及自评审实现v2：root持久实例身份、认证租户作用域、请求/响应/分块的双重来源固定、稳定键SHA，以及只能从完整本地Binding匹配终态生成的CleanupProof。后端切换或token切换到其他租户在任何上传/围栏写入前拒绝；正常凭据轮换与broker重启保留作用域；复制存储、身份丢失/损坏及回收域变化失败关闭。HTTP路径仍为/v1，payload/RPC强制v2。

[v2本轮证据](../testing/evidence/b5-document-origin-v2.json)绑定最新70份构建文件，保留新增Python/Node离线SDK与SBOM打包逻辑、launcher故障503与租户限流检查。Go全包race/vet/build、Rust完整120项回归及18项Python门禁通过；x64与ARM64 QEMU各16项模型/传输/身份测试通过，真实Rust→Go 50MiB流程再次通过。10项源码/合约/真实Git重基检查通过；手写协议常量独立于生成表校验，仅Go变化时互通门禁也执行Rust字段对照。guest与Agent实现未变化，沿用原有绑定证据，不重复无关的业务检查。CI尚未远端执行，真实KVM/LO发布门禁保持未验收。

剩余：MCP真实提供者接入和持久远端绑定、LO客体rootfs/受控wrapper、签名制品、隔离远端生产部署、真实并行文档及完整产物验收。现有普通API的512KiB内联输入和1MiB普通输出不变，新文档通道独立支持50MiB及512MiB产物预算。当前不计真实LO或Firecracker业务E2E通过。

随后上游guest新增会话机制，已三方合并并保留host CID/地址族校验、会话数量/生命周期/剩余时间及套接字上限。文档协议保持单任务退出，拒绝会话operation；新增跨协议与初始化失败检查，guest共17项、源码/合约/重基共11项通过，见[会话兼容证据](../testing/evidence/b5-guest-session-compatibility.json)。此前v2客户端证据保留原源码绑定；双架构复验在编译前发现父构建脚本摘要变化，未绕过或静默更新工具链基线。

2026-11-06按用户要求恢复sandbox集成。重新抓取指定目录的216份构建源并三方合并；保留上游模板授权、code service、file watch和workload supervisor的新接口，也保留文档通道。上游随后修复workload停止与连接复位处理，再次无冲突重基并锁定源摘要`a643d522aefb...`、补丁摘要`79624f4d25eb...`。普通workload的`RLIMIT_FSIZE`仍为64MiB；文档任务按声明的输出上限设置，最高512MiB，并拒绝越界值，避免新supervisor使大文档输出被提前截断。Go全包race/vet/build、guest格式/严格Clippy及12+61项测试通过；5项需要额外环境的guest测试跳过。锁定补丁重放报告明确`upstream_checked=true`、`real_kvm_verified=false`。

Rust文档客户端同步新增的CapabilityReport字段及签名清单协议v4/v5，严格Go字段契约和真实mTLS→Go broker夹具通过；x64与ARM64 musl目标编译、x64执行及ARM64 QEMU执行各完成4项模型和12项传输测试。随后完整应用也重新编译、生成双架构离线候选包；这些包仍明确标记为非生产发布。当前没有本地`/dev/kvm`，真实Firecracker/LibreOffice并行业务、MCP提供者和持久远端绑定仍在发布门禁中保持未完成；后续证书与远端验收按用户提供的新材料继续。

用户指定的验收服务器已通过授权账户确认可访问`/dev/kvm`，Firecracker为1.16.1。为避免干扰sandbox团队，使用独立`osv-offline-validation-lomcp-*`目录和独立cgroup父节点；从锁定补丁构建静态mimalloc guest，并写入复制后的最小Linux rootfs。真实KVM下，已有session启动/关闭测试通过；新增可复用的[文档KVM夹具](../../integration/osv-sandbox/fixtures/document_kvm_acceptance_test.go)直接驱动Go backend与guest，将只读输入复制到客体后产生独立的27字节输出，经vsock回传并核对内容及SHA-256，宿主原输入未改变，作业目录回收。日志和镜像/测试程序摘要见[组件验收证据](../testing/evidence/b5-document-kvm-component.json)。此夹具没有经过持久broker HTTP API，也没有运行LibreOffice或MCP，不能作为最终并行发布门禁的通过依据。

上游继续添加port service后再次三方重基到220份源文件。新模块刚出现时缺少测试文件，随后补齐；本项目overlay针对严格Clippy消除两处无效表达式，保留上游功能并通过完整锁定重放。当前源摘要`55ab833960d7...`、补丁摘要`caf9b3c6a009...`；上述真实KVM结果绑定之前的216文件快照，尚未对新guest镜像重新执行，不跨版本冒用。

此220文件重放完成后，上游又修改`linux-guest/src/main.rs`；实时新鲜度检查失败关闭。锁定报告仍是该版可复现组件证据，不视为现时上游最新版。下一轮重基需在上游改动完成后重新执行并替换相应摘要证据。

port service继续增加guest VM测试和Go后端文件；221文件候选已完成客体测试、格式及严格Clippy，其中一项TCP输出边界测试首次受并发竞态影响，调整验收夹具的请求/响应顺序后在真实socket环境连续20次通过。候选采纳时上游又增加源文件，采纳脚本拒绝旧源集合；它仍保存在项目测试目录供下次三方合并，不覆盖220文件锁及其通过报告。当前选定源至少222份，待sandbox团队完成这一批改动后再重基。

220文件锁对应的新版guest KVM验收材料已由`build_sandbox_kvm_fixture.py`在项目目录构建，一份候选上传到验收机独立目录并核对压缩包摘要；随后SSH在密钥交换阶段关闭，新版VM尚未启动。脚本完善镜像内guest字节复验后生成的当前本地候选使用另一压缩包摘要，尚未上传；构建脚本现拒绝覆盖已有候选。真实KVM结果仍只覆盖此前216文件锁，不能将已上传等同于已验收。

2026-11-10按用户要求再次采用最新sandbox。560文件基线加入上游port/preview、推理、OTLP、SDK与OpenAPI构建测试输入；三处重叠修改逐一合并，保留文档broker的独立认证、上传、状态和有界HTTP连接。上游API生成器现合并7条文档路由与45条现有路由，规范JSON扩展随补丁重放；真实处理器错误响应与模型校验通过。开发副本的Go全包竞态测试、vet、命令构建、guest格式/严格Clippy、94项非特权Rust测试通过；6项需要隔离guest或QEMU条件的测试按原条件跳过。正式锁定重放和跨语言客户端另行记录在最新证据中；这些组件结果仍不能证明MCP→真实LO→KVM并行验收。

随后上游契约README单文件变化触发新鲜度门禁，重新捕获并采用源摘要`08d2006c…`的560文件基线；文档补丁内容未变。最终锁定重放两次核对上游一致，Rust 1.98.1真实mTLS→Go持久broker测试通过50MiB输入，x64与ARM64静态客户端各通过4项模型及12项传输测试，ARM在QEMU执行。版本、源码和报告摘要见[最新sandbox证据](../testing/evidence/b5-latest-sandbox-merge.json)；旧KVM组件结果仍只对应216文件快照。

同一最终锁定版的静态mimalloc guest已写入复制的最小Linux rootfs并回读核对，21MiB验收包上传到指定KVM服务器的独立`osv-offline-validation-lomcp-08d2006c`目录，上传包、kernel、rootfs和测试二进制均在远端复核摘要。真实Firecracker guest完成固定只读输入到27字节二进制输出的交换，SHA-256与原输入不变检查通过，测试退出后独立目录无残留作业目录。日志与精确制品版本见[当前KVM组件证据](../testing/evidence/b5-document-kvm-current.json)。该夹具直接驱动Go backend，没有经过持久broker、MCP或LibreOffice，`firecracker-lo-parallel`门禁仍保持未实现。

2026-11-17收到sandbox正式发布后，已用其干净提交`2715932880…`重基文档通道，未改动上游源码。发布版双架构签名归档已原位验签；派生源码的55条REST路由、86个schema、48个原生gRPC方法及仅追加的`RunResultOutput.cleanup_confirmed=17`通过生成器/ABI检查。锁定补丁可从2534文件基线及受摘要约束的二进制/vendor归档独立重放；Go全包race/vet/build、guest库32项和agent-init 74项测试、严格Clippy、Rust字段契约及真实mTLS到Go broker的50MiB传输已通过。[发布版集成证据](../testing/evidence/b5-sandbox-release-integration.json)记录精确摘要和测试范围。上游正式签名包不包含本项目的文档通道派生代码；本项目的真实LO并行、完整MCP链路及派生离线安装仍未过门禁。

## 测试

配置1/2/4、0/负数/超上限/未知项；共享clone、并发峰值、FIFO排队/背压、排队和运行取消、future丢弃、timeout/崩溃恢复、profile互斥及清理；真实LO至少多个文档任务重叠且输出独立可读。真实运行时未准备前，LO并行需求保持未验收。

依据：[LO CLI与UserInstallation](https://help.libreoffice.org/latest/en-US/text/shared/guide/start_parameters.html)、[LibreOffice宏配置源码](https://github.com/LibreOffice/core/blob/master/officecfg/registry/schema/org/openoffice/Office/Common.xcs)。
