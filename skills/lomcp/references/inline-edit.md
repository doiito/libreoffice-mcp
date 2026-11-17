# 内联文本与格式编辑

读取native_document_inline_edit、native_document_soft_break_edit及native_document_run_format能力，沿用lo_document.edit。先用同一输入SHA的extract_text/bookmarks取得part、零基段落和UTF-8范围/书签，提供精确expected_text；一次合并最多64条互不相交的原始坐标请求。没有业务书签也可按普通段落定位。

replacement可含LF、CRLF/CR及tab，服务统一为软换行和tab，不新增段落。已有普通软控制、非断行/软连字符可继续提取和编辑；page/column break、字段、SDT、图片或复杂/跨段书签仍按不支持处理，不能用清空段落绕过。

可选format只作用于替换/插入文字：bold、italic、underline、strike，half_points（2..400）、font、color（6位RGB）及language。省略字段继承锚点Run，false显式关闭；font覆盖四类文字字库，颜色/字体解除对应主题覆盖。空补丁、null字段及给空replacement设置format均拒绝。格式化已有文字时把精确原文同时作为replacement，不能省略原文前置条件。

不要假定样式名、字体文件或可视分页已由服务推断。原Run前后文字、段落/表格/公共样式保持，格式只影响替换内容；未知唯一身份/修订等复杂Run属性可能使请求明确失败；软换行或格式编辑需要复制文本节点时，xml:id等唯一身份也会拒绝，普通不分段替换保留原身份。输出仍是saved=false的独立草稿；下载核对SHA与实际内容，需要持久文件时以新名称save_as，不能覆盖公共模板。

复用稳定幂等键与原job查询/恢复，不在断线后改键重发。服务冲突后重新核对快照与用户意图。发布包的agent/agent_document_edit.py可执行已审核请求，要求稳定idempotency_key；可选--save-as生成独立文件，客户端只打印作业/文件/产物元数据。

显式color也会把原有直接w14:textFill（无填充、实色或渐变）改为同RGB的solidFill，保留前后原Run和原有兼容命名空间；不请求color则继承原填充。
