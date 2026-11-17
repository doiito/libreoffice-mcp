# DOCX操作合约与当前能力

以当前服务的`tools/list`和`lomcp://config`为事实源。现有DOCX能力由原生Rust引擎执行，实际LibreOffice执行另行集成与验收。

输入包校验要求主文档内容类型、唯一根Office关系和WordprocessingML主文档根节点一致；根与主文档关系表必须有正确命名空间、唯一ID、有效目标模式和受限内部URI。缺失的非身份内部目标或悬空主文档引用产生`BROKEN_RELATIONSHIP`告警并保留原字节，具体图片填充仍拒绝使用失效关系；外部关系只告警，不访问地址。结构伪造、重复关系ID和越界目标直接拒绝。

| 操作 | MCP入口 | 当前状态 |
|---|---|---|
| 模板分析、校验、标签定位 | lo_template list/analyze/validate | 已实现 |
| 文本标签及富值填充 | lo_fill fill | 已实现，输出独立DOCX产物 |
| 显式段落/表格行循环与条件 | lo_fill fill | 已实现each/if，两层嵌套及结构保护，见[块合约](template-blocks.md) |
| 五类SDT内容与状态填充 | lo_fill fill | 已实现plain/date/dropdown/combobox/checkbox |
| PNG/JPEG图片控件及普通标签注入 | lo_fill fill | 已实现inline/anchor、显示框、许可及追加式媒体/关系，见[图片合约](images.md) |
| DOCX属性、摘要、段落与表格统计 | lo_document info | 已实现原生持久作业 |
| 文本、表格单元格与故事来源提取 | lo_document extract_text | 已实现不可变内容快照及资源分页 |
| 书签配对、位置、类别与可编辑性 | lo_document bookmarks | 已实现不可变清单及资源分页 |
| 创建DOCX | lo_document create | 已实现类型化构建及持久命名文件，含段落/Run格式、标题/列表、表格、默认页眉页脚、属性与纸张设置 |
| 段落范围/同段书签内联编辑 | lo_document edit | 已实现原子文本、软换行/制表和局部字符格式，生成独立草稿；支持普通表格单元格/页眉页脚，见[内联合约](inline-edit.md) |
| 段落/表格插入、替换、删除 | lo_document edit_blocks | 原坐标原子块编辑，见[结构编辑合约](block-edit.md)及实际能力位 |
| 跨段业务书签结构替换 | lo_document edit_blocks | 已实现同容器窄安全子集，保留标记；要求独立能力位，复杂范围拒绝 |
| 图片及控件内容操作 | lo_fill fill | 已实现图片控件/标签及五类文本状态控件填充；任意结构编辑未开放 |
| 保存、另存独立目标 | lo_document save/save_as | 已实现实际快照持久化、目标版本/名称冲突及独立产物 |
| 打开与分页列举已保存文件 | lo_document open/list | 已实现，作业/临时产物TTL不删除当前已保存文件 |
| 文档合并、结构对比 | lo_document merge/diff | 预留，未开放 |
| LibreOffice转换、PDF预览等 | lo_convert、lo_fill preview | 集成与真实运行时验收待完成 |

## info与extract_text

两个操作接受`input`（租户inbox文件名、已登记模板别名、授权内容摘要、out_产物或doc_已保存文档）、`mode`（sync/auto/async）和可选`idempotency_key`。不接收宿主路径或可弱化的包安全配置。默认及同步模式仍只等待配置快路径，超过后返回同一持久job_id；用`lo_job.status/result`续查，不能反复提交新任务。

```json
{"op":"info","input":"contract.docx","mode":"auto"}
```

成功结果的`document.info`包含输入SHA、实际格式、包部件/解压大小、受限核心属性、故事/段落/表格统计和逻辑文本政策。属性是文档声明值；每项最多4096 UTF-8字节，截断有标志。故事样本按24KiB预算返回，`story_count`和总段落/表格计数仍覆盖全部受支持部件，`stories_truncated`明确说明样本。信息JSON最多96KiB。

```json
{"op":"extract_text","input":"contract.docx","mode":"async","idempotency_key":"extract-contract-v1"}
```

完成后`document.extraction`提供输入SHA、`docx-logical/v1`版本、记录/段落数、快照大小与SHA；`document.content_uri`指向`lomcp://documents/{job_id}/text`。提取产物的媒体类型为`application/x-ndjson`，不是DOCX。只计算一次，后续读取此快照；服务重启和inbox原文件变动不改变已经固定的内容。

## 内容分页与语义

首次读取content_uri，随后把返回的`next_cursor`原样放入`?cursor=...`续读，直至`done=true`。页含job_id、输入/产物SHA、提取版本、总记录/段落数和最多100条记录。游标绑定job、输入SHA、产物SHA、版本及字节位置，只允许记录边界；错误来源、重复参数、非规范数值、越界和过期作业拒绝。

每条记录包含part、paragraph、annotation_id、嵌套table_path、text、start_byte/end_byte和paragraph_complete。偏移是该逻辑段落的UTF-8字节位置；长段落分段但不拆开Unicode字符，空段落也有完成记录。表格定位保留表/行/单元格/网格列、gridSpan和横向/纵向合并状态，便于重建结构关系。每条JSONL记录最多64KiB、全部快照最多512MiB，超限在发布前失败。分页直接读取有界快照片段，避免每页解压原DOCX。

注释/脚注/尾注身份不作截断；缺失、空值或超过128字节明确拒绝，避免把不同来源压成相同ID。

主文档优先，其余受支持故事按部件名排序；页眉、页脚、脚注、尾注、批注分别标明来源。读取当前修订内容及已存储的域显示文本，排除删除/moveFrom内容与域指令，保留tab、换行和Unicode。隐藏文字包含在逻辑结果中；数学文字按线性内容提取。AlternateContent采用Fallback，不合并Choice与Fallback。无Fallback、altChunk及需要字体解释的sym显式拒绝提取，info给出限制计数。结果不包含渲染页码，也不声称视觉布局或域重算结果。

支持普通及Strict命名空间的DOCX读取；填充的Strict限制另行适用。宏、签名、DDE、活动内容、加密/伪装/越界ZIP及不安全XML仍沿用统一包拒绝策略。输入文件始终不变；读取不生成修改后的DOCX。

## 存储与验收

读取检查点曾从schema v1事务升级到v2，增加document分类和媒体类型并保留作业、别名、幂等、产物和审计；开发树当前schema为v10，v3开始引入的文件引用与后续迁移边界见下文。未知结构/未来版本、损坏外键和政策不符拒绝；迁移失败回滚。旧二进制不能直接打开未来schema，正式升级/回滚还须完成一致数据库备份恢复的离线发布验收，不能只切换旧二进制。已发布的B8 schema v5应用快照不包含后续新增能力。

`scripts/document_operations_e2e.py`基础模式通过真实SDK、MCP、作业和worker验证读取、多页内容独立oracle、游标拒绝、重启、空快照、媒体类型及CAS固定。`--require-rich-content`会重新执行并聚合创建/版本保存/另存、内联、段落/表格/页眉脚、跨段书签、图片、五类SDT、显式块和七份用户样本门禁；每个报告必须本轮生成且绑定同一二进制摘要。该组合门禁不证明真实LibreOffice或Word/WPS视觉一致性。设计与事前自评审见[ADR-0017](../adr/0017-native-document-operations.md)和[ADR-0048](../adr/0048-structural-bookmark-document-gate.md)。

## 书签清单与文本编辑

`lo_document op=bookmarks`接受与读取相同的input/mode/idempotency_key，原生作业一次生成`docx-bookmarks/v1` JSONL快照，媒体类型仍为application/x-ndjson。完成结果为document.inventory和content_uri=`lomcp://documents/{job_id}/bookmarks`。使用返回游标续读，游标前缀b1，与文本快照d1分离；跨作业、跨类型、错误摘要/版本/边界拒绝。快照及每行预算与文本提取一致；空文档清单返回空记录和零字节产物，不当作失败。

清单每项包含part、原始id/name、hidden、editor_marker、start/end（零基paragraph与UTF-8 byte_offset）、text_editable和reason。bookmarks总数按schema包内标记真实配对验证；重复ID/名称、结束早于开始、缺对及超限拒绝。`_GoBack`与`CURMOUSEPOS`只标为编辑器位置，不能自动作为业务字段。business_bookmarks是其余书签计数，隐藏/交叉引用名称仍保留，不能据此推断业务含义。段落外/未选中修订范围的位置为null且不可编辑，不猜测边界。

`lo_document op=edit`必填input、expected_input_sha256和1..64条edits。expected_text和replacement合计最多128KiB，replacement支持Unicode文本、软换行和tab，CRLF/CR规范为LF；XML非法控制字符拒绝。可选format按[内联合约](inline-edit.md)只作用于替换文字，省略字段继承锚点Run。每条edit包含target、expected_text和replacement，原文不匹配、非UTF-8边界、相交范围或歧义同位置插入使整批失败。所有偏移基于原始快照，与extract_text相同，不按前一条修改后的文本重算。

```json
{
  "op":"edit",
  "input":"transcript.docx",
  "expected_input_sha256":"<info或提取结果的64位小写SHA256>",
  "edits":[{
    "target":{"kind":"bookmark","part":"word/document.xml","name":"CaseNumber"},
    "expected_text":"原案号",
    "replacement":"新案号"
  }],
  "mode":"async",
  "idempotency_key":"edit-transcript-v1"
}
```

无书签时target改为`{"kind":"range","part":"word/document.xml","paragraph":0,"start_byte":0,"end_byte":6}`，并提供对应精确原文。普通范围不能穿越书签标记边界；零宽书签插入发生在起始标记之后。书签名称按part精确匹配，不能把任意相同文本替换为所有匹配项。输入接受租户文件名/已登记别名、授权内容摘要、out_产物和doc_文档；摘要优先在登记CAS中解析，否则固定同租户可读DOCX产物，不能跨租户或把NDJSON快照当文档。直接产物不复制进长期CAS。doc_当前版本在提交事务中固定，之后并行保存和TTL不改变该作业输入。

编辑保留Run属性、段落/表格/分节和全部未触及部件，替换值继承首个触及Run；无Run的零宽书签新增普通Run，继承段落样式。普通软换行/制表/非断行或软连字符可编辑；分页/分栏控制、复杂内联段落（字段、修订、图形、超链接、控件等）、跨段落或交织书签、Strict写入、启用/不明确的文档保护及writeProtection仍明确拒绝。显式enforcement=0/false/off的禁用保护声明原样保留。报告给出每条操作定位和原文/替换摘要、各修改部件前后SHA、输出大小与SHA；不返回原文。新格式/软控制使用v2编辑报告并增加规范化文字/格式意图摘要，旧请求序列化和v1报告兼容，数据库当前为v10。产物重新打开并验证，输出最多50MiB以便后续重开。

成功结果document.op=edit、document.saved=false及artifact提供可下载独立DOCX草稿。原件不变，save/save_as需要显式调用；模板fill不会自动提交任何文件版本。前置条件/批量冲突终态error_code=DOCUMENT_CONFLICT，不支持的文档编辑=UNSUPPORTED_DOCUMENT，输出预算=OUTPUT_LIMIT；这些错误不自动重试，失败没有产物。无效请求字段/大小在提交作业前拒绝。

本地CLI同引擎提供`lomcp bookmarks INPUT.docx OUTPUT.jsonl`和`lomcp edit INPUT.docx REQUEST.json OUTPUT.docx`，REQUEST使用同一内部op=edit、expected_input_sha256及edits结构，不含MCP input/mode/idempotency_key；支持--options中的dry_run，目标已存在拒绝覆盖，不能以CLI运行替代MCP验收。真实样本清单及验证边界见[参考模板](../testing/word-samples.md)，设计与自评审见[ADR-0018](../adr/0018-bookmarks-and-reference-templates.md)。


## 版本化文件生命周期

create接收受控name（DOCX basename）和类型化document，构造并实际保存revision=1的文件。document包含body、可选header/footer、properties和page。块kind=paragraph含runs（text及可选format）、style、alignment和list；kind=table含column_widths及rows/cells，支持grid_span及有效垂直合并、最多两层表格。style支持normal/title/heading1..heading6，list支持bullet/decimal；format支持粗体/斜体/下划线/删除线、half_points、font/color/language；页面paper=a4/letter、orientation=portrait/landscape及top/right/bottom/left，尺寸和页边距单位twip。正文/页眉页脚为空时补合法空段落。全文最多10000块、50000 Run、100000单元格及8MiB文字，仍受包节点/大小和请求预算约束。结构/图片/复杂控件编辑未因此自动开放。

```json
{"op":"create","name":"材料.docx","document":{"properties":{"title":"审理材料"},"body":[{"kind":"paragraph","style":"title","runs":[{"text":"审理材料"}]},{"kind":"paragraph","runs":[{"text":"初始正文"}]}]},"mode":"async","idempotency_key":"create-material-v1"}
```

成功结果document.saved=true，document.file包含id/name/revision、created_at/updated_at及artifact（id/sha256/size_bytes/media_type），顶层artifact与实际文件对象相同。doc_文件ID独立于out_产物ID；物理对象存于私有后端，以受控名称登记，不开放宿主路径。文件名最多240 UTF-8字节、必须DOCX后缀，拒绝路径/设备名/尾部点空格/控制与双向文字控制字符；租户内ASCII大小写不敏感，其他Unicode按原字节区分。

open使用document_id或name之一，list使用可选cursor(doc_ID)/limit(1..100)。当前文件字节不随来源作业结果/临时产物TTL删除；旧版本失去文件和活跃作业引用后按产物TTL回收，不承诺无限历史。

```json
{"op":"save","input":"<草稿out_ID>","expected_input_sha256":"<草稿SHA256>","document_id":"<目标doc_ID>","expected_revision":1,"mode":"async","idempotency_key":"save-material-v1"}
```

save验证输入包和源SHA，保持实际ZIP字节不变，发布独立对象后在同一租约围栏事务内比较目标版本并递增revision。save_as使用input、expected_input_sha256和新的name，产生独立doc_ID、revision=1和实际字节对象，源文件/版本不变。名称已存在或版本条件不符为DOCUMENT_CONFLICT；不自动覆盖、不以路径/模板别名指定保存目标。任何失败不发布半个文件版本。

客户端意图幂等先于可变doc_解析和版本检查；同一成功save请求重试返回原job/版本，不能因目标已更新而误判冲突。不同参数复用相同键仍为IDEMPOTENCY_CONFLICT。输入在提交事务中固定不可变对象/摘要/来源版本，排队时不会读到后续保存的内容，正在使用的对象不被GC删除；已经进入删除outbox的对象不能新固定。摘要在同租户登记CAS或可读DOCX产物中解析，因此Agent分析后的内容SHA可以继续用于填充，不能读外租户或NDJSON对象。

lo_fill始终产生独立新文档，绝不保存回共通模板：inbox原件、模板别名/CAS字节和已保存输入revision保持不变。需要保留填充产物时由Agent显式save_as到独立名称；客户端落盘也应拒绝覆盖原模板/已有文件。

schema v3新增documents/native_intents/job_inputs/document_writes与租户外键约束，schema v4新增后端身份和发布日志，v5增加未确认写入恢复；v6–v10依次增加持久预算、私有审计、回执、最终采用授权和私有预览请求。受支持旧布局严格事务升级，未知结构/自定义触发器/未来版本拒绝。旧二进制不能直接读取新库；离线发布仍须一致备份恢复验收。发布源码指纹包含SQL表定义和迁移，不能复用仅Rust源码未变的旧构建。

真实生命周期入口scripts/document_lifecycle_e2e.py验证创建/读取/草稿/版本保存/独立另存/重启后TTL保留、冲突/失败无产物及3份共通模板填充和2份已保存来源填充。完整丰富编辑组合门禁已由`scripts/document_operations_e2e.py --require-rich-content`执行；RustFS完整发布门禁仍独立跟踪。当前可配置local/s3字节后端，实际能力位反映配置，见[存储合约](document-storage.md)。健康路径与故障证据独立记录。
