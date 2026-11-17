# ADR-0043：生产建议 Runner 强制审计闭环

状态：采纳；2026-11-03，编码前设计及自评审。接续ADR-0034/0039/0041/0042，关联F-06、LLM-03/04/05/06、SEC-06、OBS-03。该步骤只接通生产Runner；缓存并发领取、当前策略复核、最终确认、管理员配置、MCP及新离线发布仍是后续范围。

## 设计

扩展`lomcp-suggest::Accounting`为显式审计协议。默认内存预算保持`disabled`，供离线组件和策略测试使用；生产Runtime Journal固定为`required`。Runner在读取预算、创建调用或发送网络之前检查Provider的固定回执能力，生产路径只接受`http_json`，拒绝默认`unobserved`适配器，不能先付费再发现无法审计。

审计预留仍是费用预留的同一事务：Journal从同一个`CompletionRequest`构造版本化语义Prompt，调用`reserve_audited_suggestion_call`，不允许回退旧预留。发送后只调用一次`complete_observed`。Runner把同一次观察的结果、回执和策略评估交给Journal；Journal负责将固定枚举映射为job-store类型并调用schema 8持久接口。通用Runner不依赖SQLite类型，job-store也不依赖Provider协议。

处理顺序固定为：网络许可、一次Provider观察、已知usage结算或unknown记账、策略评估、私有回执/评估保存、才允许把候选加入输出或进入重试/退避。成功只允许完整HTTP 200回执、解码内容和成功评估对象；模型输出无效、超额、拒绝和传输错误保存失败结局，不生成成功评估。私有评估保存原有`{"suggestions": [...]}`版本数据，由存储层再绑定tenant/job/batch/回执校验。

用户取消、截止时间或shutdown可中止尚未完成的网络Future；由于没有可验证的完整响应，先按原规则保留unknown费用，再保存来源为HTTP、正文缺失原因为`interrupted`、结局为`cancelled`或`timeout`。已经收到的结果不因随后取消而跳过结算或保存；取消只阻止候选返回及作业成功。Provider panic仍由现有受跟踪任务/根恢复处理，不伪造未取得的HTTP证据。

任何私有持久化错误都作为accounting失败结束：已经提交的费用不得回滚，不能重发同一请求，不能返回候选。可重试Provider错误只有在对应失败回执保存成功后才能创建下一attempt；每次attempt保持独立不可变Blob。所有敏感对象继续禁止普通Debug/Serialize，Runtime不输出原文或评估。

## 自评审（编码前）

- 不在Runtime旁路手写另一次HTTP桥接；Runner必须拥有唯一网络调用，因此生产测试要统计请求数并覆盖写入故障。
- 不把审计做成可忽略的回调。`required`的预留、回执转换或保存任一步失败都终止执行；`disabled`只供明确的组件/离线内存账户。
- usage先结算是不可交换顺序。保存失败、策略解析失败和取消均不能退款；有有效usage的Provider失败仍按已知值结算，无有效usage保持全额unknown。
- 在收到有效响应后，策略评估和保存必须先于再次检查取消，否则会出现费用已知但私有Blob永远停在reserved。保存成功不代表最终值获准采用。
- 取消时丢弃中的网络流不能声称保存了前缀；只有Provider实际返回的truncated/incomplete回执可保存对应字节，主动中止保存明确缺失的interrupted。
- 自定义测试Provider若包装HTTP能力，必须显式转发`receipt_source`和`complete_observed`；仅覆盖`complete`不能冒充可审计Provider。
- 生产接线不激活MCP。缓存领取、策略版本复核、最终值/来源确认和产物发布围栏仍未完成，完整`llm-suggestions-mcp`门禁保持planned。

## 验证与回归策略

先做定向Runner测试：双协议成功从真实HTTP经生产`execute`保存Prompt/原文/解码/评估；Provider错误及重试逐attempt保存；取消/超时保存unknown+interrupted；不可观测适配器在零账本/零网络前拒绝；回执SQL故障证明费用保留、请求一次、无候选且不重试。现有慢SQLite、外层Future丢弃、租约、shutdown、预算超额和发送前截止用例必须继续通过。

接口与测试稳定后运行受影响crate、格式和严格Clippy；冻结源码后再执行核心一次及x64/ARM QEMU Runner。Provider组件、三数据库SQL/DDL、OOXML和S3/MCP算法未改变时按独立输入摘要复核复用，不做无效全量重复。实际生产MCP、缓存和离线应用在对应实现完成后由各自门禁验证，不借本步骤证据提前激活。

## 实现后复审补充

首次实现后的逐分支复审发现并在冻结前修正三点。其一，旧`durable-run/v1`身份不能继续描述强制审计语义，提升为v2并把全部审计保留/容量策略纳入摘要，阻止既有作业跨语义复用。其二，mark-sent后再次检查取消可能发生在Provider竞态建立前；该分支保存`not_sent`，进入Provider/取消/截止竞态后被中止则保守保存`interrupted`，不声称HTTP已经送达。其三，策略评估数据包含候选值，临时序列化缓冲改用Zeroizing，并在数据内固定schema、政策revision/摘要及组件构建摘要；存储层仍添加独立绑定信封。

测试SQL故障触发器和只读断言查询留在`tests/support`，不加入生产SQL债务。受限命名空间的回环监听会统一报EPERM，授权本地回环环境用同一程序复验；这类环境失败不记作业务通过。定向结果稳定后才进入冻结核心和双架构门禁。
