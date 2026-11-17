# docx-template

Rust DOCX engine with bounded package validation, namespace-aware text indexing,
cross-run placeholder replacement and a per-part fidelity report. No LibreOffice
or network runtime is required. See the repository requirement ledger for current
coverage. Rich values include exact decimal/date formatting and paragraph text;
native SDTs include plain/date/dropdown/combobox/checkbox with synchronized state.
CDATA/entity boundaries are preserved outside edits. Runtime guards preserve table,
section and paragraph properties. External Office compatibility remains a separate gate.

Explicit each/if blocks support paragraph and inclusive table-row expansion with
lexical typed Rows/Bool values, depth two, global clone IDs and bookmark cleanup.
Compiler-owned structural slots keep scalar guards intact; incoming bookmark
links, unsupported fields/protection and unsafe merge boundaries are rejected.
The template input and unrelated package parts remain unchanged. See
[block contract](../../docs/contracts/template-blocks.md) for semantics and limits.

`document_edit::TextEdit`支持普通同段文本/书签、软控制及可选InlineFormat；仅覆盖替换内容的字符属性，原件、段落/表格及公共样式不变。复杂结构边界与可运行MCP示例见主工程内联合约。

`document_blocks::edit`原子执行完整段落/表格的前后插入、替换/删除；原输入索引、精确原文、范围/分节与容器守卫以及只引用已有样式编号。输出为独立DOCX，包内共享定义和范围外字节保持，既有标量fill守卫不放宽。
