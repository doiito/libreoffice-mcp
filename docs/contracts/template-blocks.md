# 显式模板循环与条件

现有`lo_template.analyze/validate`及`lo_fill.fill`支持显式块；以`lomcp://config.capabilities.native_template_blocks`及实际工具Schema为准。原生Rust实现，无需LO，不改变共通模板。创建/任意内容编辑、转换和图片插入按各自能力处理。

段落each使用各独占普通段落的`{{#each 明细}}`与`{{/each}}`，两端直接容器相同；输出删除标记段落并复制中间完整内容。行each的边界各独占不同行的一个单元格，处于同一直接表格；**循环区间包含首末数据行**，只清除标记文字，保留这些行的其他内容。若边界单元格有额外段落/内容，就不符合行块规则。

条件为`{{#if 已确认}}`或`{{#if !已确认}}`及`{{/if}}`，采用相同段落边界；仅允许布尔字段引用与可选!。支持既有自定义分隔符、Unicode/点号键、跨普通Run的边界；全局块结构最多两层。旧隐式`{{#明细}}`、内嵌边界、跨容器、重叠/相同范围及子块吞并父边界均拒绝。

```json
{
  "op": "fill",
  "template": "common.docx",
  "values": {
    "客户": "示例客户",
    "明细": {"type": "rows", "value": [
      {"名称": "服务费", "金额": {"type": "number", "value": "123.45"}, "已确认": {"type": "bool", "value": true}},
      {"名称": "材料费", "金额": {"type": "number", "value": "12.30"}, "已确认": {"type": "bool", "value": false}}
    ]}
  },
  "mode": "async",
  "idempotency_key": "case-001-values-v1"
}
```

金额/日期等沿用已有富值规则。行字段可为字符串或富值，包括内层rows；内层行→外层行→请求全局→默认值依次查找，点号是键名的一部分，不执行对象路径或代码。行字段来源继承所在rows的user/default来源。条件只接受typed bool；each只接受typed rows，错误类型终态INVALID_VALUE。

缺失rows/bool保留整个原始块，报告missing_block_value和unfilled_count，不填其中标量；若外层each正在克隆，包级ID及书签清理仍适用。空rows生成零份，false条件删除，true条件只去边界；`!`取反。空表可保留表格属性/网格而无数据行；单元格删除所有段落或展开后以嵌套表结束时补充合法空段落。所有请求/默认数据先校验，即使条件false也不能隐藏非法数据或模板。

行克隆保留trPr/tcPr/gridSpan/tblGrid、段落/Run属性及编号引用；不得切断vMerge，所有克隆表格须有可验证网格。分节、跨边界/畸形书签、跨部件注释/脚注/尾注引用、权限范围、修订、不能安全处理的唯一ID/VML、克隆域和书签超链接拒绝，完整SDT仅支持单元格内。带documentProtection的文档拒绝结构块，普通标量路径维持原有行为。

each克隆删除内部完整书签对并报告数量，不能把相同书签名复制为多份。docPr/cNvPr、SDT标识、段落paraId/textId和锚点anchorId/editId从包级占用集合分配新值，嵌套已分配ID不重复改写；媒体与关系只读。if本身不克隆标识或清理书签。循环内待删除书签若有包内超链接引用则拒绝；有克隆书签且文档存在域时，在完整域解析器可用前也明确拒绝，防止跨Run域引用失效。整个输出重开ZIP及XML校验后才发布，失败无半成品。

含块的Analysis/FillReport使用schema_version=3，普通模板仍为2；这是报告版本，与数据库版本分开（开发树数据库6，已验mimalloc应用快照5）。块以each_block/if_block标签出现在既有分页标签列表中，附block描述（part、原始一基段落、原始UTF-8 XML范围、布局、深度、字段、取反），span=(0,0)。scopes列出外到内each字段，结束边界不另算变量。块图有结构缺陷的部件跳过块元信息/作用域构造，只返回定位缺陷和可读取的普通标签，防止超深图放大分析内存。填充标签审计保留原名/原始一基段落及零基block_path，块审计记录path/status/iterations、值摘要/来源和清理计数；顶层block_expansion变更范围基于原始XML，不暴露临时包装或槽名。

MCP摘要增加block_count/block_iterations/removed_bookmarks/reassigned_ids；完整报告仍在受限持久结果中，当前无完整报告分页API。值JSON封装沿用schema_version=2并增加rows类型，v1仍仅字符串。引擎修订变化使旧分析缓存失效，客户端应发现能力，不能向旧版本盲发rows。

所有rows合计（包括默认及嵌套）最多10000行、100000字段、两层数组；解码时拒绝重复键及超深JSON。输入/输出沿用包预算，最多10000个实际展开迭代（each/if合计）、100000个新ID；标量/未填/块审计合计最多max_tag_occurrences（默认10000），序列化审计最多4MiB，渲染工作量按实际片段及命名空间包装累计受max_total_bytes限制。命名空间上下文单份64KiB、去重总量512KiB。各项独立约束，达到行数上限不保证其他预算也满足。

Agent复用[统一Skill](../../skills/lomcp/SKILL.md)及示例`examples/agent-block-records.example.json`，用现有`examples/agent_mcp.py --records ...`发送（离线包对应`agent/agent_mcp.py`和`agent/agent-block-records.example.json`）；分析一次后按SHA/修订和服务原生并发预算批量处理。输出为独立草稿产物，持久保留用save_as新名称；不得保存回模板。

设计与自评审见[ADR-0025](../adr/0025-explicit-template-blocks.md)。验收入口为`scripts/template_blocks_e2e.py`；RustFS/MinIO存储验收也执行同一流程，并为不同部署建立独立测试命名空间。Word/WPS/LibreOffice视觉兼容矩阵尚未完成，不能据合成XML/MCP测试宣称完成。
