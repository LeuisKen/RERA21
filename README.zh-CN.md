# rera21 · 开源 Rust 即时战略游戏引擎

[English](README.md) · **简体中文** · [MIT 许可证](LICENSE) · [提交 Issue](https://github.com/ra2web/rera21/issues/new) · [发起 PR](https://github.com/ra2web/rera21/compare)

**rera21 是 RA2WEB 用 Rust 开发的开源即时战略（RTS）游戏引擎，采用 MIT 许可证，面向原生客户端和浏览器。** 我们以《红色警戒2》（红警2，RA2）和《红色警戒2：尤里的复仇》（YR）为体验标杆。我们的目标是让你在超大地图上同时调动多支部队时，操作依然跟手、画面保持流畅，所有玩家看到的战局始终一致。

**现在能玩吗？** macOS 原生客户端已可试玩遭遇战。请使用自己拥有或获准使用的游戏资源。战役支持仍在开发，线上对战尚未开放。

## 可以用 rera21 做商业游戏吗？

**可以。自己的项目是否开源，由你决定。** 你可以用 rera21 开发开源游戏、发行闭源商业 RTS，也可以把它接入自己的对战平台。分发引擎副本或其中的重要部分时，保留[许可证](LICENSE)中的版权和许可声明即可。

我们选择宽松的 [MIT 许可证](https://opensource.org/license/mit)，让你保留发行方式的选择权。[GPLv3 第 6 条](https://opensource.org/license/gpl-3.0#section6)对分发受其许可的二进制程序规定了提供相应源码的义务。MIT 不附带这项要求。第三方代码和素材仍适用各自的许可。rera21 是独立项目，仓库不包含《红色警戒》原版游戏素材。

## 一局能有多少个 AI？地图能有多大？多少人能稳定联机？

下面是 rera21 的**三项设计目标**。单项上限和三项叠加时的表现都还需要实测。

| 场景 | 设计目标 | 如何验证 |
| --- | --- | --- |
| AI 遭遇战 | 单局最多 **160 个 AI 玩家** | 让大量 AI 同时决策，测量每个逻辑帧的耗时和指令响应延迟。 |
| 超大地图 | 最大 **1000 × 1000 格**，共 100 万格 | 在调动大规模编队、快速滚动地图时，记录内存占用、寻路耗时和画面卡顿。 |
| 多人联机 | **约 30 名真人玩家**稳定完成一局 | 用独立客户端打完整场，在延迟和丢包条件下检查卡顿、失步和结算差异。 |

### 现代 RTS 引擎如何兼顾流畅度和联机同步？

我们计划让同一个 Rust 模拟核心管理整场对局。渲染和音频只读取状态快照，寻路与 AI 可以并行计算，再由模拟核心按固定顺序应用结果。即使玩家的显示帧率、处理器核心数不同，同一组指令也应产生一致的结果。

验证时，我们会在原生端和 Wasm 端重放相同的指令，逐帧核对状态和事件。哪怕两边最后比分相同，只要中途出现过分歧，现有的[逐帧比较工具](crates/trace/src/lib.rs)就能从记录中找到第一处差异。

## 可以用 AI 参与开发吗？

**非常欢迎。我们鼓励用 AI 开发，也鼓励尽早提交 Pull Request（PR），包括还没做完的草稿。** 你可以用自己熟悉的 AI 编程助手排查问题、写一个能复现故障的测试、改进文档，或动手做一个新功能。

做到一半卡住了，就[发起草稿 PR](https://github.com/ra2web/rera21/compare)，告诉我们你试过什么、预期发生什么、实际卡在哪里。**测试没通过、接口对不上、合并有冲突，项目组会负责跟进解决。** 哪怕你只找到一个稳定复现问题的方法，也值得提出来。

## 每一份贡献都会署名

**无论有没有代码提交，我们都会为贡献者署名。** 帮忙宣传、做视频、写教程、提交 PR、报告问题、在 Issue 里提供有价值的参考资料、参与测试或翻译文档，都算贡献。

请在 PR 或 Issue 里留下你希望展示的名字或昵称。如果你在其他地方介绍了项目，可以[把链接或简短说明发给我们](https://github.com/ra2web/rera21/issues/new?title=贡献者署名)。我们会在项目致谢中写明你的名字和所做的贡献。希望匿名也可以告诉我们。

## 在 macOS 上运行原生客户端

安装 [rustup](https://rustup.rs/)，在仓库根目录执行以下命令。将最后一行的路径换成游戏资源所在的文件夹。仓库不包含商业游戏素材。

~~~sh
cargo fetch --locked
./tools/desktop.sh --help
./tools/desktop.sh --assets "/path/to/game" --profile yuri
~~~

可以将配置名换为 `ra2`，或添加 `--direct` 跳过大厅。首次启动会编译客户端。

### 怎样快速检查 Rust 代码？

第一条命令只扫描源码。第二条命令做类型和 lint 检查，可能生成依赖缓存。完整检查用 `./tools/check.sh`，需要 Node.js 22 或更新版本。

~~~sh
./tools/check-desktop.sh --source-only
cargo clippy --locked --offline --release --no-deps --all-targets -j1 -p rera21-sim -p rera21-match -p rera21-desktop -- -D warnings
~~~

### 第一阶段会交付什么？

第一阶段聚焦对局模拟、地图、资源加载、操作反馈与画面。静态 GLB 场景可在正交 RTS 和第一人称观察视角之间切换。

在有 GPU 的原生环境中运行以下命令，打开 `artifacts/world/index.html` 切换查看两张静态渲染结果。

```sh
cargo run --locked -p rera21-render-wgpu --features preview --example world
```

### 如何切换 RA2 和尤里的复仇？

[游戏注册表](crates/profiles/src/lib.rs)提供 `ra2` 和 `yuri` 两项配置，复用经典 RTS 模块。平台可先查询列表，再用 v2 的 profileId 按局选择。原有 v1 默认为 Yuri，返回格式不变。其他类型的游戏可以定义自己的启动选项和会话数据。独立启动接口可校验参数并运行合成探针，在线对局仍在开发。

```sh
cargo run --locked -p rera21-match -- --list-profiles
cargo run --locked -p rera21-match -- --launch examples/platform-ra2.json --check
cargo run --locked -p rera21-match -- --launch examples/platform-yuri.json --check
```

### 对战平台能跳过大厅直接启动吗？

**可以。** 独立构建目标 `rera21-match` 支持从文件或标准输入接收 [JSON 启动参数](examples/platform.json)。网页平台可以调用 [Wasm 适配器](web/rera21-match.mjs)。两种入口都无需加载内置大厅。

```sh
cargo run --locked -p rera21-match -- --launch examples/platform.json
```

示例会运行 1,024 帧合成测试，依次返回 `probe-started` 和 `probe-ended`。请求真实 `online` 对局时，目前会返回 `session_unavailable`，退出码为 3。

### 如何检查两次运行是否一致？

[`rera21-probe`](crates/probe/) 生成合成数据，检查脚本逐帧对比原生 Rust、Wasm 和独立 JavaScript 实现的输出。[`rera21-trace`](crates/trace/) 的 v1 格式每帧占 20 字节，依次记录逻辑帧号、状态指纹和事件指纹。比较同版本记录时，还要单独确认两次运行都达到了预期帧数或结束条件。
