# DOCX原子内联编辑

`lo_document.edit`沿用input、expected_input_sha256、1..64条edits、mode及idempotency_key。target仍是普通段落UTF-8范围或text_editable同段书签，所有坐标基于原始输入。expected_text及replacement合计最多128KiB，XML非法字符拒绝。返回独立草稿，不改变公共模板或已保存源版本。

replacement支持tab和软换行，CRLF/CR统一为LF；不增加段落。编辑器使用与extract_text/bookmarks一致的w:t、tab、textWrapping br、cr、noBreakHyphen、softHyphen逻辑位置。结果可再次读取、书签定位和编辑。page/column break、字段、绘图、SDT、修订容器、跨段/交织书签及不支持的保护仍拒绝。

```json
{"target":{"kind":"range","part":"word/document.xml","paragraph":0,"start_byte":0,"end_byte":6},"expected_text":"原文","replacement":"新文\n第二行\t补充","format":{"bold":false,"italic":true,"half_points":24,"color":"123456"}}
```

可选format为非空补丁，只影响replacement：bold/italic/underline/strike为bool，half_points为2..400整数，font为1..128 UTF-8字节非控制字符串，color为6位RGB，language为1..32字节字母数字及短横线。省略继承锚点Run，false关闭格式。null、未知/重复字段和对空replacement的格式请求拒绝。只格式化原文时使用相同expected_text和replacement，并设置format。

bold/italic及字号同时写普通/复杂文字属性。strike设置单删除线并关闭双删除线；underline写single/none。font统一ascii/hAnsi/eastAsia/cs，解除对应主题字体；color转大写RGB并解除themeColor/themeTint/themeShade。language统一val/eastAsia/bidi。其他字符属性/样式引用继承，不改变styles、numbering、theme、pPr、表格或分节。

格式化替换分离新Run，原始前后文字恢复原rPr；命名空间按URI保留。会复制未知身份、属性修订或歧义重复属性的Run明确拒绝，无继承Run的零宽书签/空段落以段落样式加补丁创建新Run。需要分离文本开标签时，携带xml:id等不支持的唯一身份也会拒绝；不分段的普通替换保留其原身份。上下文复制在分配前受累计输出预算限制。整批冲突或预算失败无产物；输入字节/SHA/版本不变，需要持久文件时显式save/save_as。

普通旧请求/报告保持v1序列化；使用新格式或软控制时EditReport为v2，逐项增加rendered_sha256及可选format_sha256，分别绑定规范化文字和实际格式意图。worker报告与入队请求逐项核对，实际ZIP重开后验证逻辑文字、格式Run位置/属性摘要及书签，未触及部件逐字不变。数据库仍为schema v5，无新迁移。

能力位为native_document_inline_edit、native_document_soft_break_edit及native_document_run_format。调用示例为examples/agent_document_edit.py与agent-inline-edit.example.json；示例中的输入SHA/精确原文/范围需要由实际快照替换。示例可选--save-as，新名称冲突仍失败；重启后复用原请求/幂等键，普通输出不打印原文/替换文本。离线包位于agent/对应路径，规则同步在[统一Skill](../../skills/lomcp/SKILL.md)。

实际门禁scripts/inline_edit_e2e.py覆盖三文档并行、正文/表格/页眉页脚、格式局部性、二次编辑、前置条件、保存另存、独立源及S3字节、Agent示例重启幂等；ARM Linux QEMU复用其核心流程。开发前设计见[ADR-0028](../adr/0028-rich-inline-document-edit.md)。结构增删、任意图片/控件和复杂书签编辑、Office消费者/视觉及完整生产发布仍单独跟踪。

显式color也会把原有直接w14:textFill（无填充、实色或渐变）改为同RGB的solidFill，保留前后原Run和原有兼容命名空间；不请求color则继承原填充。
