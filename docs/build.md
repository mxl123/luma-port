# 从 Rust 源码构建 LumaPort

需要 Rust 1.95 或更新版本、C/C++ 编译工具链、CMake 和 Python 3.9+。当前锁文件在 Rust 1.100.1 上验证。建议在 x86-64 上安装 NASM 以启用 OpenH264 的汇编优化。准备固件和打包只用 Python 标准库。运行应用无需 Python，构建桌面应用无需 ESP-IDF。

## GitHub 自动构建

推送到 `main` 会触发 [Build LumaPort](https://github.com/mxl123/luma-port/actions/workflows/build.yml)，也可以在该页面选择 **Run workflow** 手动构建。打开成功的运行，在 **Artifacts** 中按设备选择 ZIP。

手动构建默认只生成测试包，即使从标签启动也是如此。要发布需勾选 `publish_release`。目标标签已存在时，必须指向本次构建提交。要替换已有 Release 的附件，手动构建时还需勾选 `overwrite_assets`。推送新的 `v*` 标签仍会触发发布，但不会自动覆盖已有附件。

| 设备 | 文件名后缀 |
| --- | --- |
| Apple 芯片 Mac（M 系列） | `macOS-Apple-Silicon-arm64.zip` |
| Intel Mac | `macOS-Intel-x86_64.zip` |
| Windows x64 | `Windows-x64.zip` |

手动构建候选版时选择要验证的分支，取消勾选「Publish artifacts to a GitHub Release」。两个作业都用双客户端回放 600 帧合成视频。Windows 作业还解压自己的构建产物，启动程序，核对接收服务、19 个 MCP 工具和标题栏命中位置，最后正常关闭应用。测试关闭了局域网广播，实机发现和控制另按[验收步骤](production.md)检查。

Mac 上可在苹果菜单的「关于本机」中查看芯片或处理器。两个平台分别编译并运行本机测试，两个 macOS 应用包各自使用临时签名。发布到 GitHub Release 时，工作流检查三个 ZIP 的完整性，并附上 `SHA256SUMS.txt`。在三个文件所在目录，macOS 可运行 `shasum -a 256 -c SHA256SUMS.txt`。只下载一个文件时可单独计算其哈希，Windows 使用 `Get-FileHash -Algorithm SHA256 <文件名>`，macOS 使用 `shasum -a 256 <文件名>`。

新建正式版 Release 时，工作流会优先采用对应版本的说明文件，例如 `docs/releases/v0.2.0.md`。文件不存在或为空时由 GitHub 生成说明。更新现有附件不会改写发布说明。

## 首次构建前

在仓库根目录运行以下命令，macOS 上将 `python` 换成 `python3`。执行 Cargo 构建、Clippy 或测试前均需先准备固件。

```sh
python scripts/fetch_firmware.py
```

脚本从 [Tapveo v0.4.1](https://github.com/tapveo/core/releases/tag/v0.4.1) 获取 XIAO ESP32-S3 合并镜像，核对[文件长度与 SHA-256](board.md)，将结果保存到 `firmware/`。构建时把它嵌入程序，运行时可离线刷写。这一步不会访问或写入控制板。

如果已有上游原始文件，可离线运行 `python scripts/fetch_firmware.py --from-file <镜像路径>`。目标文件已存在时，脚本只做校验。校验不通过时请先核对来源，把错误文件移出 `firmware/` 后重试。

## 验证

在源码根目录运行以下命令。默认测试使用模拟控制板、合成画面和本机临时监听端口，不会修改实体设备。物理设备测试与性能测量见 [MCP 文档](mcp.md)。

```sh
python -m unittest discover -s scripts
cargo fmt --check
cargo clippy --release --locked --all-targets -- -D warnings
cargo test --locked --release
cargo test --manifest-path vendor/tapveo/Cargo.toml --workspace
```

自动构建还会用 Node.js 运行 `node --test scripts/test_measure.mjs`，检查[离线测量页](measure.html)的慢动作换算、帧序、分位数和 CSV 导出。直接在浏览器打开测量页无需 Node.js。

截图编码的 libjpeg-turbo 随 `turbojpeg-sys` 一起由 CMake 编译。正常构建使用仓库内的 Noto Sans SC 与 Azeret Mono 字体子集。界面新增汉字后，按 [subset_font.py](../scripts/subset_font.py) 的说明，使用脚本所列版本的字体和 fontTools 重新生成四个 TTF，核对源文件校验值并提交更新。无需在用户机器上安装这两项构建工具。

[性能测试](performance.md)列出模拟 ESP、持续解码、并发截图和可选的窗口回放方法。发行包内的 `scripts/check_live.py` 只读检查本机 MCP，使用 `--seconds 30 --require-stream` 可检查持续投屏。

### 窗口与动效验证

两端共享 egui 的内容、主题和交互，窗口按钮与操作由平台适配。macOS 将内容延伸到系统标题栏并保留原生窗口按钮。Windows 使用合并标题栏，在系统消息中处理拖动、调整尺寸和最大化按钮命中。分别检查窗口拖动、双击、最大化与还原、边缘缩放、系统快捷键，以及 Windows 11 贴靠布局。最小窗口为 720 × 390 个逻辑点。

应用启动时读取系统的动态效果偏好。也可以设置环境变量 `LUMAPORT_REDUCE_MOTION=1` 后启动，直接查看终态。正常模式中侧栏展开约 320 毫秒，镜像入场约 500 毫秒。指针移近预览时立即结束入场动画，操作不等待动画播放。配对码来自本机设置，逐位过渡不改变有效期。

### 维护图标与配对图

常规编译直接读取 `assets/brand` 里已提交的 PNG、ICO 和 ICNS。编辑 `mark.svg` 或 `handset.svg` 后，在独立的临时工具目录安装 `@resvg/resvg-js@2.6.2`，把 `NODE_PATH` 指向该目录的 `node_modules`，回到源码根目录运行 `node scripts/render_brand.cjs`。复核生成的 PNG、Windows 任务栏小图标和 Mac 高分屏图标，一起提交资源。这个过程只用于维护原画，应用不依赖 Node.js。

## Windows x64

安装 Visual Studio 的 C++ 桌面开发工具和 Windows SDK，使用 Rust MSVC 工具链。也可使用 `stable-x86_64-pc-windows-gnu` 与 MSYS2 MINGW64，确保同一前缀下的 `g++`、`ar`、`windres` 在 PATH。GNU 构建脚本优先使用静态的 C++ 和 winpthread 库。Windows 构建会编译 `src/receiver/mf.cpp`，需要包含 Media Foundation 头文件和导入库的工具链。0.1.1 的真机测试使用 GNU 工具链和 Media Foundation，编译前设置了 `OPENH264_NO_ASM=1`，仅影响备用解码器。

```powershell
$target = 'x86_64-pc-windows-msvc'
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release --locked --target $target
New-Item -ItemType Directory -Force dist | Out-Null
python scripts/notices.py dist/THIRD_PARTY.txt --target $target
python scripts/package.py windows --target (Join-Path target $target)
$bundle = Get-ChildItem -Path dist -Filter 'LumaPort-*-Windows-x64.zip' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
$unpacked = Join-Path ([System.IO.Path]::GetTempPath()) ([System.Guid]::NewGuid().ToString())
Expand-Archive -LiteralPath $bundle.FullName -DestinationPath $unpacked
pwsh -File scripts/smoke.ps1 -Exe (Join-Path $unpacked LumaPort.exe) -CheckWindow -CheckRestart
```

MSVC 分发包静态链接编译器运行库。以上命令在独立 PowerShell 会话执行，显式指定目标以隔离宿主构建工具。若设置了自定义 Cargo 输出路径，请将 `Join-Path target` 中的 `target` 换为该路径。使用 GNU 时，令 `$target` 为 `x86_64-pc-windows-gnu`，跳过 MSVC 环境变量，在清单命令末尾加上 `--mingw <MINGW64安装目录>`。

打包脚本读取 PE 文件的直接导入表，若需要单独安装的 VC 或 MinGW 运行库会拒绝打包。还需在没有开发环境的 Windows 上验证动态加载的媒体与图形组件。

冒烟测试会启动打包后的程序，确认桌面进程提供 MCP、独立接收进程监听 AirPlay 和本机通信端口，列出工具并关闭窗口，最后检查空闲接收进程自动退出。加上 `-CheckRestart` 会在空闲退出前重新打开窗口，检查新桌面能接回同一个接收进程并恢复 MCP。若已有 LumaPort 桌面或接收进程运行，或 TCP 47100 已被占用，脚本会在启动前停止。测试期间请勿发起投屏。启动测试会使用当前用户的配置。建议使用独立测试账户，结束后可移除这次解压的临时目录。真机已在投屏时按[重启桌面时保留投屏](receiver.md#重启桌面时保留投屏)复测。

当配置里有需自动重连的控制板时，冒烟测试会拒绝启动，避免占用真实串口。测试脚本会为被测进程设置 `CI`，限制投屏监听到本机回环地址并关闭 mDNS 与 PTP。Windows 无需为临时测试程序添加局域网放行规则。

迁移旧版已选中的 USB 板时，可用 `.\LumaPort.exe --connect-usb COM10` 指定首次连接的实际端口。仅在还没有记住设备时生效，成功后直接启动即可。不要把这个参数固定在快捷方式中，否则主动断开后下次启动仍会请求该端口。

## macOS 分架构打包

在装有 Xcode 命令行工具和 Rust 的 Mac 上运行。程序仅依赖系统框架。脚本生成带高分屏图标和本地网络用途说明的应用包，使用本机临时签名，再写入带执行权限的 ZIP。

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
export MACOSX_DEPLOYMENT_TARGET=12.0
cargo build --release --locked --target aarch64-apple-darwin --target x86_64-apple-darwin
mkdir -p dist
for arch in aarch64 x86_64; do
  python3 scripts/notices.py dist/THIRD_PARTY.txt --target "$arch-apple-darwin"
  python3 scripts/package.py macos --arch "$arch"
done
```

两个 ZIP 位于 `dist/`，各自包含对应架构的程序和依赖声明。打包脚本的 `--target` 可指定 Cargo 输出根目录，`--rcodesign` 可指定第三方签名工具。

如需在本地生成通用包，在两个架构编译完成后运行以下命令。

```sh
python3 scripts/notices.py dist/THIRD_PARTY.txt --target aarch64-apple-darwin --target x86_64-apple-darwin
python3 scripts/package.py macos
```

打包前请确认可执行文件来自目标 release 构建。脚本会检查 Mac 可执行文件的架构，Windows 的 x64 和图形子系统标记，并拦截含布局或回放测试入口的程序。生成的 ZIP 附带只读诊断脚本、文档和许可文件。重新构建、生成字体和跑基准测试仍需使用完整源码。

## 本机验收

使用包内或自行构建的程序。确认投屏名称、画面方向和配对提示，检查镜像断开后截图返回错误。用一个无敏感内容的测试页面，对同一位置依次运行 `move_to`、`screenshot`、`tap`。在一个客户端暂停后，另一客户端的输入应被拒绝。刷写和配网需要真实硬件，分别参考[操作说明](board.md)。

桌面应用的依赖由 `Cargo.lock` 固定。[第三方声明脚本](../scripts/notices.py)离线读取 Cargo 缓存，若缺少包请先对相关目标执行 `cargo fetch --locked --target <目标>`。上游源码、许可和组件替换方式见[第三方说明](../THIRD_PARTY.md)。
