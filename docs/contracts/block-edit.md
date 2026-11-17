# DOCX原子段落与表格结构编辑

lo_document.edit_blocks接受input、expected_input_sha256、1..64项edits以及可选mode/idempotency_key。先读取同一输入快照的extract_text/info；普通target为paragraph或table、part及对应零基索引。跨段业务书签target为bookmark、part和name，并须先读取同一输入的bookmarks清单。索引和书签范围始终按原输入计算，expected_text必须精确匹配。表格文字为其所有选中段落按LF连接（包括空段落/嵌套表格）；段落含软控制的逻辑文字与extract_text一致。

```json
{"op":"edit_blocks","input":"模板.docx","expected_input_sha256":"0000000000000000000000000000000000000000000000000000000000000000","edits":[{"target":{"kind":"paragraph","part":"word/document.xml","paragraph":0},"expected_text":"原段落","position":"after","blocks":[{"kind":"paragraph","runs":[{"text":"新增内容"}]}]}],"mode":"async","idempotency_key":"insert-reviewed-section-v1"}
```

position为before/after/replace；replace空blocks删除完整目标，before/after必须非空。blocks采用create的段落/Run/表格模型，包含字符格式、对齐、标题、现有编号引用、列宽、表头、横向及纵向合并和两层表格。正文body、hdr/ftr及tc可编辑；不支持的故事容器返回UNSUPPORTED_DOCUMENT。表格嵌套深度包含原祖先；单元格必须以段落结束，容器不能被清空，不向既有容器隐式补段；新表格空格及嵌套表末段沿用create的规范空段落生成。

bookmark目标只用于跨段范围，position固定replace且blocks非空。起止标记必须有效配对、不是编辑器位置、位于同一受支持块容器的两个普通边界段落；范围中不得有嵌套/交错书签或权限/批注/校对范围、字段、修订、SDT、Drawing/对象、数学、AlternateContent、节属性及其他复杂块。expected_text为标记间受支持逻辑段落按LF连接的精确文本。成功时保留起止标记、两个边界段落属性和范围外XML，只移除范围内旧内容并在边界段落之间插入新块；同段书签继续使用lo_document.edit。

Normal新段落不设置pStyle，继承文档默认样式；title/heading1..6必须在文档实际styles关系解析到的部件内唯一存在。list引用现有唯一匹配的单层bullet/decimal编号，不猜测固定ID，不重置编号。缺失、重复、外部或歧义定义明确拒绝；公共styles、numbering及关系均不修改。新片段自行绑定Word命名空间且不复制原唯一身份。

普通paragraph/table目标包含书签/范围（含拼写/语法标记）、分节、字段、修订、SDT、图片/绘图等复杂内容时不得replace。范围标记内部或跨界编辑拒绝；原分节和标记不删除。bookmark目标只有上一段定义的窄安全子集例外。复杂容器中的块不支持。相交、嵌套、同点插入及插入/替换边界冲突整批失败。expected_text累计128KiB；新块累计沿用create的10000块、50000 Run、100000格、8MiB文本限额，edits序列化不超过4MiB，并受实际XML/ZIP/报告预算约束。

结果document.op=edit_blocks、saved=false，提供可下载独立草稿与输入/输出、逐项意图和变更部件摘要。源模板/保存文件revision不变，需要保留结果时显式save_as到新名称。输出重开验证；未触及部件和XML范围外字节保持。当前DB为schema v10；普通块报告版本1，含结构书签时为版本2，父Runtime均与原入队意图逐项绑定。

能力位native_document_block_edit和操作发现决定普通块可用性；bookmark目标还要求native_document_structural_bookmark_edit。Agent入口examples/agent_document_edit.py接受edit或edit_blocks并检查全部所需能力，仍要求稳定幂等键；跨段书签示例为examples/agent-bookmark-block-edit.example.json。该示例加载上限256KiB，较大业务请求可直接使用实际SDK但须符合服务总预算。CLI为lomcp edit-blocks INPUT.docx REQUEST.json NEW.docx，拒绝覆盖。实现/测试状态以[ADR-0029](../adr/0029-atomic-document-block-edit.md)、[ADR-0048](../adr/0048-structural-bookmark-document-gate.md)和需求矩阵为准；任意复杂控件/图片结构编辑及消费者视觉仍待独立验收。
