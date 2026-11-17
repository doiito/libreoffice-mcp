# LLM建议与生成

仅当`lomcp://config`同时声明`capabilities.llm=true`且`lo_fill`包含`preview`、`generate`时使用。模型、endpoint、密钥环境变量、Prompt、风险规则、预算、超时和私有审计保留期都是管理员配置；Agent请求不能覆盖。

`preview`必须传`opt_in=true`、非空精确`tags`，禁止`*`。`priorities`只能引用这些标签。`hints`只放完成当前字段所需且已获授权外发的上下文；它进入受限私有持久记录与模型请求，不应写普通日志、幂等键或最终答复。模板在admission时固定为不可变内容摘要，预览是无产物的持久作业。

检查每条建议的`grade`、`high_risk`、`confirmation_required`、`automatic_eligible`和`reason`。只有`automatic_eligible=true`的值可用`decision_mode=automatic`，且提交值必须与预览完全一致。金额、日期、身份、账户、签署、印章、许可证等高风险字段必须由用户确认；`confirmed`可提交用户修改后的最终值。缺值、不确定值或未确认的高风险值应停止，不猜测。

`generate`绑定原`preview_job_id`和同一模板内容。`values`是最终决策，不是新的自由提示；服务从私有审计重建候选并验证当前策略、输入摘要和值来源。不要伪造provenance、Prompt版本、审计ID或把预览结果改写成普通`fill`来绕过确认。成功会生成新的DOCX artifact，不修改共通模板；要保存则继续使用独立`save_as`流程。

preview与generate各自使用由完整payload派生的稳定幂等键。超时或传输中断后查询原job_id或原键；不要换键重复调用模型。`SUGGESTION_CONFLICT`表示候选、策略、输入或自动资格不再匹配，应重新预览/审阅，不能降级为自动填充。`SUGGESTION_BUDGET_CONFIRMATION`只允许显式确认路径，不扩大管理员预算。

可运行Agent示例为`examples/agent_llm_suggestions.py`。当Agent自行启动stdio服务时，Python SDK默认只继承安全环境白名单；用`--inherit-env NAME`显式传管理员配置中指定的密钥变量名，绝不把密钥值写进参数、TOML、请求或输出。
