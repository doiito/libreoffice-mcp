# ADR-0012：复用指定的Firecracker/KVM/最小Linux沙箱

状态：采纳，覆盖B5早期bubblewrap后端设计。来源：用户2026-10-29明确指定独立的 `osv_sandbox` 项目，并提供独立验收服务器。

## 设计

安全边界使用该仓库的`firecracker-linux`生产路径：非root mTLS API、root-only Unix launcher、Firecracker jailer/KVM、只读最小Linux rootfs与input盘、每任务scratch、客体UID/GID降权、禁网、cgroup配额及lease回收。不使用OSv或QEMU路径，也不回退到其他进程沙箱。

LO并行池继续共享`lo_bridge.workers`，每个运行槽对应独立microVM任务及私有profile。许可覆盖提交、客体执行、产物接收、终止/回收确认；未知远端状态不能按HTTP连接断开直接判定VM已死、释放槽后重复执行。持久job记录sandbox任务绑定，重启需要对账而非只重建本地Semaphore。

本机所给sandbox源码基线`ce9a4282e3e659fbe4d90dd88eddc0da42043ca4`已只读检查。当前API：`GET /v1/doctor`与`POST /v1/jobs`，mTLS+Bearer；RunRequest支持只读input_files，但总计512KiB、HTTP body 1MiB、普通输出1MiB，尚无大文件产物导出或显式取消/回收确认API。不能将本服务50MiB文档限制缩小为512KiB来绕过接入差异，也不能以PDF base64塞日志代替生产产物通道。

接入需要受控文件通道：输入内容寻址/有界流式传输到只读input盘，客体产物有界分块返回、大小/sha256/任务身份校验和原子登记；不在宿主挂载不可信输出文件系统。协议/大小限制、租户授权、取消确认、幂等任务查询和启动对账形成扩展契约。扩展先在本仓库隔离副本设计/测试，涉及外部仓库写入按工作区权限审批；不修改现有业务sandbox部署。

验收使用用户指定KVM服务器和证书目录；账号/口令/私钥不入仓库、日志或测试证据。先只读确认资源、现有服务和KVM；测试采用独立目录、端口、cgroup、进程和镜像。无硬件证据的Mock仅证明客户端/协议和调度逻辑，不作为真实Firecracker/LO并行通过。

## 自评审

- guest Linux必须带Writer运行时、字体和固定LO wrapper；现有64MiB BusyBox rootfs不能凭配置变出LO。新LO rootfs保留同一PID1和vsock协议，固定制品hash/SBOM。
- HTTP超时不等于远端任务不存在，连接断开取消虽已在launcher实现，仍需可验证任务终止/回收证据；不能让新任务突破workers上限。
- mTLS API与root launcher职责保持，不能为了大文件绕过认证或让主MCP进程直接以root启动VMM。
- 并行验收同时观察多个真实VMM/LO任务和独立输出，配置/模拟测试与真实硬件结果分开。
- 证书有效期、CPU/内存/磁盘、生产doctor实际检查后决定验收条件，不预填通过；不擅自更改服务器其他业务的全局配置。

## 当前事实

本机及提权只读检查均无`/dev/kvm`。用户授权的远端验收机已成功通过指定非root账户连接并只读确认KVM、Firecracker/jailer1.16.1、cgroup和sudo可用；尚未启动测试VM或修改远端部署。用户允许独立验收CA/临时证书，正式证书后续提供。之前构建的固定Debian/LO镜像仅可作为新microVM rootfs的受控输入材料，不能将先前bubblewrap探测计为当前沙箱验收。
