<p align="center">
  <img src="docs/icon.png" width="76" alt="">
</p>

<h1 align="center">LumaPort · 映控</h1>

<p align="center">
  在电脑上查看和操作 iPhone，用 ESP32 模拟键鼠，也支持本机 AI 客户端。
</p>

<p align="center">
  <a href="README.md">English</a> ·
  <a href="https://github.com/mxl123/luma-port/releases/latest">下载</a> ·
  <a href="#第一次连接">快速开始</a> ·
  <a href="https://github.com/mxl123/luma-port/actions/workflows/build.yml">自动构建</a> ·
  <a href="#连接-ai-客户端">MCP 配置</a> ·
  <a href="#点击延迟">点击延迟</a> ·
  <a href="#从源码运行">构建</a> ·
  <a href="LICENSE">MIT</a>
</p>

**LumaPort** 支持 Windows 和 macOS。查看画面和用 MCP 截图只需 iPhone 自带的「屏幕镜像」。把 **Seeed Studio XIAO ESP32-S3** 控制板接到电脑，就能在预览里点击、拖动、滚动和输入文字，手机可以全程无线连接。

**关闭窗口会保留正在进行的投屏。** 重新打开应用即可继续查看，并自动重连上次成功连接的控制板。要结束投屏，请点「停止接收」，或在 iPhone 上停止镜像。要取消控制板自动重连，请在「操控」中点「断开」。[后台接收和重启测试](docs/receiver.md#重启桌面时保留投屏) · [控制板自动重连](docs/board.md#自动重连)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/lumaport-dark-zh-CN.png">
    <img src="docs/lumaport-zh-CN.png" width="860" alt="LumaPort 等待 iPhone 投屏，设置面板中已选中简体中文">
  </picture>
</p>

在右上角打开「**设置 → 语言**」（Settings → Language），可以切换简体中文和英文。切换立即生效，应用会记住选择。默认选项为「跟随系统」，中文系统显示简体中文，其他系统显示英文。界面语言不影响 iPhone 输入法。

[Windows 操控界面](docs/lumaport-windows-zh-CN.png)和[配对、投屏与暂停动画](docs/lumaport-motion.mp4)使用模拟设备和测试画面。

## 打开应用

打开 [GitHub 最新发布页](https://github.com/mxl123/luma-port/releases/latest)，在 **Assets** 下下载与电脑匹配的 ZIP。标有 **Source code** 的两个压缩包供开发者使用。

| 电脑 | ZIP 文件名后缀 | 解压后打开 |
| --- | --- | --- |
| Windows 10 / 11 x64 | `Windows-x64.zip` | `LumaPort.exe` |
| macOS 12 及以上，Apple 芯片 | `macOS-Apple-Silicon-arm64.zip` | `LumaPort.app` |
| macOS 12 及以上，Intel 处理器 | `macOS-Intel-x86_64.zip` | `LumaPort.app` |

请用同一发布页的 `SHA256SUMS.txt` 核对下载文件。Windows 版未签名，macOS 版使用临时签名，未经 Apple 公证。关闭旧版窗口，完整解压后即可打开应用，无需安装开发工具。控制板可继续使用 Tapveo v0.4.1 固件。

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
3. **校准。** 在 iPhone 上开启「辅助触控」，把指针颜色设为红色。确认投屏和蓝牙连接的是同一部手机。保持竖屏，打开一个没有敏感操作的页面，点右上角「连接 ESP32」，选择串口，点「连接控制板」。手动连接成功后，若当前尺寸没有校准记录，应用会在投屏已确认且允许操控时尝试自动校准。
4. **试一次操作。** 在画面上单击、长按、拖动或滚动。按 **Esc** 可暂停。默认使用「视觉校正」。如果落点偏移，点「操控 → 验证并修复指针」，程序会移动指针，必要时校准并复验，全程不会点击。详见[定位与校准](docs/control.md)。

在「操控」里调节滚动速度，双击滑块恢复 100%。打开「指针辅助」可对照手机坐标。点「键盘输入」展开按键，点「复制画面」把确认过的投屏原图发送到剪贴板。

> **输入配对码后仍然连接失败？** 在电脑端点「兼容投屏」，在手机上改选 **LumaPort Link**。该模式允许同一局域网内的设备免配对码投屏。请先核对预览，再点「确认本次投屏」。确认仅对本次手机连接有效，桌面重开可沿用，手机重连后需重新确认。确认前 MCP 无法截图或发送输入。[更多排错方法](docs/receiver.md)

### 重启与重连

- **投屏。** 重开窗口会复用正在运行的接收器。升级接收器时，先点「停止接收」或运行桌面程序的 `--stop-receiver` 命令，再打开新版并重新投屏。
- **控制板。** 手动连接成功后，程序会在启动和断线时核对 USB 设备身份，或用保存的 Wi-Fi 地址与密钥重新认证。自动重连不会移动指针或重放输入。点「断开」或「停止自动重连」可清除连接记忆。
- **只读检查。** 打开「设置 → 连接诊断」，或在项目目录或解压目录运行 `python scripts/check_live.py --require-stream --require-hid`，可以在不移动指针的情况下检查投屏和控制板连接。

## Windows 中文输入

在电脑安装简体中文 OCR 语言包。确认竖屏投屏，在 iPhone 上点选输入框并切到简体中文全拼。在「操控 → 键盘输入」中输入「你好」，点「发送」，或通过 MCP 调用 [`type`](docs/mcp.md#中文输入)。程序按投屏中识别到的编号选词，再核对输入框中的汉字。单次以汉字开头，最多 128 个字符。中断后请先检查手机上已输入的内容和待选拼音。[键盘操作与限制](docs/control.md#中文输入)

## 连接 AI 客户端

点右上角「设置」，切换到「MCP」，复制完整地址或直接复制 JSON、Codex TOML 配置。[19 个 MCP 工具](docs/mcp.md)通过 **Streamable HTTP** 提供服务，只监听 `127.0.0.1`，默认端口为 `17861`。多个本机客户端共用控制板、指针和暂停状态，同一时刻只能执行一个输入操作。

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

> 调用 `screen_info` 和 `stream_status` 检查尺寸和投屏状态，再用 `screenshot` 描述当前画面。如果连接了控制板，也请检查 `status`。先不要点击或输入。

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

## 点击延迟

**视觉校正**会在按下前核对镜像中的指针位置。**快速估算**使用校准值移动，通常可以省去等待落点画面的时间，但可能点偏。仅建议用于低风险的大按钮。小目标和敏感操作请保持视觉校正。

- **桌面鼠标。** 在「操控」中选择「快速估算」。该选项只影响预览手势。
- **MCP。** 先验证指针，再在「MCP」面板勾选「允许本次投屏使用快速估算」。核对 `screen_info.fast_taps_allowed` 和 `stream_status.age_ms`，画面需在 1.5 秒内。每次要使用估算的 `tap` 还需单独传入 `"fast": true`。暂停或重连会撤销授权。

### 0.2.0 真机实测

在一台 iPhone 上使用 414 × 736 竖屏坐标，Windows x64 电脑经 USB 串口连接控制板，蓝牙 HID 间隔 15 ms。每组连续横向短距点击 12 次，含两次原地重复。

| 入口 | 视觉校正中位数 | 快速估算中位数 |
| --- | ---: | ---: |
| 桌面预览 | 159.2 ms | 80.3 ms |
| 本机 MCP `tap` | 147.0 ms | 69.7 ms |

桌面从模拟鼠标按下计至收到手势完成通知，含约 30 ms 的按住时间。MCP 统计本机请求往返，不请求截图。两组都不含 AI 推理和点击后等待界面变化的时间。桌面有一次耗时 688.3 ms，长时间静止后的首次点击也可能较慢。

需要确认结果时请传 `observe=true`。另一次测试中，点击屏幕边缘的「取消」并等待回图共耗时 820.3 ms。网络不稳时可在「设置」选择「低延迟」并重新投屏，接收器会请求长边 1080 像素、最高 60 fps。[测试方法和限制](docs/performance.md) · [实机验收清单](docs/production.md) · [0.1.1 含回图的历史记录](docs/latency-0.1.1.csv)

## 权限与隐私

- **完整 MCP 地址相当于操作凭据。** 获得地址的本机程序可以读取画面，并在连接控制板后发送输入。请勿公开真实配置、日志或含密钥的截图。AI 客户端可能把画面发送给所用模型。
- 「暂停操控」会拦截所有客户端的新输入，已经交给固件的动作可能执行完毕。暂停期间仍能截图。关闭窗口只结束本机 MCP 和设备控制，正在投屏的画面仍会在后台接收。处理隐私信息前请停止投屏。
- 主目录下的 `.config/lumaport/settings.json` 保存 MCP 密钥、配对码、控制板连接密钥和重连所需的设备标识，未额外加密。同目录的 `receiver.json` 也请勿分享。Wi-Fi 控制通道认证后的指令为明文。仅在可信网络上操作已获授权的设备。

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

LumaPort 自有代码采用 **[MIT 许可证](LICENSE)**。项目使用 [Tapveo Core](https://github.com/tapveo/core) 的控制库和固件、[shairplay](https://github.com/metaneutrons/shairplay-rust) 的投屏功能及 [OpenH264](https://github.com/cisco/openh264) 等组件。第三方组件保留各自的许可证，版本、修改记录及上游来源见[第三方说明](THIRD_PARTY.md)。
