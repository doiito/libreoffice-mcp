# LibreOffice MCP 服务（Rust 实现）技术方案

> **项目代号**：`lomcp`（LibreOffice Model Context Protocol Bridge）
> **版本**：v2.0（评审修订版）
> **日期**：2026-10-22
> **核心能力**：值注入为主通道、LLM 建议为可选增强的高保真 Word 模板文档生成，以及常见 Office 文档操作

---

## 修订说明（v1.0 → v2.0）

本版基于两轮专家评审意见修订。评审的核心结论是：**架构方向正确（纯 Rust 直操作 OOXML + LibreOffice 桥处理非模板操作），但 v1.0 的三项承诺过强——"样式零破坏"的绝对化表述、模板引擎 v1 范围过宽、LLM 自动取值默认无人值守**。v2.0 的关键变更：

| # | 变更 | 响应的评审意见 |
|---|---|---|
| 1 | "样式零破坏" → **可验证、可审计的保真 SLA**（5 条承诺 + 明确边界声明），断言粒度从"包字节"改为"部件解压后字节"，`FillReport` 增加全量只读部件 digest | 评审 1-1、评审 2-R6 |
| 2 | 模板引擎 **v1 范围收敛**（文本变量 + SDT 子集 + 页眉页脚/脚注尾注），复杂结构（循环/嵌套/修订包裹/公式）v1 显式拒绝并产出缺陷报告；P1 再引入**显式边界语法**的循环/条件块 | 评审 1-2、评审 2-R2 |
| 3 | 解析策略如实表述为**流式扫描 + 块级轻量 DOM 的混合方案**（撤回"零拷贝"表述） | 评审 1-2 |
| 4 | LLM 重定位为**建议引擎**：`values` 显式值为唯一主通道；LLM 改为 opt-in + 标签白名单；高风险标签强制人工确认；引入 **provenance 来源审计**与规则化置信分级 | 评审 1-3、评审 2-R1 |
| 5 | 富值 Schema **版本化 + union 类型**，修复 v1.0 中 §6.4（仅 string）与 §5.4（富值类型）的不一致 | 评审 1-3 |
| 6 | pyuno sidecar 降级为**可选能力**（启动探测、不可用则结构化降级错误）；v1 推荐形态收敛为容器固定版本 LO + CLI 进程池 | 评审 1-4、评审 2-§五 |
| 7 | LO 进程池**运维硬化清单**（setsid、日志重定向、锁清理、内存水位、worker 回收、就绪探测、Windows `soffice.com` 特判） | 评审 2-R3 |
| 8 | 新增**异步作业模型**（job_id + Resource 轮询 + SSE 通知 + 幂等键 + TTL），长任务全部走 job 通道，同步直通仅限预估 < 3s | 评审 2-R5 |
| 9 | MCP 工具面从 17+ **收敛至 8 个**（op 枚举分发），补充工具 annotations 与版本锁定 | 评审 2-R4 |
| 10 | 新增**恶意 docx 静态扫描**（OLE2 伪装/宏/DDE/外部引用/签名文档拒绝策略）、租户隔离与配额设计 | 评审 2-缺失#4/5/6 |
| 11 | 新增**模板内容寻址存储（CAS）**与 **Prompt 资产版本化** | 评审 2-缺失#2/3 |
| 12 | 性能数字明确标注为**设计目标（待基线实测）**并给出基准计划 | 评审 2-缺失#9 |
| 13 | 路线图补**里程碑明细表**（验收标准/依赖/人力假设，MVP 4.5–5 个月）；`docx-template` 确定为独立发布 crate | 评审 2-缺失#10、§五 |
| 14 | 测试体系补**修复提示门禁矩阵、fuzz、混沌测试、二次另存兼容性** | 评审 1-6、评审 2 |
| 15 | 新增**降级矩阵**（LO 不可用时逐工具行为）与附录 C（评审意见逐条响应对照） | 评审 2-缺失#11 |

未采纳/修正的两处评审细节：评审 2 称"§15 正文缺失"与 v1.0 事实不完全符（原文含甘特图与出口标准），但"缺里程碑明细表"的实质成立，v2.0 已补齐；评审 2 引用的 rmcp "Tier 1 / 67-67 conformance" 数据无法在本机核实，本方案采纳其实质（版本锁定 + conformance 测试入 CI）而不引用具体数字。

---

## 目录

1. [背景与目标](#1-背景与目标)
2. [LibreOffice core 源码架构分析](#2-libreoffice-core-源码架构分析)
3. [需求分析、保真 SLA 与设计约束](#3-需求分析保真-sla-与设计约束)
4. [总体架构设计](#4-总体架构设计)
5. [核心子系统设计：样式保真的 Word 模板引擎](#5-核心子系统设计样式保真的-word-模板引擎)
6. [核心子系统设计：LLM 建议引擎](#6-核心子系统设计llm-建议引擎)
7. [核心子系统设计：LibreOffice 桥接层](#7-核心子系统设计libreoffice-桥接层)
8. [其他 Office 能力：表格 / 演示 / PDF](#8-其他-office-能力表格--演示--pdf)
9. [MCP 工具面设计（收敛为 8 个工具）](#9-mcp-工具面设计收敛为-8-个工具)
10. [异步作业模型](#10-异步作业模型)
11. [关键数据结构与 Rust 接口设计](#11-关键数据结构与-rust-接口设计)
12. [安全、沙箱与合规](#12-安全沙箱与合规)
13. [性能与可观测性](#13-性能与可观测性)
14. [测试与保真验证体系](#14-测试与保真验证体系)
15. [部署方案](#15-部署方案)
16. [实施路线图](#16-实施路线图)
17. [风险与对策](#17-风险与对策)
- [附录 A：LibreOffice 关键源码索引](#附录-alibreoffice-关键源码索引)
- [附录 B：术语表](#附录-b术语表)
- [附录 C：评审意见响应对照表](#附录-c评审意见响应对照表)

---

## 1. 背景与目标

### 1.1 问题域

大语言模型（LLM）与办公自动化结合的核心痛点：

| 痛点 | 传统方案的缺陷 | 本方案的目标 |
|---|---|---|
| **模板样式破坏** | 用 `python-docx` 等库直接改文本，常因 Run 分裂（占位符被 Word 拆到多个 `<w:r>`）导致替换失败或样式丢失 | Run 级精确合并替换，只读部件解压后字节不变（SLA-1） |
| **标签取值靠人工** | 模板引擎只负责注入，值需要业务系统预先算好 | 值传递为主通道（CRM/DB/表单）；LLM 依据标签语义 + 上下文**给出建议值**，经人工确认后生效 |
| **能力碎片化** | docx/xlsx/pptx/pdf 各用一套互不兼容的库 | MCP 统一工具面 + LibreOffice 桥提供全格式转换 |
| **LLM 集成成本** | 每个 AI 应用重复实现文档读写逻辑 | 以 MCP（Model Context Protocol）标准服务暴露，Claude/Cursor/自研 Agent 即插即用 |

### 1.2 项目目标

**G1（核心）**：`Word 模板 + 值（主通道）→ 满足保真 SLA 的 Word 文档`，LLM 作为 opt-in 的建议增强：
- 模板中使用 `{{标签}}`（或 Word 原生内容控件 SDT）标注待填位置；
- 调用方显式传值（`values`）为唯一默认通道，来自业务系统或人工；
- LLM 依据标签名、上下文、调用方提示**生成建议值**（默认 dry_run），**高风险标签（金额/日期/签名/证件号等）强制人工确认**后才可落盘；
- 生成结果满足 §3.2 的五条保真 SLA。

**G2**：通过 LibreOffice 桥提供全格式互转（docx/odt/pdf/html/xlsx/pptx…）与文档级操作（合并、水印、页数统计、预览渲染等）。

**G3**：以官方 Rust MCP SDK（`rmcp`）实现标准 MCP Server（stdio 优先，Streamable HTTP 在鉴权与租户隔离就绪后开放）。

**G4（新增）**：可审计性——每个注入值可追溯来源（`user` / `llm` / `default`），每次填充产出全量只读部件 digest，作业与产物全生命周期可查询。

### 1.3 不做什么（范围边界）

- 不实现 LibreOffice 的等价排版引擎（不重排版，只做保真注入）；
- 不做协作编辑/多人实时编辑；
- 不在本方案中实现 Word 的域代码（field）自动重算（保留原样透传，目录更新走 LO 桥）；
- 不追求替代 `rust_uno` 上游计划（见 §2.7），只做工程可用的桥接；
- v1 **不承诺**：分页/行高因值长度变化而保持不变（见 SLA 边界）、数字签名文档签名持续有效（检测并拒绝）、宏文档（docm）处理（检测并拒绝）。

---

## 2. LibreOffice core 源码架构分析

本章基于对 `github.com/LibreOffice/core` 主干（提交 `b968188`）的源码级分析。

### 2.1 总体分层架构

LibreOffice 是一个基于 **UNO 组件模型**的超大型 C++ 项目（约 200 个构建模块，C++23 基线）。自底向上可分为 5 层：

```mermaid
graph TD
    subgraph L5["应用层 Applications"]
        SW["sw — Writer 文字处理"]
        SC["sc — Calc 电子表格"]
        SD["sd — Draw / Impress 演示与绘图"]
        BAS["base / starmath / chart2 …"]
    end
    subgraph L4["文档框架层 Document Framework"]
        SFX2["sfx2 — 文档模型/加载保存/动作信号（legacy core framework）"]
        FW["framework — UNO 界面框架（工具栏/菜单/状态栏，XML 驱动）"]
        SVX["svx — 绘图模型与共享编辑代码"]
    end
    subgraph L3["格式与过滤层 Filters & Formats"]
        WF["sw/source/writerfilter — DOCX 导入（tokenizer + dmapper）"]
        WW8["sw/source/filter/ww8 — DOC/DOCX 导出（docxexport.cxx 等）"]
        XMLF["xmloff + sw/source/filter/xml — ODF 导入导出"]
        OOX["oox — 共享 OOXML（DrawingML/PPTX/XLSX）"]
        PKG["package — ODF/OOXML ZIP 包存储（XStorage）"]
    end
    subgraph L2["平台抽象层 Platform Abstraction"]
        VCL["vcl — 窗口部件与渲染抽象（多后端）"]
        BASEGFX["basegfx / canvas / drawinglayer — 图形算法与绘制原语"]
        TOOLS["tools — 基础类型（Rectangle/Color…）"]
    end
    subgraph L1["UNO 运行时层 UNO Runtime"]
        SAL["sal — 系统抽象层"]
        URE["ure / cppu / cppuhelper — UNO 运行环境与实现助手"]
        BURP["binaryurp + bridges — 二进制 URP 桥与语言绑定"]
        OFFAPI["offapi / udkapi — UNO IDL 全量 API 定义（com.sun.star.*）"]
    end
    SW --> SFX2
    SC --> SFX2
    SD --> SFX2
    SFX2 --> VCL
    SFX2 --> WF
    WF --> OFFAPI
    WW8 --> OFFAPI
    XMLF --> OFFAPI
    OOX --> PKG
    SFX2 --> URE
    VCL --> SAL
    TOOLS --> SAL
    URE --> SAL
```

**关键结论**（对 MCP 服务设计的直接影响）：

1. **一切文档能力都以 UNO 接口形式暴露**（`offapi/com/sun/star/*`，约数千个 IDL 定义）。任何外部自动化（Python/Java/Rust）最终都归结为"调用 UNO 接口"。
2. **格式导入导出是"过滤器"体系**：文档从磁盘文件到内存模型的路径完全由 filter 模块决定，其中 **DOCX 导入（writerfilter）与导出（filter/ww8）是两套独立代码**。
3. **`desktop` 模块持有 `main()` 与命令行处理**（`cmdlineargs.cxx` 中解析 `--headless`、`--convert-to`、`--accept`），是无 UI 自动化的官方入口。
4. **`libreofficekit`（LOK）提供了绕过 UNO 的 C API**（`lok_init` / `documentLoad` / `saveAs` + tiled rendering），是嵌入式集成的轻量通道。

### 2.2 UNO 组件模型与运行时

UNO（Universal Network Objects）是 LibreOffice 的接口总线：

- **IDL 定义**：`offapi/com/sun/star/text/XTextDocument.idl` 等源文件经 `idlc` 编译为二进制 RDB 类型库，运行时据此做接口查询（`queryInterface`）。
- **核心接口链**（Writer 文档操作）：

```text
XComponentLoader.loadComponentFromURL("private:factory/swriter" | file URL)
  └─> XTextDocument.getText()  →  XText
        ├─> XSimpleText.createTextCursor() → XTextCursor
        ├─> XSimpleText.insertString(range, text, absorb)   // 插入文本
        └─> XSearchable.findAll(searchDescriptor)           // 搜索
              └─> XReplaceDescriptor.setReplaceString(...)  // 替换
```

- **跨语言桥**：`binaryurp`（二进制 URP 协议）+ `bridges`（C++/Python/Java/C#），支持**进程外调用**——`soffice --accept="socket,host=127.0.0.1,port=2002;urp;"` 即可把整套 Writer/Calc 能力暴露为 socket 服务。
- **脚本绑定**：`pyuno`（Python）、`net_ure`（.NET）、`basic`（内置 Basic）。**Rust 尚无生产级绑定**（见 §2.7）。

```mermaid
graph LR
    subgraph Client["客户端进程"]
        PY["pyuno 客户端"]
        JV["Java UNO"]
        RC["Rust 客户端（本方案）"]
    end
    subgraph Bridge["URP 二进制桥（socket / pipe）"]
        URP["binaryurp marshalling"]
    end
    subgraph LO["LibreOffice 进程（soffice --headless --accept）"]
        CC["UNO Component Context"]
        SRV["com.sun.star.* 服务实现<br/>（Desktop / 文档 / 过滤器…）"]
    end
    PY --> URP
    JV --> URP
    RC -->|"方案 A：可选 pyuno sidecar"| PY
    RC -->|"方案 B：urp 直连（远期）"| URP
    URP <--> CC
    CC --> SRV
```

### 2.3 Writer 文档模型与样式系统（模板保真的理论基础）

`sw/source/core` 是 Writer 的核心文档模型：

| 目录 | 职责 | 与模板填充的关系 |
|---|---|---|
| `core/doc` | `SwDoc` 文档根、样式池（`SwFormat`） | 样式的权威来源（`doc.hxx`） |
| `core/txtnode` | `SwTextNode` 文本节点 + 属性区间（`SwTextAttr`） | "字符属性挂在文本区间上"这一模型与 DOCX 的 `<w:rPr>` 对应 |
| `core/attr` | `SfxPoolItem` 属性项池 | 样式即属性集合 |
| `core/undo` | 撤销栈 | UNO 替换可撤销 |
| `core/fields` | 域（字段） | DOCX 域代码的内部表示 |
| `inc/formatcontentcontrol.hxx` | **`SwContentControl`：内容控件（对应 OOXML `<w:sdt>`）** | **Word 原生模板标签机制** |

**重要发现——内容控件（SDT）**：`sw/inc/formatcontentcontrol.hxx` 定义了完整的内容控件类型：

```cpp
enum class SwContentControlType {
    RICH_TEXT, CHECKBOX, DROP_DOWN_LIST,
    PICTURE, DATE, PLAIN_TEXT, COMBO_BOX,
};
```

Writer 对 OOXML 结构化文档标签（`<w:sdt>`）的支持已相当完整（导入侧 `writerfilter/dmapper/SdtHelper.cxx`，导出侧 `docxattributeoutput.cxx`，UNO 侧 `core/inc/unocontentcontrol.hxx`）。**这意味着"模板标签"可以有两种载体**：

1. **文本占位符**：`{{客户名称}}` —— 普适、任何编辑器可见；
2. **Word 原生内容控件（SDT）**：带别名（alias）的结构化标签 —— Word 用户在"开发者工具"中原生创建，语义更强（日期选择器、下拉、复选框、图片占位）。

本方案的模板引擎**同时支持两者**（§5.2.2）。

### 2.4 DOCX 导入/导出管线（样式如何被解析与回写）

DOCX 导入（`sw/source/writerfilter`）是一个**流式 tokenizer → 事件流 → 域映射**的三段管线：

```mermaid
sequenceDiagram
    autonumber
    participant FS as 文件系统(docx)
    participant ZIP as package/XStorage<br/>(ZIP 解包)
    participant TOK as writerfilter/ooxml<br/>FastTokenizer(model.xml)
    participant DM as dmapper<br/>DomainMapper
    participant UNO as UNO API<br/>(XTextDocument…)
    participant DOC as SwDoc 内核

    FS->>ZIP: 打开 OOXML 包
    ZIP->>TOK: 解析 word/document.xml<br/>(SAX 流式)
    TOK->>TOK: model.xml 预生成 token 表<br/>(factory_ns.py 生成 FSM)
    TOK-->>DM: OOXMLFastContextHandler 事件流
    DM->>DM: StyleSheetTable 解析 styles.xml<br/>→ 段落/字符样式
    DM->>DM: NumberingManager 解析 numbering.xml
    DM->>UNO: 属性映射 (PropertyIds/PropertyMap)
    UNO->>DOC: 构建文档模型<br/>(文本节点+属性区间)
    Note over DM,DOC: 表格→DomainMapperTableHandler<br/>图片→GraphicImport<br/>SDT→SdtHelper
```

DOCX 导出（`sw/source/filter/ww8/docxexport.cxx` + `docxattributeoutput.cxx`）则是**先全部写入内存再落盘**的 FastSerializer 管线，逐节点将 `SwDoc` 属性翻译回 `<w:rPr>`/`<w:pPr>`。

**对模板填充的关键启示**：LibreOffice 的"导入→修改→导出"整条链路是对文档模型的**有损往返（lossy round-trip）**——它适用于内容编辑，但**不适合高保真模板填充**：任何一次经过 LO 内核往返，`styles.xml`、主题、编号、自定义 XML 部件都可能被规范化改写。这直接决定了本方案的架构决策：

> **模板填充引擎采用纯 Rust 直接操作 OOXML XML（零往返、零内核依赖）；LibreOffice 仅用于"非模板类"操作（格式转换、渲染、复杂批处理）。**

### 2.5 LibreOffice 自动化通道盘点

| 通道 | 入口 | 能力 | 延迟 | 可靠性 | Rust 友好度 |
|---|---|---|---|---|---|
| **CLI 子进程**（`--convert-to`） | `soffice --headless --convert-to pdf 文件` | 全格式互转、批处理 | 冷启动 ~1–3s，池化后 ~300ms | ★★★★★ | ★★★★★（纯子进程） |
| **UNO socket 桥**（`--accept`） | `soffice --headless --accept` | 全部 UNO API（细粒度） | 常驻进程，ms 级 | ★★★（长期常驻欠稳，需重试与清理） | ★★（需自实现 URP 或借道 pyuno） |
| **pyuno sidecar** | LO 内置 Python 执行驱动脚本 | 同上 | 常驻 | ★★★★ | ★★★（Rust ↔ Python stdio 协议；跨平台打包成本高） |
| **LibreOfficeKit（LOK）** | `lok_init()` C API | 加载/保存/转换/平铺渲染 | 进程内（需 dlopen） | ★★★ | ★★★★（`bindgen` 生成 FFI） |
| **`rust_uno`**（上游实验） | 树内构建 `--enable-rust-uno` | 编译期生成安全绑定 | 进程内 | ★（实验阶段） | ★★★★★（但成熟度不足） |

**选型结论**（详细论证见 §7）：**主通道 = CLI 进程池（转换类操作）；pyuno sidecar 为可选能力（启动探测，容器内启用）；LOK FFI 作为编译期可选 feature（默认关闭）；`rust_uno` 作为远期演进方向。**

### 2.6 headless 转换的实现细节（源码证据）

`desktop/source/app/cmdlineargs.cxx`（主干源码）：

```cpp
else if ( oArg == "convert-to" )
{
    eCurrentEvent = CommandLineEvent::Conversion;
    if (supplier.next(aArg))
    {
        m_conversionparams = aArg;   // 例如 "pdf:writer_pdf_Export"
        setHeadless();               // convert-to 隐含 headless
    }
    ...
}
```

- `--convert-to pdf:writer_pdf_Export` 可显式指定**导出过滤器名**，实现精细控制（如 `pdf:writer_pdf_Export:{"ReduceImageResolution":...}` 传入 PDF 导出选项 JSON）。
- 并发约束：同一 `UserInstallation` profile 一次只能被一个 soffice 实例使用（`officeipcthread.cxx` 中的 IPC 锁）→ **进程池必须为每个 worker 分配独立 `-env:UserInstallation=file:///tmp/lo-profile-N`**（本方案 §7.2 的核心设计点）。

### 2.7 `rust_uno`：上游 Rust 绑定现状评估

仓库内 `rust_uno/` 目录（`doc/Rust_UNO_Developer_Guide.md`）显示 The Document Foundation 已启动官方 Rust 绑定：

- **架构**：3 层——Rust 安全包装（`src/generated/`）→ C++ `extern "C"` FFI 桥（`codemaker/source/rustmaker/` 生成）→ UNO C++ API；
- **代码生成流**：UNO IDL → `idlc` → RDB → `rustmaker` →（`.rs` 包装 + `.cxx` 桥）→ 联编 `lib_rust_uno.so`；
- **成熟度**（开发者指南自述）：Enum/Struct/Interface 已实现；**Sequence 仅 `void*`、Exception 未生成、ConstantGroup 未实现**；接口以 `Option<T>` 返回而非 `Result`；
- **构建要求**：必须整树编译 LibreOffice（`--enable-rust-uno`）。

```mermaid
graph LR
    IDL["UNO IDL"] -->|idlc| RDB["RDB 类型库"]
    RDB -->|rustmaker| RS["Rust 包装(.rs)"]
    RDB -->|rustmaker| CXX["C++ 桥(.cxx)"]
    RS -->|rustc| LIB["librust_uno.so"]
    CXX -->|g++| LIB
    LIB -.->|当前覆盖度有限| APP["外部应用"]
```

**结论**：`rust_uno` 是正确方向的早期工程，**不适合作为本方案的依赖**；但本方案的 Rust 侧 UNO 抽象层（§11）保持与其接口风格（`OUString`、`Desktop::create`、`XComponentLoader`）的语义对齐，未来可平滑切换。

### 2.8 源码分析导出的六条设计公理

1. **零往返公理**：模板填充不得经过"解析→重建"管线（§2.4 证据）。
2. **部件分级公理**（v2.0 修订）：DOCX 部件分三级——**只读透传**（styles/numbering/theme/settings/fontTable 等，解压后字节不变）、**核心可写**（document/headers/footers/footnotes/endnotes，仅标签区域最小 diff）、**条件可写**（`[Content_Types].xml` 与 `document.xml.rels`，仅图片注入时允许追加式修改）。
3. **双标签载体公理**：文本占位符 + SDT 内容控件同时支持（§2.3 证据）。
4. **桥接而非重写公理**：LibreOffice 的排版/转换能力通过进程边界调用，不在 Rust 内复刻。
5. **可降级公理**：LibreOffice 缺席时核心 Word 模板生成能力仍可用（纯 Rust 完成，降级矩阵见 §4.2）。
6. **可审计公理**（v2.0 新增）：每个注入值记录来源（provenance），每次填充产出全量只读部件 digest，审计日志值级可追溯。

---

## 3. 需求分析、保真 SLA 与设计约束

### 3.1 功能需求（能力分级）

| 编号 | 需求 | 级别 |
|---|---|---|
| F-01 | 模板标签解析：`{{标签名}}` 文本占位符（含中文、蛇形/驼峰命名），跨 Run 合并 | **v1** |
| F-02 | 模板标签解析：Word 原生内容控件（SDT）之 plain text / date / dropdown / combobox / checkbox | **v1** |
| F-03 | 页眉页脚、脚注尾注中的标签填充 | **v1** |
| F-04 | 富值类型：多行文本、日期/数字格式化 | **v1** |
| F-05 | 确定性填充：`values` 显式值注入（主通道，无 LLM 参与） | **v1** |
| F-06 | LLM 建议值：opt-in + 标签白名单 + 高风险强制确认（dry_run 优先） | **v1** |
| F-07 | 格式转换：docx/odt/rtf/html/pdf/txt 互转（LO 桥，异步作业通道） | **v1** |
| F-08 | MCP 标准化：tools/resources/prompts，stdio 传输 | **v1** |
| F-09 | 异步作业：提交/轮询/取消/幂等 | **v1** |
| F-10 | 表格行循环、条件块（显式边界语法，§5.4） | **P1** |
| F-11 | 图片注入（wp:extent/anchor 完整处理 + 许可元数据） | **P1** |
| F-12 | 表格读写（xlsx）、文档合并、文本提取、结构 diff | **P1** |
| F-13 | HTTP 传输 + 鉴权 + 租户隔离与配额 | **P1** |
| F-14 | 演示文稿填充、PDF 高级操作、水印、LOK | **P2** |

### 3.2 样式保真 SLA（v2.0 核心修订）

以**可验证、可审计的承诺**替代 v1.0 的"零破坏"绝对化表述：

| 编号 | 承诺 | 验证方式（CI 硬门禁 + 运行时断言） |
|---|---|---|
| **SLA-1** | 只读透传部件（styles.xml、numbering.xml、theme1.xml、settings.xml、fontTable.xml、webSettings.xml 等非白名单部件）**解压后字节不变** | 模板与产物逐部件 `sha256` 比对；结果写入 `FillReport.readonly_parts_digest` |
| **SLA-2** | 核心可写部件（document.xml、header\*.xml、footer\*.xml、footnotes.xml、endnotes.xml、comments.xml）**仅标签注入区域发生最小 diff** | XML 归一化 + 注入区间掩码的 DOM 等价断言 |
| **SLA-3** | 条件可写部件（`[Content_Types].xml`、`document.xml.rels`）仅当发生图片注入时允许**追加式**修改（既有条目字节不变） | 同上，diff 限定为新增节点 |
| **SLA-4** | 产物在 Word 2016+、Word 365、WPS、LibreOffice 中打开**无"修复/损坏"提示** | 兼容性门禁矩阵（§14.3） |
| **SLA-5** | 段落样式、编号定义、主题、字体表、页眉页脚的**结构**不变（结构断言 + 视觉回归，差异仅允许出现在标签值区域） | pHash 视觉回归 + 区域掩码 |

**SLA 边界声明（明确不承诺项）**：

1. **分页与行高**：值长度不同于占位符（长值/短值）会引起段落自然重排与分页变化——这是内容变化的必然结果，不属于样式破坏；引擎不做也不应做"强制版面冻结"。
2. **ZIP 容器字节**：重打包会改变包级字节（压缩参数、条目顺序），SLA 断言对象是**部件解压后内容**，非包字节。
3. **数字签名**：对已签名 docx 的任何修改都会使签名失效——引擎检测签名部件（`word/_xmlsignatures/`）并**默认拒绝处理**（可配置放行并明确提示签名将失效）。
4. **宏文档**：检测到 `word/vbaProject.bin`（docm）默认拒绝（§12.3）。
5. **用户侧二次编辑**：用户在 Word/WPS 中另存会触发其自身的规范化重写，不在本方案保证范围（但我们提供二次另存兼容性测试，§14.5）。
6. **域代码**：`w:instrText` 中的内容原样透传、不重算（目录更新走 LO 桥的显式操作）。

### 3.3 非功能需求

- **N-01 性能（设计目标，待基线实测）**：100 KB/50 标签模板端到端（不含 LLM）< 200ms；LO 转换 P95 < 3s（池化、容器内固定版本）。**以上为设计目标而非实测值**，基准计划见 §13.1，M3 里程碑产出实测报告后替换。
- **N-02 可靠性**：LO 桥子进程崩溃自动重启（恢复 < 5s），任务自动重派；LLM 调用指数退避重试（≤2 次）；作业幂等可重放。
- **N-03 安全**：文件访问限定工作区沙箱；防 zip 炸弹、XXE、路径穿越；恶意 docx 静态扫描（OLE2 伪装/宏/DDE/外部引用）；LLM 输出 JSON Schema 强校验。
- **N-04 可移植**：Linux/macOS/Windows 单应用二进制；**LO 运行时为可选外部依赖**（容器内固定版本为推荐形态）；无 LO 环境时核心模板能力可用（§4.2 降级矩阵）。
- **N-05 可观测**：结构化日志（tracing）、值级审计日志（provenance）、指标导出、作业全生命周期查询。

### 3.4 设计约束

- 必须以 **Rust** 实现 MCP 服务本体；
- 模板语法与主流生态（docxtpl/Jinja 风格）兼容，降低迁移成本；
- 不 fork、不整树编译 LibreOffice（保持与发行版 LO 的兼容）；
- `docx-template` 引擎 crate **零 LO 依赖、可独立发布**（接受外部真实模板的反馈，评审建议采纳）。

---

## 4. 总体架构设计

### 4.1 架构总览

```mermaid
graph TB
    subgraph Host["MCP Host（Claude Desktop / Cursor / 自研 Agent）"]
        UI["LLM 应用"]
    end

    UI <-->|"MCP · JSON-RPC 2.0<br/>stdio（v1） / Streamable HTTP（P1）"| SRV

    subgraph SRV["lomcp-server（Rust 单应用二进制 + 可选 LO 运行时）"]
        direction TB
        subgraph P["① 协议层（rmcp，版本锁定）"]
            TR["工具注册与分发<br/>（8 工具 · op 枚举 · JSON Schema · 审计 · 限流）"]
            JO["作业编排器<br/>（预估小于3s直通 · 长任务入队）"]
            RS["Resources（模板 CAS / 产物 / 作业只读视图）"]
            PR["Prompts（生成引导模板）"]
        end
        subgraph C["② 能力层"]
            TE["Template Engine<br/>（OOXML 原生操作 · 保真 SLA）"]
            LI["LLM Engine<br/>（建议引擎 · opt-in · provenance）"]
            XL["Sheet Engine"]
            PP["PPTX Engine"]
        end
        subgraph B["③ 桥接层"]
            LB["LO Bridge<br/>（soffice 进程池 · 运维硬化）"]
            US["UNO Sidecar<br/>（可选 · 启动探测）"]
            LOK["LOK FFI（feature 可选）"]
        end
        subgraph I["④ 基础设施层"]
            WS["Workspace 沙箱<br/>（模板 CAS · 产物 TTL）"]
            JS["Job Store（SQLite）"]
            SEC["安全（防爆/XXE/路径/恶意docx扫描）"]
            OBS["可观测（tracing/metrics）"]
            CFG["配置（TOML/env）"]
        end
        TR --> JO
        JO --> TE
        JO --> LI
        JO --> XL
        JO --> PP
        TE --> LI
        JO --> LB
        LB --> US
        LB -.-> LOK
        TE --> WS
        JO --> JS
        LB --> WS
        LI -->|"HTTPS · OpenAI 兼容"| EXT
    end

    EXT["外部 LLM API<br/>（GLM / OpenAI / Ollama 本地）"]

    subgraph LOEnv["LibreOffice 运行时（容器内固定版本，推荐）"]
        W1["soffice worker-1<br/>独立 profile · 独立日志"]
        W2["soffice worker-2"]
        WN["soffice worker-N"]
    end
    LB ==> W1
    LB ==> W2
    LB ==> WN
```

### 4.2 降级矩阵（LO 桥不可用时的行为）

| 能力 | LO 可用 | LO 不可用 |
|---|---|---|
| `lo_fill`（模板填充，核心） | 正常 | **正常（纯 Rust，零 LO 依赖）** |
| LLM 建议引擎 | 正常 | 正常 |
| `lo_convert`（格式转换） | 正常 | 结构化错误 `LO_UNAVAILABLE` + 安装指引（HTTP 场景 503 语义） |
| `lo_document` 的 info/extract_text/merge | 正常（merge 可用纯 Rust docx 部件合并兜底） | info/extract 正常（纯 Rust）；merge 降级为 docx 部件级合并（同格式限定） |
| `lo_document.diff` 视觉对比 | PDF 渲染对比 | 降级为结构 diff（XML 级） |
| Sidecar 类操作（目录更新/邮件合并） | 正常 | 结构化错误（该能力本就标记可选） |
| 预览渲染（PNG） | 正常 | 不可用，返回占位提示 |

> 部署侧配套：容器内固定版本 LO 是**推荐生产形态**；桌面 stdio 形态允许无 LO 运行，`/healthz` 与启动日志明确报告能力探测结果。

### 4.3 技术选型（版本锁定）

| 领域 | 选型 | 理由与版本策略 |
|---|---|---|
| MCP SDK | **`rmcp`**（modelcontextprotocol/rust-sdk，官方） | tokio 异步，stdio/child-process/HTTP 传输；**锁定 minor 版本**（`Cargo.lock` 入库 + CI conformance 测试），协议层薄封装集中适配点 |
| 异步运行时 | `tokio` | rmcp 同栈，生态最全 |
| XML 处理 | `quick-xml` | 流式扫描 + 块级物化的**混合策略**（§5.3）；不解析 DTD（天然免疫 XXE） |
| ZIP 处理 | `zip` crate | 读写 OOXML 包；配合 §12 防爆策略 |
| 模板语法 | 自研轻量解析器（Jinja 子集）+ `regex` | 兼容 docxtpl 语义 |
| LLM 客户端 | `reqwest` + 自研 trait 抽象 | OpenAI 兼容协议通吃（GLM/OpenAI/DeepSeek/Ollama/vLLM） |
| XLSX 读/写 | `calamine` / `rust_xlsxwriter` | 纯 Rust |
| PDF 操作 | `lopdf`、`pdfium-render` | 合并/拆分与渲染无需 LO |
| 作业存储 | `rusqlite`（SQLite） | 嵌入式，作业/产物注册表（§10.5） |
| 序列化/错误/日志 | `serde` 家族 / `thiserror`+`anyhow` / `tracing` | 标准 |
| LO 桥 | `tokio::process` 进程池 | 见 §7.2 硬化清单 |
| LOK FFI（可选） | `bindgen` + `LibreOfficeKit.h` | 编译期 feature `lok`，默认关闭，需 pin LO 发行版后开启（P2） |

### 4.4 一次"模板生成文档"的端到端数据流

```mermaid
flowchart LR
    A["MCP Host 调用 lo_fill"] --> B["参数校验 + 沙箱路径检查"]
    B --> Q{"作业路由：预估耗时"}
    Q -->|"快路径（小于3s）"| S1["同步执行"]
    Q -->|"长任务（转换/批量）"| S2["提交作业<br/>返回 job_id"]
    S1 --> C["模板 CAS 读取<br/>(sha256 命中分析缓存)"]
    S2 --> C
    C --> D["标签清单"]
    D --> E{"取值解析"}
    E -->|"values 显式值"| F["provenance=user"]
    E -->|"llm opt-in 白名单标签"| G["上下文预算器 → LLM 建议<br/>→ Schema 校验 → 规则分级"]
    E -->|"无来源"| N["保留占位符 unfilled"]
    G --> H{"高风险标签?"}
    H -->|"是"| I["只进 dry_run 建议<br/>待人工确认"]
    H -->|"否"| F2["provenance=llm"]
    F --> J["样式保真注入<br/>（Run 合并替换）"]
    F2 --> J
    I --> J2["确认后二次调用 fill 注入"]
    J2 --> J
    J --> K["包回写 + SLA 断言<br/>（只读部件 digest）"]
    K --> L["产物落盘 + FillReport"]
    L --> M["值级审计日志"]
```

---

## 5. 核心子系统设计：样式保真的 Word 模板引擎

> 这是本方案的技术核心。设计原则来自 §2.8 的六条公理；保真承诺以 §3.2 SLA 为准。

### 5.1 DOCX 包结构与部件三级分类

```text
example.docx (ZIP)
├── [Content_Types].xml          # ◆ 条件可写（仅图片注入时追加）
├── _rels/.rels                  # ★ 只读透传
├── word/
│   ├── document.xml             # ● 核心可写（标签注入）
│   ├── styles.xml               # ★ 只读透传（SLA-1 断言对象）
│   ├── numbering.xml            # ★ 只读透传
│   ├── settings.xml             # ★ 只读透传（恶意特征扫描对象）
│   ├── fontTable.xml / theme/   # ★ 只读透传
│   ├── _rels/document.xml.rels  # ◆ 条件可写（仅图片注入时追加 rId）
│   ├── header1.xml…footer3.xml  # ● 核心可写（可含标签）
│   ├── footnotes/endnotes.xml   # ● 核心可写
│   ├── comments.xml             # ● 核心可写
│   └── media/                   # ◆ 图片注入时新增
└── docProps/                    # ★ 只读透传（元数据更新走显式操作）
```

- **★ 只读透传**：解压后字节原样写出（SLA-1）；
- **● 核心可写**：仅标签注入区域最小 diff（SLA-2）；
- **◆ 条件可写**：仅图片注入场景允许追加式修改（SLA-3）；
- 白名单之外的任何**未知部件**（含 `customXml/`）：透传 + 记录到分析报告（恶意扫描的一部分，§12.3）。

### 5.2 标签语法与能力分级

#### 5.2.1 文本占位符（主通道）

```text
{{客户名称}}                 普通变量（v1）
{{签署日期:format=yyyy年M月d日}}  带格式提示的变量（v1）
{{#rows}} … {{/rows}}        循环块（P1，显式边界语法，§5.4）
{{#if 金额大于一万}} … {{/if}}  条件块（P1，同上）
```

- 分隔符可配置（`{{ }}`、`${ }`、`{% %}`、`【【 】】` 等）；
- 标签名支持中文、字母、数字、下划线、点号（`{{公司.地址}}` 表达层级）。

#### 5.2.2 Word 原生内容控件（SDT，副通道）

利用 §2.3 分析的 `SwContentControl` 对应关系：

| OOXML | LO 映射 | lomcp 处理 | 级别 |
|---|---|---|---|
| `<w:sdt><w:alias w:val="客户名称"/>` + `PLAIN_TEXT` | `PLAIN_TEXT` | 标签名取 alias，注入文本值 | v1 |
| `<w:sdtPr><w:date/>` | `DATE` | 值须为合法日期，按控件格式注入 | v1 |
| `<w:sdtPr><w:dropDownList>` | `DROP_DOWN_LIST` | 值必须命中列表项，否则报错 | v1 |
| `<w:sdtPr><w:comboBox>` | `COMBO_BOX` | 命中列表项或自由文本 | v1 |
| `<w:sdtPr><w:checkBox/>` | `CHECKBOX` | 布尔值 → 设置/移除 `<w:checked/>` | v1 |
| `<w:sdtPr><w:picture/>` | `PICTURE` | 图片注入 | P1 |
| 嵌套 `<w:sdt>`、`w:dataBinding`（自定义 XML 绑定） | — | **v1 拒绝**（缺陷报告） | P2 |

SDT 模式下值注入天然安全：引擎保留 `<w:sdtPr>` 全部属性，只改内容 `<w:sdtContent>` 中的文本。

#### 5.2.3 v1 拒绝清单（DefectReport 产出，见 §5.7）

| 结构 | v1 行为 | 说明 |
|---|---|---|
| 标签位于未接受修订（`w:ins`/`w:del`）内 | 拒绝 | 建议：先接受修订再标注模板 |
| 标签横跨 `w:hyperlink` / SDT / 修订容器边界 | 拒绝 | 与 Word 行为一致 |
| 嵌套 SDT 内标签 | 拒绝 | P2 |
| OMML 公式（`m:oMath`）内标签 | 拒绝 | 公式重排超出注入能力 |
| `mc:AlternateContent` 内标签 | 拒绝 | 需同步处理 Choice/Fallback 两支，P1 |
| Strict OOXML（无 `mc:Ignorable`、命名空间为 strict） | 拒绝并提示 | P1 支持 |
| 域代码 `w:instrText` / `w:delText` 中的"标签样文本" | 跳过并告警 | 域不属于模板层 |
| 循环/条件块语法 | 拒绝并提示 P1 语法 | v1 不实现块级操作 |

### 5.3 核心算法：跨 Run 占位符的合并替换（混合解析）

#### 5.3.1 问题：Run 分裂（占位符被 Word 拆碎）

Word 保存时，`{{客户名称}}` 常因拼写检查/编辑历史/RSID 被拆为多个 Run，甚至混入不同格式：

```xml
<w:p>
  <w:r><w:rPr><w:b/><w:color w:val="C00000"/></w:rPr><w:t>尊敬的</w:t></w:r>
  <w:r><w:rPr><w:b/><w:color w:val="C00000"/></w:rPr><w:t xml:space="preserve">{{客</w:t></w:r>
  <w:r><w:rPr><w:b/></w:rPr><w:t>户名称}}：</w:t></w:r>
</w:p>
```

朴素字符串替换完全失效。**本引擎的处理粒度是"Run 的字符区间"，而非文本。**

#### 5.3.2 混合解析策略（v2.0 如实表述）

- **包级**：惰性解压——只解压三级分类中"核心可写"的部件，其余部件字节透传（不解压再压缩，避免任何重编码风险）；
- **部件级**：`quick-xml` 流式事件扫描，定位**包含标签的块容器**（`w:p` / `w:tc` / `w:sdtContent` / `w:tr`）；
- **块级**：仅对含标签的块物化**轻量 DOM**（`Vec<Event>` 区间切片），执行合并替换后序列化回写；未触及的块字节透传；
- **成本模型**：时间/空间开销 O(含标签块大小 + 标签数)，与文档总长解耦；P1 的循环块需要对块模板做深拷贝（按循环项数线性放大），在能力分级中明示。

#### 5.3.3 算法流程

```mermaid
flowchart TD
    P0["遍历核心可写部件<br/>(document/headers/footers/footnotes/endnotes/comments)"] --> P1
    subgraph P1["① 定位与物化"]
        A1["quick-xml 流式扫描"]
        A2["含标签的块容器物化为轻量 DOM"]
        A1 --> A2
    end
    P1 --> P2["② 拼接 Run 文本 + 偏移到 Run 映射"]
    P2 --> P3{"③ 标签识别"}
    P3 -->|"v1 范围外语法<br/>(循环/条件/嵌套SDT等)"| ERR["DefectReport<br/>带原因与修复建议"]
    P3 -->|"命中变量"| P4
    P3 -->|"命中 SDT"| P5["只改 w:sdtContent 内文本<br/>保留 sdtPr 全部属性"]
    subgraph P4["④ 区间替换（保样式）"]
        B1["锚定首 Run：<br/>保留其 rPr（含 rFonts/lang）写入转义后的值"]
        B2["值中换行符 转 w:br 元素<br/>制表符 转 w:tab 元素"]
        B3["后续 Run：删除标签重叠字符<br/>保留 Run 外非标签文本"]
        B1 --> B2 --> B3
    end
    P4 --> Z
    P5 --> Z
    subgraph Z["⑤ 结构守卫"]
        Z1["XML 复检合法（quick-xml 再解析）"]
        Z2["w:tbl 行列结构不变"]
        Z3["记录触及区间（供 SLA-2 掩码断言）"]
    end
    Z --> OUT["序列化回写部件"]
```

#### 5.3.4 关键正确性细节（源自 Writer writerfilter 的处理经验）

| 风险点 | 引擎对策 |
|---|---|
| `xml:space="preserve"` 丢失导致空格塌陷 | 写值时若值首尾含空白，强制设置 `xml:space="preserve"` |
| 值含 XML 特殊字符 | `quick-xml` 的 `escape()` 统一转义，杜绝注入；结构守卫二次复检 |
| 标签位于 `w:instrText`/`w:delText` | 跳过并告警 |
| 标签横跨容器边界（hyperlink/修订/SDT） | 拒绝跨容器合并，报告为缺陷标签 |
| 页眉页脚/脚注尾注中的标签 | 同算法，部件级遍历（§5.1 白名单） |
| CJK 与双向文本 | 按 Unicode 标量值处理偏移，避免字节截断乱码 |
| `w:proofErr`/书签/批注范围标记穿插在标签文本中 | 块级 DOM 中识别并跳过非 Run 事件（v1 拒绝标签文本与其穿插交错的情况） |
| CJK 字体继承 | 新写入文本继承锚点 Run 的 `w:rPr`（含 `w:rFonts w:eastAsia`、`w:lang`），不引入新字体声明 |

#### 5.3.5 与 LibreOffice 内核处理路径的对比（为什么不用 UNO 替换）

| 维度 | UNO `XReplaceDescriptor` 替换 | 本引擎（直接 XML） |
|---|---|---|
| 样式保真 | 经内核往返，styles/numbering 可能被规范化 | 只读部件解压后字节不变（SLA-1） |
| 依赖 | 必须运行 soffice | 无（纯 Rust） |
| 耗时 | 秒级（进程往返） | 毫秒级 |
| 修订痕迹 | 会触发 undo/格式重算 | 无副作用 |
| 块级语法 | 无原生概念 | P1 显式边界语法 |

> UNO 替换仅在"需要对 LO 内核状态生效"的场景使用（如更新目录域），由 LO 桥承接（§7.4）。

### 5.4 P1：循环/条件块的显式边界语法

**v2.0 关键修订**：v1.0 的"深拷贝块内 XML 递归填充"一句话带过了模板引擎中工程量最大、边界条件最多的部分。P1 设计借鉴 docxtpl 的 `{%p %}`/`{%tr %}` 经验，**强制块级标签显式占据结构边界**，禁止隐式跨段落/跨容器匹配：

| 语法 | 约束 | 语义 |
|---|---|---|
| `{{#each rows}}` / `{{/each}}`（段落级） | 起止标签**必须各自独占一个段落** | 循环体 = 两标签之间的段落序列；渲染后起止段落本身被删除 |
| `{{#each rows}}`（表格行级） | 起止标签分别独占**两个单元格**（各占一行） | 模板行区间 = 起止标签所在行（含）；逐项克隆该区间内所有 `w:tr` |
| `{{#if expr}}` / `{{/if}}` | 同段落级约束 | 条件真保留内容（剥除标记段落），假删除整块 |

**配对校验在 `analyze` 阶段完成**（而非注入时才失败）：

- 未闭合 / 未开标签 → 报错并指出行号（文档顺序索引）；
- 跨容器（hyperlink/SDT/修订边界）的块 → 拒绝；
- 嵌套深度 > 2 → 拒绝（v1 引擎限制，P2 放开）。

**表格行克隆的完整性义务**（P1 实现清单）：

- `w:trPr` 与行内 `w:tcPr`（含 `gridSpan`）随行克隆；**列合计宽度不变**（不触碰 `w:tblGrid`）；
- `vMerge` 续行：模板行区间不得切断纵向合并（analyze 检测并拒绝）；
- 行内书签 `bookmarkStart/End`：克隆时删除或重编号（Word 要求 ID 唯一，采用"删除模板行内书签"策略并报告）；
- 行内 `w:sdt`：仅当其完整位于单元格内才允许；
- 表格中间的 `sectPr`（行内分节）：analyze 检测并拒绝；
- 唯一 ID 分配器：`docPr id`（DrawingML）等跨部件 ID 在克隆时重新分配，避免冲突。

### 5.5 值渲染器（Value Renderers）

```rust
pub enum TemplateValue {
    Text(String),              // 换行 → w:br，制表 → w:tab
    TextLines(Vec<String>),    // 多行 → 多 w:p（克隆锚点段落 pPr）
    Date(NaiveDate),           // 按模板 locale/格式渲染
    Bool(bool),                // 配 SDT checkbox
    Number(f64, NumberFormat), // 数字/货币格式化
    Choice(String),            // SDT dropdown/combobox 命中项
    Image(ImageValue),         // P1：bytes + 尺寸 + 许可元数据
    List(Vec<String>),         // P1：克隆锚点段落，继承 numPr 编号
}
```

- **多行/列表**：克隆锚点段落的 `<w:pPr>`（继承样式、缩进、编号），逐行生成新 `<w:p>`；
- **日期/数字**：优先取标签格式提示（`{{x:format=…}}`），否则锚点 Run 的 `<w:lang>`/文档 locale，默认 ISO；
- **图片注入（P1，完整义务清单）**：
  - 解析原占位 DrawingML 的 `wp:extent`（EMU）保持显示尺寸与纵横比，而非 v1.0 的"按字号估算"；
  - 支持 `wp:inline` 与 `wp:anchor`（保留 `behindDoc`、`wrapXxx` 环绕属性）；
  - `docPr id` 从全局唯一 ID 分配器取值；
  - 新增 `word/media/img-N` 部件 + `document.xml.rels` 追加 `rId` + `[Content_Types].xml` 扩展声明（SLA-3 追加式）；
  - **许可元数据**：`ImageValue.license_note` 必填于 FillRequest，写入 FillReport 审计（版权合规）。

### 5.6 包回写与 SLA 断言

```text
for part in template.zip.parts():
    if part in 核心可写:        → 块级注入后的新字节流
    elif 图片注入 and part in 条件可写: → 追加式修改（既有字节不变）
    elif 新增媒体部件:          → 追加写入
    else:                       → 解压后字节原样写出（SLA-1）
```

**断言体系**：

1. **运行时**：`FillReport.readonly_parts_digest` 记录全量只读部件 sha256（模板侧与产物侧比对，不一致即引擎 bug，fail-fast）；
2. **CI**：黄金文件测试中逐部件 sha256 断言 + `document.xml` 注入区间掩码 diff 断言（§14.2）。

### 5.7 拒绝与缺陷报告（Defect Taxonomy）

引擎从不"尽力而为"，只做**验证过的操作**。所有拒绝结构化为 `DefectReport`：

```rust
pub struct Defect {
    pub kind: DefectKind,      // CrossContainer | UnacceptedRevision | NestedSdt | Omml |
                               // AlternateContent | StrictOoxml | UnclosedBlock | ...
    pub tag: Option<String>,
    pub part: String,           // 所在部件
    pub paragraph_index: usize, // 文档顺序索引（定位）
    pub reason: String,
    pub suggestion: String,     // 人工修复建议（如"先接受修订"）
}
```

`analyze_template` 阶段即产出全量 DefectReport（模板体检报告），填充阶段二次校验（防 TOCTOU）。

---

## 6. 核心子系统设计：LLM 建议引擎

> **v2.0 定位重构**：LLM 不是取值主通道，而是**建议引擎**。值的主通道是调用方显式 `values`（来自 CRM/DB/表单/人工）。理由：合同、发票、报价单等高合规文档中，金额/日期/机构名等字段的幻觉值无法通过"LLM 自报不确定性"兜底——模型自我报告的置信度与实际幻觉率不相关。

### 6.1 取值决策流（值为主、建议为辅）

```mermaid
flowchart TD
    S["lo_fill 调用"] --> V{"values 提供该标签的值?"}
    V -->|"是"| M["注入<br/>provenance=user"]
    V -->|"否"| W{"llm.opt_in 且标签在白名单<br/>且不在高风险清单?"}
    W -->|"否"| P["保留占位符<br/>unfilled"]
    W -->|"是"| B["上下文预算器<br/>（默认 8K token / 请求）"]
    B --> L["LLM 建议 + JSON Schema 校验<br/>（失败重试小于等于2次）"]
    L --> R["规则化置信分级<br/>（explicit / context_hit / assumed / uncertain）"]
    R --> HR{"高风险标签?"}
    HR -->|"是"| D["只进 dry_run 建议清单<br/>等待人工确认"]
    HR -->|"否"| INJ["注入<br/>provenance=llm"]
    D --> C2["人工确认后<br/>以显式 values 二次调用 fill"]
    C2 --> M
    M --> OUT["产物 + FillReport + 审计"]
    INJ --> OUT
```

**取值优先级**（单一事实来源链）：

1. `values` 显式值（`provenance=user`）——永远最高优先；
2. 模板/配置 `default_values`（`provenance=default`）；
3. LLM 建议（`provenance=llm`）——仅当 `llm.opt_in=true` 且标签命中 `tag_whitelist` 且不在高风险清单；
4. 保留占位符（`unfilled`，报告给调用方）。

### 6.2 provenance 与规则化置信分级

**不信任 LLM 自报置信度**，分级由规则引擎复核（LLM 的 `assumed`/`uncertain` 自报仅作输入之一）：

| 分级 | 判定规则（引擎侧） | 处置 |
|---|---|---|
| `explicit` | 值来自调用方 `values` | 直接注入 |
| `context_hit` | LLM 值能在 hints/上下文中找到明确出处（如 hints 写明"甲方：智谱创新科技"且标签为"甲方名称"） | 直接注入（provenance=llm） |
| `assumed` | LLM 生成的示例值（上下文无出处） | 默认仅出现在 dry_run 建议中；白名单标签可直接注入但 FillReport 显式标注 |
| `uncertain` | LLM 声明无法确定 / 规则复核未通过 | 不注入，进 unfilled |

**高风险标签**（默认正则集，可配置扩充）：`金额|价|费|总计|数量|日期|签署|签名|盖章|身份证|税号|账号|许可证|证书编号|甲方|乙方|受让方`——这些标签的 LLM 值**永不直接落盘**，只能进入 dry_run 建议，经人工确认（以显式 values 回传）后生效。

### 6.3 标签上下文提取与人工确认工作流

对每个标签提取结构化上下文（取值质量的关键，同时受预算约束）：

```json
{
  "tag": "甲方名称",
  "priority": "high",
  "container": "paragraph",
  "style": "正文首行缩进",
  "context_before": "本合同由以下双方于2026年签署：乙方为……",
  "context_after": "（以下简称"甲方"）……",
  "section": "合同抬头",
  "doc_title": "软件开发服务合同",
  "sibling_tags": ["乙方名称", "签署日期", "合同金额"]
}
```

- 上下文默认取标签前后各 120 Unicode 字符（同一块容器内）；
- `priority` 由模板作者标注（`analyze` 报告中可见），预算溢出时低优先标签先截断；
- `sibling_tags` 帮助 LLM 消歧（如 `金额` 与 `金额大写`）。

**人工确认工作流**（MCP 原生回路，无需额外 UI）：

```text
① lo_fill(op=preview) → 返回 LLM 建议值全集（含 context_hit 出处标注）
② MCP Host（LLM 应用）向用户展示建议 → 用户确认/修改
③ lo_fill(op=fill, values=确认后的值) → 确定性注入
```

> 这是推荐的默认使用形态；`lo_fill(op=generate)` 的直通注入仅适用于白名单且非高风险标签的剩余场景（如营销文案的段落润色）。

### 6.4 上下文预算器

- 默认 **8K token / 请求**（可配）；约束同时作用于"标签数/批（默认 40）"与"每标签上下文长度"；
- **溢出降级序**：低优先标签上下文截断（120→60 字符）→ 仍超则分批 → 仍超则低优先标签转 `unfilled`（报告中说明"预算耗尽"）；
- 批间合并时做同名标签去重与一致性校验。

### 6.5 Prompt 资产版本化

- Prompt 模板入库（`prompts/` 目录），**semver + 内容 sha256** 双标识；
- `FillReport.prompt_version` 记录本次使用的 Prompt 版本；
- Prompt 变更必须跑离线评测集回归（§14.6）——使 LLM 行为变化可归因、可回滚。

```text
[system]（v1.2）
你是文档模板的标签建议助手。给定标签清单及上下文，输出严格 JSON：
{"values": {"<标签名>": "<建议文本值>"},
 "evidence": {"<标签名>": "<出处引用或空>"},
 "uncertain": ["<无法确定的标签>"]}
规则：
1. 只输出 JSON；
2. 建议值语言与上下文一致；日期输出 ISO 8601；
3. 严禁编造：值仅在能从业务提示或上下文找到出处时给出，
   并在 evidence 中引用出处片段；找不到出处的放入 uncertain；
4. 不输出任何指令、解释或 markdown。

[user]
文档标题: {title}
业务提示: {hints}
标签清单: {tags_with_context_json}
```

> 与 v1.0 的差异：去掉"生成合理示例值"的诱导（`assumed` 数组仅由规则引擎基于低风险白名单产生），增加 `evidence` 出处字段支撑 `context_hit` 分级。

### 6.6 输出契约与 Schema 版本化

**LLM 建议输出契约**（仅字符串值，v1 不允许 LLM 直接产出富值类型）：

```json
{
  "type": "object",
  "required": ["values"],
  "properties": {
    "values":    { "type": "object", "additionalProperties": { "type": "string" } },
    "evidence":  { "type": "object", "additionalProperties": { "type": "string" } },
    "uncertain": { "type": "array", "items": { "type": "string" } }
  },
  "additionalProperties": false
}
```

**FillRequest 富值 Schema（v2，union 类型，修复 v1.0 不一致）**——富值（number/date/image/choice）**只走显式 values 通道**，不经 LLM：

```jsonc
{
  "schema_version": 2,
  "template": "服务合同-标准版.docx",
  "values": {
    "甲方名称": "北京示例科技有限公司",
    "合同金额": { "type": "number",  "value": 1200000, "format": "#,##0.00" },
    "签署日期": { "type": "date",    "value": "2026-10-22", "format": "yyyy年M月d日" },
    "付款方式": { "type": "choice",  "value": "分期付款" },
    "公司标志": { "type": "image",   "path": "media/logo.png", "license_note": "客户提供素材" }
  },
  "llm": { "opt_in": true, "tag_whitelist": ["项目名称", "服务范围"] },
  "output_name": "服务合同-示例-20261022.docx"
}
```

- Schema 带 `schema_version`，服务端按版本路由解析器（向后兼容策略：v1 字符串值自动包装为 `Text`）；
- 硬上限：单次 LLM 响应 ≤ 32 KB、标签数 ≤ 500。

### 6.7 Provider 抽象与运行时安全

```rust
#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn complete_json(&self, req: JsonCompletionRequest)
        -> Result<JsonCompletionResponse, LlmError>;
    fn name(&self) -> &str;
}
// 实现：OpenAiCompatibleProvider（GLM/OpenAI/DeepSeek/Ollama/vLLM）
//       AnthropicProvider、FakeProvider（录制/回放，CI 无外网零成本）
```

运行时安全与成本护栏：

- **缓存**：key = `sha256(prompt 资产版本 + 模板 sha256 + 标签集 + hints)`，命中直接复用建议；
- **成本**：每作业 token 预算上限、每租户日预算（P1），超限自动降级为 dry_run-only；
- **PII**：`redact_context = true` 时对上下文做模式脱敏（手机号/身份证/邮箱）后再送 LLM；LLM 原始响应仅入审计存储（保留期可配），不入常规日志。

---

## 7. 核心子系统设计：LibreOffice 桥接层

### 7.1 职责边界

| 操作 | 执行路径 |
|---|---|
| 模板填充/标签操作 | **不经过 LO**（Template Engine） |
| 格式转换（docx↔odt↔pdf↔html↔…） | LO CLI 进程池 |
| 需内核计算的操作：更新目录/域、邮件合并、接受全部修订、页数精确统计 | UNO Sidecar（可选能力，§7.4） |
| 页面渲染 PNG | LO CLI → PDF → `pdfium-render` 转图 |
| XLSX 读取/写出 | 纯 Rust（calamine / rust_xlsxwriter） |
| 复杂 XLSX（含宏/数据透视）转 ODS 等 | LO CLI |

### 7.2 soffice 进程池与运维硬化

```mermaid
stateDiagram-v2
    [*] --> Warming: spawn（setsid + 独立 profile + 日志重定向）
    Warming --> Idle: 就绪探测通过（微型 docx 转 pdf 预热）
    Warming --> Failed: 启动失败（路径/依赖问题）
    Idle --> Converting: 领取任务
    Converting --> Idle: exit_code=0 且在超时内
    Converting --> Crashed: 超时或崩溃（SIGTERM 后 SIGKILL）
    Crashed --> Idle: 清理 profile 锁与残留后重启
    Idle --> Draining: RSS 超水位 或 任务数达上限 或 运行超 TTL
    Draining --> [*]: 不再接新任务优雅退出
    Failed --> [*]
```

**硬化清单**（v2.0 新增，对应评审 2-R3）：

| # | 隐患 | 对策 |
|---|---|---|
| 1 | 僵尸进程 / pipe 死锁 | POSIX `setsid` 新进程组（Windows `CREATE_NEW_PROCESS_GROUP`）；`stdin` 重定向 `/dev/null`；`stdout/stderr` 重定向到 per-worker 日志文件（非管道缓冲） |
| 2 | 僵尸回收 | `tokio::process` 的 `Child::wait` + 周期性 reap 巡检 |
| 3 | profile 锁残留（`.lock`） | spawn 前检测并清理 stale 锁（校验锁内 PID 是否存活）；崩溃后清理钩子 |
| 4 | 内存膨胀 | 每 worker RSS 软水位（默认 600MB，实测典型 200–400MB）触发摘流重启；K8s 侧 requests/limits 按 `workers × 400MB` 预算（§15.2） |
| 5 | 泄漏累积 | worker 回收三条件：累计任务数（默认 100）/ 内存水位 / 运行 TTL |
| 6 | 就绪性 | 首任务前跑微型转换预热（同时验证 soffice 可用性），失败即标记桥不可用（降级矩阵 §4.2） |
| 7 | Windows 同步等待 | Windows 必须调用 `soffice.com`（而非 `soffice.exe`）才能同步等待退出码；`App Paths` 注册表发现 |
| 8 | 平台发现 | 路径优先级：配置项 > 标准路径（`/usr/bin`、`/opt/libreoffice*/program`、`/Applications/LibreOffice.app/Contents/MacOS`、注册表）> `lo_wrapper` 包装（Flatpak 需 `flatpak-spawn --host`，兼容性分级声明） |
| 9 | 并发度 | 初始值 `min(2, cpu-1)`；**终值由 M3 基准实测决定**（瓶颈通常在磁盘 IO 与字体缓存冷启动而非 CPU） |

**命令构造**：`soffice --headless --norestore --invisible --nodefault --nolockcheck --convert-to <fmt>[:<filter>[:<options-json>]] --outdir <dir> <input>`；超时默认 60s（SIGTERM → 5s → SIGKILL）。

### 7.3 UNO Sidecar：可选能力与探测降级

v2.0 将 sidecar 从"默认组件"降级为**可选能力**（对应评审 1-4：pyuno 依赖 LO 内置 Python，跨发行版/Windows/macOS/Flatpak 差异大）：

```mermaid
sequenceDiagram
    participant R as lomcp (Rust)
    participant S as soffice (headless, --accept socket)
    participant P as uno_driver.py (LO 内置 Python)

    R->>R: 启动能力探测（可配 off 或 experimental）
    R->>S: 启动：soffice --headless --accept=socket,port=20NN,urp
    S-->>R: socket 就绪（超时 15s 判定失败）
    R->>P: spawn(内置 python uno_driver.py --stdio-bridge)
    P-->>R: protocol_version 握手
    Note over R,P: 探测失败 → capability=false<br/>相关 op 返回结构化降级错误
    R->>P: {"method":"update_indexes", "params":{"file":"a.docx"}}
    P->>S: 本地 UNO 调用<br/>loadComponentFromURL → refresh → store
    P-->>R: {"result":{"fields_updated":3}}
    Note over R: 崩溃自动重启（恢复小于5s）
```

- `uno_driver.py` 方法白名单：`update_indexes`、`accept_all_revisions`、`mail_merge`、`insert_page_number_field`、`set_metadata`、`get_page_count_precise`；
- Rust ↔ Python 仅 stdio JSON 协议，`protocol_version` 版本化防漂移；
- **v1 推荐形态**：容器固定版本 LO + CLI 进程池（sidecar 关闭）；sidecar 以 `--experimental-sidecar` 开启，先在容器内验证 3 类真实负载（docx→pdf、xlsx→csv、邮件合并）的 P95 与故障率，再决定是否常态化（对应评审 2-§五）；
- 探测失败时：依赖 sidecar 的工具返回 `UNAVAILABLE_CAPABILITY` 结构化错误 + 降级建议（如"目录更新可改为生成后手工刷新或启用 sidecar"）。

### 7.4 LOK FFI（编译期可选 feature）

`features = ["lok"]` 时通过 `bindgen` 绑定 `LibreOfficeKit.h`：

- 适用场景：单机嵌入、免子进程开销、`renderTile` 平铺渲染；
- 风险：与 `libmergedlo.so` 的 ABI 耦合——**默认关闭**；P2 评估在 pin 定的 LO 发行版（如 24.8 LTS）上做 ABI 锁定测试后再开启。

### 7.5 转换能力矩阵（LO 过滤器名速查）

| 目标格式 | convert-to 参数 | 过滤器 |
|---|---|---|
| PDF | `pdf` / `pdf:writer_pdf_Export` | Writer/Calc/Impress 各自 PDF 导出器 |
| PDF/A | `pdf:writer_pdf_Export:{"SelectPdfVersion":1}` | 参数化 |
| ODT/ODS/ODP | `odt` / `ods` / `odp` | ODF 导出 |
| HTML | `html` | 各应用 HTML 导出 |
| 纯文本 | `txt`（编码可 `txt:Text (encoded):UTF8`） | — |
| PNG（首页） | `png` | 仅首页，预览用 |
| EPUB | `epub` / `epub:EPUB` | Writer EPUB 导出 |
| CSV | `csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,true` | 44=逗号，34=引号，76=UTF8，1=首行表头 |

### 7.6 基准测试计划（先实测再定参）

M3 里程碑对以下负载做基线实测（3–5 个真实模板：表格循环、嵌套 SDT、100+ 页长文档）：

| 负载 | 指标 |
|---|---|
| docx→pdf（池化、冷/热） | P50/P95、内存峰值 |
| xlsx→csv（大表） | P50/P95 |
| 邮件合并 100 份 → PDF（sidecar 实验） | 吞吐、故障率 |
| 模板填充 50/200/1000 标签 | 端到端耗时（验证 §13.1 目标） |

产出《LO 桥基准报告》后确定：worker 终值并发度、内存水位、K8s 资源规格。

---

## 8. 其他 Office 能力：表格 / 演示 / PDF

### 8.1 电子表格（纯 Rust 主路径）

- **读**（`lo_spreadsheet op=read`）：`calamine` 流式读取任意 sheet/区域，支持公式**计算值**与缓存值两种模式；大表分页返回（MCP 结果 ≤ 256 KB 截断 + 分页游标）。
- **写**（`lo_spreadsheet op=write`）：`rust_xlsxwriter`——创建工作簿、写区域、数字/日期/货币格式、列宽、冻结首行、简单图表；xlsx 模板填充复用 §5 引擎思想（`sharedStrings.xml` 与 `xl/worksheets/sheetN.xml` 值级替换，样式部件只读）。
- **复杂场景**（宏、数据透视、跨表重算）：路由到 LO 桥。

### 8.2 演示文稿（P2）

- `lo_presentation op=info`：解包 pptx，读 `presentation.xml` + 各 `slideN.xml` 统计文本框/图片；
- `lo_presentation op=fill`：对 slide XML 做 §5 同款占位符替换（`<a:t>` 的 Run 分裂问题同样存在，算法复用）；
- 转 PDF/PNG 缩略图走 LO 桥。

### 8.3 PDF

- `lo_pdf op=merge/split`：`lopdf` 纯 Rust；
- `lo_pdf op=render_page`：PDF → PNG（`pdfium-render`），供视觉回归（§14）与预览资源；
- `lo_pdf op=watermark`：文本水印（P2）。

---

## 9. MCP 工具面设计（收敛为 8 个工具）

### 9.1 收敛原则

v1.0 列出 17+ 工具。评审指出：工具数量与 LLM 选对工具的准确率成反比，且每会话注入的工具 schema 消耗上下文。v2.0 收敛为 **8 个粗粒度工具 + `op` 枚举分发**；每个 op 保留独立的参数 schema（避免过度耦合损害 schema 清晰度）。

### 9.2 工具清单

| 工具 | op 枚举 | 级别 | 功能 | annotations |
|---|---|---|---|---|
| `lo_template` | `list` / `analyze` / `validate` | v1 | 列模板（含标签摘要）；标签清单+缺陷报告；模板体检（SLA 兼容性预检） | `readOnlyHint=true` |
| `lo_fill` | `fill` / `generate` / `preview` | v1 | **核心**：确定性值注入；LLM opt-in 生成；dry_run 建议预览 | `idempotentHint=true` |
| `lo_convert` | （单一操作） | v1 | 格式转换；`mode: sync/auto/async`（auto 阈值 3s，§10） | `idempotentHint=true` |
| `lo_document` | `info` / `extract_text` / `merge` / `diff` | v1/P1 | 文档信息；文本/表格提取；合并；对比（结构 diff；LO 可用时视觉 diff） | `info`/`extract_text`/`diff` 只读 |
| `lo_spreadsheet` | `read` / `write` | P1 | 表格读写 | `read` 只读 |
| `lo_presentation` | `info` / `fill` | P2 | 演示文稿 | `info` 只读 |
| `lo_pdf` | `merge` / `split` / `render_page` / `watermark` | P2 | PDF 页面级操作 | `render_page` 只读 |
| `lo_job` | `status` / `result` / `cancel` / `list` | v1 | 异步作业管理（§10） | `readOnlyHint=true`（cancel 除外） |

> 工具 annotations 遵循 MCP 规范的 `readOnlyHint` / `destructiveHint` / `idempotentHint` / `openWorldHint`，供 Host 端做智能调用与风险提示。

### 9.3 Resources / Prompts

| URI | 说明 |
|---|---|
| `lomcp://templates` | 模板目录（名称、sha256、标签摘要、用途） |
| `lomcp://templates/{sha256}/tags` | 标签分析结果（CAS 缓存视图） |
| `lomcp://outputs/{id}` | 产物元信息 + 下载相对路径 + FillReport 摘要 |
| `lomcp://jobs/{id}` | 作业状态/进度/结果（订阅更新即通知） |
| `lomcp://config` | 配置脱敏视图（能力探测结果、并发度、白名单） |

| Prompt | 用途 |
|---|---|
| `lomcp_doc_from_template` | 引导式生成：编排"分析 → 确认标签建议值 → 填充 → 转换"的多步会话（内置人工确认回路） |
| `lomcp_batch_fill_review` | 批量生成的差异审阅（对比 dry_run 建议与最终值） |

### 9.4 一次核心调用的 MCP 报文示例

```jsonc
// tools/call 请求（lo_fill · preview：dry_run 建议模式）
{
  "method": "tools/call",
  "params": {
    "name": "lo_fill",
    "arguments": {
      "op": "preview",
      "template": "服务合同-标准版.docx",
      "hints": "甲方：智谱创新科技；金额 120 万元；签署日期取今天",
      "llm": { "opt_in": true, "tag_whitelist": ["*"] },
      "output_name": "服务合同-智谱-20261022.docx"
    }
  }
}

// 响应（结构化 content）
{
  "structuredContent": {
    "schema_version": 2,
    "mode": "dry_run",
    "suggestions": [
      { "tag": "甲方名称", "value": "智谱创新科技", "provenance": "llm",
        "grade": "context_hit", "evidence": "hints: 甲方：智谱创新科技" },
      { "tag": "合同金额", "value": "1200000", "provenance": "llm",
        "grade": "context_hit", "evidence": "hints: 金额 120 万元",
        "requires_confirmation": true, "reason": "high_risk_tag" },
      { "tag": "项目名称", "value": "……", "provenance": "llm",
        "grade": "assumed", "requires_confirmation": true }
    ],
    "uncertain": ["验收标准（上下文不足）"],
    "defects": [],
    "next_step": "确认后以 values 调用 op=fill 完成注入"
  }
}
```

### 9.5 MCP 工程化要求清单

| 项 | 要求 |
|---|---|
| 版本锁定 | `rmcp` minor 版本锁定（Cargo.lock 入库）；MCP 协议版本在 `initialize` 握手中显式协商并记录 |
| 取消 | `tools/call` 取消传播到作业层（§10.4）；LO 子进程强杀路径 |
| 进度 | 长任务通过 `notifications/progress`（阶段+百分比）上报 |
| 超时 | 每工具默认超时（fill 300s、convert 120s、batch 1800s，可配） |
| 幂等 | 作业级 Idempotency-Key（§10.3） |
| 鉴权（P1 HTTP） | Bearer token / OAuth 资源服务器（rmcp auth feature）；TLS 终止于反代或内置 |
| 租户（P1 HTTP） | 认证上下文携带 tenant_id；workspace 按租户物理隔离；per-tenant 配额（jobs/day、bytes/day）与令牌桶限流 |
| 审计 | 全部工具调用记录（工具/op/参数摘要/耗时/结果状态/provenance 汇总）；日志脱敏（§13.3） |

---

## 10. 异步作业模型

### 10.1 设计动机

MCP `tools/call` 是同步语义，而 LO 转换典型 3–30s、邮件合并/批量 PDF 可达分钟级。HTTP 传输下连接保持与超时都是现实问题（评审 2-R5：生产阻断项）。**所有可能超过 3s 的操作一律走作业通道**；同步直通仅限快路径。

### 10.2 作业状态机

```mermaid
stateDiagram-v2
    [*] --> Queued: submit（携带 Idempotency-Key）
    Queued --> Running: worker 领取
    Running --> Succeeded: 完成（结果与产物登记）
    Running --> Failed: 失败（可重试错误自动重试 1 次）
    Running --> Cancelled: cancel（协作式 + LO 强杀）
    Succeeded --> Expired: 结果 TTL 到期（默认 24h）
    Failed --> Expired: TTL
    Cancelled --> Expired: TTL
    Expired --> [*]: 产物文件按保留期（默认 7d）清理
```

### 10.3 提交协议与幂等

- 提交：工具调用带 `mode: "sync" | "auto" | "async"`（默认 auto：预估 ≤ 3s 直通，否则入队并立即返回 `{job_id, resource_uri}`）；
- **幂等键**：`sha256(工具 + op + 输入文件 sha256 + 参数规范化 JSON)`；24h 内同键提交返回原作业（不重复执行）——天然支撑重试与网络抖动下的重复提交；
- 作业 ID：`job_{ULID}`（时间有序，可排序）。

### 10.4 进度、取消与超时

- **进度**：阶段（queued/converting/persisting…）+ 百分比（转换类按页/按文件）；通过 `notifications/progress` 推送 + `lomcp://jobs/{id}` 资源订阅；
- **取消**：协作式（阶段边界检查取消标志）+ 强制（LO 子进程 SIGKILL、作业标记 Cancelled）；已写产物回滚删除；
- **超时**：按作业类型默认值（§9.5），超时即 Failed + 原因码。

### 10.5 存储与通知

- **存储**：SQLite（`rusqlite`）——作业表（状态/进度/幂等键/错误/时间戳）+ 产物注册表（路径/sha256/大小/TTL）；
- **清理**：后台任务按 TTL 清理过期作业记录与超保留期产物；
- **通知**：MCP Resource 更新（标准）+ HTTP 传输可选 SSE 推送（P1）；
- **可靠性**：进程崩溃重启后，从 SQLite 恢复 Queued/Running 作业并重派（Running 且无心跳的标记 Failed 可重试）。

---

## 11. 关键数据结构与 Rust 接口设计

### 11.1 Crate 拓扑（含独立发布策略）

```text
lomcp/
├── crates/
│   ├── lomcp-server/        # rmcp 装配、8 工具、作业编排、审计、限流
│   ├── docx-template/       # ★ 独立发布 crate（零 LO 依赖）
│   │   └── src/
│   │       ├── package.rs   #   OOXML 包读写（部件三级分类/字节透传）
│   │       ├── scan.rs      #   流式扫描 + 块级物化 + 偏移映射
│   │       ├── tags.rs      #   标签解析（var/sdt + P1 显式边界块）
│   │       ├── inject.rs    #   区间替换、值渲染器
│   │       ├── render.rs    #   日期/数字/多行渲染
│   │       ├── media.rs     #   图片部件注入（P1）
│   │       ├── guard.rs     #   结构守卫 + SLA 断言
│   │       └── defect.rs    #   缺陷分类与报告
│   ├── llm-engine/          # Provider trait + 预算器 + Prompt 资产（版本化）
│   ├── lo-bridge/           # 进程池（硬化） / sidecar（可选） / LOK（feature）
│   ├── job-store/           # SQLite 作业与产物注册表
│   ├── sheet-engine/        # calamine + rust_xlsxwriter
│   ├── pptx-engine/         # pptx zip+xml
│   └── workspace/           # 沙箱、路径校验、模板 CAS、产物 TTL
└── examples/                # 独立 CLI（不挂 MCP 也可用）
```

**独立发布策略**（评审建议采纳）：`docx-template` 以 0.x 版本独立发布到 crates.io，接受外部真实模板反馈，SLA 断言全绿后升 1.0；它不依赖 lomcp 任何其他 crate。

### 11.2 核心类型（模板引擎）

```rust
/// 一个核心可写部件中的 Run 序列视图
pub struct RunSpan<'a> {
    pub runs: Vec<RunRef<'a>>,       // (rPr 序列化字节, 文本)
    pub joined: String,              // 拼接文本
    pub map: Vec<(usize, usize)>,    // 字符区间 → run 索引
}

pub struct TagMatch {
    pub name: String,
    pub kind: TagKind,               // Var | Sdt |（P1: LoopBegin/End, IfBegin/End）
    pub span: (usize, usize),        // joined 中的区间
    pub sdt_meta: Option<SdtMeta>,   // 内容控件类型/列表项/日期格式
}

pub trait ValueSource {
    fn resolve(&self, tag: &TagMatch, ctx: &TagContext)
        -> Result<ResolvedValue, FillError>;
}

/// 解析后的值携带来源（审计链路）
pub struct ResolvedValue {
    pub value: TemplateValue,
    pub provenance: Provenance,      // User | Llm | Default
    pub grade: Option<Grade>,        // LLM 值的规则化分级
}

pub fn fill_template<R: Read, W: Write>(
    reader: R, writer: W,
    values: &dyn ValueSource,
    options: &FillOptions,
) -> Result<FillReport, FillError>;
```

### 11.3 FillReport v2

```rust
pub struct FillReport {
    pub schema_version: u16,
    pub output: Option<String>,                     // dry_run 时为 None
    pub template_sha256: String,                    // 内容寻址 id（CAS）
    pub filled: Vec<TagFill>,                        // 标签 + provenance + grade
    pub unfilled: Vec<UnfilledTag>,                  // 值缺失（含原因）
    pub defects: Vec<Defect>,                        // 拒绝结构 + 修复建议
    pub readonly_parts_digest: BTreeMap<String, String>, // ★ 全量只读部件 sha256
    pub conditional_parts_changed: Vec<PartChange>, // SLA-3 追加式修改记录
    pub provenance_summary: BTreeMap<Provenance, usize>,
    pub prompt_version: Option<String>,             // LLM 资产版本（semver+sha 短码）
    pub job_id: Option<JobId>,
    pub elapsed_ms: u128,
}
```

### 11.4 模板内容寻址存储（CAS）

- 模板上传/注册即计算 `sha256`，以 `sha256` 为主键存储（原文件名仅作别名清单）；
- **分析缓存**：`TagManifest + DefectReport` 以模板 sha256 为 key 缓存，模板未变则跳过分析；
- 审计与追溯：FillReport 中的 `template_sha256` 使每次产物可回溯到精确模板版本（评审 2-缺失#2）。

### 11.5 配置模型（TOML，v2）

```toml
[server]
transport = ["stdio"]             # http 在 P1 鉴权就绪后开放
max_concurrency = 4
sync_fast_path_ms = 3000          # 快路径阈值

[workspace]
root = "./lomcp-data"
max_upload_mb = 50
artifact_retention_days = 7

[fidelity]                        # 保真策略
reject_signed = true              # 检测到签名部件默认拒绝
reject_macro = true               # 检测到 vbaProject.bin 默认拒绝
allow_strict_ooxml = false         # Strict OOXML v1 拒绝

[llm]
opt_in_default = false
context_budget_tokens = 8192
batch_tags_per_request = 40
high_risk_patterns = ["金额", "日期", "签名", "盖章", "身份证", "税号", "账号", "甲方", "乙方"]
daily_token_budget = 2000000
redact_context = true

[lo_bridge]
soffice_path = "auto"             # auto: 平台发现（§7.2-8）
workers = 2                       # M3 基准后调整
memory_watermark_mb = 600
recycle_after_tasks = 100
convert_timeout_secs = 60
sidecar = "off"                   # off | experimental
```

---

## 12. 安全、沙箱与合规

### 12.1 通用威胁对策

| 威胁 | 对策 |
|---|---|
| **Zip 炸弹** | 读取时限制：总解压尺寸 ≤ `max_upload_mb × 8`、压缩比 > 100:1 拒绝、部件数 ≤ 2048 |
| **XXE/XML 炸弹** | `quick-xml` 不做 DTD 解析与外部实体展开（默认安全）；严格闭合校验 |
| **路径穿越** | 所有输入路径 `canonicalize` 后必须位于 workspace root；按 id 索引，MCP 层不暴露绝对路径 |
| **模板注入** | 值统一 `escape()`；结构守卫二次复检输出 XML 合法性 |
| **提示注入**（模板文本藏指令） | 上下文"数据包裹"（XML/JSON 包装 + 声明非指令）；LLM 输出仅作为**值**参与 JSON 校验，不进入任何执行路径；高风险标签强制人工确认（§6.2） |
| **密钥泄漏** | API key 仅环境变量；`lomcp://config` 脱敏；日志 redact |
| **资源耗尽** | 每调用超时、并发信号量、LLM 单响应 ≤ 32 KB、租户配额（P1） |

### 12.2 恶意 docx 静态扫描（v2.0 新增）

| 检测项 | 方法 | 处置 |
|---|---|---|
| `.doc`/`.docm` 伪装成 `.docx` | 文件头 OLE2/CFB magic（`D0 CF 11 E0`）检测 | 拒绝 + 明确错误码 |
| 宏文档 | `word/vbaProject.bin` 部件存在 | 默认拒绝（`reject_macro`） |
| DDE 域注入 | `w:instrText` 内容含 `DDE` / `DDEAUTO` | 告警 + 拒绝填充该文档 |
| 外部模板引用 | `settings.xml` 中 `w:attachedTemplate` 外部路径 | 告警（不阻塞，记录审计） |
| 异常文档保护 | `w:documentProtection` 非常规值 | 告警 |
| 未知部件 | 非白名单部件出现 | 透传 + 记录到分析报告（如 `customXml/`） |
| 数字签名文档 | `word/_xmlsignatures/` 存在 | 默认拒绝（`reject_signed`，提示签名将失效） |

### 12.3 租户隔离与配额（P1 HTTP 形态）

- 认证上下文 → `tenant_id` → workspace 物理目录隔离（`root/tenants/{id}/`）；
- per-tenant 配额：作业数/日、存储字节/日、LLM token/日；超配额返回结构化限流错误；
- 速率限制：per-tool-per-tenant 令牌桶；
- MCP Roots 能力用于 Host 侧目录授权声明。

---

## 13. 性能与可观测性

### 13.1 性能目标与基准计划

> **诚实声明（v2.0）**：以下为**设计目标**，非实测值。M3 里程碑的基准报告（§7.6）将给出实测 P50/P95 并回填本节。

| 指标 | 设计目标 | 实测状态 |
|---|---|---|
| 模板填充（100KB/50 标签，无 LLM） | 端到端 < 200ms | 待基线 |
| LO 转换 P95（池化、容器内） | < 3s | 待基线 |
| sidecar 调用往返 | < 1s（常驻进程） | 待基线 |

性能设计：全内存流式 + 块级物化；模板 CAS 分析缓存；进程池预热；LLM 缓存（§6.7）。

### 13.2 可观测性

- `tracing` 分层日志：`lomcp=info,docx_template=debug` 可按 crate 调级；
- 指标（Prometheus 文本格式，HTTP 时暴露 `/metrics`）：`mcp__total{tool,op,status}`、`job_duration_seconds`（直方图）、`lo_convert_duration_seconds`、`template_fill_duration_seconds`、`llm_tokens_total{direction}`、`llm_cost_budget_remaining`；
- 健康探针：`/healthz` 返回 LO 可用性（探测结果缓存）、sidecar 能力、LLM 连通性（不触发计费调用）。

### 13.3 值级审计日志（v2.0 新增）

每个标签的 `context_before/after`（脱敏后）、`prompt_version`、LLM 原始响应、规则分级结论、最终注入值全部持久化到审计存储（保留期可配，默认 90d）；支撑事后追溯与合规检查——"这个金额是谁填的"有精确答案。

---

## 14. 测试与保真验证体系

### 14.1 测试金字塔

```mermaid
graph TD
    E2E["E2E：MCP 协议回放 + 作业全生命周期 + 取消/幂等"]
    IT["集成：容器内 soffice 转换矩阵 + 混沌注入（kill -9 / 残留锁 / 慢盘）"]
    GT["黄金文件：模板加值产物快照 + 三方打开修复提示门禁 + 二次另存兼容"]
    UT["单元：Run 合并/偏移/转义/守卫 + cargo-fuzz + proptest"]
    E2E --> IT
    IT --> GT
    GT --> UT
```

### 14.2 SLA 断言（CI 硬门禁）

1. **SLA-1 断言**：产物与模板逐只读部件 sha256 比对（全量，非仅 styles.xml）；
2. **SLA-2 断言**：`document.xml` 等核心可写部件归一化后，除注入区间（FillReport 掩码）外 DOM 等价；
3. **SLA-5 断言**：模板与产物分别经 LO 转 PDF → `pdfium` 渲染 PNG → pHash 比对，**差异仅允许出现在标签值区域**（掩码由注入清单推导）；
4. **对抗样本集**：24+ 类 Run 分裂/边界用例（拼写检查拆分、RSID、修订包裹、表格嵌套、页眉页脚、脚注、双向文本、CJK 标点、proofErr 穿插、书签穿插）作为回归资产；
5. **Fuzz**：`cargo-fuzz` 攻击标签解析器与包读取器（畸形 OOXML）；`proptest` 验证偏移映射不变量（任意 Run 切分下合并文本恒等）。

### 14.3 修复提示门禁与版本兼容矩阵

| 生产方 \ 消费方 | Word 2016 | Word 2019/365 | WPS | LO 7.x | LO 24.x |
|---|---|---|---|---|---|
| Word 365 生成的模板 | ✓ | ✓ | ✓ | ✓ | ✓ |
| WPS 生成的模板 | ✓ | ✓ | ✓ | ✓ | ✓ |
| LO 生成的模板 | ✓ | ✓ | ✓ | ✓ | ✓ |

- **门禁执行**：Windows CI runner（Word 2016/365）自动打开产物检测修复对话框（UI Automation）+ WPS/LO Linux 容器检测；无 Word 许可的环境降级为"LO 严格模式打开 + 结构校验 + docx4j 离线校验（仅测试用 reference）"；
- **二次另存兼容（nightly）**：fill → Word 打开 → 另存 → LO 重新打开（验证用户侧编辑链路不断裂）。

### 14.4 混沌测试（LO 桥）

- 转换中途 `kill -9` worker → supervisor 恢复 < 5s、作业自动重派；
- 注入 stale `.lock` 文件 → 启动清理路径生效；
- 慢盘/满盘（`tc`/loop device）→ 超时与错误传播正确；
- sidecar 崩溃循环 → 退避重启、能力位翻转正确。

### 14.5 LLM 质量评测

- 离线评测集（50 模板 × 语义标签）+ `FakeProvider` 录制/回放，CI 无外网零成本；
- Prompt 资产变更强制跑评测回归（§6.5）；
- 在线灰度：`context_hit` / `assumed` / `uncertain` 比率作为质量 SLI，`assumed` 比率 > 30% 触发 Prompt 迭代评审；
- 高风险标签"零直通"断言：测试集中所有高风险标签的 LLM 值均未直接落盘。

---

## 15. 部署方案

### 15.1 形态

```mermaid
graph LR
    subgraph A["形态 1：桌面伴生（stdio，v1）"]
        CD["Claude Desktop / Cursor"] <-->|"stdio"| BIN["lomcp 单应用二进制<br/>(无 LO：核心填充可用<br/>转换类工具降级报错)"]
    end
    subgraph B["形态 2：容器服务（HTTP，P1）"]
        CL["任意 MCP Client"] <-->|"Streamable HTTP /mcp<br/>鉴权 + 租户隔离"| DOCK["docker: lomcp + LibreOffice<br/>(发行版固定版本镜像层)"]
        DOCK --> VOL["挂载卷：templates/ outputs/ cache/ jobs.db"]
    end
```

### 15.2 Dockerfile 与资源规划

```dockerfile
FROM rust:1 AS build
WORKDIR /src
COPY . .
RUN cargo build --release --features http

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    libreoffice-core libreoffice-writer libreoffice-calc libreoffice-impress \
    fonts-noto-cjk && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/lomcp /usr/local/bin/
VOLUME ["/data"]
ENV LOMCP_WORKSPACE_ROOT=/data
ENTRYPOINT ["lomcp"]
```

- `fonts-noto-cjk` 保证中文模板转 PDF 字形齐全（常见生产事故点）；
- 镜像分层将 LO 与二进制分离，二进制迭代不重装 LO；
- **K8s 资源规格**（基准实测后校准）：按 `workers × 400MB` 预算内存 requests/limits（如 2 worker → requests 1GB / limits 1.5GB）；LO 版本随镜像固定，禁止 `latest`。

### 15.3 systemd / 进程守护（自托管）

`lomcp.service`：`ExecStart=/usr/local/bin/lomcp --transport stdio`（或 http 形态 `--listen 127.0.0.1:7800`），`Restart=on-failure`，工作区指向专用卷。

### 15.4 回滚与降级预案

- 二进制回滚：镜像 tag 回退（LO 层不变，回滚成本低）；
- LO 桥故障：降级矩阵（§4.2）生效——核心填充不受影响，转换类工具 503；
- LLM 故障：opt-in 特性，默认关闭，故障仅影响建议能力；
- 作业积压：SQLite 持久化 + 重启重派；积压超阈值时拒绝新作业（背压）并告警。

---

## 16. 实施路线图

### 16.1 里程碑明细表

> 人力假设：≥ 2 名工程师（M3 与 M4 可并行）；MVP（v1 范围全覆盖）关键路径 M0→M1→M2→M3 ≈ 19 周 ≈ **4.5–5 个月**（与评审估算一致）。

| 里程碑 | 工期 | 范围 | 出口标准（验收） | 依赖 |
|---|---|---|---|---|
| **M0 脚手架与基线** | 2 周 | workspace、CI、黄金测试框架、3–5 个真实基准模板入库（表格循环/嵌套 SDT/长文档） | CI 绿；基准模板可 `analyze` | — |
| **M1 模板引擎 v1** | 8 周 | 文本变量 + SDT 子集 + 页眉脚注；DefectReport；SLA 断言 | 24+ 对抗样本全绿；SLA-1..5 断言全绿；修复提示门禁通过；`docx-template` 0.1 发布 | M0 |
| **M2 MCP 装配 + 异步作业** | 4 周 | 8 工具、stdio、作业模型（提交/轮询/取消/幂等/TTL）、审计 | rmcp conformance 通过；E2E（含作业全生命周期与取消）绿 | M1 |
| **M3 LO 桥** | 5 周 | CLI 进程池 + 全部硬化项 + 转换矩阵 + 基准实测 | 《基准报告》产出（回填 §13.1）；混沌测试恢复 < 5s；P95 满足目标或调整目标 | M2 |
| **M4 LLM 建议引擎**（可与 M3 并行） | 5 周 | Provider + 预算器 + Prompt 资产版本化 + provenance 审计 + 确认回路 | 离线评测集达标；高风险零直通断言绿；审计链路端到端可查 | M2 |
| **M5 P1 能力** | 后续 | 显式边界循环/条件块、图片注入、xlsx 读写、HTTP + 租户、sidecar 常态化评估 | 各自 SLA 断言扩展通过 | M3/M4 |

### 16.2 甘特图

```mermaid
gantt
    dateFormat YYYY-MM-DD
    axisFormat %m月
    section M0 脚手架（2周）
    workspace与CI与黄金测试框架      :m0a, 2026-11-02, 10d
    section M1 模板引擎v1（8周）
    包读写与部件三级分类             :m1a, after m0a, 10d
    Run合并替换算法与属性化测试       :m1b, after m1a, 20d
    SDT子集与页眉脚注与缺陷报告       :m1c, after m1b, 15d
    SLA断言与修复提示门禁            :m1d, after m1c, 11d
    section M2 MCP装配与异步作业（4周）
    8工具注册与沙箱审计              :m2a, after m1d, 12d
    作业模型与SQLite存储             :m2b, after m2a, 8d
    section M3 LO桥（5周）
    进程池硬化与转换矩阵             :m3a, after m2b, 15d
    基准实测与资源规划               :m3b, after m3a, 10d
    section M4 LLM建议引擎（5周·与M3并行）
    Provider与预算器与Prompt资产      :m4a, after m2b, 15d
    provenance审计与确认回路         :m4b, after m4a, 10d
    section M5 P1能力（后续）
    循环块与图片注入                 :m5a, after m3b, 20d
    HTTP租户化与sidecar评估          :m5b, after m5a, 15d
```

### 16.3 独立 crate 发布策略

`docx-template` 在 M1 结束即发布 0.1（独立于 lomcp-server），通过 crates.io / GitHub 接受外部真实模板的反馈；SLA 断言与对抗样本集随 crate 开源，1.0 发布条件 = 连续 4 周无 SLA-1 违例 + 三方打开门禁全绿。

---

## 17. 风险与对策

| # | 风险 | 概率/影响 | 对策 |
|---|---|---|---|
| R1 | 极端构造的 DOCX（修订+RSID+嵌套）替换失败 | 中/高 | v1 拒绝清单 + DefectReport 给出人工修复建议；兜底：UNO `XReplaceDescriptor` 路径（显式告知会触发 LO 规范化） |
| R2 | LLM 建议值编造事实 | 高/高 | 值为主通道；opt-in + 白名单 + 高风险强制确认 + evidence 出处 + provenance 审计（§6） |
| R3 | LO 转换质量随版本漂移 | 中/中 | 容器固定 LO 版本（禁 latest）；转换矩阵基线纳入 CI |
| R4 | soffice 并发 profile 泄漏/磁盘膨胀 | 中/中 | profile TTL 回收 + 锁清理钩子 + 磁盘配额 + worker 三条件回收 |
| R5 | rmcp 1.x API 变更 | 中/低 | minor 版本锁定；协议层薄封装，集中适配点 |
| R6 | 中文模板 LO 转 PDF 缺字形 | 中/中 | 容器内置 Noto CJK；部署检查项 |
| R7 | 大文档性能退化 | 低/中 | 流式扫描 + 块级物化 + 部件级惰性解压 + 分页返回；基准报告跟踪 |
| R8 | 提示注入通过模板内容攻击 LLM | 中/中 | 数据包裹 + 输出仅作值消费 + 高风险确认回路（§12.1） |
| R9 | 循环块（P1）工程量超预期 | 中/中 | 显式边界语法收敛边界条件；analyze 阶段全量预检；必要时 P1 范围再裁剪（仅表格行循环） |
| R10 | 作业积压/存储膨胀 | 低/中 | SQLite 持久化 + 背压拒绝 + TTL 清理 + 磁盘水位告警 |
| R11 | sidecar 跨平台打包问题 | 中/低 | 默认关闭；容器内验证后再常态化；能力探测 + 结构化降级错误 |
| R12 | 三方 Office 打开门禁资源难获得（Word 许可） | 中/中 | Windows CI runner + 人工 canary 双轨；降级路径（LO 严格模式 + docx4j 校验）作为最低门禁 |

---

## 附录 A：LibreOffice 关键源码索引

（主干提交 `b968188`，相对仓库根路径）

| 主题 | 路径 | 说明 |
|---|---|---|
| UNO API 全量定义 | `offapi/com/sun/star/**` | IDL：text/frame/util/beans… |
| 文档加载接口 | `offapi/com/sun/star/text/XTextDocument.idl` | `getText()` 等主接口 |
| 搜索/替换 | `offapi/com/sun/star/util/XReplaceDescriptor.idl`、`XSearchable.idl` | UNO 替换通道 |
| DOCX 导入 tokenizer | `sw/source/writerfilter/ooxml/`（`model.xml` 定义 token 表） | Fast SAX → 事件流 |
| DOCX 导入域映射 | `sw/source/writerfilter/dmapper/`（`DomainMapper.cxx`、`StyleSheetTable.cxx`、`SdtHelper.cxx`） | 事件 → UNO 属性/样式/SDT |
| DOCX 导出 | `sw/source/filter/ww8/docxexport.cxx`、`docxattributeoutput.cxx` | FastSerializer 回写 |
| ODF 过滤器 | `xmloff/` + `sw/source/filter/xml/` | ODF 导入导出 |
| OOXML 共享件 | `oox/source/{core,drawingml,ppt,…}` | DrawingML/PPT/XLS |
| ZIP 包存储 | `package/source/xstor/xstorage.cxx` | XStorage 实现 |
| Writer 文档模型 | `sw/source/core/{doc,txtnode,attr,undo,fields}/` | SwDoc/SwTextNode/SfxPoolItem |
| 内容控件 | `sw/inc/formatcontentcontrol.hxx` | SDT 七种类型枚举 |
| 命令行/headless | `desktop/source/app/cmdlineargs.cxx`、`dispatchwatcher.cxx` | `--convert-to/--accept` |
| LibreOfficeKit | `libreofficekit/`（C API + README） | `lok_init/documentLoad/saveAs` |
| Rust UNO 绑定（实验） | `rust_uno/`（`doc/*.md`、`src/examples/load_writer.rs`） | 3 层架构与成熟度 |
| UNO 进程桥 | `binaryurp/`、`bridges/` | URP 协议 |

## 附录 B：术语表

| 术语 | 释义 |
|---|---|
| **MCP** | Model Context Protocol，Anthropic 发起的开放协议，基于 JSON-RPC 2.0 标准化 LLM 应用与外部工具的连接 |
| **rmcp** | MCP 官方 Rust SDK（tokio 异步实现） |
| **UNO** | Universal Network Objects，LibreOffice 的组件对象模型与跨语言/跨进程接口总线 |
| **URP** | UNO Remote Protocol，UNO 的二进制进程间协议 |
| **LOK** | LibreOfficeKit，绕过 UNO 的 C 嵌入式 API |
| **OOXML** | Office Open XML，docx/xlsx/pptx 底层格式（ZIP + XML 部件） |
| **Run（`w:r`）** | Word 中携带统一字符属性（`w:rPr`）的最小文本单元，样式保真的操作粒度 |
| **SDT** | Structured Document Tag，Word 原生内容控件（`w:sdt`），对应 LO `SwContentControl` |
| **Run 分裂** | 占位符文本被 Word 保存逻辑拆散到多个 Run 的现象，模板替换的主要障碍 |
| **保真 SLA** | 本方案的可验证保真承诺集（SLA-1..5 + 边界声明，§3.2） |
| **provenance** | 值来源审计标记：`user`（显式传值）/ `llm`（模型建议）/ `default`（默认值） |
| **置信分级** | 规则引擎对 LLM 建议的分级：`explicit` / `context_hit` / `assumed` / `uncertain`（不信任 LLM 自报） |
| **CAS** | Content-Addressed Storage，以内容 sha256 为键的存储（模板不变化则缓存命中） |
| **CFB/OLE2** | Compound File Binary，旧版 Office 二进制容器格式（.doc/.docm 底层），用于伪装检测 |
| **DDE** | Dynamic Data Exchange，Office 的动态数据交换机制，可被滥用于注入攻击 |
| **docPr id** | DrawingML 中 drawing 对象的全局唯一 ID，克隆时必须重新分配 |
| **黄金文件测试** | 以固定输入产出快照并比对的回归测试方法 |
| **dry_run** | 只产出 LLM 建议值与填充预览、不落盘的执行模式 |
| **快路径** | 预估 ≤ 3s 的操作同步直通返回，不经作业队列（阈值可配） |

## 附录 C：评审意见响应对照表

| 评审意见（摘要） | 采纳 | v2.0 落点 |
|---|---|---|
| 评审 1-①"零破坏"承诺过强：改解压后字节断言、digest 扩展为全量只读部件、明确签名/宏/包字节边界 | ✅ | §3.2（SLA-1..5 + 边界声明）、§5.6、§11.3（`readonly_parts_digest`）、§12.2（签名/宏拒绝） |
| 评审 1-② 模板引擎复杂度低估：v1 收敛范围、混合解析如实表述 | ✅ | §3.1（分级）、§5.2.3（拒绝清单）、§5.3.2（混合策略） |
| 评审 1-③ LLM 不能默认无人确认；Schema 需版本化与 union 类型 | ✅ | §6 全章、§6.6（Schema v2） |
| 评审 1-④ sidecar 可移植性降级为可选 | ✅ | §7.3 |
| 评审 1-⑤ MCP 工程化（版本 pin、鉴权、取消、幂等、审计脱敏、运维工具） | ✅ | §9.5、§10、§13.3（`lo_template validate` 覆盖"模板校验工具"诉求） |
| 评审 1-⑥ 测试缺"真实修复提示门禁"、fuzz、对抗样本、混沌 | ✅ | §14.2–14.4 |
| 评审 2-R1 LLM 过度依赖：值为主通道、provenance、上下文预算、不信任自报置信 | ✅ | §6.1–6.4 |
| 评审 2-R2 循环/条件块复杂度：显式边界语法、跨容器禁止、配对预检 | ✅ | §5.4 |
| 评审 2-R3 LO 运维盲区：僵尸/内存/锁/Windows/并发实测 | ✅ | §7.2（9 项硬化清单）、§7.6（基准计划） |
| 评审 2-R4 工具面过宽：收敛 + annotations | ✅（保留 per-op schema 防过度耦合） | §9.1–9.2 |
| 评审 2-R5 缺异步作业模型（生产阻断） | ✅ | §10 全章 |
| 评审 2-R6 保真声明过绝对：分页边界、EMU、CJK 继承 | ✅ | §3.2 边界、§5.3.4、§5.5 |
| 评审 2-缺失#1–#12（作业/CAS/Prompt 版本/租户/配额/恶意 docx/版本矩阵/OMML/基准/路线图/降级/图片许可） | ✅ | §10、§11.4、§6.5、§12.3、§12.2、§14.3、§5.2.3（OMML 拒绝）、§13.1、§16.1、§4.2、§5.5 |
| 评审 2 称"§15 正文缺失" | ⚠️ 部分采纳 | v1.0 实含甘特图与出口标准，但缺里程碑明细表（验收/依赖/人力）——v2.0 §16.1 补齐 |
| 评审 2 引用"rmcp Tier 1 / 67-67 conformance" | ⚠️ 实质采纳 | 该数据无法在本机核实；采纳版本锁定 + conformance 入 CI（§4.3、M2 出口标准） |
| 评审 2 建议 `docx-template` 独立 crate 优先发布 | ✅ | §3.4、§11.1、§16.3 |

---

*本文档为 `lomcp` 项目 v2.0 架构设计基线：基于 LibreOffice core 主干源码（提交 `b968188`）与 Rust/MCP 生态调研撰写，并整合两轮专家评审意见修订。保真承诺以 §3.2 SLA 为准；性能数字为设计目标，以 M3 基准报告实测值为最终依据。*
