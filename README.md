# 片屿元数据服务 · MyMedia Metadata

[![持续集成](https://github.com/guangl/mymedia-metadata/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/guangl/mymedia-metadata/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024-934729)](Cargo.toml)
[![Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-2767bc)](LICENSE)
[![正式版](https://img.shields.io/github/v/release/guangl/mymedia-metadata)](https://github.com/guangl/mymedia-metadata/releases/latest)

为电影、电视剧和番剧提供统一的搜索与详情接口。可以独立运行 HTTP 服务，集中管理来源密钥，也可以像[片屿](https://github.com/guangl/my-media)一样直接使用 [Rust 查询库](providers)。两种部署方式共用同一套来源实现，均无需数据库、FFmpeg 或媒体目录。

[快速开始](#在本机运行) · [接入订阅](#接入订阅服务) · [HTTP 接口](#http-接口) · [验证](#验证)

[完整手册](https://guangl.github.io/mymedia-metadata/) · [容器镜像](https://github.com/guangl/mymedia-metadata/pkgs/container/mymedia-metadata) · [离线下载](https://github.com/guangl/mymedia-metadata/releases/latest) · [发布与回退](https://guangl.github.io/mymedia-metadata/#release)

[版本记录](CHANGELOG.md) · [使用帮助](SUPPORT.md) · [参与贡献](CONTRIBUTING.md) · [安全政策](SECURITY.md) · [第三方声明](THIRD_PARTY.md)

> [!IMPORTANT]
> 同一实例的调用者共用来源凭据、缓存与并发额度。不同信任范围请使用不同实例，只向可信客户端开放业务接口。

## 服务边界

| 功能 | 执行位置 |
| --- | --- |
| TMDB、Bangumi、TVmaze、Wikidata 公开作品搜索、采集详情、关联来源查询、采集凭据验证 | 内置库或独立服务 |
| 自动匹配、订阅预览用的作品候选与主要详情请求 | 同上，保留原始编号及字段供片屿复核 |
| 片库语言策略、人物和角色、合集、部分季集与百科补充、海报下载、私有来源 | 片屿仍可直接访问相应来源 |
| 路径、订阅候选缓存、字段锁、任务和重试、翻译、写库、导出 | 片屿 |

服务不接收媒体目录、片库令牌、数据库连接或任意上游网址。订阅服务可通过环境变量接入。

## 在本机运行

在仓库根目录执行。使用随机令牌并妥善保存，片屿和独立服务需要同一份令牌。默认仅监听 127.0.0.1。跨主机时使用受保护的网络和 HTTPS 反向代理。

```sh
export MYMEDIA_METADATA_TOKEN="$(openssl rand -hex 32)"
cargo build --locked
MYMEDIA_BIND=127.0.0.1:8789 target/debug/mymedia-metadata
```

启动片屿前，在它的运行环境中设置相同的 `MYMEDIA_METADATA_TOKEN` 和 `MYMEDIA_METADATA_URL=http://127.0.0.1:8789`。只设置独立服务的地址，不要附加 `/v1`。修改后重启相应进程。

TMDB 需要 `MYMEDIA_TMDB_API_KEY`。Bangumi 可选用 `MYMEDIA_BANGUMI_TOKEN`。在两个进程中分别配置相同的来源凭据，尤其是自动入库仍须在片屿端启用对应来源。网页中保存在数据库的凭据不会发给独立服务。采集页面的来源验证会检查选中的查询后端。

### 使用容器

在已经导出令牌的终端执行。若本机进程仍在运行，请先停止它以释放端口。

```sh
docker build -t mymedia-metadata:local .
docker run --rm --read-only --cap-drop ALL -p 127.0.0.1:8789:8789 \
  -e MYMEDIA_METADATA_TOKEN -e MYMEDIA_TMDB_API_KEY -e MYMEDIA_BANGUMI_TOKEN \
  mymedia-metadata:local
```

在另一个终端执行 `curl -i http://127.0.0.1:8789/health`，成功时返回 204。带令牌的查询示例见 [HTTP 接口](#http-接口)。

## 接入订阅服务

在订阅进程中设置 `MYMEDIA_METADATA_URL` 和 `MYMEDIA_METADATA_TOKEN`。进程直接运行时可用 `http://127.0.0.1:8789`，同一容器网络内可用 `http://metadata:8789`。只填服务根地址。令牌与元数据服务一致，和片屿调用订阅服务的 `TOKEN` 分开。

电影默认查 Wikidata，电视剧默认查 TVmaze。要优先使用 TMDB，在元数据服务配置 `MYMEDIA_TMDB_API_KEY`，在订阅服务设置 `MYMEDIA_METADATA_TMDB=1`，即可移除订阅侧的 `TMDB_API_KEY`。为兼容现有配置，保留旧密钥也会选用 TMDB，密钥不会发送给元数据服务。已订阅的人物和作品仍按原来源编号查询。

电影和电视剧检索共用 `/v1/search`，返回原名、编号、年份和海报。公开人物、作品关系、季集、中文别名核对、Bangumi 检索与周历走 `/v1/subscriptions`。订阅规则、分季判断、私有来源、资源检索与交付留在订阅进程。配置了服务地址而请求失败时，不会绕过服务直连该公开来源。清空地址并重启可恢复独立直连模式。

## HTTP 接口

`GET /health` 返回 204，仅检查进程是否可用。业务请求均为 POST，使用 JSON 和 `Authorization: Bearer <令牌>`。请求体最多 4 KiB，同一实例最多同时处理 8 个请求，单次处理上限 60 秒。无效令牌返回 401，繁忙返回 429。命中来源限流、找不到结果等情况也可能出现在搜索的 notes 或详情的 sources 中。

```sh
curl -fsS http://127.0.0.1:8789/health
curl -fsS http://127.0.0.1:8789/v1/search \
  -H "Authorization: Bearer $MYMEDIA_METADATA_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"kind":"series","provider":"tvmaze","language":"zh-CN","query":"Dark"}'
curl -fsS http://127.0.0.1:8789/v1/details \
  -H "Authorization: Bearer $MYMEDIA_METADATA_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"kind":"series","provider":"tvmaze","language":"zh-CN","id":"17861"}'
```

| 接口 | 输入和结果 |
| --- | --- |
| `/v1/search` | kind 为 movie 或 series，query 为片名，language 为语言标签。可省略 provider 进行多来源查询。返回 candidates 和 notes |
| `/v1/details` | kind、provider、language 和来源编号 id 字符串。返回 record，含 work_id、fields、field_sources、sources 和 schema_version |
| `/v1/subscriptions` | 按 [Query](providers/src/subscriptions.rs) 指定 op 和参数。只允许预定义的读取操作，不接受 URL 或密钥 |
| `/v1/validate` | provider 为 tmdb 或 bangumi。验证成功返回 JSON null |
| `/v1/search/document`、`/v1/work/document` | 片屿自动匹配专用的[结构化请求](providers/src/document.rs)，保留来源响应中的原始证据，供片库校验版本和身份 |

来源名为 tmdb、bangumi、tvmaze 或 wikidata。TVmaze 只用于剧集。Wikidata 编号需保留 Q 前缀。接入其他程序时优先使用 search 和 details。

## 源码导览

| 位置 | 职责 |
| --- | --- |
| [进程入口](src/main.rs) 与 [HTTP 路由](src/http.rs) | 监听、鉴权、请求限制与关闭 |
| [共享查询库](providers/src/lib.rs) | 来源选择、搜索、详情与结果合并 |
| [订阅查询](providers/src/subscriptions.rs) | 作品关系、人物与季集等只读操作 |
| [契约测试](tests/contract.py) | 在本机模拟来源并验证服务响应 |

## 验证

使用 `cargo test --locked --workspace` 运行 Rust 单元测试。HTTP 回归使用调试版本地进程与模拟上游，不需要真实来源凭据。

安装 jq、Python 3、cargo-llvm-cov 0.8.7 和带 llvm-tools-preview 的 nightly-2026-12-20，在服务根目录运行 `bash ci/coverage.sh`。独立仓库和片屿 CI 都调用这个脚本。

[验收脚本](ci/check_coverage.py) 核对 `src/` 和 `providers/src/` 下的全部生产源码。LLVM JSON 的行、函数、分支、代码区域（`regions`）和实例（`instantiations`）原始覆盖率必须分别达到 100%。每项都要求原始汇总与逐文件计数之和一致、分母大于零、`covered == count`。百分比显示值不参与判定。

脚本还用 LCOV 的 DA 记录核对源码行，按 LLVM JSON 的文件和起止行列汇总分支的真假结果，并核对函数覆盖率。[登记场景](ci/scenarios.json) 必须全部有成功记录。任一项缺失或未命中都会使验收失败。原始报告保存在 `coverage/llvm.json` 和 `coverage/llvm.lcov`。

覆盖率构建用 `service-tests` 将实际服务入口和 HTTP 路由编入查询库的测试程序。同一份插桩代码分别在单元测试和 HTTP 子进程中运行，避免重复编译的查询库产生多份实例计数。常规构建不启用这个测试入口。脚本还单独构建稳定版 Rust 调试二进制，使用相同的本地模拟来源执行 [HTTP 契约测试](tests/contract.py)。两次契约测试都必须通过。

[文档站](docs/)由 [Pages 工作流](.github/workflows/pages.yml)验证并发布。修改后运行 `python3 tests/check_site.py` 和 `node --check docs/site.js`。
