# 第三方组件与源码

LumaPort 自有代码采用 [GNU GPL 第 3 版](LICENSE)（`GPL-3.0-only`）。下面列出随仓库提供的上游文件、构建时获取的组件及各自声明的许可证。完整的 Rust 依赖版本见 [Cargo.lock](Cargo.lock)，启用的功能见 [Cargo.toml](Cargo.toml)。

## Tapveo 控制库与固件

- **控制库**　[Tapveo Core 的 host 目录](https://github.com/tapveo/core/tree/90224201bc008f96984e33631d3ba2736b8ba1c5/host)是本仓库四个 Rust 控制库的来源。上游根目录使用 Apache-2.0，host 工作区的 Cargo 元数据写作 MIT。本仓库保留[上游根许可证](vendor/tapveo/LICENSE)，[来源与改动说明](vendor/tapveo/NOTICE.md)列出所用版本、版权声明和本地改动。
- **固件**　源码仓库不含 ESP32 镜像。[构建脚本](scripts/fetch_firmware.py)从 [Tapveo v0.4.1 发布页](https://github.com/tapveo/core/releases/tag/v0.4.1)获取 XIAO ESP32-S3 原版镜像并校验长度和 SHA-256。桌面程序在编译时嵌入该镜像。对应的[固件源码](https://github.com/tapveo/core/tree/v0.4.1/firmware)与[该标签的许可原文](firmware/LICENSE.tapveo-v0.4.1)按版本单独列出。该标签的许可文本与控制库采用的后续版本有差异。
- **固件构建组件**　上游 [platformio.ini](https://github.com/tapveo/core/blob/v0.4.1/firmware/platformio.ini)指定 Espressif32 平台、Arduino 框架和 NimBLE-Arduino，USB 接口使用 TinyUSB。桌面程序的 Cargo 清单不涵盖合并固件内部的完整组件及其许可。板型、校验值和刷写步骤见[控制板说明](docs/board.md)。

## 投屏和解码

LumaPort 使用随仓库本地修改并打包在 `vendor/shairplay` 中的 [shairplay 0.13.0](https://crates.io/crates/shairplay/0.13.0) 接收视频（补充了旧版屏幕镜像 `POST /pair-setup-pin` 配对码认证、设备型号上报及自适应显示分辨率配置，0.2.0 将可选的型号绑定到对应视频连接并保留原有回调）。上游声明为 `LGPL-3.0-or-later`，仓库附有 [LGPL 第 3 版原文](licenses/LGPL-3.0.txt)和 [GPL 第 3 版原文](LICENSE)。

为避免重编译桌面程序期间静止画面导致断流，本地还调整了[视频流读取超时](vendor/shairplay/src/raop/video_stream.rs)。收到首个完整视频数据包后，等待下一包首字节的上限为 10 分钟。首个视频数据包到达前的读取、未收完的包头及负载仍各有 30 秒超时。对端关闭连接或发生读取错误时立即结束。

上游在[视频组件来源说明](https://github.com/metaneutrons/shairplay-rust/blob/6a5aa82fb9dad8a5c5e4b5a1277e676c0283f8b2/docs/fairplay-provenance.md)中记录了早期版本与 GPL-3.0 项目 playfair 的关系，并说明重写后的实现仍存在来源方面的不确定性。此版本的 [Cargo 功能定义](https://github.com/metaneutrons/shairplay-rust/blob/6a5aa82fb9dad8a5c5e4b5a1277e676c0283f8b2/Cargo.toml)中，LumaPort 使用的 `video` 会启用 `fairplay`。即使关闭默认功能，保留 `video` 也会引入它。

Windows 和 macOS 分别优先使用系统的 Media Foundation 与 VideoToolbox。两个平台的备用解码器使用 [openh264-rs](https://github.com/ralfbiedert/openh264-rs) 和 [Cisco OpenH264](https://github.com/cisco/openh264)。`openh264` 与 `openh264-sys2` 0.9.10 均声明为 BSD-2-Clause，后者随源码附有 Cisco 的 `upstream/LICENSE`。

## 其他主要依赖

| 用途 | 上游组件 | 锁定版本声明的许可证 |
| --- | --- | --- |
| MCP 服务 | [rmcp 3.16.0](https://crates.io/crates/rmcp/3.16.0) | Apache-2.0 |
| 全拼输入 | [pinyin 0.11.0](https://crates.io/crates/pinyin/0.11.0)，使用随包提供的 [pinyin-data 0.15.0](https://github.com/mozillazg/pinyin-data) | MIT |
| Windows 本地文字识别接口 | [windows 0.62.2](https://crates.io/crates/windows/0.62.2) | MIT OR Apache-2.0 |
| 固件刷写 | [espflash 4.7.0](https://crates.io/crates/espflash/4.7.0) | MIT OR Apache-2.0 |
| 串口 | [serialport 4.10.1](https://crates.io/crates/serialport/4.10.1) | MPL-2.0 |
| 媒体依赖 | [Symphonia 0.6.1](https://crates.io/crates/symphonia/0.6.1) 及相关编解码库 | MPL-2.0 |
| Windows 图形后端 | [wgpu 27.0.1](https://crates.io/crates/wgpu/27.0.1) | MIT OR Apache-2.0 |
| 色彩转换 | [yuv 0.8.23](https://crates.io/crates/yuv/0.8.23) | BSD-3-Clause OR Apache-2.0 |
| 截图编码 | [turbojpeg 1.6.0](https://crates.io/crates/turbojpeg/1.6.0) 和 [turbojpeg-sys 1.2.0](https://crates.io/crates/turbojpeg-sys/1.2.0) | Rust 绑定为 Unlicense OR MIT，libjpeg-turbo 另附声明 |
| 界面字体 | [Noto Sans SC](https://github.com/google/fonts/tree/d50d12f162efc7bde4ce60f64b03949c56c9f317/ofl/notosanssc) 的 LumaPort UI 子集 | [OFL-1.1](licenses/OFL-NotoSansSC.txt) |
| 数字和状态 | [Azeret Mono](https://github.com/google/fonts/tree/d50d12f162efc7bde4ce60f64b03949c56c9f317/ofl/azeretmono) 的 LumaPort Mono 子集 | [OFL-1.1](licenses/OFL-AzeretMono.txt) |
| 备用字体 | [epaint_default_fonts 0.33.3](https://crates.io/crates/epaint_default_fonts/0.33.3) | (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0 |

This software is based in part on the work of the Independent JPEG Group.

libjpeg-turbo 的 LICENSE.md 与 README.ijg 随发行包的 THIRD_PARTY.txt 提供。LumaPort UI 和 LumaPort Mono 由 [subset_font.py](scripts/subset_font.py) 提取子集、固定字重并改名，来源提交为 `d50d12f162efc7bde4ce60f64b03949c56c9f317`。

## 从源码重新构建或替换投屏库

按[构建文档](docs/build.md)准备 Rust、Python 和目标平台工具链。在仓库根目录执行以下命令，macOS 上可将 `python` 换成 `python3`。

```sh
python scripts/fetch_firmware.py
cargo build --release --locked
```

已有原版镜像时，可将第一条命令换成 `python scripts/fetch_firmware.py --from-file <镜像路径>`。这一步只准备构建文件，不访问控制板。

源码中的 `vendor/shairplay` 是直接的路径依赖。可在副本中修改该目录重新编译，或者把它复制到同级目录 `shairplay-rust` 并在根目录 `Cargo.toml` 的 `[dependencies]` 中替换原有的 shairplay 行。使用[上游代码](https://github.com/metaneutrons/shairplay-rust/tree/6a5aa82fb9dad8a5c5e4b5a1277e676c0283f8b2)时，需保留或适配本地增加的显示配置与视频回调接口。

```toml
shairplay = { path = "../shairplay-rust", features = ["video"] }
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
