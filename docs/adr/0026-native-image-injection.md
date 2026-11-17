# ADR-0026：原生图片注入、几何与追加式包修改

状态：已实现并完成本条范围验收。关联F-11、IMAGE-01、SLA-3及USR-DOCX-EDIT，承接原方案§5.2/5.5/5.6。以下保留开发前设计与自评审；最终图片能力位和真实MCP门禁已开放，完整生产与消费者验收仍单独跟踪。

## 设计（开发前）

原生lo_template/lo_fill继续使用不可变输入及独立产物。支持命名picture SDT中的DrawingML inline与anchor，以及普通文本标签的typed image值；文本位置必须给明确EMU尺寸，已有图片控件以原wp:extent为显示框，不按字号估算。页眉/页脚/脚注等故事使用所属部件的关系文件，不能把header图片错误挂到document.xml.rels。图片同样支持each的词法行值和条件；不增加宿主路径/URL/任意XML入口。

ImageValue的值对象包含data_base64、必填license_note、可选width_emu/height_emu及fit（contain/cover）。普通标签必须有尺寸；SDT尺寸来自模板，冲突的请求尺寸拒绝。仅支持完整可解码的静态PNG/JPEG；检查签名、帧/终止边界、尺寸/像素/解码长度和全图解码，不能把前几个魔数匹配当验证。SVG、动画或未知类型明确拒绝。统一应用EXIF方向并规范化为RGBA8 PNG，去除输入元数据和尾随内容；不声称保留原文件编码、ICC或16位精度。contain透明留边/cover居中裁剪均保持图像比例，显示框大小不变。重置图片内容的旧srcRect并报告，保留wp:extent、a:xfrm尺寸/变换以及anchor位置、behindDoc和wrap属性，避免旧裁剪再次裁掉新图。

值解析使用既有严格版本化union（v2新增image，v1仍只字符串），重复/未知字段拒绝；base64长度在分配前受限。单图4MiB、边长8192、1600万像素；整请求图片原始字节8MiB、3200万解码像素、最多256个图片值（含默认与嵌套行）。先全局预算，再解码；不得在每个嵌套Rows反序列化时预先累积解码缓存。解析后的不可变ImageValue共享有界解码缓存，逐行填充不复制整张位图。规范化结果按内容/显示框/fit去重，总生成像素工作量及媒体字节也有独立上限。codec的max_alloc只是补充限制，不能把其best-effort内存预算说成硬资源隔离；全服务入口/worker资源限制仍承接SEC-07。

共用包级标识分配器：新图与块克隆使用同一占用/新分配集合，docPr/cNvPr等唯一，不因嵌套克隆再次碰撞。仅在实际使用图片值时分配媒体及关系；缺失值不改图片，false/空each不产生孤立媒体。媒体名称避开所有既有条目；相同生成PNG可复用媒体，但每个来源故事各自追加内部image关系。新rId避开所属关系集；原image关系和原媒体保留，不能覆盖模板公共资产。

修改既有Drawing时只触及目标图片引用、docPr身份、明确的裁剪及控件占位状态；新增文本图片在原Run内生成完整DrawingML，保留周围文字、CDATA/实体和pPr/rPr。标量补丁守卫继续启用；结构块的原始范围报告覆盖其内部图片修改，不泄露中间标记。损坏/歧义picture控件、外部图片、SVG替代图等当前不能安全替换的结构在analyze给定位缺陷，不能遗留旧扩展引用使消费者仍显示旧图。

条件部件采用独立追加器：在解析根的闭合边界追加完整节点，验证所有原有Default/Override/Relationship条目及其原始字节不变。自闭合空根展开是容器语法变化，不是修改既有条目。PNG类型无冲突时追加Default，否则用新部件Override；重复/歧义声明拒绝。只有实际图片注入时允许新增所属故事.rels、Content Types声明与media，其他条件/只读部件逐字不变。输出包重开，核对关系/媒体绑定和追加掩码之后才返回；失败/dry_run不发布。

报告记录每次图片的原标签/原段落/块路径、输入/规范化摘要、许可说明、来源及显示框/像素尺寸/fit、媒体/关系绑定和裁剪重置；不放原始base64或图片二进制。MCP只返回有界计数和产物引用，完整审计仍按现有私有持久结果处理。报告新增图片字段时升级报告版本，数据库schema不变。统一Skill、实际Agent示例、合约、需求矩阵和强制图片MCP门禁同步。

## 自评审（开发前）

- 资源上限必须在bitmap分配之前生效，数组/默认值合并预算不能被分支逐项解码绕过；所有值先验证，即使对应条件为false也不隐藏非法图片。
- 不能仅支持inline就称F-11完成；anchor、behindDoc、wrap及wp/a两处尺寸都要独立oracle验证。带原裁剪的图片明确重置，报告这一行为。
- 不能仅支持主文档关系；页眉/页脚关系也需追加式保护。克隆、图片和其他包节点共用标识库存，跨故事检查唯一性。
- 缺失/未使用图片、false/空块无关系或媒体副作用；相同图片重复使用时审计仍保留每次许可与作用域，去重不能丢失来源。
- 旧模板媒体、样式、编号、主题与既有关系/类型条目不变。不能把整个XML重序列化再宣称追加式写入，也不能为图片关闭其他结构守卫。
- 不声称PNG规范化等于像素/颜色管理全保真；披露EXIF、元数据及8位化规则。真实Office/LO打开和视觉矩阵仍需单独验收。
- 新依赖必须固定、审核许可证并补齐离线Cargo/两架构构建闭包，不能使用宿主图像命令或在线URL作为隐式运行依赖。

## 验证计划

先验证PNG/JPEG完整解码、尺寸炸弹/截断/动画/未知/重复键、许可/精确尺寸和总预算，及EXIF方向/透明contain/cover的独立像素oracle。再验证文本插图与SDT inline/anchor、两处尺寸、裁剪、环绕、页眉关系、跨Run/CDATA、循环图片和全局ID。追加器对既有节点逐字检查；失败无产物、原模板SHA与旧媒体不变。源码冻结后按影响回归核心，实际MCP在local/RustFS/MinIO执行分析→填充→下载→另存；更新Agent/Skill及门禁，最后刷新双架构离线及ARM QEMU功能。

## 资料

[image 0.25.10](https://docs.rs/image/0.25.10/image/)、[ImageDecoder限制](https://docs.rs/image/0.25.10/image/trait.ImageDecoder.html)、[Limits的严格/尽力区别](https://docs.rs/image/0.25.10/image/struct.Limits.html)；[Microsoft Blip](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.drawing.blip)、[Picture blipFill](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.drawing.pictures.blipfill?view=openxml-3.0.1)。这些是设计来源，不是本系统已经通过消费者验收的证据。

开发复核：除实际旧部件名外，分配器还保留旧关系目标/类型声明的名字，以及各故事全部关系命名空间引用（含悬空引用），防止新增资源激活原有未解析引用。新故事.rels也必须有正确的Content Type；原文档可只使用Override而没有rels Default。扩展条件部件分类到受支持故事的关系文件；未发生图片写入时这些文件仍逐字透传。JPEG按完整标记/扫描边界拒绝多图拼接和伪造尾部EOI，再交codec验证像素。

输出复核直接在重开的实际ZIP上检查每个故事的新关系/PNG MIME/媒体摘要及绘图出现次数，不能只信资产日志。加入错误媒体字节、目标、MIME和消失绘图四种负例；原本为零的裁剪节点保持原始字节，减少不必要变化。实际渐进RGB/CMYK JPEG夹具由项目纯色像素生成，Pillow仅用于可选再生成，不成为应用或CI运行依赖。

## 完成复核

35项新增图片单元/集成用例和核心293项Rust、43项根Python、10项Agent辅助检查通过。固定最终静态x64应用通过local/RustFS/MinIO三文档并行图片MCP流程及既有Agent、块、读取、七原始模板和文件生命周期回归。独立PNG像素oracle核对实际输出，源字节/摘要/版本、旧媒体、关系及类型条目保持不变。新图片失败为非重试终态且没有产物。

双架构静态应用及安装器经父工具链构建，新包完整负载/许可证/当前Skill和合约逐件核对；x64断网安装/更新/同schema回滚通过，ARM Linux QEMU在无网及受限RustFS/MinIO下验证图片和文档功能。初轮GNU开发制品结果单独保留，不作为最终静态源码绑定。依赖许可证/校验和审查不等于完整漏洞审计。直接证据见[图片检查点](../testing/evidence/b7-native-images.json)。Word/WPS/LO消费者、视觉矩阵、Firecracker集成及完整原目标继续保留未完成。
