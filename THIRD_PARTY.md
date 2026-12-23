# 第三方组件与源码

LumaPort 自有代码采用 [GNU GPL 第 3 版](LICENSE)（`GPL-3.0-only`）。下面列出随仓库提供的上游文件、构建时获取的组件及各自声明的许可证。完整的 Rust 依赖版本见 [Cargo.lock](Cargo.lock)，启用的功能见 [Cargo.toml](Cargo.toml)。

## Tapveo 控制库与固件

- **控制库**　[Tapveo Core 的 host 目录](https://github.com/tapveo/core/tree/90224201bc008f96984e33631d3ba2736b8ba1c5/host)是本仓库四个 Rust 控制库的来源。上游根目录使用 Apache-2.0，host 工作区的 Cargo 元数据写作 MIT。本仓库保留[上游根许可证](vendor/tapveo/LICENSE)，[来源与改动说明](vendor/tapveo/NOTICE.md)列出所用版本、版权声明和本地改动。
- **固件**　源码仓库不含 ESP32 镜像。[构建脚本](scripts/fetch_firmware.py)从 [Tapveo v0.4.1 发布页](https://github.com/tapveo/core/releases/tag/v0.4.1)获取 XIAO ESP32-S3 原版镜像并校验长度和 SHA-256。桌面程序在编译时嵌入该镜像。对应的[固件源码](https://github.com/tapveo/core/tree/v0.4.1/firmware)与[该标签的许可原文](firmware/LICENSE.tapveo-v0.4.1)按版本单独列出。该标签的许可文本与控制库采用的后续版本有差异。
- **固件构建组件**　上游 [platformio.ini](https://github.com/tapveo/core/blob/v0.4.1/firmware/platformio.ini)指定 Espressif32 平台、Arduino 框架和 NimBLE-Arduino，USB 接口使用 TinyUSB。桌面程序的 Cargo 清单不涵盖合并固件内部的完整组件及其许可。板型、校验值和刷写步骤见[控制板说明](docs/board.md)。

## 投屏和解码

LumaPort 使用随仓库本地修改并打包在 `vendor/shairplay` 中的 [shairplay 0.13.0](https://crates.io/crates/shairplay/0.13.0) 接收视频（补充了旧版屏幕镜像 `POST /pair-setup-pin` 配对码认证、设备型号上报及自适应显示分辨率配置）。上游声明为 `LGPL-3.0-or-later`，仓库附有 [LGPL 第 3 版原文](licenses/LGPL-3.0.txt)和 [GPL 第 3 版原文](LICENSE)。

上游在[视频组件来源说明](https://github.com/metaneutrons/shairplay-rust/blob/6a5aa82fb9dad8a5c5e4b5a1277e676c0283f8b2/docs/fairplay-provenance.md)中记录了早期版本与 GPL-3.0 项目 playfair 的关系，并说明重写后的实现仍存在来源方面的不确定性。此版本的 [Cargo 功能定义](https://github.com/metaneutrons/shairplay-rust/blob/6a5aa82fb9dad8a5c5e4b5a1277e676c0283f8b2/Cargo.toml)中，LumaPort 使用的 `video` 会启用 `fairplay`。即使关闭默认功能，保留 `video` 也会引入它。

Windows 优先使用系统的 Media Foundation。Windows 备用解码器及 macOS 解码器使用 [openh264-rs](https://github.com/ralfbiedert/openh264-rs) 和 [Cisco OpenH264](https://github.com/cisco/openh264)。`openh264` 与 `openh264-sys2` 0.9.10 均声明为 BSD-2-Clause，后者随源码附有 Cisco 的 `upstream/LICENSE`。

## 其他主要依赖

| 用途 | 上游组件 | 锁定版本声明的许可证 |
| --- | --- | --- |
| MCP 服务 | [rmcp 3.16.0](https://crates.io/crates/rmcp/3.16.0) | Apache-2.0 |
| 固件刷写 | [espflash 4.7.0](https://crates.io/crates/espflash/4.7.0) | MIT OR Apache-2.0 |
| 串口 | [serialport 4.10.1](https://crates.io/crates/serialport/4.10.1) | MPL-2.0 |
| 媒体依赖 | [Symphonia 0.6.1](https://crates.io/crates/symphonia/0.6.1) 及相关编解码库 | MPL-2.0 |
| 界面默认字体 | [epaint_default_fonts 0.33.3](https://crates.io/crates/epaint_default_fonts/0.33.3) | (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0 |

## 从源码重新构建或替换投屏库

按[构建文档](docs/build.md)准备 Rust、Python 和目标平台工具链。在仓库根目录执行以下命令，macOS 上可将 `python` 换成 `python3`。

```sh
python scripts/fetch_firmware.py
cargo build --release --locked
```

已有原版镜像时，可将第一条命令换成 `python scripts/fetch_firmware.py --from-file <镜像路径>`。这一步只准备构建文件，不访问控制板。

如需修改 shairplay 后重新链接桌面程序，可将[该版本源代码](https://github.com/metaneutrons/shairplay-rust/tree/6a5aa82fb9dad8a5c5e4b5a1277e676c0283f8b2)放在仓库的同级目录 `shairplay-rust`，保留兼容的版本号和功能定义。在 LumaPort 根目录的 `Cargo.toml` 末尾加入以下内容。

```toml
[patch.crates-io]
shairplay = { path = "../shairplay-rust" }
```

在开发副本中更新锁文件，检查依赖树里的 shairplay 是否指向本地目录，再重新编译。

```sh
cargo update -p shairplay
cargo tree --locked -i shairplay
cargo build --release --locked
```

## 生成发布包的组件清单

[声明脚本](scripts/notices.py)根据目标平台离线读取 Cargo 缓存，汇总包版本、许可标识、来源、随包提供的声明文本以及 shairplay 的来源说明。未附独立许可文件的包会在清单中标注。下面以 Windows MSVC 为例。

```sh
cargo fetch --locked --target x86_64-pc-windows-msvc
python scripts/notices.py THIRD_PARTY.txt --target x86_64-pc-windows-msvc
```

打包时按[分平台命令](docs/build.md)将清单写入 `dist/THIRD_PARTY.txt`。macOS 通用包需同时指定两种处理器架构。Windows GNU 构建还可通过 `--mingw` 收录 MinGW 运行库声明。
