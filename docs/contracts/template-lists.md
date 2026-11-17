# 列表值合约

通过`lo_fill.fill`使用，先发现`native_lists=true`并读取实际Schema。v2值为`{"type":"list","value":["第一项","第二项"]}`；v1仍只接受字符串。仅接受1至10000个字符串，所有项遵守XML字符与请求总量限制，拒绝空数组、非字符串项、未知/重复字段及format/locale。零项使用显式if/each选择段落，避免输出有编号的空项目。

标签必须独占普通段落，可以跨Run/CDATA；固定正文、其他标签、原始Run内换行/制表、字段、绘图、书签、SDT及分节属性不能与列表标签混合。单项也执行完整结构检查。单元格中的普通独占段落可用，表格网格/行/单元格及其属性不变。

每项生成一个段落，保持原段落pPr及其numPr/numId/ilvl、样式、缩进和间距，新增内容继承锚点Run的rPr。模板通过样式继承编号时样式引用不变；模板未设编号时生成同样格式的普通段落。不会创建编号定义、设置起始值或修改numbering.xml/styles.xml。每项内的换行/制表成为软换行/制表，不新增项目。新增段落不复制paraId/textId；原段落身份保持，块内展开继续受全局ID分配器保护。

缺值保留标签，defaults及each词法作用域遵循已有优先级。所有提交值先验证，false分支不能隐藏空列表或控制字符。dry_run生成审计而不发布；结构不支持或预算超限整次失败。TagFill.value_kind为list，rendered_sha256绑定规范化后按换行拼接的项目；摘要filled_count统计标签出现次数。报告版本和DB schema无需增加。

原始共通模板、持久源版本及其CAS字节保持不变。填充得到独立产物，需要持久文件时用新名称save_as并核对完整下载SHA。Agent批量记录见`examples/agent-list-records.example.json`，统一指导见[Skill](../../skills/lomcp/SKILL.md)。完整MCP门禁为`scripts/template_lists_e2e.py`，RustFS/MinIO和ARM Linux QEMU复用独立XML/编号oracle。开发设计及边界见[ADR-0027](../adr/0027-template-list-values.md)。Word/WPS/LO消费者与视觉验收仍单独跟踪。
