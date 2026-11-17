# 测试资产

当前资产全部是本项目合成样本，以 MIT OR Apache-2.0 许可随测试源码提供。

- `adversarial-cases.json` 索引33个成功/拒绝类别，输入和期望在 `crates/docx-template/tests/text_engine.rs` 中明确写出；每次测试动态生成ZIP。
- `crates/docx-template/tests/common/mod.rs` 生成最小OPC包，独立ZIP/XML读取器验证真实产物，不使用引擎自报摘要作为唯一oracle。
- `package_security.rs` 动态构造恶意包、重复/重叠条目、篡改CRC及其他安全样本。
- `unicode_property.rs` 每轮128个随机Unicode值和Run分裂组合。
- B2增加`rich_values.rs`与`sdt_controls.rs`，覆盖五类SDT、富值/精确数字/JSON攻击、CDATA和多段落；属性测试扩为三组各128次。完整合成OPC release集成包保留于`test-results/b2-release-integration`，其摘要见B2证据，仍不计为真实Office生产者模板。
- `crates/lomcp-cli/tests/e2e.rs` 启动实际二进制，验证分析、填充、覆盖拒绝、临时文件清理、dry_run和结构拒绝。

这些包用来检验算法/安全，不代表Word/WPS/LO生成的真实模板，也不是完整ISO OOXML Schema符合性证明。真实3–5份基准模板、生产者/消费者版本/来源/许可/sha及100页长文档尚待建立，跟踪于TEST-03/04、N-01和B10。
