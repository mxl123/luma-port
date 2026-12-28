<p align="center">
  <img src="docs/icon.png" width="76" alt="">
</p>

<h1 align="center">LumaPort · 映控</h1>

<p align="center">
  在电脑上查看和操作 iPhone，用 ESP32 模拟键鼠，也支持本机 AI 客户端。
</p>

<p align="center">
  <a href="README.en.md">English</a> ·
  <a href="https://github.com/mxl123/luma-port/actions/workflows/build.yml">自动构建</a> ·
  <a href="docs/build.md">构建与打包</a> ·
  <a href="docs/mcp.md">19 个 MCP 工具</a> ·
  <a href="docs/receiver.md">投屏排错</a> ·
  <a href="LICENSE">GPL-3.0-only</a>
</p>

**LumaPort** 支持 macOS 和 Windows。只想看屏幕时，用 iPhone 自带的「屏幕镜像」即可。接上 XIAO ESP32-S3 控制板后，你可以直接点击预览画面，也可以让多个 AI 客户端共用一个本机 MCP 服务。

**关闭窗口会保留正在进行的投屏。** 重新打开应用即可继续查看，并自动重连上次成功连接的控制板。要结束投屏，请点「停止接收」，或在 iPhone 上停止镜像。要取消控制板自动重连，请在「操控」中点「断开」。[后台接收和重启测试](docs/receiver.md#重启桌面时保留投屏) · [控制板自动重连](docs/board.md#自动重连)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/lumaport-dark.png">
    <img src="docs/lumaport.png" width="860" alt="LumaPort 等待 iPhone 投屏，右上角提供连接 ESP32 和设置入口">
  </picture>
</p>

Windows 和 macOS 共用一套界面。连接和设置入口放在窗口标题栏，点开后在侧栏操作。可查看 [Windows 操控界面](docs/lumaport-windows.png)和[配对、投屏与暂停动画](docs/lumaport-motion.mp4)。示例由 Windows 版在 Wine 下渲染，使用合成画面和测试数据。

## 打开应用

| 电脑 | 选择的 ZIP | 解压后打开 |
| --- | --- | --- |
| macOS 12 及以上 | `macOS-universal` 兼容两种芯片。也可按处理器选择 `Apple-Silicon-arm64` 或 `Intel-x86_64` | `LumaPort.app` |
| Windows 10 / 11 x64 | `Windows-x64` | `LumaPort.exe` |

先退出旧版，再完整解压。运行应用无需安装开发工具。测试包可能缺少发布者签名或 Apple 公证，请核对来源和校验值。升级到本版可继续使用已安装的 Tapveo v0.4.1 固件。请从[第一次连接](#第一次连接)开始，遇到卡顿可在「设置 → 连接诊断」查看每个环节的耗时。

## 工作原理

| 功能 | 数据路径 |
| --- | --- |
| 屏幕镜像 | 独立接收进程持有 AirPlay 连接并解码 H.264。桌面预览、指针识别和 MCP 截图共用收到的图像。 |
| 手机输入 | 电脑通过 USB 串口或 Wi-Fi 向 ESP32 发送操作，控制板通过蓝牙或 USB 模拟鼠标和键盘。 |
| AI 操作 | 客户端通过本机 Streamable HTTP 服务调用工具。`tap` 可以在一次请求中点击、等待指定区域变化并返回完整截图。 |
| 设备维护 | 在桌面查看固件版本、配置 2.4 GHz Wi-Fi 或通过 USB 刷写内置固件。 |

当前版本只接收画面，静音显示。横屏可预览，坐标操作需要竖屏。AirPlay 镜像仍是实验功能，部分 iPhone 需要使用兼容投屏。

## 第一次连接

1. **投屏。** 让电脑与 iPhone 接入同一个可信局域网。在 iPhone 控制中心打开「屏幕镜像」，选择 **LumaPort**。需要配对码时，在电脑窗口中间点「显示配对码」。
2. **连接控制板。** 使用带有 Tapveo v0.4.1 固件的 **Seeed Studio XIAO ESP32-S3**。用 USB 数据线接到电脑，在 iPhone 蓝牙设置里配对 `iphone-mcp-XXXX`。空白板请先按[固件安装说明](docs/board.md)操作。
3. **校准。** 在 iPhone 上开启「辅助触控」，把指针颜色设为红色。确认投屏和蓝牙连接的是同一部手机。保持竖屏，打开一个没有敏感操作的页面，点右上角「连接 ESP32」，选择串口，点「连接控制板」。首次识别尺寸后会尝试自动校准。若未成功，到「设置」中核对「设备尺寸与指针归零」里的坐标尺寸，点「校准指针」。
4. **试一次操作。** 在画面上单击、长按、拖动或滚动。按 Esc 可暂停。默认使用「视觉校正」。校准后，连续点击低风险大按钮可以试「快速估算」。偏移时在「设置」中展开「设备尺寸与指针归零」，点「指针归零」。详见[定位与校准](docs/control.md)。

在「操控」里调节滚动速度，双击滑块恢复 100%。打开「指针辅助」可对照手机坐标。点「键盘输入」展开按键，点「复制画面」把确认过的投屏原图发送到剪贴板。

**Windows 中文输入**需要本机的简体中文 OCR 语言包。确认竖屏投屏，在 iPhone 上点选输入框并切到简体中文全拼。在「操控 → 键盘输入」中输入「你好」，点「发送」，或通过 MCP 调用 [`type`](docs/mcp.md#中文输入)。程序按投屏中识别到的编号选词，再核对输入框中的汉字。单次以汉字开头，最多 128 个字符。中断后请先检查手机上已输入的内容和待选拼音。[键盘操作与限制](docs/control.md#中文输入)

> **输入配对码后仍然连接失败？** 在电脑端点「兼容投屏」，在手机上改选 **LumaPort Link**。该模式允许同一局域网内的设备免配对码投屏。请先核对预览，再点「确认本次投屏」。确认仅对本次手机连接有效，桌面重开可沿用，手机重连后需重新确认。确认前 MCP 无法截图或发送输入。[更多排错方法](docs/receiver.md)

## 连接 AI 客户端

点右上角「设置」，切换到「MCP」，复制完整地址或直接复制 JSON、Codex TOML 配置。在同一台电脑上使用支持 **Streamable HTTP** 的客户端。服务只监听 `127.0.0.1`，默认端口为 `17861`，以应用复制的完整地址为准。

```json
{
  "mcpServers": {
    "lumaport": {
      "url": "http://127.0.0.1:17861/mcp/<本机密钥>"
    }
  }
}
```

将示例中的整个 `url` 值替换为应用复制的地址。连接后可以先给客户端一条只读指令。

> 调用 screen_info 和 status 检查设备及坐标范围，再用 screenshot 描述当前画面。先不要点击或输入。

确认手机竖屏且页面没有敏感操作后，可在「设置 → 连接诊断」点「验证并修复指针」。也可让 MCP 客户端调用 `verify_pointer`，默认只移动指针并核对落点。传入 `recover=true` 可在需要时尝试一次校准并复验。先核对 `verified`，再决定是否点击。

已知结果会出现在哪里时，可以让 `tap` 等待那块区域发生变化。下面是 `tools/call` 的 `params` 示例，在测试用的 414 × 736 竖屏计算器上点数字 8，观察右上方的数字区。

```json
{
  "name": "tap",
  "arguments": {
    "x": 157.4,
    "y": 380.2,
    "observe": true,
    "observe_region": [264, 129, 125, 90]
  }
}
```

区域依次为左上角 x、y、宽、高，使用手机映射坐标。请根据当前截图换算位置。检测到变化后仍需核对返回的图片，超时时也应先查看画面，避免重复点击。[完整工具列表与坐标换算](docs/mcp.md)

## 0.2.0 的延迟与排查

- 从「设置」选择投屏画质。网络不稳时选「低延迟」，停止手机镜像后重新投屏。接收端会把建议长边降到 1080 像素，继续请求最高 60 fps。
- 从「设置 → 连接诊断」分别查看电脑与控制板、手机输入、屏幕镜像和指针状态，点「检查连接」可刷新控制板状态。下方列出最近的解码、预览和控制板应答耗时。长文本会显示已确认进度，暂停后请先核对手机内容。
- MCP 的点击默认使用视觉校正。可以用 `observe_region` 配合 `max_side` 减少等待和图片体积。MCP 的快速估算需要本机单独授权。
- [性能测试与测量边界](docs/performance.md) · [实机验收与发布清单](docs/production.md)

## 历史实测 · 0.1.1 从点击到收到新画面

Windows x64 上通过 USB 串口连接 ESP32，使用蓝牙 HID 操作真实 iPhone，在系统计算器里交替点击 8 和清除。计时从 MCP 客户端发出 `tap` 开始，到收到包含完整 JPEG 的响应结束。逐张比对数字区，确认返回的是预期结果。

| 定位方式 | 观察范围 | 正确画面 | 中位耗时 | P95 |
| --- | --- | ---: | ---: | ---: |
| 快速估算 | 数字区 | 20/20 | **318 ms** | 339 ms |
| 快速估算 | 全屏 | 12/12 | 472 ms | 725 ms |
| 视觉校正 | 数字区 | 6/6 | 1,040 ms | 1,796 ms |

这是 0.1.1 在一台设备上的连续操作结果，使用长连接，计时不含每组开始前的指针归零、客户端图片解码或模型推理。静止后的首次点击可能需要重新定位。[测试方法与分段耗时](docs/mcp.md) · [38 次原始记录](docs/latency-0.1.1.csv)

## 权限与隐私

- **完整 MCP 地址相当于操作凭据。** 获得地址的本机程序可以读取画面，并在连接控制板后发送输入。请勿公开真实配置、日志或含密钥的截图。AI 客户端可能把画面发送给所用模型。
- 「暂停操控」会拦截所有客户端的新输入，已经交给固件的动作可能执行完毕。暂停期间仍能截图。关闭窗口只结束本机 MCP 和设备控制，正在投屏的画面仍会在后台接收。处理隐私信息前请停止投屏。
- 主目录下的 `.config/lumaport/settings.json` 保存 MCP 密钥、配对码、控制板连接密钥和重连所需的设备标识，未额外加密。Wi-Fi 控制通道认证后的指令为明文。仅在可信网络上操作已获授权的设备。

## 从源码运行

准备 Rust 1.95+、Python 3.9+、CMake 和 C/C++ 工具链。Windows x64 可安装 Visual Studio 的「使用 C++ 的桌面开发」和 Windows SDK，macOS 12+ 使用 Xcode 命令行工具。macOS 上请将 `python` 替换为 `python3`。

```sh
git clone https://github.com/mxl123/luma-port.git
cd luma-port
python scripts/fetch_firmware.py
cargo build --release --locked
```

第三步从 [Tapveo v0.4.1](https://github.com/tapveo/core/releases/tag/v0.4.1) 下载固件并校验大小和 SHA-256，无需连接控制板。编译完成后运行 Windows 的 `target/release/lumaport.exe` 或 macOS 的 `./target/release/lumaport`。运行时无需 Python、Node.js 或单独的 MCP 进程。

## 参与项目

欢迎通过 [Issues](https://github.com/mxl123/luma-port/issues) 提交可复现的问题。请附系统和 iOS 版本、连接方式、定位模式及复现步骤，发送前去掉密钥和个人画面。贡献代码前请按[构建指南](docs/build.md)运行格式检查、Clippy 和测试。涉及延迟的改动请附测试条件，同时报告耗时和命中率。

LumaPort 自有代码采用 **[GPL-3.0-only](LICENSE)**。项目使用 [Tapveo Core](https://github.com/tapveo/core) 的控制库和固件、[shairplay](https://github.com/metaneutrons/shairplay-rust) 的投屏功能及 [OpenH264](https://github.com/cisco/openh264) 等组件。第三方组件保留各自的许可证，版本、修改记录及上游来源见[第三方说明](THIRD_PARTY.md)。
