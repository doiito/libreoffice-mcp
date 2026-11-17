# B2：富值、内容控件与CDATA

## 设计（开发前，2026-10-29）

本批落实F-02/F-04、VAL-01/02，扩展F-01/F-03/F-05和SLA-1/2，保留B1安全限制与无LO依赖。上轮已形成代码、测试和证据，判定为实质进展；当前没有需要接管的存活构建句柄。

### 契约与渲染

- 增加`TemplateValue`：string/Text、TextLines、Date、Bool、Number、Choice。JSON接受字符串或带type对象，拒绝未知属性/类型；v1只接受字符串，v2接受union，未知版本拒绝。旧`fill_template`字符串API包装新的`fill_template_values`，同一实现路径，不维护两套注入算法。
- defaults也采用富值，优先级仍为user>default>unfilled。LLM及其来源隔离在B6处理，本批不伪造LLM来源。CLI继续支持旧values文件，并接受版本化values envelope；服务完整FillRequest由B4装配。
- Date验证公历日期（含世纪闰年），默认ISO。普通标签优先format提示，再取值format；SDT优先自身dateFormat/lid，缺失时取解析后的格式/语言并登记控件状态。支持有界的年/月/日/月份名/星期及引号字面量格式，未知格式拒绝。locale取显式值/配置、锚点lang、文档默认lang、默认en-US；默认日期格式仍ISO。
- Number从JSON数字原词法或十进制字符串解析，使用十进制位运算及四舍五入（半值远离零），不经f64。支持0、#,##0、可选小数#、固定小数0、货币字面量、百分比及负数格式；locale决定小数/分组符。限制数值长度/指数/格式和输出，禁止NaN/Infinity及指数膨胀。
- Text的换行/制表仍生成br/tab。TextLines在普通段落标签处拆成多段：前缀保留首段、后缀保留末段，新段复制pPr和锚点rPr；克隆段移除paraId/textId等唯一身份属性。复杂跨容器、带sectPr/书签/绘图/域等的段落不能悄悄复制，返回定位错误；相关结构扩展仍需后续验收。空数组按空文本处理。plain SDT使用软换行且须multiLine=true，不接受会生成多段的TextLines。

### SDT分析与注入

- 按URI识别SDT和Office2010 checkbox；名称优先直接sdtPr/alias，再tag。分析报告同时列variable与sdt标签、类型/列表/格式/多行元信息及上下文，不能从嵌套控件中误取父控件名称。
- 支持inline和单段block/cell的plain/date/dropdown/combo/checkbox。内容必须符合该类型单run约束；存在多run、表格行、绑定、嵌套、修订、AlternateContent、未知类型/重复类型/非法列表等，分析阶段返回可定位缺陷。没有原生名字的SDT仍可作为文本标签容器，但不隐式变成rich-text原生注入控件。
- 原生名字SDT内出现文本占位符时拒绝双重写入，要求作者只保留一种标签来源；有文本标签但无原生名字的SDT遵循同容器守卫。
- 缺值逐次报告并保持整个控件不变。填充只修改内容t/br/tab、必要的showingPlcHdr、date fullDate/dateFormat、list lastValue、checkbox checked及所选符号的rFonts；别名、tag、id、lock、列表和其他sdtPr字节保留。
- checkbox使用checkedState/uncheckedState定义的Unicode和font，缺省2612/2610及MS Gothic；状态与可见符号/字体必须一致。日期fullDate写ISO午夜UTC，非Gregorian日历拒绝。dropdown按内部value精确匹配并显示displayText，combo列表外文本允许，两个类型同步lastValue。
- 未提供t的合法空run/空inline或block内容生成必要结构，不能因没有锚点而无操作成功。每个修改都有kind和原始范围，输出继续全量重开验证，任何非法值/重叠补丁均不返回部分产物。

### CDATA与补丁

保留未触及CDATA/实体字节。为t的字符建立包含CDATA边界的词法片段映射；替换区间若穿过CDATA，保留区间外片段并在插值处闭合/重开CDATA，插入值仍统一转义；值中`]]>`不能截断CDATA。只有实际需要的t属性和文本区间可以变化。CDATA不是“复杂结构拒绝”的替代范围。

### 验证与影响范围

优先新增富值渲染、日期/小数边界、五类SDT、默认/替代前缀、空内容、拒绝与缺值测试；独立XML/ZIP oracle核对状态与文本、只读件、rPr/pPr以及未触及字节。CLI E2E增加v1/v2/富值/错误原子性。共享XML索引、补丁或Schema变化提升为原生workspace全套；纯文档回填不重复全套。Office消费者、真实模板、性能及cargo-fuzz不由这些测试替代。

## 自评审（开发前，2026-10-29）

- 直接克隆多段plain SDT会生成不符合类型约束的文档，因此TextLines和plain SDT软换行必须分别处理；一般TextLines的复杂容器支持不能因首版拒绝被标全量完成。
- 原ADR只举checkbox/date属性例外不完整；lastValue及showingPlcHdr也属于必要语义例外，更新ADR并逐处记录，不能整段sdtPr重序列化。
- 仅改checkbox字符而不更新选中状态/符号字体会在再次打开后显示错误；需同时校验三者，并保留未选/已选定义。
- 钱款经f64存在1.005舍入风险，本批改用十进制字符串/JSON数字原词法，财务精度无需推迟。
- roxmltree可能合并相邻Text/CDATA，不能只取第一个原始文本片段；原始映射需按XML文本语法解析，正负测试都覆盖跨实体/CDATA/run。
- t为空或自闭合需要显式渲染路径；原值缺失时不得删除placeholder或改变date/checked。
- 多个修改可能竞争同一run或sdtPr。统一原始坐标、排序拒绝重叠；先预算再分配，不能在输出XML校验之后才发现内存过量。
- 根签名/宏/DTD等B1守卫仍先执行。所有富值（含未使用值和defaults）均验证，未知Schema不回退成普通字符串。
- 目前环境仅能证明结构与文本；不得据此宣布Word/WPS兼容性或保真视觉门禁通过。

## 开发

已实现`values.rs`严格版本化union、`render.rs`精确十进制/公历/格式与locale、`sdt.rs`五种控件和语义状态、`patch.rs`统一补丁及独立结构守卫，并扩展现有scan/inject和实际CLI。旧字符串API委托富值API。B1的“plain SDT尚未实现”拒绝样本已换成实际不支持的rich-text标签样本，保持33个既有对抗类别索引。

生产边界复查（编码前补充）：精确数字启用serde_json arbitrary_precision后，不能先经过通用Value再判断输入类型，须保留原始JSON token，拒绝对象伪装数字及重复字段。Schema v1必须检查原始JSON字符串，而不是已归一化的Text变体。匿名plain SDT中的普通标签同样受multiLine约束；rendered摘要对应规范化后的实际换行，输入摘要独立保留原值。

实际落点：自定义RawValue/唯一键解析，拒绝serde私有Number对象、重复type/value/标签键、null格式及额外字段；模板/控件format全分支验证。checkbox状态/字形/字体一致，date fullDate/dateFormat/lid、两类列表lastValue和所有已填控件占位状态同步。未知且无标签的富文本控件保持原字节；带模板语义的未知/嵌套/绑定及非法inline/block/cell结构提前拒绝。

内存硬化：CDATA映射只保留实际编辑端点，不再逐字符分配BTree节点；段落拆分上下文仅在真实TextLines处按需物化，并缓存段落结构检查；文档默认locale只解析一次。新增默认10000项标签/缺陷报告上限、十进制指数/格式/行数限制、输出/符号字体膨胀预算。v1运行时守卫核对表格行列层级和开标签、完整表格/分节属性字节，以及pPr只能原样继承；错误补丁即使自报掩码也会拒绝。

## 测试

统一入口通过：fmt、clippy `-D warnings`、51个测试（结构守卫1、安全9、旧文本12、富值11、SDT13、属性3、CLI E2E2）。三组属性测试各128次，覆盖任意Unicode Run切分、CDATA/实体边界及TextLines前后缀/属性不重复。另有0.5MB单文本节点回归及报告条数上下界，不能把该样本当正式性能基准。

两组实际CLI进程E2E覆盖版本化富值、超过f64精度的金额、checkbox、未知Schema/重复键/对象伪装数字的原子失败及旧API/dry_run/覆盖拒绝。组件release构建通过；对完整合成OPC包（五类SDT、金额、TextLines、页眉CDATA、脚注、样式/关系）执行release二进制，再由Python zipfile+ElementTree+decimal.Decimal独立校验9个字段、精确舍入、状态和只读部件。[证据](../testing/evidence/b2-core.json)记录实际源码指纹、命令、版本、摘要及未验收范围。

失败均先针对性定位修正，只有共享XML/Schema/结构守卫变化后才执行一次统一原生回归；最终源指纹已记录，文档回填不重复全套。

## 尚未达到的生产门禁

本批完成原生组件实现及本地结构验收，未证明真实Word/WPS/LO打开、重新另存、视觉/字体结果、完整OOXML Schema、跨平台或性能目标。当前整体仍缺MCP/HTTP、工作区隔离、持久作业/恢复/取消/审计、LO/LLM、P1/P2及生产部署。复杂容器TextLines、块级流式内存优化、持续cargo-fuzz也仍待完成。上述项目在矩阵保留未完成状态，不能以本地51测试将系统标为生产可用。

## 依据

2026-10-29查阅官方定义：

- [plain text SDT](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.wordprocessing.sdtcontenttext?view=openxml-3.0.1)：单run/单段限制与multiLine软换行。
- [dropdown SDT](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.wordprocessing.sdtcontentdropdownlist?view=openxml-3.0.1)：显示列表及lastValue。
- [date SDT](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.wordprocessing.sdtcontentdate?view=openxml-3.0.1)：dateFormat/lid/calendar/fullDate。
- [checkbox符号](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.office2010.word.checkedstate?view=openxml-3.0.1)：默认Unicode、字体及Office2010命名空间。
- [placeholder状态](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.wordprocessing.showingplaceholder?view=openxml-3.0.1)：显示真实值后清除占位状态。
- 日期缩写采用2026-10-29核对的Unicode CLDR Gregorian format数据快照（[fr](https://raw.githubusercontent.com/unicode-org/cldr-json/main/cldr-json/cldr-dates-full/main/fr/ca-gregorian.json)、[de](https://raw.githubusercontent.com/unicode-org/cldr-json/main/cldr-json/cldr-dates-full/main/de/ca-gregorian.json)、[zh](https://raw.githubusercontent.com/unicode-org/cldr-json/main/cldr-json/cldr-dates-full/main/zh/ca-gregorian.json)），固定在代码中；不能通过截断月份/星期全称猜缩写。消费者Office版本的locale数据差异仍须在兼容性门禁核对。
