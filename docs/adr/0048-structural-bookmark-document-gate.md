# ADR-0048：跨段书签结构编辑与原生DOCX总门禁

状态：采纳并完成实现/验证，2026-11-03完成编码前设计与自评审，同日通过实现、真实MCP组合门禁和影响回归。关联DOC-01、USR-DOCX-EDIT、USR-WORD-SAMPLES、USR-FILL-COPY、USR-AGENT-EXAMPLE、USR-AGENT-SKILL和USR-AGENT-GATES；接续ADR-0017、0018、0019、0026、0028和0029。本项不依赖另一团队的Firecracker sandbox，也不把原生Rust DOCX处理表述为LibreOffice执行。

## 背景与缺口

当前MCP已实际开放DOCX创建、信息/文本/书签读取、同段书签及文本范围编辑、段落/表格结构编辑、版本化保存/另存、图片标签/图片控件填充和五类文本状态控件填充。`native-docx-operations`仍保持planned，因为`document_operations_e2e.py --require-rich-content`只返回固定错误，且跨多个段落的业务书签只能列举、不能作为类型化结构替换目标。已有分项E2E不能单独证明一个Agent能够发现并组合完整文档生命周期。

## 决策

`lo_document.edit_blocks`新增`target.kind=bookmark`，字段为`part`和`name`。它只处理跨段结构书签，位置必须是`replace`且替换块非空；同段书签继续使用`lo_document.edit`，段落/表格坐标继续使用原有目标。请求仍绑定输入SHA、精确`expected_text`、稳定幂等键和原始快照坐标，最多64项、正文预条件总计128KiB、完整请求4MiB。

可编辑跨段书签必须满足：起止标记有效配对且不是编辑器位置标记；标记分别是两个普通段落的直接子节点；两个边界段落属于同一个body/header/footer/table-cell容器；边界之间只含可安全删除的普通段落/表格；范围内不存在嵌套或交错的书签、权限、批注、校对、修订、域、控件、Drawing、对象、数学、AlternateContent或节属性。任一条件不满足返回`EDIT_UNSUPPORTED`，名称或正文前置条件漂移返回`DOCUMENT_CONFLICT`，批内物理范围重叠返回`EDIT_CONFLICT`。

结构替换保留原书签起止标记、边界段落属性及书签范围外的前后内容；清除起始标记后的旧边界内容、结束标记前的旧边界内容和中间完整块，在两个边界段落之间插入经过既有类型、样式、编号、深度和输出预算校验的新块。`expected_text`按文档顺序取标记之间的受支持逻辑段落文本并以LF连接，包含边界段落的选中片段。审计报告schema提升为2并保存目标名称、旧范围摘要、替换块摘要和实际输出摘要；父Runtime继续逐项重建请求并校验worker报告。

公开能力新增`native_document_structural_bookmark_edit=true`，手写MCP JSON Schema同步新增bookmark分支。Agent只有同时发现该能力及Schema分支后才能提交跨段书签结构编辑，不得把拒绝降级为整段覆盖、任意XML或宿主命令。

`native-docx-operations`总门禁改为真实组合门禁：同一当前服务二进制分别执行读取分页、创建/版本保存/另存、内联格式、段落/表格/页眉页脚及跨段书签结构编辑、图片控件填充、文本状态控件/显式结构模板填充和真实Agent入口；每项使用独立工作区及独立ZIP/XML/像素/数据库oracle。总门禁只聚合实际子报告、二进制摘要和成功状态，不用固定布尔值替代执行。模板与已保存源版本必须保持不变，所有写操作产生新Artifact或显式新revision。

## 编码前自评审

- 允许任意跨段范围会误删节属性、嵌套表格容器或Range标记；首版必须采用可证明的同容器安全子集，拒绝不明确结构。
- 仅把bookmark加入Serde枚举而不修改手写MCP Schema、能力位、Agent指导和父Runtime报告校验，会产生“内部可用、Agent不可安全发现”的伪交付。
- 结构书签不能复用同段文本splice；块XML不能插入未闭合段落。实现应保留两个边界段落，把新块放在它们之间，并分别清除标记内旧内容。
- `expected_text`必须从不可变输入按公开读取语义独立重建，不能信任调用方提供的书签正文，也不能把原文写入公开审计。
- 批量编辑需要在所有目标解析、冲突及预算检查完成后才发布输出；任一晚失败不得留下Artifact或部分保存文件。
- 图片和控件已有`lo_fill`生产路径；总门禁应实际运行这些路径，不重复增加一个可绕过许可、尺寸、SDT状态和模板只读规则的任意编辑入口。
- 总门禁不得宣称Word/WPS/LibreOffice视觉一致性或真实LibreOffice执行；消费者验收和Firecracker门禁保持独立。

## 验证计划

先增加引擎单元测试：跨三段/中间表格替换、标记保留、范围外字节和未修改部件不变、二次编辑、同段/跨容器/嵌套标记/复杂内容/空块/非replace/预条件错误/批内重叠拒绝。再验证MCP严格Schema、动态能力、父Runtime报告绑定、真实Agent跨段书签编辑、保存为独立文件和源版本不变。最后运行组合总门禁及影响回归；只有上述证据全部通过才把`native-docx-operations`从planned转为active。

实际结果：document_blocks定向17项、Runtime报告绑定、MCP Server测试及workspace Clippy通过；真实块编辑E2E验证3份并行文档和结构书签；新增五类SDT真实MCP/XML状态E2E；组合门禁本轮生成并绑定读取、生命周期、内联、块/书签、图片、SDT、模板块和七样本八份报告，结果见`test-results/native-document/rich-operations-e2e.json`。core门禁包含95项Python、workspace全Rust及doctest；docs门禁通过。`native-docx-operations`已转active。外部消费者、RustFS完整发布、三数据库完整后端及Firecracker/LO并行门禁仍独立保持planned。
