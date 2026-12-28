# 参与片屿元数据服务

欢迎修正文档、补充回归用例或改进实现。请遵守[行为准则](CODE_OF_CONDUCT.md)。安全问题请通过[私密报告](SECURITY.md)联系维护者。

## 本地验证

从最新的 `main` 开始，在仓库根目录使用稳定版 Rust。只提交有权公开的合成样例，请勿提交来源密钥、检索词、未公开片单和原始上游响应。

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
```

检查 [HTTP 路由](src/http.rs)和[共享查询库](providers/src)两条调用路径。修改来源映射时在 [HTTP 契约测试](tests/contract.py) 补充本地模拟响应，同时验证正常与缺失字段。不要为单个客户端写入片库状态。

完整检查见[验证说明](README.md#验证)与[工作流](.github/workflows/ci.yml)。新增行为请更新[场景清单](ci/scenarios.json)并运行 `bash ci/coverage.sh`。

## 提交改动

每个拉取请求聚焦一个改动，说明复现条件、验证命令、结果和未测范围。影响客户端或部署时请更新 [README](README.md) 和[版本记录](CHANGELOG.md)，写明兼容性、迁移与回退办法。
