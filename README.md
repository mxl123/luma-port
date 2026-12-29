<p align="center">
  <img src="docs/icon.png" width="76" alt="">
</p>

<h1 align="center">LumaPort · 映控</h1>

<p align="center">
  Mirror your iPhone on Windows or macOS. Control it with your mouse and keyboard or a local MCP client.
</p>

<p align="center">
  <a href="README.zh-CN.md">简体中文</a> ·
  <a href="https://github.com/mxl123/luma-port/releases/latest">Download</a> ·
  <a href="#connect-your-iphone">Quick start</a> ·
  <a href="https://github.com/mxl123/luma-port/actions/workflows/build.yml">Automated builds</a> ·
  <a href="#connect-an-ai-client">MCP setup</a> ·
  <a href="#click-latency">Click latency</a> ·
  <a href="#run-from-source">Build</a> ·
  <a href="LICENSE">MIT</a>
</p>

**LumaPort** is a Rust desktop app that receives AirPlay video from your iPhone. For screen viewing and MCP screenshots, all you need is the phone’s built-in Screen Mirroring. To click, drag, scroll or type, add a **Seeed Studio XIAO ESP32-S3** board. The phone can stay wireless.

**Restart the app without reconnecting your mirror.** A separate receiver keeps an active AirPlay session alive. Reopen the window to see the current frame and reconnect to the saved board. Closing the window stops MCP and input. To stop video too, choose **Stop Receiving (停止接收)** or end mirroring on the phone.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/lumaport-dark.png">
    <img src="docs/lumaport.png" width="860" alt="LumaPort waiting for iPhone mirroring with English selected in Settings">
  </picture>
</p>

Open **Settings → Language** (设置 → 语言) to switch between English and Simplified Chinese. The change takes effect immediately and is saved on this computer. **System** uses Simplified Chinese when the system language is Chinese and English otherwise. This setting leaves the iPhone keyboard unchanged.

The [Windows controls screenshot](docs/lumaport-windows.png) and [pairing, mirroring and pause demo](docs/lumaport-motion.mp4) use simulated devices. The detailed guides are in Chinese.

## Open the app

Download the ZIP for your computer from the [latest GitHub Release](https://github.com/mxl123/luma-port/releases/latest). Under **Assets**, choose the file that matches your system. The two **Source code** archives are for developers.

| Computer | ZIP filename ends in | Open after extraction |
| --- | --- | --- |
| Windows 10 or 11, x64 | `Windows-x64.zip` | `LumaPort.exe` |
| macOS 12 or later, Apple silicon | `macOS-Apple-Silicon-arm64.zip` | `LumaPort.app` |
| macOS 12 or later, Intel | `macOS-Intel-x86_64.zip` | `LumaPort.app` |

Check your ZIP against `SHA256SUMS.txt` on the same release page. The Windows build is unsigned and the macOS builds use ad hoc signatures without Apple notarization. Close the old window, extract the entire archive and open the app. No development tools are required. An existing board running Tapveo v0.4.1 needs no firmware update.

## How it works

| Feature | Data flow |
| --- | --- |
| Screen mirroring | The background receiver decodes H.264 video from AirPlay. The desktop preview, pointer tracker and MCP screenshot tool share the frames. |
| Phone input | The computer sends commands to the ESP32 over USB serial or Wi-Fi. The board acts as a Bluetooth or USB mouse and keyboard. |
| AI control | Clients call tools over a local Streamable HTTP connection. A single `tap` request can click, wait for a region to change and return a full screenshot. |
| Board maintenance | Check the firmware version, configure 2.4 GHz Wi-Fi or flash the bundled firmware over USB from the desktop app. |

Mirroring is video only. You can preview landscape video, but coordinate-based input requires portrait orientation. AirPlay mirroring is experimental. Some iPhones need compatibility mode.

## Connect your iPhone

1. **Mirror the screen.** Connect the computer and iPhone to the same trusted local network. In Control Center on the iPhone, open Screen Mirroring (屏幕镜像) and select **LumaPort**. If prompted for a PIN, click Show PIN (显示配对码) in the center of the desktop window.
2. **Add input if needed.** Connect the XIAO ESP32-S3 running Tapveo v0.4.1 to the computer with a USB data cable. Pair `iphone-mcp-XXXX` in the iPhone’s Bluetooth settings. For a blank board, follow the [firmware installation guide](docs/board.md) first.
3. **Calibrate on a safe screen.** Check that the mirrored phone is the one paired to the board. Enable AssistiveTouch (辅助触控), set the pointer color to red and keep the phone upright. Click Connect ESP32 (连接 ESP32), choose the serial port and click Connect Board (连接控制板). With input enabled and a confirmed portrait stream, LumaPort attempts calibration if this screen size has no saved profile. Keep the pointer clear of sensitive controls.
4. **Try the preview.** Click, press and hold, drag or scroll. Press **Esc** to pause input. Visual Correction (视觉校正) is the default. If the pointer drifts, choose Verify and Repair Pointer (验证并修复指针) in Controls (操控). It moves the pointer without clicking. [Pointer setup and calibration](docs/control.md)

In Controls (操控), double-click the scroll speed slider to reset it to 100%. Enable Pointer Guides (指针辅助) to see phone coordinates. Keyboard (键盘输入) reveals the key controls. Copy Frame (复制画面) sends the original frame of the approved session to the system clipboard.

> **Still unable to connect after entering the PIN?** Click Compatibility mode (兼容投屏) on the computer and select **LumaPort Link** on the iPhone. This allows devices on the same network to start mirroring without a PIN. Check the preview before clicking Confirm Session (确认本次投屏). MCP screenshots and input stay blocked until you approve each new phone session. Approval can survive desktop restarts while that same stream remains active. [Troubleshoot mirroring](docs/receiver.md)

### Restart or reconnect

- **Screen.** A desktop restart reuses the running receiver. To pick up receiver changes after an upgrade, stop receiving, reopen the app and mirror again. You can also stop the receiver with `--stop-receiver`. [Receiver lifecycle](docs/receiver.md#重启桌面时保留投屏)
- **Board.** After a successful manual connection, LumaPort checks the USB identity or authenticates with the saved Wi-Fi endpoint and key on startup and after link loss. Automatic reconnection never moves the pointer or replays input. Choose Disconnect (断开) or Stop reconnecting (停止自动重连) to forget the selection. [Board connections](docs/board.md#自动重连)
- **Read-only check.** Open Settings → Diagnostics (设置 → 连接诊断) or run `python scripts/check_live.py --require-stream --require-hid` from the project or extracted ZIP. This checks connectivity without moving the pointer.

## Type Simplified Chinese on Windows

Install the Simplified Chinese OCR language pack (`zh-Hans`) on Windows. Hold the iPhone upright and approve the mirroring session. Focus a text field on the iPhone and select Simplified Chinese Pinyin (full spelling). Switch Phone Keyboard (切换手机输入法) sends Ctrl+Space to cycle through the phone’s keyboards. Check the selected keyboard in the preview.

In Controls → Keyboard (操控 → 键盘输入), try `你好` and click Send (发送). MCP clients can call `type` with `{"text":"你好"}`. Start with a Chinese character and keep each request to one line of up to 128 characters. You can include digits, spaces and `，。！？：；、`. Switch to the English keyboard for separate ASCII requests of up to 1,024 characters.

LumaPort types Pinyin in groups of up to four Chinese characters. It uses local OCR to read the number of a unique matching candidate, presses that number key and checks the resulting characters in the field. Digits, spaces and punctuation receive only a board acknowledgment.

Rare characters, multiple pronunciations, line wrapping and obscured text can interrupt verification. If a match or the result cannot be verified, LumaPort stops without retrying. Check for pending Pinyin and text already entered before continuing. Avoid sending sensitive text or sharing screenshots of the field.

## Connect an AI client

Open Settings (设置), switch to the MCP tab and copy the full URL, JSON configuration or Codex TOML. The built-in Model Context Protocol server exposes [19 tools](docs/mcp.md) over **Streamable HTTP** on `127.0.0.1`, port `17861` by default. Multiple local clients share the same board, pointer and pause state. Only one input runs at a time.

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

> Call `screen_info` and `stream_status`, then use `screenshot` to describe the screen. If a board is connected, check `status` too. Don’t click or type yet.

On a safe portrait screen, open Settings → Diagnostics and choose Verify and Repair Pointer (验证并修复指针). MCP clients can call `verify_pointer` to move the pointer without clicking and check where it lands. Set `recover=true` to allow one calibration attempt and a second check if needed. Check `verified` before tapping.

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

## Click latency

**Visual Correction** checks the mirrored pointer before pressing. **Fast Estimate** uses calibration to skip the usual wait for the landing frame. It can miss, so use it only for large, low-risk targets. Stick with visual correction for small targets and sensitive actions.

- For mouse gestures, select Fast Estimate (快速估算) in Controls (操控).
- For MCP, verify the pointer first, then enable 允许本次投屏使用快速估算 in the MCP tab. Check `screen_info.fast_taps_allowed` and a frame age of at most 1.5 seconds in `stream_status`. Pass `"fast": true` on each eligible `tap`. The desktop selection does not grant MCP permission. Pause or reconnect to revoke it.

### Measurements on one iPhone with 0.2.0

Windows x64, USB serial to the board, Bluetooth HID to the phone at a 15 ms interval, calibrated 414 × 736 portrait mapping. Each row covers 12 short taps along the same line, including two repeated positions.

| Input | Visual Correction median | Fast Estimate median |
| --- | ---: | ---: |
| Desktop preview | 159.2 ms | 80.3 ms |
| Local MCP `tap` | 147.0 ms | 69.7 ms |

Desktop timing starts at a simulated mouse-down and includes a 30 ms hold and the wait for gesture completion. MCP timing covers the local request and response without a screenshot. Both exclude AI inference and the time for the resulting interface change to appear. One desktop tap took 688.3 ms. The first tap after an idle period can also take longer.

Use `observe=true` when the result matters. In a separate test, tapping Cancel near the screen edge and waiting for the updated image took 820.3 ms. Choose Fast (低延迟) under Settings → Video quality and reconnect mirroring to request a 1080-pixel long edge at up to 60 fps. [Test conditions and limits](docs/performance.md) · [Device checklist](docs/production.md) · [Historical 0.1.1 screenshot timings](docs/latency-0.1.1.csv)

## Access and privacy

- **Treat the full MCP URL as a credential.** Any local program with the URL can read the mirrored screen. Once the board is connected, it can also send input. Keep secrets out of shared configurations, logs and screenshots. AI clients may send images to their model providers.
- Pause Control (暂停操控) blocks new input from all clients and survives restarts. Commands already sent to the firmware may finish. Screenshots remain available while paused. Closing the window shuts down MCP and board control. Reopening restores the board connection without replaying input. Fast taps still require fresh approval.
- The app stores the MCP secret, pairing PIN and board connection key in `.config/lumaport/settings.json` under your home directory without additional encryption. Keep `receiver.json` private too. Wi-Fi commands travel in plaintext after authentication. Use trusted networks and control only devices you have permission to operate.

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

LumaPort’s own code is licensed under the **[MIT License](LICENSE)**. The app uses control libraries and firmware from [Tapveo Core](https://github.com/tapveo/core), mirroring from [shairplay](https://github.com/metaneutrons/shairplay-rust) and video decoding from [OpenH264](https://github.com/cisco/openh264). Third-party components retain their own licenses. See [third-party notices](THIRD_PARTY.md) for versions, modifications and upstream sources.
