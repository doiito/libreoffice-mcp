# ADR-0046：管理员LLM配置、密钥边界与Runtime预装配

状态：采纳并验证，2026-11-03完成编码前设计、自评审、实施和影响回归。接续ADR-0030/0033/0039/0043/0045，关联CFG-01、LLM-03、LLM-04、LLM-05、LLM-06、LLM-09与SEC-06。本步骤只建立管理员配置和Runtime Provider装配；在持久preview/generate MCP路由完成前，公开能力继续为`llm=false`。

## 问题与边界

现有建议组件接受受信Rust调用方构造的Provider、Policy、Plan、预算和私有审计策略，但服务配置只有早期通用预算字段，无法表达Provider协议、格式、模型、密钥来源、Prompt版本、输出/作业额度、保留配额或执行期限。直接把这些字段加入MCP请求会允许租户选择付费目标、降低审计或绕过管理员风险策略；把API key写进TOML又会进入备份、诊断和配置资源。

本决策把所有外部Provider和硬上限归管理员所有。MCP请求后续只能提交显式opt-in、精确标签白名单、脱敏hints、优先级和采用决定；不能提交endpoint、model、协议、格式、密钥名、Prompt版本、风险正则、费用上限或审计配额。

## 设计

`[llm]`增加显式`enabled=false`、固定Prompt版本、输出预留、作业token、请求期限、assumed采用开关、保留调用行上限和私有审计保留/容量上限；既有context、批量、每日token、脱敏及高风险扩展继续保留。`enabled=true`必须同时存在唯一`[llm.provider]`，包含OpenAI Chat或Anthropic Messages协议、完整HTTPS endpoint（仅显式数字回环可用HTTP）、model、响应格式、token字段、超时及密钥环境变量名。Anthropic版本显式固定，协议不支持的组合拒绝。禁用状态可以预配并验证Provider非秘密字段，但不读取密钥或构造客户端。

Provider配置复用建议组件的同一`HttpConfig`类型及单一纯验证函数，避免配置层和执行层产生两套URL/协议规则。密钥只有环境变量名称进入TOML；Runtime在`enabled=true`启动时读取一次对应环境变量，用Zeroizing临时值构造敏感Header。配置解析、公开资源、错误、Debug、序列化和证据不含密钥值。Provider继续禁用环境代理、重定向、隐式重试和压缩解码，连接/总期限有界。

Runtime只保存`Arc<dyn Provider>`并提供受信嵌入读取器；公开MCP Server即使管理员启用也继续声明`llm=false`，因为“Provider已装配”不等于持久作业、取消、结果分页和最终授权路由已完成。启动缺密钥或Provider构造失败应拒绝服务启动，不能静默降级为无审计Provider。禁用状态不要求环境中存在密钥。

## 自评审（编码前）

- 配置层若复制URL规则，后续组件收紧会留下可解析但不可执行的配置；必须由`HttpConfig::validate`作为同一事实源。
- `enabled=false`仍应验证已写入的非秘密Provider字段，防止启用时才发现拼写或危险HTTP；但不能读取密钥，便于安全预配和离线检查。
- 公开资源若输出endpoint、model或密钥变量名，会暴露内部拓扑和凭据命名；PublicConfig只保留既有安全默认，不序列化Provider。
- `enabled=true`但MCP能力位变true会让Agent调用尚无持久语义的路由；能力位必须由完整路由门禁而不是配置布尔值决定。
- 允许请求覆盖Prompt、风险规则、预算或审计期限会破坏缓存身份、费用围栏和最终来源授权；这些字段只能来自Runtime持有的配置快照。
- 在配置解析时读取环境变量会让纯验证依赖进程状态并可能将密钥错误带入日志；读取只发生在Runtime装配，错误固定映射为配置不可用。
- `allow_assumed`默认必须false；开启仍不能覆盖高风险、结构化目标、sticky仅预览或显式确认要求。
- 审计容量必须满足global≥tenant≥job，行数满足global≥tenant，并与JobStore相同硬上限；单位换算要检查溢出。

## 验证计划

配置测试覆盖默认关闭、启用缺Provider、预配禁用、两协议合法组合、危险URL/认证信息/查询/隐式HTTP、错误模型/密钥名/Anthropic版本、Prompt和全部预算边界、未知字段及公开视图脱敏。Provider测试证明纯验证不读取环境变量，而Runtime装配证明启用缺密钥失败、禁用缺密钥成功、合法密钥只产生可用受信Provider且不进入公开配置。

随后运行格式、严格Clippy、完整核心与双架构建议Runner编译门禁。实际付费云调用不是本步骤验收；回环Fake HTTP仍只验证协议。持久MCP preview/generate、Agent确认示例、统一Skill和新离线包继续由后续门禁控制。

## 实施与验证

`HttpConfig::validate`成为不接触密钥的单一非秘密配置校验入口，`HttpProvider::new`在同一规则通过后才解析密钥并构造敏感Header。`lomcp-config`增加严格、未知字段拒绝的Provider、Prompt、风险规则、请求/作业/每日额度、调用保留和私有审计边界；签入示例默认关闭且不含密钥。公开配置仍用显式字段白名单。

Runtime启动先执行完整配置校验；仅在`enabled=true`时解析命名环境变量并构造唯一`Arc<dyn Provider>`，该步骤位于Workspace、JobStore和worker创建之前。确定性测试通过注入的密钥解析器证明缺密钥返回固定`InvalidInput`且工作区路径不存在；合法密钥形成受信Provider，但公开视图不包含endpoint、model或密钥变量名。MCP Server的能力位没有改为true。

主动`llm-operator-config`门禁通过8项配置测试、1项纯Provider校验和1项Runtime启动边界测试。完整核心回归通过93项Python、格式、严格Clippy及workspace Rust/doc tests；其中Runtime 44项、Provider HTTP 10项。首次完整回归因一处rustfmt换行失败，失败报告保留，机械格式化后用新指纹全部通过。父工程Rust 1.98.1/GCC 14.2.0 musl工具链在x64原生和ARM64 QEMU各实际执行35项建议组件及23项生产Runner测试；账本门禁按新Cargo.lock重新确认x64 74项、ARM64 QEMU 72项。没有付费云调用，没有修改另一团队sandbox，也没有改变schema或共享SQL，因此三数据库SQL报告按未变输入复用。

此检查点只验证管理员配置与启动装配，不声明完整LLM生产服务。持久作业入队/恢复、MCP preview/generate/confirmation、Agent示例与统一Skill的LLM流程随后由[ADR-0047](0047-durable-llm-mcp-workflow.md)完成；当前schema离线应用包以及可选MariaDB/PostgreSQL生产后端仍由各自门禁阻止发布。
