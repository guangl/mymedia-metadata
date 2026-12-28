# 第三方组件与来源

本项目原创代码采用 [Apache License 2.0](LICENSE)，署名见 [NOTICE](NOTICE)。[Cargo.lock](Cargo.lock) 记录 Rust 依赖的确切版本。在仓库根目录运行以下命令查看各包的许可声明和许可文件位置。

```sh
cargo metadata --locked --format-version 1 | jq -r '.packages[] | [.name, .version, .license, .license_file] | @tsv'
```

[查询库](providers/Cargo.toml)与独立服务使用同一个依赖锁。改编自 collect-metadata 的部分保留原[署名](NOTICE)。TMDB、TVmaze、Wikidata 和 Bangumi 提供的数据与海报各有其使用条件，接入方应按实际来源核对展示及署名要求。

依赖清单不包含全部系统组件。再分发前请按目标平台和实际构建产物核对许可证、署名及对应源码要求。
