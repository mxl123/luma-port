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
  <a href="docs/mcp.md">17 MCP tools</a> ·
  <a href="docs/receiver.md">Troubleshooting</a> ·
  <a href="LICENSE">GPL-3.0-only</a>
</p>

**LumaPort** is a Rust desktop app for Windows and macOS. To view your iPhone screen, use the phone’s built-in Screen Mirroring. Connect a XIAO ESP32-S3 board to click directly in the preview or let several AI clients share one local MCP server.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/lumaport-dark.png">
    <img src="docs/lumaport.png" width="860" alt="LumaPort waiting for an AirPlay stream on the left, with ESP32 connection settings, pointer modes and the MCP URL on the right">
  </picture>
</p>

The desktop interface and detailed guides are in Chinese. Key controls are shown below with their on-screen labels.

## How it works

| Feature | Data flow |
| --- | --- |
| Screen mirroring | The iPhone streams H.264 video over AirPlay. The desktop preview, pointer tracker and MCP screenshot tool share the decoded frames. |
| Phone input | The computer sends commands to the ESP32 over USB serial or Wi-Fi. The board acts as a Bluetooth or USB mouse and keyboard. |
| AI control | Clients call tools over a local Streamable HTTP connection. A single `tap` request can click, wait for a region to change and return a full screenshot. |
| Board maintenance | Check the firmware version, configure 2.4 GHz Wi-Fi or flash the bundled firmware over USB from the desktop app. |

Mirroring is video only. You can preview landscape video, but coordinate-based input requires portrait orientation. AirPlay mirroring is experimental. Some iPhones need compatibility mode.

## Run from source

Install Rust 1.95+, Python 3.9+ and a C++ toolchain. On Windows x64, install Visual Studio’s **Desktop development with C++** workload and the Windows SDK. On macOS 12+, install the Xcode Command Line Tools and use `python3` in place of `python`.

```sh
git clone https://github.com/mxl123/luma-port.git
cd luma-port
python scripts/fetch_firmware.py
cargo build --release --locked
```

The firmware script downloads [Tapveo v0.4.1](https://github.com/tapveo/core/releases/tag/v0.4.1) and verifies the file size and SHA-256 checksum. You can leave the board disconnected during the build. Run `target/release/lumaport.exe` on Windows or `./target/release/lumaport` on macOS. The app runs without Python, Node.js or a separate MCP process.

For a prebuilt app, choose `Apple-Silicon-arm64` for an M-series Mac, `Intel-x86_64` for an Intel Mac or `Windows-x64` for Windows. Unzip the download and open `LumaPort.app` or `LumaPort.exe`. Builds may lack a publisher signature or Apple notarization. The [build guide](docs/build.md) covers offline firmware setup, packaging and tests.

## Connect your iPhone

1. **Mirror the screen.** Connect the computer and iPhone to the same trusted local network. In Control Center on the iPhone, open Screen Mirroring (屏幕镜像) and select **LumaPort**. If prompted for a PIN, click Show PIN (显示配对码) in the lower-left corner of the desktop window.
2. **Connect the board.** Use a **Seeed Studio XIAO ESP32-S3** running Tapveo v0.4.1. Connect it to the computer with a USB data cable, then pair `iphone-mcp-XXXX` in the iPhone’s Bluetooth settings. For a blank board, follow the [firmware installation guide](docs/board.md) first.
3. **Calibrate the pointer.** Enable AssistiveTouch (辅助触控) on the iPhone, set the pointer color to red and keep the phone upright. In Mirroring Controls (投屏控制), select the serial port, check the portrait coordinate dimensions and click Connect ESP32 (连接 ESP32). Verify that the mirrored phone is the one paired over Bluetooth. Open a screen where stray clicks are harmless, then click Calibrate Pointer (标定指针).
4. **Try the preview.** Click, press and hold, or drag. Visual Correction (视觉校正) is the default. For repeated taps on large buttons, try Fast Estimate (快速估算). If the pointer drifts, click Reset Pointer (指针归零). See [pointer tracking and calibration](docs/control.md).

> **Still unable to connect after entering the PIN?** Click Compatibility Mode (兼容投屏) on the computer and select **LumaPort Link** on the iPhone. This allows devices on the same network to start mirroring without a PIN. Check the preview before clicking Confirm Session (确认本次投屏). MCP screenshots and input stay blocked until you approve each new session. Restarting the app restores PIN mode. [Troubleshoot mirroring](docs/receiver.md)

## Connect an AI client

Open MCP Access (MCP 接入) and copy the full URL, JSON configuration or Codex TOML. Use a client that supports **Streamable HTTP** on the same computer. The server listens only on `127.0.0.1` and uses port `17861` by default.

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

## Latency from tap to screenshot

On Windows x64, we connected the ESP32 over USB serial and used Bluetooth HID to alternate between **8** and **Clear** in Calculator on a real iPhone. We timed each request from the moment the MCP client sent `tap` until it received the complete response, including the JPEG. We checked the number display in every screenshot against the expected result.

| Pointer mode | Watched region | Correct screenshots | Median | P95 |
| --- | --- | ---: | ---: | ---: |
| Fast Estimate | Number display | 20/20 | **318 ms** | 339 ms |
| Fast Estimate | Full screen | 12/12 | 472 ms | 725 ms |
| Visual Correction | Number display | 6/6 | 1,040 ms | 1,796 ms |

These measurements cover consecutive taps on one device with LumaPort 0.1.1 over persistent connections. They exclude the pointer reset before each run, client-side image decoding and model inference. The first tap after an idle period may require the app to locate the pointer again. [Method and timing breakdown](docs/mcp.md) · [All 38 samples](docs/latency-0.1.1.csv)

## Access and privacy

- **Treat the full MCP URL as a credential.** Any local program with the URL can read the mirrored screen. Once the board is connected, it can also send input. Keep secrets out of shared configurations, logs and screenshots. AI clients may send images to their model providers.
- Pause Control (暂停操控) blocks new input from all clients. Commands already sent to the firmware may finish. Screenshots remain available while paused, so stop mirroring before handling sensitive information. Closing the window stops the local server.
- The app stores the MCP secret, pairing PIN and board connection key in `.config/lumaport/settings.json` under your home directory without additional encryption. Wi-Fi commands travel in plaintext after authentication. Use trusted networks and control only devices you have permission to operate.

## Contributing

Please report reproducible problems in [Issues](https://github.com/mxl123/luma-port/issues). Include your operating system and iOS versions, connection type, pointer mode and steps to reproduce. Remove credentials and personal screen content before posting. Before submitting code, run the formatting checks, Clippy and tests in the [build guide](docs/build.md). For latency changes, include your test conditions, timings and hit rate.

LumaPort’s own code is licensed under **[GPL-3.0-only](LICENSE)**. The app uses control libraries and firmware from [Tapveo Core](https://github.com/tapveo/core), mirroring from [shairplay](https://github.com/metaneutrons/shairplay-rust) and video decoding from [OpenH264](https://github.com/cisco/openh264). Third-party components retain their own licenses. See [third-party notices](THIRD_PARTY.md) for versions, modifications and upstream sources.
