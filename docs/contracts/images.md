# 原生图片注入合约

通过`lo_template.analyze/validate`分析，`lo_fill.fill`填充；发现`native_images=true`后使用实际工具Schema。当前实现支持命名picture SDT中的DrawingML inline/anchor及普通文本标签，包含受支持故事和each/if词法作用域。通用lo_document.edit尚不提供任意图片结构编辑。

## 图片值

```json
{"type":"image","value":{"data_base64":"标准base64 PNG或JPEG","license_note":"调用方提供的来源/许可说明","width_emu":914400,"height_emu":914400,"fit":"contain"}}
```

license_note必填、非空、最多2048 UTF-8字节，按每次填充记录到私有报告。图片只从请求字节读取，不接收URL、data URL、bucket key或宿主路径。未知/重复属性、非规范base64及非法尺寸拒绝。width_emu/height_emu同时提供或同时省略，不接受null；1英寸=914400 EMU。普通文本标签必须提供尺寸，图片控件默认使用模板框；显式尺寸若与控件wp:extent冲突则拒绝。

静态PNG/JPEG按完整帧验证并全图解码；PNG每块CRC、首尾、动画和JPEG标记/多扫描/结束边界独立检查，拒绝拼接图片或伪造EOI尾部。支持常见及渐进RGB/CMYK JPEG，具体像素解码仍以固定codec支持为界。规范化应用EXIF方向、输出RGBA8 PNG，删除输入元数据及编码尾部；ICC、原文件编码和16位精度不作为保留承诺。PNG压缩文本/ICC在头部codec解析前移除，防止无用元数据膨胀。

## 几何与控件

picture SDT通过alias（回退tag）定位，analyze返回sdt.kind=picture以及layout、extent_emu、picture_extent_emu、原关系ID和crop_reset。要求唯一、完整的内嵌图片及可解析的内部关系/媒体/类型；外部图片、嵌套/绑定控件、无法同步的替代图等给出定位缺陷，不加载网络内容。普通图片标签可跨普通Run及CDATA，但不能把文本控件/域偷偷改成图片控件。

原wp:extent、a:xfrm的尺寸/旋转/翻转、anchor位置、behindDoc及五种wrap结构保留。contain在原框内按比例透明留边，cover按比例居中裁剪；不根据字号推断尺寸。原srcRect/fillRect裁剪重置，平铺转换为stretch，报告crop_reset，避免旧裁剪/平铺继续作用于新图。新文本图片在原Run内生成完整inline DrawingML，保留周围文字和原段落/Run属性。

新图片与循环克隆共用包级ID分配器，docPr/cNvPr等不冲突。每个行作用域可提供独立图片和许可，相同像素/框/fit复用生成媒体；每个故事各有自己的关系文件。缺值保留原图片，false/空块不增加关系或媒体；所有提供值先验证，false不能隐藏损坏图片。

## 包与原件

原模板始终不变，输出是独立产物，持久保留另用save_as。旧媒体部件随副本保留，换图仅修改目标引用及受控图形/控件状态；需要清除历史敏感素材时使用干净共通模板生成新文件。

新增media名称避开既有部件、旧关系目标和类型声明；rId避开所属故事的全部既有关系引用，包含悬空引用，防止新增资源意外激活旧内容。`[Content_Types].xml`和受支持故事.rels仅追加声明，既有条目字节不变；空自闭合根可展开为带子节点的根。新关系文件自身也有正确的类型声明。已有扩展声明冲突时追加新部件Override，不能覆盖旧Default/Override。未发生图片写入时条件部件逐字透传；其他样式、编号、主题、设置、原媒体等始终不变。

输出重开ZIP/XML，核对部件、媒体/关系绑定及追加范围后返回。失败不发布半成品；dry_run执行同样校验和报告，输出bytes为空。

## 预算和报告

单图编码字节4MiB、边长8192、1600万像素；全部请求/默认/嵌套行合计最多256个图片值、8MiB原始图片字节、3200万像素及128MiB声明解码长度。先全局库存再解码；缓存按不可变值共享，逐行不复制整张位图。规范化生成像素合计6400万，新媒体合计64MiB；包原有大小/部件/节点及实际请求帧上限继续独立生效。codec的max_alloc是补充的尽力限制，不等于严格RSS上限；原生worker仍有独立进程/取消/超时及平台资源约束。

图片分析或实际填图的报告版本为4，普通模板仍为2、仅块模板为3；值封装沿用v2（新增image），数据库仍为5。每个filled标签的image审计包含license_note、输入/规范化摘要、格式/像素、显示框/变换框、fit、crop_reset、媒体及关系绑定；不保存base64到FillReport。image_package_changes记录新增媒体/关系/类型声明的来源与输出摘要，conditional_parts_changed列实际条件写入部件。普通MCP摘要只增加image_count/image_media_parts；完整报告仍是私有持久结果，当前没有完整报告分页API。

无效值/像素为INVALID_VALUE，模板结构缺陷为UNSUPPORTED_TEMPLATE，容量失败为OUTPUT_LIMIT；头部/Schema等入队前拒绝可能为INVALID_ARGUMENTS且没有job_id。终态数据错误不自动重试；不要为规避前置条件换键重发。

## Agent与验收

现有`examples/agent_mcp.py`接受`examples/agent-image-records.example.json`格式；离线包对应`agent/agent_mcp.py`和`agent/agent-image-records.example.json`。先复用模板分析/几何信息，再按服务原生并发预算填充，核对实际下载摘要和内容；[统一Skill](../../skills/lomcp/SKILL.md)提供图片流程。

开发前设计及自评审见[ADR-0026](../adr/0026-native-image-injection.md)。实际门禁`scripts/image_injection_e2e.py`使用官方SDK、独立ZIP/XML及stdlib PNG像素oracle，并在local/RustFS/MinIO执行。Word/WPS/真实LibreOffice打开、视觉矩阵及其他原范围仍单独验收，不能据此宣称完整生产发布完成。
