# ADR-0004：版本化值与明确的 SDT 语义

状态：采纳。来源：§5.2–5.7、§6.6、§11.2–11.3。

## 决策

FillRequest v2 使用字符串或带 type 的 union；v1 字符串请求兼容，未知版本/属性/类型拒绝。`values > defaults > 合格 LLM 建议 > unfilled`。名称支持中文、字母数字、下划线和点，点是精确名称，不隐式展开 JSON 路径。可配置非空、不相同且不互为前缀的分隔符。日期使用日历校验与有界格式子集；数字采用有限数及明确 locale/格式，金额最终迁移定点十进制，不接受 NaN/Infinity。

按命名空间 URI 匹配 WML，不绑定 `w` 前缀；Strict 命名空间显式拒绝。文本标签限定在同一段落及容器内。修订、嵌套 SDT、dataBinding、公式、AlternateContent、跨 hyperlink/SDT、标记交错、未配对语法返回带 part、段落、标签、原因及修复建议的 DefectReport。

SDT 按 alias（回退 tag）定位，支持 plain/date/dropdown/combo/checkbox。dropdown 接受内部 value 并呈现 displayText；combo 可自由文本，两者同步lastValue。checkbox 使用 Office 2010 `w14:checkbox/w14:checked`，保留自定义字体及勾选/未选 glyph定义，并同步可见文本及所选符号rFonts；不使用原文不存在的 `w:checkBox`。date 更新 fullDate/dateFormat及占位状态且只支持已验证格式。unsupported rich text 不默认为 plain。SDT 内占位符与原生命名冲突时拒绝双重写入。plain SDT仅用multiLine软换行，不克隆多个段落。

B2将Number精度落实为十进制位运算（输入可为JSON数字原词法或字符串），不再把金额定点精度推迟到后续版本。用户标签format优先，SDT dateFormat/lid优先于调用方显示格式/语言；缺失时采用解析后的格式/语言并将其补入控件状态，避免Office再次打开时按另一语言重新显示。未知格式/locale显式错误，避免未经声明的本地化猜测。

## 结果

缺值保留原样并报告。analyze 给出全部可发现缺陷；fill 对同一份不可变输入重新验证，拒绝整次发布。dry_run 不创建产物。富值渲染、SDT 和文本引擎分批验收，拒绝报告不能替代原要求支持的类型。
