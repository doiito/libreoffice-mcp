# 段落与表格结构编辑

只有需要插入、替换或删除完整段落/表格，或替换一个经审核的跨段业务书签时使用lo_document.edit_blocks，并先确认native_document_block_edit。局部文字/格式及同段书签继续使用edit，避免替换整段导致范围内信息丢失。

用同一输入SHA的extract_text/info确定part和零基paragraph/table索引。target的kind对应索引字段名；expected_text为完整段落逻辑文字，或表格各段落按LF连接。大段落先按偏移拼齐，不能把分页的一小段当作完整原文。所有批量目标都基于原快照，不能因前项插入自行调整后项索引。

跨段书签先读取同一输入SHA的bookmarks清单和文本上下文，排除editor_marker并让用户确认业务名称和完整范围。提交前同时确认native_document_structural_bookmark_edit；target使用`{"kind":"bookmark","part":"word/document.xml","name":"ReviewedSection"}`，expected_text是书签内各逻辑段落按LF连接的精确全文，position固定replace，blocks必须非空。服务只接受同一受支持块容器内、边界为普通段落且范围中没有嵌套/交错范围、字段、修订、SDT、Drawing、对象、数学、AlternateContent或节属性的安全子集；标记、边界段落属性及范围外内容保留。拒绝后不要改用整段覆盖、删除标记或任意XML绕过，应缩小业务目标或修改模板副本后重新分析。

position=before/after插入非空blocks，replace替换整个目标，replace空数组删除。blocks沿用create的类型化段落/Run/表格；先合并互不相交的请求。嵌套目标、同点插入及插入/替换边界冲突须重排业务意图或按新快照分次操作。已有表格单元格最终必须有末尾段落；不要通过清空容器绕过限制。

Normal新段落继承当前默认样式；非Normal标题和列表只引用实际存在且无歧义的定义。服务不补造共享样式或重置编号。普通段落/表格目标遇到书签/范围/分节/字段/图片/控件等拒绝时，核对业务目标；跨段书签也只有上述窄安全子集可用。不要删除元数据或改成整段清空来规避。

完成后读取独立草稿，核对实际文字、表格位置、书签仍存在、摘要和原件版本，需要持久文件时以独立名称save_as。稳定幂等键/原job恢复规则与其他编辑相同。examples/agent_document_edit.py可直接执行审核后的edit_blocks JSON，支持另存及重启复用；书签请求会额外校验窄能力位，且不会输出文档正文。请求参考examples/agent-bookmark-block-edit.example.json，其中SHA、名称和原文必须替换为同一实际快照值。
