# 图片注入

发现native_images后使用lo_fill，不把通用lo_document.edit当图片编辑接口。分析中sdt.kind=picture给出layout、wp显示框和picture变换框；沿用它们，已有控件无需传尺寸，不匹配的尺寸会被拒绝。普通`{{照片}}`标签传width_emu及height_emu（1英寸=914400 EMU），不能用字号猜测。

值格式为`{"type":"image","value":{"data_base64":"...","license_note":"用户提供的许可说明","width_emu":914400,"height_emu":914400,"fit":"contain"}}`。图片控件通常省略两个尺寸字段；两者要么同时提供，要么同时省略。只接受标准base64的静态PNG/JPEG，不传URL、data URL或服务器文件路径。单图4MiB，像素/总量还有独立预算；不要因为编码长度未满就推断任意尺寸都可接受。

license_note是必填业务元数据。使用用户已提供的说明；缺失时补齐来源/许可，不能编造所有权或授权。批量/循环图片放在相应rows行内，按scopes区分共用值与每行独立素材。同图可去重，许可仍逐次审计。

contain保持比例并透明留边，cover保持比例并居中裁剪。已有inline/anchor位置、尺寸和环绕保持；旧裁剪或平铺会重置，以便新图按fit放入显示框。服务应用EXIF方向并规范化成RGBA8 PNG，原编码/ICC/16位精度不作为保留承诺。原媒体按保真约定随副本保留；需要清除历史敏感素材时，使用干净共通模板生成新文件。

缺值保留图片；false/空块不分配媒体，但所有提交值都会校验，不能用false隐藏损坏图片。核对image_count/image_media_parts、实际下载SHA和需要的内容，按独立名称save_as。报告许可存于私有持久审计，普通MCP摘要不回传原始图片。数据类型错误为INVALID_VALUE，模板图形/关系缺陷先修独立模板副本，不能退化为覆盖整段或换宿主工具绕过。
