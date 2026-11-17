# ADR-0028：原子内联编辑、软控制与字符格式

状态：已实现并完成本条范围验收，以下保留开发前设计与自评审。关联USR-DOCX-EDIT、DOC-EDIT-INLINE及ADR-0018/0019。原始丰富内容、结构增删、图片/控件与跨段书签范围保持，不以本条替代完整编辑要求；sandbox集成继续冻结。

## 设计（开发前）

扩展既有`lo_document.edit`，保持输入SHA、原始段落/UTF-8范围或同段书签、expected_text、64条批量、128KiB文字预算与独立草稿语义。replacement新增软换行和tab，CRLF/CR规范为LF，绝不解释为段落增删。原段落允许w:t、tab、textWrapping br、cr、noBreakHyphen和softHyphen，逻辑位置与extract_text及bookmarks使用同一token解释。page/column break、复杂字段/图形/修订/SDT等仍拒绝，不能把分页控制当普通换行。编辑后含软控制的文档必须能再次提取、清单和编辑。

每条edit增加可选非空format补丁：bold/italic/underline/strike布尔、half_points(2..400)、font(1..128 UTF-8字节)、color(6位RGB)、language(既有32字节语言标记规则)。省略字段继承锚点Run，显式false关闭对应格式；null、空补丁、未知/重复字段和对空replacement的格式请求拒绝。bold/italic及字号同时控制普通/复杂文字属性；strike设置单删除线并关闭双删除线。font统一四类字库并移除主题字体选择；color设置RGB并移除原themeColor/themeTint/themeShade，避免主题覆盖显式请求。language设置普通/东亚/双向语言。保留其他原始rPr，包括字符样式、间距、位置等；不改styles、numbering、theme或pPr。

格式只作用于替换/插入的文字，不能改变同一原Run中范围外的前后文字。沿用原始w:t/CDATA/实体区间映射，在锚点临时关闭原Run，插入继承后覆盖属性的新Run，再恢复原Run上下文；原内容前后仍使用原始rPr。新Run复制所需命名空间绑定，原Run拆分只允许无唯一身份的标准元数据；有未知/唯一身份属性、属性修订或歧义重复rPr/已覆盖属性时明确拒绝，防止复制ID或改错继承来源。零宽书签插入严格在起始/结束标记之间，无可继承Run时使用段落样式并叠加format。字段、图形和书签标记不重建。

非文本token采用独立原始范围补丁，能替换/删除软控制或在两侧插入，支持单次与同批混合w:t操作。所有坐标基于原始快照；重叠/边界插入歧义及书签交织规则不变。未指定format且只编辑既有文本的请求保持原XML补丁行为。格式上下文的复制在构造前累计预算，不能用64次复制巨型rPr绕过输出内存边界。继续启用标量结构守卫，核对pPr、表格和分节不变，最终ZIP重开后验证未声明部件、逻辑文本、书签及格式写入绑定。

旧请求不含format时序列化仍一致，持久旧作业可解码；数据库schema保持5。使用新格式/软控制时EditReport版本为2，逐项追加规范化渲染SHA和可选format SHA，不保存原文本或补丁JSON到普通MCP结果。原有v1报告字段兼容，普通MCP仍只返有界计数和产物/源版本。能力位、工具Schema、Agent示例、统一Skill、合约、门禁和追踪同步。

## 自评审（开发前）

- 不能只允许输出换行却拒绝下一次编辑；提取、书签和编辑坐标必须一致，并覆盖控制token作为唯一锚点的情况。
- 不能直接给整个原Run修改rPr，范围外前后文字格式必须保持；每次恢复的原Run不得复制未知唯一ID。
- 主题字体/颜色的优先级不能使显式format“看似写入、消费者仍使用主题”；需要独立XML oracle验证移除覆盖属性和实际目标Run。
- 不重建公共样式、编号或整个故事XML；旧单行路径保持兼容。对新增Run的预算在字符串复制前核算。
- 版本条件、幂等、取消、独立产物、save/save_as及租户边界仍复用已验收框架，不以新编辑能力绕过模板只读或降低门禁。
- 实际Office消费者/视觉和完整结构编辑继续单独跟踪；XML与MCP通过不等于完整生产发布。

## 验证计划

控制token与Unicode/CDATA/实体、跨Run、多编辑原始坐标、零宽书签/空段落、删除与边界插入、格式局部性/显式false/主题解除/命名空间、巨型属性预算和坏结构负例；编辑后再提取/书签/二次编辑；重开输出的负面绑定验证。源码冻结后一次核心回归，固定最终静态制品执行新MCP门禁及既有Agent/七模板/读取/生命周期/块/图片/列表，RustFS/MinIO复用新流程；刷新双架构离线包、x64断网安装和ARM QEMU。存储/取消实现不变时不重复旧完整网络故障矩阵。

## 资料

[Microsoft RunProperties](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.wordprocessing.runproperties?view=openxml-3.0.1)、[RunFonts](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.wordprocessing.runfonts?view=openxml-3.0.1)、[RunPropertiesChange](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.wordprocessing.runpropertieschange?view=openxml-3.0.1)。资料用于核对直接字符格式及修订边界，不作为本系统消费者验收证据。

## 颜色分支复核（修正前）

官方[MS-DOCX textFill](https://learn.microsoft.com/nb-no/openspecs/office_standards/ms-docx/043bb8cc-5be7-416e-9bbf-76342370122e)及[CT_FillTextEffect](https://learn.microsoft.com/en-us/openspecs/office_standards/ms-docx/38a5a1ea-7f9e-48ef-a69f-8df03e8428fc)定义直接文字填充，缺该元素时才由普通color决定。显式color必须同时将已存在的直接w14:textFill改为相同RGB的solidFill，不能留下noFill/旧实色/渐变盖住请求；未请求color时保留原填充。修改只进入新替换Run，原始前后rPr保持，源有的MC命名空间与兼容属性继续继承，不为普通Run无条件引入新扩展。既有style中的填充与color按Office级联规则处理，视觉消费者矩阵仍单独验收。补充三种填充及MCP独立oracle，完成后重构建与绑定最终静态制品；前一轮通过记录保留为修正前观察，不作为最终交付证据。

## 文本身份修正前的验证记录（历史）

15项新增Rust用例（12项内联、实际输出守卫、worker意图绑定、真实CLI各1项）及核心317项Rust/45项根Python、fmt/严格clippy通过，Agent辅助11项通过。最终静态x64制品完成18套MCP流程：local8套、RustFS/MinIO各5套；内联覆盖三文档并行、五项原坐标批量、正文/表格/页眉页脚、格式局部性、软控制/二次编辑、三种直接文字填充、原件与源版本、另存、失败原子性、非法格式入队前拒绝和实际Agent入口/重启幂等。七份用户原始模板额外完成富格式与软控制编辑，726个书签与原件SHA仍核对。

双架构静态应用/安装器、新包的所有负载/许可/当前Agent示例/Skill/合约字节核对通过；x64断网最小容器完成安装/更新/同schema回滚及数据保留/MCP。ARM Linux QEMU在无网与受限RustFS/MinIO中验证完整既有流程及新内联、渐变转RGB和实际S3字节，真机仍由用户手工安装。直接证据见[内联编辑检查点](../testing/evidence/b4-inline-edit.json)。

最终ARM RustFS首批普通文档曾失败，早于内联分支且初版日志没有逐job错误码；该失败与日志单独保留，原因未建立。同一最终制品补充脱敏失败元数据后，两种后端完整流程复测通过。核心之后仅该诊断分支变化，逐字逆差分重建原核心指纹证明其余编译器/配置/代码/测试未变，因此沿用真实317项结果而不伪造新core通过。已有SDK初始化/EOF观察、Office消费者/视觉和其他原范围仍继续跟踪，完整生产发布不因此完成。

## 文本身份复核（修正前）

软控制和Run分离会重复原w:t的开标签，检查范围须包括文本节点自身的xml:id等唯一身份，而不能仅检查Run/rPr。仅需要复制文本开标签的编辑明确拒绝携带唯一身份的节点；普通不分段替换继续保留原身份。增加真实失败回归，再修正统一queue入口，最终核心/静态及MCP矩阵重新绑定；此前检查点单独保留。

## 文本身份修正后的完成复核

新增用例先在旧实现上真实失败，再经统一queue入口守卫通过：格式分离、软换行和tab复制拒绝带唯一身份的文本节点，普通不分段替换仍精确保留其身份。最终核心4deebf750e1c1e353d13046e9145c32d87dcca4c2e4f9651fac3a432dd08d6f5完成318项Rust（本功能新增16项）、45项根Python、fmt及严格clippy，11项Agent辅助检查通过。该核心已包含ARM失败诊断分支，不再沿用此前317项指纹。

最终源码修订329f5050fc2f306e10ebfa2ea10df37c592f55b4d056d8f5de29766d6c665b6c对应全新双架构静态制品；固定x64制品的18套MCP流程和七模板、ARM无网及两后端QEMU均通过。此前ARM失败属于184c9524…候选制品，初始原因仍未建立；当前02dffef5…ARM制品独立完成完整矩阵，不能据此宣称旧失败已修复。修正前完整证据单独保留为b4-inline-edit.pre-text-identity.json；当前证据继续由b4-inline-edit.json绑定，完整原范围和生产门禁仍未完成。
