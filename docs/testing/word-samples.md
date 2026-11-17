# 用户参考Word模板

2026-10-30用户提供`tests/word_samples`七份原始DOCX。本项目测试可用，外部分发许可与生产者Office版本均未提供；不随离线应用包分发，不把文件名或应用属性推断为消费者兼容证据。原件不重存、不预处理，事实清单为[word_samples.manifest.json](../../tests/word_samples.manifest.json)。

| 文件 | 逻辑段落 | 总书签 | 非编辑器位置书签 | 跨段落书签 |
|---|---:|---:|---:|---:|
| 一审开庭笔录（民事） - 副本.docx | 67 | 173 | 171 | 43 |
| 刑事一审庭审笔录（模板）.docx | 116 | 1 | 0 | 0 |
| 刑事判决书（速裁）.docx | 45 | 1 | 0 | 0 |
| 庭审笔录（速裁）.docx | 79 | 1 | 0 | 0 |
| 开庭笔录（模板速裁）.docx | 75 | 273 | 271 | 181 |
| 笔录模板.docx | 12 | 12 | 12 | 0 |
| 简易程序庭审笔录中版（模板）.docx | 99 | 265 | 263 | 137 |

合计726个书签。三份只有`_GoBack`光标书签，没有可作为业务定位的书签；其他文件还存在`CURMOUSEPOS`编辑器位置标记。非编辑器位置书签计数不表示全部是用户输入字段，也不表示都可编辑。全部样本没有`{{变量}}`文本标签。跨段落以实际配对后的逻辑起止段落判断，不能按“起始段落找不到同ID结束”统计：部分标记在段落之外，须单独披露，不能误算为跨段落。

`刑事一审庭审笔录（模板）`包含AlternateContent图形的Choice/Fallback，逻辑提取只选Fallback，116为当前逻辑段落数，原XML共117个段落不代表提取缺失。刑事判决书包含表格和SDT；原生读取不因模板填充不支持某个SDT而拒绝整个文档。两个样本的documentProtection显式enforcement=0，编辑保留此未启用声明；启用/无法明确判定的保护和writeProtection仍拒绝编辑。

`scripts/word_sample_corpus.py`仅依赖标准库，在解析ZIP/XML前检查已评审文件集合、大小、类型与摘要；发现新增、缺失或变更时失败，脚本不会自动更新清单。ElementTree oracle独立计算逻辑文本、书签配对与UTF-8位置。修改样本需评审其内容及来源、更新清单和相关基线，再执行门禁。

`scripts/word_samples_e2e.py`使用哈希锁定SDK和真实MCP服务，依次完成每份文档的info、extract_text、bookmarks、原子文本edit、分块下载和独立ZIP/XML检查。4份按书签编辑，3份按普通段落范围编辑；检查源摘要、标记、段落/Run/表格/分节属性、未改部件逐字节一致。另有明确标注的去除全部书签派生文档，覆盖真正零书签的空快照及编辑。错误输入SHA、批量中途条件失败、跨段落拒绝均检查无成功产物、无未登记文件、明确且不自动重试的错误码；书签分页及服务重启单独验证。

可复用脚本和清单在项目内；本地SDK使用`.venv-agent/bin/python`，测试数据位于`test-runtime/word-sample-runs`的独立一次性目录，摘要结果写入`test-results/native-document/word-samples-e2e.json`，不输出文档正文。CI在agent-client执行，`word-samples`发布门禁保留；完整DOCX门禁仍覆盖后续复杂编辑和文件生命周期。该原生MCP报告本身不代表外部消费者实际打开或视觉测试，实际LibreOffice自动验收见下文。

2026-11-04新增[实际LibreOffice消费者验收](evidence/b4-word-samples-libreoffice.json)：`scripts/lo_consumer_e2e.py`通过真实MCP为七份原件各生成独立编辑草稿，再在固定摘要、断网、只读的LibreOffice 7.4.7容器中打开全部14份DOCX并导出FODT和PDF。脚本核对PDF可提取的修改内容、页数、ODF中共717个业务书签名称及编辑前后命名/页面样式树，原模板字节保持不变；源和草稿的页数逐份均相同。运行目录在项目`test-runtime`且结束后删除，报告仅保留摘要。`word-samples-libreoffice`自动门禁现为active。Word 2016/365与WPS的人工打开、修复提示及视觉审阅仍由`word-samples-consumer`门禁追踪为planned；上述自动检查不冒充这两种消费者的结果。
