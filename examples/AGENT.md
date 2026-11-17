# Agent通过MCP调用lomcp

`agent_mcp.py`使用[官方Python MCP SDK](https://pypi.org/project/mcp/2.3.0/)，依赖和全部传递依赖hash锁定在`agent-requirements.txt`。需要Python3.11+。示例以确定性Agent编排调用真实工具，不需要模型密钥或付费LLM请求；统一操作指导在[Skill](../skills/lomcp/SKILL.md)。

`lomcp serve`现已接通真实stdio服务、持久作业与原生文档worker。Agent端到端门禁调用本示例入口并独立读取产物，覆盖批量/重启/幂等/分页/失败以及协议攻击；LibreOffice/Firecracker文档通道与完整生产验收仍待完成。[当前合约与边界](../docs/contracts/mcp-native-v1.md)说明已启用操作。

```bash
python3.11 -m venv .venv-agent
.venv-agent/bin/python -m pip install --require-hashes -r examples/agent-requirements.txt
.venv-agent/bin/python examples/agent_mcp.py \
  --server target/release/lomcp --config config/lomcp.toml \
  --template template.docx --records examples/agent-records.example.json
```

模板需在该服务的受控工作区注册/可访问。`agent-records.example.json`对应`create_demo.py`生成的合成模板标签；这个素材不计真实Office生产者模板验收。每条记录有唯一逻辑ID和显式values；金额可使用`{"type":"number","value":"9007199254740993.005"}`以保持精度，裸浮点值拒绝。

stdio使用`local`操作者工作区。服务创建目录后，把模板以0600权限放入配置根的`tenants/local/inbox`，并保持各层目录0700；不能传任意宿主路径。首次使用按文件名登记不可变CAS别名，修改模板应使用新的别名。分析可在`lomcp://templates/{sha256}/tags`分页读取，产物可通过`lomcp://outputs/{id}?offset=N&length=M`分块导出，拼接后验证完整sha256。

客户端复用一个stdio会话，发现分页工具Schema并读取脱敏配置；分析一次并绑定模板sha/引擎/政策修订，以有界窗口为多个值集提交独立幂等作业，轮询并保留各份结果。`--pdf`在完整Firecracker文档通道可用时增加转换阶段，窗口受LO workers配置限制；缺能力会明确失败。它不会在缺MCP/LO时直接调用本地引擎来伪造成功。

单份错误保留其他结果，连接/超时后的作业以稳定ID及幂等键恢复，取消传播到该作业。输出只包含逻辑记录ID、状态、作业和产物引用，不输出values或文档文本。MCP返回正文按256KiB预算处理，Schema禁止外部引用获取。

## LLM建议、确认与生成

管理员启用并配置Provider后，Agent只有在`lomcp://config`同时声明`capabilities.llm=true`且`lo_fill`实际包含`preview/generate`时才能使用建议流程。`agent_llm_suggestions.py`先显式`opt_in=true`提交精确标签白名单和受限hints，等待持久preview完成；它只自动采用`automatic_eligible=true`的建议，高风险、不确定或非自动值必须出现在已审核的`confirmed_values`中。generate绑定原preview job和同一模板，成功生成新DOCX，不覆盖共通模板。

```bash
.venv-agent/bin/python examples/agent_llm_suggestions.py \
  --server target/debug/lomcp --config config/lomcp.toml \
  --request examples/agent-llm-request.example.json \
  --inherit-env LOMCP_LLM_API_KEY
```

`--inherit-env`只接受当前进程中已存在的环境变量名，用于显式传给stdio子服务；不要把密钥值写入命令行、TOML、请求或输出。preview/generate分别由完整payload派生稳定幂等键，传输中断后复用原键；`SUGGESTION_CONFLICT`要求重新预览/审阅，不能降级成普通fill绕过来源授权。普通输出不包含hints或建议值。完整规则见[LLM建议合约](../docs/contracts/llm-suggestions.md)和[统一Skill参考](../skills/lomcp/references/llm-suggestions.md)。

客户端辅助验证：

```bash
.venv-agent/bin/python -m unittest discover -s examples/tests -p 'test_*.py'
cargo build --locked -p lomcp-cli
.venv-agent/bin/python scripts/agent_e2e.py
.venv-agent/bin/python scripts/document_operations_e2e.py
.venv-agent/bin/python scripts/word_samples_e2e.py
.venv-agent/bin/python scripts/document_lifecycle_e2e.py
.venv-agent/bin/python scripts/template_blocks_e2e.py
.venv-agent/bin/python scripts/image_injection_e2e.py
.venv-agent/bin/python scripts/template_lists_e2e.py
.venv-agent/bin/python scripts/llm_suggestions_e2e.py
python3 scripts/agent_delivery_gate.py
.venv-agent/bin/python scripts/agent_delivery_gate.py --release
```

最后一条是发布门禁：真实Firecracker/LO多文档/产物/取消和完整丰富内容等未实施门禁存在时必须失败。结构校验与14个辅助测试不计MCP E2E或真实LO并行通过。正向MCP门禁使用真实服务/SQLite/文档子进程，包含合成攻击样本、用户提供的7份真实DOCX及本机观察型LLM Provider；不能代替Word/WPS/LibreOffice实际打开、视觉、官方conformance或付费云模型质量。后续服务器合约变化必须同步示例、Skill及正式E2E，并按需求矩阵记录新证据。

书签和无书签文本编辑的可运行Agent调用见`scripts/word_samples_e2e.py`：复用DocumentAgent连接发现实际Schema，分别提交bookmarks/extract_text并分页，使用原始SHA和精确原文提交edit，再分块下载校验独立草稿。无业务书签使用零基段落/UTF-8字节范围，有业务书签依据text_editable与上下文选择part/name；不把`_GoBack`/`CURMOUSEPOS`当字段，不按TDST名称猜业务语义。调用结构及阶段限制见[DOCX操作合约](../docs/contracts/document-operations.md)，统一指导同步在Skill中。

文件生命周期示例见`scripts/document_lifecycle_e2e.py`：通过真实DocumentAgent完成create→open/info→独立edit草稿→带源SHA和目标revision的save→独立save_as→重启/TTL后再次打开下载，并验证3份共通模板填充及2份已保存来源填充不更改模板字节或版本。保存不接受模板别名/路径作为覆盖目标。存储可配置local/s3，Agent读取document_storage_backend和s3_storage；统一ID/版本/下载流程保持一致，STORAGE_UNCERTAIN不可换键重发。真实RustFS/MinIO验收入口为scripts/rustfs_storage_e2e.py --provider rustfs（或minio）--with-faults；完整发布仍受独立门禁约束。

S3恢复按原job的权威状态处理：运行中/未知状态复用原键，确认终态failed后才能在名称、输入SHA和目标revision前置条件不变时用新键发起有界的新执行。示例wait_job保留安全终态error_code和job_id。模板导入若尚无job_id，服务恢复后重发原请求即可；Agent不操作bucket、临时源或围栏。

显式循环与条件记录见`agent-block-records.example.json`；图片批量记录见`agent-image-records.example.json`，仍由同一`agent_mcp.py --records`入口提交。图片仅传标准base64、许可说明及所需EMU尺寸，先发现native_images及分析模板几何，不能传宿主路径/URL。完整操作约束见[图片合约](../docs/contracts/images.md)和统一Skill中的images参考。实际三文档并行、inline/anchor/页眉、独立像素校验、源保护及save_as入口为`scripts/image_injection_e2e.py`；脚本也由RustFS/MinIO健康流程复用。

列表批量记录见`agent-list-records.example.json`，同一Agent入口接受v2 list union。列表标签独占普通段落，编号继承模板；空列表拒绝，零项用if/each。实际并行、body/header/footer编号/字符样式及源版本保护见`scripts/template_lists_e2e.py`，规则见[列表合约](../docs/contracts/template-lists.md)和统一Skill。

内联编辑示例：`.venv-agent/bin/python examples/agent_document_edit.py --server <固定lomcp> --config <配置> --request <已审核请求.json> --save-as <独立名称.docx>`。请求样例agent-inline-edit.example.json中的输入SHA、范围和精确原文需从同一快照替换；format只影响replacement，软换行/tab不新增段落。示例要求稳定幂等键，重启后复用原任务，普通输出只含元数据。规则见[内联合约](../docs/contracts/inline-edit.md)，真实门禁为scripts/inline_edit_e2e.py。

`agent_document_edit.py`也可执行op=edit_blocks，普通目标要求native_document_block_edit；请求模板为agent-block-edit.example.json，须替换实际输入SHA、原文和原坐标。跨段业务书签请求参考agent-bookmark-block-edit.example.json，并额外要求native_document_structural_bookmark_edit；只允许replace非空块，服务保留书签标记并拒绝嵌套范围/字段/修订/控件/绘图/分节等复杂结构。继承样式/编号及冲突边界见统一Skill的结构编辑参考，完整原文不写入普通日志。

完整原生DOCX组合验收入口为`scripts/document_operations_e2e.py --require-rich-content`。它在独立工作区实际执行读取分页、创建/版本保存/另存、内联格式、段落/表格/页眉页脚、跨段书签、图片、五类文本状态控件、显式模板块和七份用户样本，并拒绝复用旧报告或其他二进制的报告；该门禁不声称真实LibreOffice或Word/WPS视觉验收。
# IO诊断示例

状态查询异常等待时，在已有会话确认`capabilities.io_diagnostics`后，可调用`lomcp_io_diagnostics.read_io_diagnostics(client)`读取一次`lomcp://diagnostics/io`。该函数只校验固定字段、计数和大小，不把观测当作作业状态或重试授权。

独立示例：`python examples/agent_io_diagnostics.py --server /absolute/path/lomcp --config /absolute/path/config.toml`。它为该配置启动自己的stdio服务，只提交资源读取；服务正常启动/后台恢复仍可能执行维护。已有stdio服务应由原连接读取，不为诊断再启动同一工作区的第二个实例。当前资源不是多租户HTTP运维接口。
