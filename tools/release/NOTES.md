RERA21 v0.0.3 简化了首次启动流程。选择「获取游戏文件」后，可按需下载《红色警戒 2》或《尤里的复仇》战役包。下载地址已预填，也可自行输入或粘贴 HTTPS 直链，随时恢复默认。尤里整合包包含红警 2 基础文件，只需下载一次，已有的红警 2 目录可以继续使用。新版导入时会保留尤里补丁，旧版已漏掉补丁的玩家需重新导入。此版还恢复了菜单转场和战役语音，改进了地图滚动与遭遇战选色，修复了矿车采矿和卸矿、车辆避让、桥梁与驻军、心灵控制、间谍、基洛夫投弹、恐怖机器人和空袭等问题。

| Platform / 系统 | Download / 下载 |
| --- | --- |
| Windows x64 | `windows-x64.zip` |
| macOS Apple Silicon | `macos-arm64.dmg` |
| macOS Intel | `macos-x64.dmg` |
| Linux x64 | `linux-x64.tar.gz` |
| Source / 源码 | `source.tar.gz` |

Game data is not bundled. Import your files or choose **Get game files** on first launch. Keep the suggested link, enter your own direct HTTPS ZIP link or restore the default before downloading. Extract the archive or copy both apps from the disk image before launch. Videos require FFmpeg. macOS apps are ad-hoc signed and have not been notarized by Apple. Linux requires X11 or XWayland, Vulkan drivers and ALSA.

客户端不含游戏素材，请先解压或从磁盘映像复制两个应用，首次启动时导入自备文件或选择「获取游戏文件」。影片需另装 FFmpeg。macOS 应用采用本地签名，未经 Apple 公证。Linux 需要 X11 或 XWayland、Vulkan 驱动和 ALSA。

## File verification / 文件校验

Use `SHA256SUMS` for integrity checks. `MD5SUMS` is provided for compatibility. `BUILDINFO.json` lists sizes, both digests, the source commit and the UTC time recorded for each archive on its build runner.

建议使用 SHA-256 校验，另提供 MD5 便于比对。下表的时间取自各构建机器生成的归档文件。源码校验值对应带版本号的独立源码包，GitHub 自动生成的源码链接不在表内。

| File / 文件 | Packaged (UTC) / 打包时间 | MD5 |
| --- | --- | --- |
