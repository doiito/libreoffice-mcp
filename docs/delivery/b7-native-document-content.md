# B7：原生文档内容与P1能力

## 设计

本批覆盖原方案P1的文本/表格提取、合并/结构diff、图片、显式循环条件及xlsx能力，不能用已完成的读取替代其余操作。读取分项已按事前ADR-0017设计与自评审，通过B4持久作业和MCP接线；用户新增创建、保存、另存及内容编辑也承接该框架，按具体动作继续设计、开发与验收。

其他P1分项仍须在实现前补齐具体Schema、引用/样式/编号/关系、容量及失败原子性设计；图片承接许可/尺寸/docPr/关系追加不变量，块操作承接深度/容器/vMerge/sectPr边界。未开放的MCP操作准确报告不可用。

## 自评审

- 提取属于逻辑内容，不代表渲染页序或布局；单元格合并保留定位元信息，不擅自合并成虚构文本。
- 合并、图片和块操作会修改条件部件及ID，不能沿用只替换文本的补丁白名单冒充结构完整性证明。
- 创建、保存、另存和通用编辑需要真实文件、版本及原件/目标冲突证据；预留op不算实现。

## 开发与测试

显式循环与条件按[ADR-0025](../adr/0025-explicit-template-blocks.md)完成开发前设计/自评审，已实现配对、作用域、行/段落展开及全局克隆标识保护；新增实际MCP门禁与统一Skill，最终验证证据见后续检查点。

文本/表格提取已接入原生引擎、真实MCP与不可变分页，组件测试和实际Agent E2E通过，直接证据见[原生读取](../testing/evidence/b4-native-document-read.json)。书签清单及普通段落范围/同段书签的原子内联编辑也已接入MCP，使用7份用户原始模板和独立ZIP/XML oracle验证，见[书签与真实模板](../testing/evidence/b4-bookmarks-reference-templates.json)。跨段业务书签的窄安全结构替换由ADR-0048接续；用户原始样本中的复杂范围及真实Office消费者仍保持独立验收边界。


创建、版本化save/save_as/open/list和直接产物/文档/授权摘要输入已按ADR-0019接入真实MCP，含共通模板只读和TTL后文件保留；证据见[文件生命周期](../testing/evidence/b4-document-lifecycle.json)。RustFS字节后端已按ADR-0020接入，实际存储健康与故障检查独立于原生引擎语义测试；其完整发布状态见USR-RUSTFS。

显式块检查点已通过：F-10/BLOCK-01标为verified，42项新增边界/行值/展开测试及全核心258项Rust/42项Python通过。固定当前静态x64制品执行块门禁与既有Agent、读取、七原始模板、文件生命周期；真实RustFS/MinIO也执行相同块流程，ARM QEMU验证each/if及原件版本保留。直接证据见[显式块检查点](../testing/evidence/b7-template-blocks.json)，合约见[循环与条件](../contracts/template-blocks.md)。其他P1、视觉消费者矩阵及完整生产发布仍未完成。

图片注入按[ADR-0026](../adr/0026-native-image-injection.md)完成设计→自评审→开发→测试，F-11/IMAGE-01/SLA-3标为verified。支持PNG/JPEG、文本标签与picture SDT inline/anchor、EXIF方向及contain/cover、各故事关系、循环词法行值、共享ID及许可审计。原媒体和既有关系/类型条目逐字保留，输出再核对真实绑定；非法图片失败无产物。35项新增图片用例与核心293项Rust/43项根Python通过，固定静态制品完成local/RustFS/MinIO真实MCP及影响回归、双架构离线包、x64断网安装与ARM本地/S3 QEMU功能。直接证据见[图片检查点](../testing/evidence/b7-native-images.json)，合约见[图片注入](../contracts/images.md)。视觉/消费者、任意结构编辑、其他P1分项及完整生产发布仍未完成。

列表值先按[ADR-0027](../adr/0027-template-list-values.md)完成开发前设计与自评审。原方案§5.5的List在需求台账中补为LIST-01，不能因早期v1富值记录未单列就遗漏。已完成有界union、独占段落与编号继承、9项定向测试及固定最终静态制品的local/RustFS/MinIO实际MCP，LIST-01为verified。当前核心302项Rust/44项根Python、15套MCP、x64断网安装/更新/回滚及ARM无网/S3 QEMU通过；直接证据见[列表检查点](../testing/evidence/b7-template-lists.json)。

结构编辑按ADR-0029增加lo_document.edit_blocks：段落/表格插入、替换及删除，正文/表格单元格/页眉页脚，现有样式/编号引用及范围/分节/容器保护。固定静态制品21套MCP、七原始模板及双架构功能已验，见[当前检查点](../testing/evidence/b4-block-edit.json)。F-12的xlsx/合并/diff及复杂结构范围继续保留，不能由该操作替代。

ADR-0048在既有块编辑器上增加跨段业务书签结构替换的可证明安全子集：同容器普通边界段落、replace非空类型化块、保留标记/边界属性/范围外字节；嵌套或交错范围、字段、修订、SDT、Drawing、对象、数学、AlternateContent及节属性全部拒绝。父Runtime、手写MCP Schema、窄能力位、实际Agent入口和统一Skill同步；引擎17项定向测试及真实MCP三文档块编辑/书签/另存/幂等/原件保护通过。

原生DOCX总门禁不再是固定失败占位：`document_operations_e2e.py --require-rich-content`重新执行并绑定同一二进制的读取、生命周期、内联、结构/书签、图片、五类SDT、显式块和七份用户样本报告。五类SDT另有真实MCP/XML状态E2E，验证plain/date/dropdown/combobox/checkbox、并行3文档、另存、失败无产物及共通模板原字节不变。该门禁不声称真实LibreOffice或Word/WPS视觉验收；复杂用户样本消费者门禁仍单独保留。
