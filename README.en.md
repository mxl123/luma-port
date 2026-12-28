<p align="center">
  <img src="docs/icon.png" width="76" alt="">
</p>

<h1 align="center">LumaPort · 映控</h1>

<p align="center">
  Mirror your iPhone to your computer. Let local AI clients see the screen, interact with it and check the results over MCP.
</p>

<p align="center">
  <a href="README.md">中文</a> ·
  <a href="https://github.com/mxl123/luma-port/actions/workflows/build.yml">Automated builds</a> ·
  <a href="docs/build.md">Build and package</a> ·
  <a href="docs/mcp.md">19 MCP tools</a> ·
  <a href="docs/receiver.md">Troubleshooting</a> ·
  <a href="LICENSE">GPL-3.0-only</a>
</p>

**LumaPort** is a Rust desktop app for Windows and macOS. To view your iPhone screen, use the phone’s built-in Screen Mirroring. Connect a XIAO ESP32-S3 board to click directly in the preview or let several AI clients share one local MCP server.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/lumaport-dark.png">
    <img src="docs/lumaport.png" width="860" alt="LumaPort waiting for iPhone mirroring with Connect ESP32 and Settings at the top right">
  </picture>
</p>

Windows and macOS share one interface. Open the controls and settings from the title bar. The [Windows controls](docs/lumaport-windows.png) and [pairing, mirroring and pause demo](docs/lumaport-motion.mp4) show the Windows build running under Wine with synthetic data. The app and detailed guides are in Chinese. The steps below include each on-screen label.

## Open the app

| Computer | ZIP suffix | Open after extraction |
| --- | --- | --- |
| macOS 12 or later | `macOS-universal` for either processor, or choose `Apple-Silicon-arm64` or `Intel-x86_64` | `LumaPort.app` |
| Windows 10 / 11 x64 | `Windows-x64` | `LumaPort.exe` |

Quit any previous version and extract the archive. The app runs without development tools. Test builds may lack a publisher signature or Apple notarization. Verify the source and checksum before opening. You can keep using Tapveo v0.4.1 on the board. [Connect your iPhone](#connect-your-iphone) to get started. To investigate lag, open Settings → Connection Diagnostics (设置 → 连接诊断).

## How it works

| Feature | Data flow |
| --- | --- |
| Screen mirroring | The iPhone streams H.264 video over AirPlay. The desktop preview, pointer tracker and MCP screenshot tool share the decoded frames. |
| Phone input | The computer sends commands to the ESP32 over USB serial or Wi-Fi. The board acts as a Bluetooth or USB mouse and keyboard. |
| AI control | Clients call tools over a local Streamable HTTP connection. A single `tap` request can click, wait for a region to change and return a full screenshot. |
| Board maintenance | Check the firmware version, configure 2.4 GHz Wi-Fi or flash the bundled firmware over USB from the desktop app. |

Mirroring is video only. You can preview landscape video, but coordinate-based input requires portrait orientation. AirPlay mirroring is experimental. Some iPhones need compatibility mode.

## Connect your iPhone

1. **Mirror the screen.** Connect the computer and iPhone to the same trusted local network. In Control Center on the iPhone, open Screen Mirroring (屏幕镜像) and select **LumaPort**. If prompted for a PIN, click Show PIN (显示配对码) in the center of the desktop window.
2. **Connect the board.** Use a **Seeed Studio XIAO ESP32-S3** running Tapveo v0.4.1. Connect it to the computer with a USB data cable, then pair `iphone-mcp-XXXX` in the iPhone’s Bluetooth settings. For a blank board, follow the [firmware installation guide](docs/board.md) first.
3. **Calibrate the pointer.** Enable AssistiveTouch (辅助触控) on the iPhone, set the pointer color to red and keep the phone upright. Check that the mirrored phone is the one paired over Bluetooth. On a harmless test screen, click Connect ESP32 (连接 ESP32) in the upper right, choose the serial port and click Connect Board (连接控制板). The first portrait session attempts calibration automatically. Check the portrait dimensions and use Calibrate Pointer (校准指针) to retry.
4. **Try the preview.** Click, press and hold, drag or scroll. Press Esc to pause input. Visual Correction (视觉校正) is the default. For repeated taps on low-risk, large buttons after calibration, try Fast Estimate (快速估算). If the pointer drifts, open Settings (设置) and expand 设备尺寸与指针归零 to reset the pointer (指针归零). See [pointer tracking and calibration](docs/control.md).

In Controls (操控), double-click the scroll speed slider to reset it to 100%. Enable Pointer Guides (指针辅助) to see phone coordinates. Keyboard (键盘输入) reveals the key controls. Copy Frame (复制画面) sends the original frame of the approved session to the system clipboard.

> **Still unable to connect after entering the PIN?** Click Compatibility Mode (兼容投屏) on the computer and select **LumaPort Link** on the iPhone. This allows devices on the same network to start mirroring without a PIN. Check the preview before clicking Confirm Session (确认本次投屏). MCP screenshots and input stay blocked until you approve each new phone session. Approval can survive desktop restarts while that same stream remains active. [Troubleshoot mirroring](docs/receiver.md)

**Closing the window keeps an active mirror running.** A separate receiver holds the AirPlay connection and decodes frames while the desktop is closed. Open the app again to resume. Click Stop Receiving (停止接收) or stop mirroring on the phone before handling private content. You can also run the desktop executable with `--stop-receiver`. The idle receiver exits when no desktop or active mirror remains.

After a successful connection the desktop remembers the board. It automatically reconnects on startup and after link loss, verifying the USB identity or using the saved Wi-Fi endpoint and token. Choose Disconnect (断开) or Stop reconnecting (停止自动重连) to cancel until the next manual connection. The phone must still be paired with the board for Bluetooth input.

## Type Simplified Chinese on Windows

Install the Simplified Chinese OCR language pack (`zh-Hans`) on Windows. Hold the iPhone upright and approve the mirroring session. Focus a text field on the iPhone and select Simplified Chinese Pinyin (full spelling). Switch Phone Keyboard (切换手机输入法) sends Ctrl+Space to cycle through the phone’s keyboards. Check the selected keyboard in the preview.

In Controls → Keyboard (操控 → 键盘输入), try `你好` and click Send (发送). MCP clients can call `type` with `{"text":"你好"}`. Start with a Chinese character and keep each request to one line of up to 128 characters. You can include digits, spaces and `，。！？：；、`. Switch to the English keyboard for separate ASCII requests of up to 1,024 characters.

LumaPort types Pinyin in groups of up to four Chinese characters. It uses local OCR to read the number of a unique matching candidate, presses that number key and checks the resulting characters in the field. Digits, spaces and punctuation receive only a board acknowledgment.

Rare characters, multiple pronunciations, line wrapping and obscured text can interrupt verification. If a match or the result cannot be verified, LumaPort stops without retrying. Check for pending Pinyin and text already entered before continuing. Avoid sending sensitive text or sharing screenshots of the field.

## Connect an AI client

Open Settings (设置), switch to the MCP tab and copy the full URL, JSON configuration or Codex TOML. Use a client that supports **Streamable HTTP** on the same computer. The server listens only on `127.0.0.1` and uses port `17861` by default.

```json
{
  "mcpServers": {
    "lumaport": {
      "url": "http://127.0.0.1:17861/mcp/<local-secret>"
    }
  }
}
```

Replace the entire `url` value with the address copied from the app. Start with a read-only prompt.

> Call `screen_info` and `status` to check the device and coordinate range. Then use `screenshot` to describe what’s on screen. Don’t click or type yet.

On a safe portrait screen, open Settings → Connection Diagnostics and choose Verify and Repair Pointer (验证并修复指针). MCP clients can call `verify_pointer` to move the pointer without clicking and check where it lands. Set `recover=true` to allow one calibration attempt and a second check if needed. Check `verified` before tapping.

When you know where the result will appear, ask `tap` to watch that region. These example `params` for `tools/call` tap **8** in Calculator and watch the upper-right part of the display on the test phone’s 414 × 736 portrait grid.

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

The region uses the phone’s mapped coordinates in the order `[left, top, width, height]`. Calculate the values from your own screenshot. Check the returned image to verify the result. If the request times out, inspect the screen before trying again to avoid a duplicate tap. [Tool reference and coordinate mapping](docs/mcp.md)

## Performance in 0.2.0

Use Low Latency (低延迟) in Settings (设置), then reconnect mirroring to request a 1080-pixel long edge at up to 60 fps. Settings → Connection Diagnostics (设置 → 连接诊断) reports decode, preview submission and board response times. The desktop estimate setting only applies to manual gestures. Enabling `tap(fast=true)` requires separate consent in the MCP tab for this session.

See [benchmarks and limits](docs/performance.md) and the [device acceptance checklist](docs/production.md). The measurements below belong to the previous release.

## Historical results with 0.1.1

On Windows x64, we connected the ESP32 over USB serial and used Bluetooth HID to alternate between **8** and **Clear** in Calculator on a real iPhone. We timed each request from the moment the MCP client sent `tap` until it received the complete response, including the JPEG. We checked the number display in every screenshot against the expected result.

| Pointer mode | Watched region | Correct screenshots | Median | P95 |
| --- | --- | ---: | ---: | ---: |
| Fast Estimate | Number display | 20/20 | **318 ms** | 339 ms |
| Fast Estimate | Full screen | 12/12 | 472 ms | 725 ms |
| Visual Correction | Number display | 6/6 | 1,040 ms | 1,796 ms |

These measurements cover consecutive taps on one device with LumaPort 0.1.1 over persistent connections. They exclude the pointer reset before each run, client-side image decoding and model inference. The first tap after an idle period may require the app to locate the pointer again. [Method and timing breakdown](docs/mcp.md) · [All 38 samples](docs/latency-0.1.1.csv)

## Access and privacy

- **Treat the full MCP URL as a credential.** Any local program with the URL can read the mirrored screen. Once the board is connected, it can also send input. Keep secrets out of shared configurations, logs and screenshots. AI clients may send images to their model providers.
- Pause Control (暂停操控) blocks new input from all clients and survives restarts. Commands already sent to the firmware may finish. Screenshots remain available while paused. Closing the window shuts down MCP and board control. Reopening restores the board connection without replaying input. Fast taps still require fresh approval.
- The app stores the MCP secret, pairing PIN and board connection key in `.config/lumaport/settings.json` under your home directory without additional encryption. Wi-Fi commands travel in plaintext after authentication. Use trusted networks and control only devices you have permission to operate.

## Run from source

Install Rust 1.95+, Python 3.9+, CMake and a C/C++ toolchain. On Windows x64, install Visual Studio’s **Desktop development with C++** workload and the Windows SDK. On macOS 12+, install the Xcode Command Line Tools and use `python3` in place of `python`.

```sh
git clone https://github.com/mxl123/luma-port.git
cd luma-port
python scripts/fetch_firmware.py
cargo build --release --locked
```

The firmware script downloads [Tapveo v0.4.1](https://github.com/tapveo/core/releases/tag/v0.4.1) and verifies the file size and SHA-256 checksum. You can leave the board disconnected during the build. Run `target/release/lumaport.exe` on Windows or `./target/release/lumaport` on macOS. The app runs without Python, Node.js or a separate MCP process.

## Contributing

Please report reproducible problems in [Issues](https://github.com/mxl123/luma-port/issues). Include your operating system and iOS versions, connection type, pointer mode and steps to reproduce. Remove credentials and personal screen content before posting. Before submitting code, run the formatting checks, Clippy and tests in the [build guide](docs/build.md). For latency changes, include your test conditions, timings and hit rate.

LumaPort’s own code is licensed under **[GPL-3.0-only](LICENSE)**. The app uses control libraries and firmware from [Tapveo Core](https://github.com/tapveo/core), mirroring from [shairplay](https://github.com/metaneutrons/shairplay-rust) and video decoding from [OpenH264](https://github.com/cisco/openh264). Third-party components retain their own licenses. See [third-party notices](THIRD_PARTY.md) for versions, modifications and upstream sources.
