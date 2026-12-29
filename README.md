# 片屿元数据服务 · MyMedia Metadata

[![持续集成](https://github.com/guangl/mymedia-metadata/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/guangl/mymedia-metadata/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024-934729)](Cargo.toml)
[![Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-2767bc)](LICENSE)
[![正式版](https://img.shields.io/github/v/release/guangl/mymedia-metadata)](https://github.com/guangl/mymedia-metadata/releases/latest)

为电影、电视剧和番剧提供统一的搜索与详情接口。可以独立运行 ConnectRPC 服务，集中管理来源密钥，也可以像[片屿](https://github.com/guangl/my-media)一样直接使用 [Rust 查询库](providers)。两种部署方式共用同一套来源实现，均无需数据库、FFmpeg 或媒体目录。

[快速开始](#在本机运行) · [接入订阅](#接入订阅服务) · [ConnectRPC 接口](#connectrpc-接口) · [验证](#验证)

[完整手册](https://guangl.github.io/mymedia-metadata/) · [容器镜像](https://github.com/guangl/mymedia-metadata/pkgs/container/mymedia-metadata) · [离线下载](https://github.com/guangl/mymedia-metadata/releases/latest) · [发布与回退](https://guangl.github.io/mymedia-metadata/#release)

[版本记录](CHANGELOG.md) · [使用帮助](SUPPORT.md) · [参与贡献](CONTRIBUTING.md) · [安全政策](SECURITY.md) · [第三方声明](THIRD_PARTY.md)

> [!IMPORTANT]
> 同一实例的调用者共用来源凭据与并发额度。不同信任范围请使用不同实例，只向可信客户端开放业务接口。

[刷新流程](providers/src/refresh/workflow.rs)统一决定来源顺序、跨源补全、字段锁、翻译与刷新周期。[目录识别](providers/src/folder)和[分集核对](providers/src/refresh/chapters.rs)使用调用方提供的数据。数据库和 Valkey 均由调用方管理。

## 从其他 Rust 项目采集完整资料

将本仓库作为独立目录引入，在调用项目里给 `metadata-providers` 设置指向 `providers/` 的路径依赖。使用 Tokio 运行[独立示例](providers/examples/lookup.rs)。以下命令可在本仓库根目录执行。

```sh
cargo run --locked -p metadata-providers --example lookup -- movie Moon 2009 zh-CN
python3 tests/portable.py
```

[Client::lookup](providers/src/refresh/client.rs) 接受 `Job::new("movie", "Moon", "zh-CN")`。可设置年份、季集、已有字段和锁定字段，或指定来源和编号。默认由模块按作品类型选择来源，核对关联编号并补齐可用字段。结果包含来源、编号与合并后的字段。无法唯一匹配时返回 `Ok(None)`，请求失败返回错误。来源缺失、未授权或证据不足时，部分字段可能为空。

直接访问使用本进程的来源凭据，也可设置独立服务端点。使用 `Client { retries: 2, ..Client::default() }` 设置每个 GET 遇到临时网络错误或可重试的 5xx 时最多追加的次数，默认 1 次，设为 0 时关闭重试。示例的年份和语言之后依次是可选的季、集、重试次数，电影可写成 `movie Moon 2009 zh-CN "" "" 2`。带 Retry-After 的响应交给调用方稍后调度。后台刷新使用任务的重试预算。模型消歧和补全需要配置端点并显式开启 `resolve_missing`。由调用方决定是否翻译并管理译文复用、本地片库、海报落盘和后台任务。

## 服务边界

| 功能 | 执行位置 |
| --- | --- |
| TMDB、Bangumi、TVmaze、Wikidata 公开作品搜索、采集详情、关联来源查询、采集凭据验证 | 内置库或独立服务 |
| 自动匹配、订阅预览用的作品候选与主要详情请求 | 同上，保留原始编号及字段供片屿复核 |
| 模型消歧与字段补全 | 仅独立元数据服务。按需配置 `MYMEDIA_DEEPSEEK_API_KEY`、`MYMEDIA_DEEPSEEK_MODEL`。采集消歧也可使用自定义的 `MYMEDIA_METADATA_AI_URL`、`MYMEDIA_METADATA_AI_MODEL` 和可选的 `MYMEDIA_METADATA_AI_API_KEY` |
| 人物和角色、合集、作品关系、季集列表与百科补充 | 查询库按业务请求访问来源、校验编号并整理结果 |
| 私密媒体的番号识别、标题与简介选择、封面比较 | 片屿进程内的查询库。只向相应来源查询已识别的番号，不把文件名或路径发到独立服务 |
| 片库语言策略、人物照片与封面保存、公开海报下载 | 片屿 |
| 路径、订阅候选缓存、字段锁、任务和重试、调用翻译服务、写库、导出 | 片屿 |

服务不接收媒体目录、片库令牌、数据库连接或任意上游网址。独立服务仅在单次请求内合并重复查询。片屿主服务负责数据库查询、缓存复用与保存，查询库和 AI 补全均不持有数据库读写接口。主服务通过环境变量为订阅配置元数据来源。

## 在本机运行

在仓库根目录执行。使用随机令牌并妥善保存，片屿和独立服务需要同一份令牌。默认仅监听 127.0.0.1。跨主机时使用受保护的网络和 HTTPS 反向代理。

```sh
export MYMEDIA_METADATA_TOKEN="$(openssl rand -hex 32)"
cargo build --locked
MYMEDIA_BIND=127.0.0.1:8789 target/debug/mymedia-metadata
```

启动片屿前，在它的运行环境中设置相同的 `MYMEDIA_METADATA_TOKEN` 和 `MYMEDIA_METADATA_URL=http://127.0.0.1:8789`。只填写服务根地址。留空时片屿使用进程内的查询库。修改后重启相应进程。

TMDB 需要 `MYMEDIA_TMDB_API_KEY`。Bangumi 可选用 `MYMEDIA_BANGUMI_TOKEN`。内置模式由主进程读取来源环境变量，远程模式由独立服务读取。两种模式均不读取数据库中的旧凭据。采集页面的来源验证会检查选中的查询后端。

### 使用容器

在已经导出令牌的终端执行。若本机进程仍在运行，请先停止它以释放端口。

```sh
docker build -t mymedia-metadata:local .
docker run --rm --read-only --cap-drop ALL -p 127.0.0.1:8789:8789 \
  -e MYMEDIA_METADATA_TOKEN -e MYMEDIA_TMDB_API_KEY -e MYMEDIA_BANGUMI_TOKEN \
  mymedia-metadata:local
```

在另一个终端执行 `curl -i http://127.0.0.1:8789/health`，成功时返回 204。带令牌的查询示例见 [ConnectRPC 接口](#connectrpc-接口)。

## 接入订阅服务

在主服务中设置 `MYMEDIA_METADATA_URL` 和 `MYMEDIA_METADATA_TOKEN`。进程直接运行时可用 `http://127.0.0.1:8789`，同一容器网络内可用 `http://metadata:8789`。只填服务根地址。令牌须与元数据服务一致。

电影默认查 Wikidata，电视剧默认查 TVmaze。要优先使用 TMDB，在元数据服务配置 `MYMEDIA_TMDB_API_KEY`，在主服务设置 `MYMEDIA_METADATA_TMDB=1`，即可移除主服务旧配置中的 `TMDB_API_KEY`。为兼容现有配置，保留旧密钥也会选用 TMDB，密钥不会发送给元数据服务。已订阅的人物和作品仍按原来源编号查询。

电影和电视剧检索共用 `Search`，返回原名、编号、年份和海报。公开人物、作品关系、季集、中文别名核对、Bangumi 检索与周历走 `Subscription`。订阅规则、分季判断、私有来源、资源检索与交付留在主服务。配置了服务地址而请求失败时，不会绕过服务直连该公开来源。清空地址并重启可恢复独立直连模式。

## ConnectRPC 接口

[Protobuf 定义](src/rpc.proto) 中的 `mymedia.metadata.v1.MetadataService` 提供一元 RPC。已知作品编号时直接调用一次 `Lookup`。需要人物、合集、关联作品或节目表时调用一次 `Resolve`。服务负责上游请求、字段映射和结果合并，调用者负责存储与错误处理。

| 方法 | 请求和响应 |
| --- | --- |
| `Artwork` | 传公开图片的 HTTPS 地址 `address`。封面使用 `cover: true`，其他导出图片省略该字段。服务检查来源、每次跳转和图片格式，返回最多 12 MiB 的 `image` 字节。私密来源的图片保留在本机获取。 |
| `Lookup` | 传 `provider`、`id`、`language` 和 `movie`。剧集可同时给出数字 `season`、`episode`，另可指定 `group` 和 `batch`。需要补全时，改传 `evidenceJson`、`missing` 和 `language`。解析响应中的 `fieldsJson` 获取结果。 |
| `Resolve` | 传 `provider`、`kind`（movie、tv、person 或 character）、`language`、`batch` 和 `actionJson`。后者是[业务操作](providers/src/source/remote.rs)序列化后的 JSON 字符串。跨来源消歧时，改传 `candidatesJson`、`kind`（movie 或 tv）。原有 `cacheScope` 字段仍可传入，服务不会跨请求保留候选或决策。响应中的 `resultJson` 包含此次操作的结果。 |
| `Search` | 按 `kind`（movie 或 series）、`query` 和 `language` 检索，可选 `provider`。解析 `resultJson` 获取 `candidates` 和 `notes`。设置 `selectMatch` 可同时匹配，可选 `year`。`selected` 从 0 开始，缺省时留待复核。手动模型推荐使用 `manual`，无需事先调用 `Validate`。 |
| `Details` | 按 `kind`、`provider`、`id` 和 `language` 获取带字段出处和来源状态的记录，见 `resultJson`。 |
| `Segments` | 提供公开剧集编号（`imdb`、`tmdb`、`tvdb` 至少一项）、`season`、`episode` 和秒数 `duration`，获得合并后的片头片尾区间及来源数。 |
| `Subscription` | `queryJson` 采用[订阅查询](providers/src/subscriptions.rs)格式，只允许预定义的读取操作。 |
| `Validate` | 验证 `provider` 为 tmdb 或 bangumi 的来源凭据。成功时返回空消息。单独传 `checkMatching: true` 可通过 `matchingConfigured` 查询匹配功能是否可用。 |
| `Document` | 根据 `provider`、`movie`、`language` 和 [`operationJson`](providers/src/document.rs) 读取指定来源资料，供身份复核。 |

独立服务要求 Bearer 令牌。片屿使用二进制 Protobuf。下面用 Connect 的 JSON 编码调试同一组方法。字段名按 Protobuf JSON 映射书写，`jq` 负责解析响应里的 JSON 字符串。

```sh
rpc() {
  curl --fail-with-body -sS "http://127.0.0.1:8789/mymedia.metadata.v1.MetadataService/$1" \
    -H "Authorization: Bearer $MYMEDIA_METADATA_TOKEN" \
    -H 'Connect-Protocol-Version: 1' -H 'Content-Type: application/json' --data "$2"
}

rpc Lookup '{"provider":"tvmaze","id":"17861","language":"zh-CN","movie":false}' \
  | jq '.fieldsJson | fromjson'

rpc Resolve '{"provider":"bangumi","kind":"tv","language":"zh-CN","batch":false,"actionJson":"{\"Auxiliary\":{\"Relations\":{\"id\":\"12\"}}}"}' \
  | jq '.resultJson | fromjson'
```

来源名为 tmdb、bangumi、tvmaze 或 wikidata。TVmaze 只用于剧集。编号使用字符串，Wikidata 保留 Q 前缀。请求体上限为 4 KiB，`Resolve` 可接收 64 KiB。并发上限为 8，单次处理最多 60 秒。令牌无效返回 401，过载返回 429。来源限流或找不到条目时请同时查看查询结果中的 `notes` 或 `sources`。

## 源码导览

| 位置 | 职责 |
| --- | --- |
| [进程入口](src/main.rs) 与 [RPC 服务](src/http.rs) | 监听、鉴权、请求限制与关闭 |
| [目录规则](core/src/catalog.rs)、[分集清单](core/src/inventory.rs)、[观看顺序](core/src/ordering.rs) 和 [采集命令](core/src/harvest.rs) | 依据调用方传入的记录或条件判断映射、资料质量、缺集和状态转换。见[规则测试](tests/core/) |
| [共享查询库](providers/src/lib.rs) | 来源选择、搜索、详情与结果合并 |
| [导出图片](providers/src/assets/) | 按来源选择封面、背景、剧照与人员照片，识别职务并去重。私密来源的图片只由进程内查询库下载。 |
| [逐字段补缺](providers/src/refresh/fallback.rs)、[公开补充来源](providers/src/source/supplement/) | 校验作品标识和分集日期，利用调用方提供的同剧记录、分集表、季演职员、Bangumi、Wikidata、TVmaze、[TheTVDB](https://thetvdb.com/) 和豆瓣公开资料补齐空白。见[共享规则测试](tests/unit/providers/refresh/fallback/)和[来源测试](tests/unit/providers/source/supplement/) |
| [单次详情查询](providers/src/source/detail/mod.rs) | 作品、季集与来源特有字段 |
| [自动采集](providers/src/selection.rs)和[来源合并](providers/src/matching.rs) | 优先核实已绑定的作品，再按固定顺序合并补充字段 |
| [手工采集](providers/src/harvest.rs)、[AI 匹配](providers/src/ai/)和[本地化](providers/src/localization/) | 查找候选、核对年份、匹配消歧与语言检查。仅独立元数据服务读取模型地址和密钥，内置查询库不启用模型客户端 |
| [候选消歧与字段补全](providers/src/resolution.rs) | `Search` 可返回选中序号，`Resolve` 在给定候选中匹配，`Lookup` 根据来源证据补全缺失字段。模型配置留在服务端 |
| [业务查询](providers/src/source/mod.rs) | 人物、关系、合集、节目表和百科补充 |
| [女优身份来源](providers/src/av/credits/identity.rs) | 仅匹配明确的女演员署名和无歧义的 R18.dev 编号，库内 ID 与历史别名由主服务维护。 |
| [艺名匹配](providers/src/av/credits/mod.rs)、[双语名录](providers/src/av/credits/directory.rs)和[暂译复核](providers/src/av/credits/review.rs) | 按角色匹配别名，保留原始署名。名录按艺人链接配对，缓存和片库配置由主服务管理。 |
| [发行方资料](providers/src/av/publishers/mod.rs) | 按 R18.dev 发行方、商品 ID 和原名选择 S1、MOODYZ、Idea Pocket、MADONNA、Attackers、PREMIUM 或 Aircontrol。校验 DVD 番号后补全可用字段，并保留来源。 |
| [演员头像](providers/src/av/r18.rs)、[发行方头像回退](providers/src/av/publishers/portrait.rs) | 先按 R18 演员编号选取 DMM 图片。缺图时通过已核验的作品页和唯一署名匹配发行方头像，主服务负责存储。 |
| [私密媒体](providers/src/av/) | 本地识别番号、采集与封面选择，由调用方存储封面 |
| [分集映射](providers/src/mapping/episode.rs) | 核对 TVDB 旁挂文件、TMDB 季集和 Bangumi 播出日期，合并分集资料 |
| [片头片尾](providers/src/segments/) | 查询 IntroDB 与 TheIntroDB，核对季集、合并时间范围并判断本地证据是否一致 |
| [订阅查询](providers/src/subscriptions.rs) | 作品关系、人物与季集等只读操作 |
| [单元测试](tests/unit/) | 服务入口与来源查询库 |
| [手动采集](tests/unit/providers/harvest/application.rs) 和 [刷新规则](tests/unit/providers/refresh/rules.rs) | 验证锁定字段、来源绑定、预览与翻译归属 |
| [本地模拟服务](tests/unit/providers/refresh/workflow/remote.rs)、[分集映射](tests/unit/providers/refresh/workflow/remote/episodes.rs) 和 [刷新流程](tests/unit/providers/refresh/workflow/remote/refresh.rs) | 使用回环地址模拟 ConnectRPC，验证独立客户端和宿主调用的匹配、降级与重试行为 |
| [契约测试](tests/contract.py) | 在本机模拟来源并验证服务响应 |

## 验证

使用 `cargo test --locked --workspace` 运行 Rust 单元测试。ConnectRPC 回归使用调试版本地进程与模拟上游，不需要真实来源凭据。

安装 jq、Python 3、cargo-llvm-cov 0.8.7 和带 llvm-tools-preview 的 nightly-2026-12-20，在服务根目录运行 `bash ci/coverage.sh`。独立仓库和片屿 CI 都调用这个脚本。

[验收脚本](ci/check_coverage.py) 核对 `src/` 和 `providers/src/` 下的全部生产源码。LLVM JSON 的行、函数、分支、代码区域（`regions`）和实例（`instantiations`）原始覆盖率必须分别达到 100%。每项都要求原始汇总与逐文件计数之和一致、分母大于零、`covered == count`。百分比显示值不参与判定。

脚本还用 LCOV 的 DA 记录核对源码行，按 LLVM JSON 的文件和起止行列汇总分支的真假结果，并核对函数覆盖率。[登记场景](ci/scenarios.json) 必须全部有成功记录。任一项缺失或未命中都会使验收失败。原始报告保存在 `coverage/llvm.json` 和 `coverage/llvm.lcov`。

覆盖率构建用 `service-tests` 将实际服务入口和 RPC 实现编入查询库的测试程序。同一份插桩代码分别在单元测试和服务子进程中运行，避免重复编译的查询库产生多份实例计数。常规构建不启用这个测试入口。脚本还单独构建稳定版 Rust 调试二进制，使用相同的本地模拟来源执行 [ConnectRPC 契约测试](tests/contract.py)。两次契约测试都必须通过。

[文档站](docs/)由 [Pages 工作流](.github/workflows/pages.yml)验证并发布。修改后运行 `python3 tests/check_site.py` 和 `node --check docs/site.js`。
