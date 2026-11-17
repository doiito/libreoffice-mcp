# 交付记录

当前任务从只有原始方案的目录开始；不存在可依赖的前轮实现或测试。首次盘点属于新取得的证据，不重建未发现的后台作业。

所有制品验证绑定各自记录的源码修订；当前schema v10修订及双架构制品摘要见[当前离线索引](../testing/evidence/b8-current-sqlx-offline.json)与[完整后端矩阵](../testing/evidence/b3-database-full-matrix.json)。B6私有Provider、持久MCP/Agent建议闭环已进入当前应用；离线安装新增实际数据库版本的只读检查。完整生产发布预检逐条核对需求状态，Firecracker/LibreOffice、外部DOCX消费者、跨schema一致恢复等缺口仍保持门禁。历史小节中的测试计数和制品SHA只代表对应冻结修订。

| 批次 | 记录 | 顺序与状态 |
|---|---|---|
| B0 | [基础设计与追踪](b0-foundation.md) | 设计/自评审/开发/本地检查完成；真实模板及远端CI仍待验收 |
| B1 | [安全包与文本注入](b1-package-text.md) | 文本子集完成23测试及release验证；CDATA、fuzz、后续保真验证保留未完成 |
| B2 | [富值与SDT](b2-rich-values-sdt.md) | 设计/自评审/实现/51测试及组件release验证完成；生产系统与外部兼容门禁未完成 |
| B3 | [工作区与持久作业](b3-workspace-jobs.md) | 已接通local/S3存储、永久围栏/CAS源恢复、累计IO预算、MCP元数据与取消跟踪及EOF关闭；当前双架构应用包已验证；历史EOF因果、生产指标及完整发布待验 |
| B4 | [MCP与Agent工作流](b4-mcp-agent.md) | 真实stdio服务、原子段落/表格结构和内联格式/软控制、Agent/存储E2E通过；独立Inspector严格检查8个工具的schema、资源/Prompt和工具调用；完整协议/通知/审计及原范围待完成 |
| B5 | [LO并行执行](b5-lo-parallel.md) | 共享调度、持久sandbox文档通道及Rust mTLS客户端组件已验证；MCP持久绑定、LO客体及真实并行待验 |
| B6 | [LLM建议与确认](b6-llm-suggestions.md) | Provider/策略、持久预算、受跟踪Runner、私有审计/缓存、最终来源授权、管理员配置及真实持久MCP/Agent闭环已验证；能力进入当前离线应用快照，生产发布仍受全局门禁 |
| B7 | [原生文档、块、列表与图片](b7-native-document-content.md) | each/if、编号继承列表、PNG/JPEG图片与追加式关系/类型及真实MCP门禁已通过；双架构新包、x64断网安装与ARM本地/S3 QEMU验证通过，其他P1分项保留未完成 |
| B8 | [双架构离线安装](b8-offline-deployment.md) | 当前schema v10双架构静态包、mimalloc七轮、x64断网安装与实际数据库版本拒绝、运行中服务拒绝版本切换、ARM无网及受限RustFS/MinIO QEMU、三库完整矩阵通过；ARM真机由用户手工安装，跨schema恢复及完整Firecracker/LO闭包待验 |

后续批次依优化方案执行，必须先新增相应记录，不能补写设计冒充事前评审。所有最终验收以需求矩阵的直接证据为准。
