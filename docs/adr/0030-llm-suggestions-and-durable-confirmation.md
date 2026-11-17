# ADR-0030：LLM建议、预算与持久确认的执行边界

状态：采纳；2026-10-31开发前设计与自评审。细化ADR-0008，覆盖完整B6；按组件、持久编排、MCP顺序推进，不缩减原范围。本批不修改其他团队sandbox工作树。

## 完整设计（开发前）

显式值继续为唯一默认主通道。lo_fill.preview需明确opt_in与精确标签白名单，不发布DOCX；generate只选择已复核且可自动采用的低风险建议，explicit > default > llm > unfilled。高风险即使evidence命中也只能预览；确认由调用方回传显式values，绑定原模板SHA、建议/版本及最终值审计。assumed默认不直通，扩展风险不能移除内置规则。不把Provider返回的grade/指令作为授权。

新增独立lomcp-suggest组件：有界同块上下文、规则、严格响应解析、Prompt资产、预算/合批和OpenAI兼容/Anthropic/Fake适配。复用不可变DOCX安全读取与分析，支持标题/样式/节/同段兄弟标签和120 Unicode字符；多处同名保留各上下文并统一求值，冲突候选退回uncertain，不能last-write-wins。作者优先级显式传入；无法从模板结构证明的样式/节留空，不杜撰。结构块/行作用域和非文本值不交由模型自动构造。

原始标签作为稳定键；风险匹配使用NFKC、小写及去格式控制的副本，不改变真正标签或值。内置中文全量和英文别名、可加不可减正则；bounded regex编译。手机号/身份证/邮箱在hints、标题、样式、节、兄弟标签和所有上下文序列化之前脱敏；值包含脱敏占位符不得成为建议。PII默认开启，普通请求不能关闭。公开日志只用固定码/计数；原始响应、具体上下文与值只能进入受限审计。

Provider仅接受管理员固定endpoint/model/密钥环境变量名。HTTPS默认，HTTP只允许显式本机回环例外；禁止重定向、环境代理、SDK隐式重试和任意请求头/URL参数。OpenAI兼容Chat Completions与Anthropic Messages分别验证完成终止原因、文本块、拒绝/工具调用及usage，返回内容不超过32KiB；外层JSON envelope有独立总上限。模式固定为配置的json_schema/json_object/prompt_json，不在错误后静默放宽。HTTP错误体和transport错误永不拼进公开错误。

模型只返回请求标签的字符串values、evidence及uncertain，拒绝重复键、额外字段、富类型、标签越权、矛盾状态、非法Unicode/控制字符和尾随/markdown。context_hit必须有原始已发送上下文或hints中的实际片段，并证明标签/别名与值的绑定，单纯值出现不够。多个出现位置不相容则不能自动取值。prompt/system与数据JSON分离；模板指令始终为数据。

默认每请求8192预算/最多40标签，硬限500标签/32KiB响应。保守计数包含system、完整动态Schema、数据、协议开销与输出预留，不能把近似计数冒称精确tokenizer。优先级低的上下文120→60，再分批，仍不够则unfilled；同名标签不跨批重复求值。每作业另有总token上限。Provider重试最多2次，只用于明确瞬时故障，共用作业截止时间/取消和预算；截断、拒绝、Schema/授权错误不盲目重试。

持久编排必须先落盘再向Provider发请求：新schema在严格迁移/外键/未知结构拒绝基础上增加租户日token预留、每次调用状态、审计和版本化缓存。每次尝试先原子领取额度，响应按核验usage结算，已发送但无法确认消耗按预留收费，不因取消/超时或重启退款后重复计费。没有跨系统原子事务，重启不自动重放未确认的已发送模型请求；保留unknown并待查询/明确新执行。缓存键绑定租户/模板/上下文/hints/白名单/provider/model/Prompt版本与SHA/策略/脱敏版本，命中仍重新校验当前风险，不跨租户复用。

Preview/generate复用持久作业、输入固定、取消、租约和原子产物发布；Provider调用在独立受限网络任务执行，不能阻塞Tokio或传密钥进env_clear的原生worker。纯Rust填充始终在既有可终止worker执行。LLM采用值通过受信内部来源绑定记录provenance=llm，不能冒充user；外部请求不能伪造该来源。prompt/raw response/grade/最终值及来源留存90天可配，并纳入空间额度/安全清理。预览持久作业/审计允许，不发布DOCX或改变模板；页面化只展示授权建议，不把raw provider envelope暴露为普通资源。

## 顺序与门禁

1. 组件：有界上下文/规则/预算/Prompt与真实HTTP适配，零模型计费Fake回放50个已登记模板，静态跨架构和ARM功能；各广义需求先记录部分证据。
2. 持久编排：schema迁移、租户日预留/未知消耗、取消/重启/缓存/审计留存、预算与空间竞争；故障用例与持久输入固定。
3. MCP：preview→展示/确认→显式fill及generate受限直通，真实Agent/Schema/分页/错误、独立输出与原件不变；同步Skill/CLI/配置、双架构包与真实RustFS/MinIO。只有完整相应范围有证据才激活能力和门禁。

组件通过不等于MCP或真实云模型已验；FakeProvider不能冒充云端质量/可用性。真实云验收需要运营配置，当前无密钥时继续完成本机协议与其他实现，不提前把全目标标完成。

## 自评审（开发前）

- “预览不落盘”解释为不发布/修改DOCX；否则与持久作业及90天审计相冲突。文档与Schema要分别说明。
- HTTP200不等于有效建议：拒绝、max_tokens/length、tool_calls、多个choice/混合内容和缺usage必须固定失败；模型声明context_hit不可信。
- Pattern规范化只用风险副本；白名单仍按真实标签精确匹配。脱敏后生成的新数据片段不能重新证明原始PII值。
- 32KiB是内部JSON内容上限，外层转义可能更大；必须逐块限制body，解码后再限内容，不能先read_to_end再检查。
- 只限制输出token或只做内存计数不能履行成本护栏。重试、断线、取消与重启都有未知消耗；不能自动退款并重发。
- Provider错误不可泄露key、URL、PII或原始响应。配置Debug/Serialize不能把秘密加入MCP资源，固定返回码保留错误分类。
- 未完成持久预算/审计/来源绑定时不得开放preview/generate或把假fixture包装成生产功能。纯组件仍执行真实网络协议负例和完整预算/规则测试。
- Prompt回滚是选择已登记资产版本/SHA，不用修改文件覆盖历史；资产/Schema/策略变化必须使缓存失效并触发50模板离线门禁。

## 组件实现评审补充

有效usage即使伴随拒绝、截断或不合法完成内容也应结算，不把可证明的消耗当成未知。超过预留的已知usage必须完整登记并停用自动采用，不能截断到额度或因数据库约束而丢弃账目。Runner独立检查usage，不仅依赖Provider适配器；未来持久账本必须支持记录超额而拒绝后续领取。发送后无法取得合法usage时保留预留，组件内存计数不宣称跨重启有效。

组件质量报告将实际编译输入摘要嵌入测试程序，并同时绑定编译器、目标、profile及flags。脚本只在全部绑定一致时复用报告；ARM和x64使用独立报告路径。50份自编DOCX与固定模型响应只证明规则回归，未证明付费模型质量或生产MCP闭环。

## 官方协议依据（读取记录）

OpenAI[Chat Completions](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create)及[Structured Outputs](https://developers.openai.com/api/docs/guides/structured-outputs)，Anthropic[Messages](https://platform.claude.com/docs/en/api/messages/create)、[结构输出](https://platform.claude.com/docs/en/build-with-claude/structured-outputs)和[错误](https://platform.claude.com/docs/en/api/errors)于本轮读取。模式能力由配置及协议回执验证，不推断所有兼容服务都支持同一字段；model由管理员提供，无默认付费模型。
