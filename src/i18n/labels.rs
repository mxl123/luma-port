//! Keep each pair together. Missing translations and unknown labels are compile errors.
use super::Language;

macro_rules! labels {
    ($($(#[$attr:meta])* $name:ident: $en:literal, $zh:literal;)+) => {
        pub struct Labels {
            chinese: bool,
            $($(#[$attr])* pub $name: &'static str,)+
        }
        const EN: Labels = Labels {
            chinese: false,
            $($(#[$attr])* $name: $en,)+
        };
        const ZH: Labels = Labels {
            chinese: true,
            $($(#[$attr])* $name: $zh,)+
        };
    }
}

impl Language {
    pub fn labels(self) -> &'static Labels {
        if self.is_chinese() {
            &ZH
        } else {
            &EN
        }
    }
}

labels! {
    // General
    settings: "Settings", "设置";
    controls: "Controls", "操控";
    language: "Language", "语言";
    system: "System", "跟随系统";
    video_quality: "Video quality", "投屏画质";
    connect_iphone: "Connect your iPhone", "连接你的 iPhone";
    close: "Close", "关闭";
    #[cfg(windows)]
    restore: "Restore", "向下还原";
    #[cfg(windows)]
    maximize: "Maximize", "最大化";
    #[cfg(windows)]
    minimize: "Minimize", "最小化";
    already_running: "LumaPort is already running", "LumaPort 已在运行";
    use_open_window: "Use the existing window. This one has no board connection.", "请切回已打开的窗口操作。当前窗口未连接控制板。";
    settings_unavailable: "Can’t open settings", "无法打开用户设置";
    check_permissions: "Check read and write access to your home folder and .config/lumaport, then reopen LumaPort.", "请检查用户目录和 .config/lumaport 的读写权限，再重新打开。";
    close_window: "Close this window", "关闭此窗口";
    expand_sidebar: "Expand sidebar", "展开侧栏";
    collapse_sidebar: "Collapse sidebar", "收起侧栏";
    settings_hint: "Mirroring, board setup and MCP", "投屏、设备维护和 MCP";
    esp_connected: "ESP32 connected", "ESP32 已连接";
    esp_reconnecting: "Reconnecting", "ESP32 重连中";
    connect_esp: "Connect ESP32", "连接 ESP32";

    // Mirroring
    pin_protection: "Require PIN", "配对码保护";
    pin_protection_hint: "Require a PIN to start mirroring. This turns off compatibility mode.", "与兼容投屏互斥。开启后使用配对码接收";
    compatibility: "Compatibility mode", "兼容投屏";
    compatibility_hint: "Skip the PIN and confirm each session here. Use only on trusted networks.", "开启后免配对码，需本机确认。仅限可信网络";
    stop_before_switch: "Stop mirroring before changing modes.", "停止当前镜像后可切换接收方式";
    stop_receiving: "Stop Receiving", "停止接收";
    stop_hint: "Disconnect and stop advertising on the network. Closing the window alone keeps mirroring active.", "断开投屏并停止在局域网中广播。关闭窗口后仍保留当前投屏。";
    keep_receiving: "Mirroring continues when you close the window", "关闭窗口后继续投屏";
    keep_receiving_hint: "Reopen to view the stream. To disconnect, click Stop Receiving.", "重新打开可继续查看。要断开投屏，请点「停止接收」。";
    resume: "Resume input", "恢复操控";
    pause: "Pause input", "暂停操控";
    resume_hint: "Resume input on the phone", "恢复手机输入";
    pause_hint: "Press Esc to pause input and keep watching.", "Esc 暂停新的手机输入，仍可查看画面";
    input_paused: "Input paused", "操控已暂停";
    confirm_session: "Confirm Session", "确认本次投屏";
    confirm_hint: "Check the preview first. Confirming allows MCP screenshots and input.", "请先核对画面，确认后才允许 MCP 读取和操控";
    approve_access: "Allow MCP screenshots and input", "允许 MCP 截图和操控";
    still: "Still frame", "画面静止";
    sampling: "Sampling", "采样中";
    network_good: "Good network", "网络良好";
    network_fair: "Fair network", "网络一般";
    network_poor: "Weak network", "网络较弱";
    connect_input: "Connect ESP32", "连接 ESP32 以操控";
    stopping: "Stopping receiver", "正在停止接收";
    stopped: "Receiver off", "接收已关闭";
    enter_pin: "Enter the PIN on your iPhone", "在 iPhone 上输入配对码";
    connecting_iphone: "Connecting to iPhone", "正在连接 iPhone";
    enable_receiver: "Make LumaPort visible to iPhones on this network.", "开启后，局域网中的 iPhone 可发现 LumaPort";
    start_receiving: "Start Receiving", "开启接收";
    same_network: "Connect both devices to the same network", "让 iPhone 和这台电脑连接同一网络";
    trusted_network: "No PIN required. Use only on trusted networks.", "兼容模式免配对码，请仅在可信网络中使用";
    hide: "Hide", "隐藏";
    hide_pin: "Hide PIN", "隐藏配对码";
    show_pin: "Show PIN", "显示配对码";
    show_pin_hint: "Show only when your iPhone asks for a PIN.", "仅在手机提示输入配对码时使用";

    // Controls
    check_connection: "Check link", "检查连接";
    disconnect: "Disconnect", "断开";
    disconnect_hint: "Disconnect the board and stop reconnecting", "断开控制板并停止自动重连";
    hide_keyboard: "Hide keyboard", "收起键盘";
    show_details: "View the port, check the connection or disconnect", "查看端口、检查连接或断开控制板";
    esp_details: "ESP32 connection details", "ESP32 连接详情";
    approve_preview: "Check the preview, then click Confirm Session.", "核对画面，在预览下方确认本次投屏。";
    paused_hint: "Input paused. Click Resume input to continue.", "操控已暂停，点「恢复操控」继续。";
    back_to_controls: "Back to controls", "返回操控";
    visual: "Visual Correction", "视觉校正";
    fast: "Fast Estimate", "快速估算";
    fast_warning: "Fast estimates can drift. Use Visual Correction for precise clicks.", "快速估算可能偏移，精确点击请用视觉校正。";
    red_pointer: "Turn on AssistiveTouch on your iPhone and set the pointer to red.", "在 iPhone 开启辅助触控，指针颜色设为红色。";
    home_screen: "Home screen", "回主屏幕";
    recalibrate: "Recalibrate", "重新校准";
    calibrate: "Calibrate", "校准指针";
    calibrate_hint: "Keep the red pointer visible in portrait. Don’t move it during calibration.", "竖屏显示红色指针，校准期间请勿移动手机指针";
    portrait_required: "Mirror in portrait and resume input first.", "先连接竖屏镜像并恢复操控";
    keyboard: "Keyboard", "键盘输入";
    copy_frame: "Copy Frame", "复制画面";
    copy_frame_hint: "Copy the original frame to this computer’s clipboard", "将当前投屏原图复制到本机剪贴板";
    mirror_first: "Start mirroring to copy a frame", "连接镜像后可复制";
    pointer_controls: "Pointer and scrolling", "指针与滚动";
    verifying: "Verifying pointer", "正在验证指针";
    verify_repair: "Verify and Repair Pointer", "验证并修复指针";
    repair_hint: "If the pointer drifts, recalibrate and verify again. Press Esc to pause.", "如有偏移，将自动校准并再次验证。按 Esc 暂停。";
    verify_requirements: "Connect the board, confirm a portrait stream and resume input.", "先连接控制板和竖屏镜像，确认投屏并恢复操控";
    keep_pointer_still: "Keep the pointer still. Press Esc to pause.", "请勿移动指针，按 Esc 暂停。";
    moves_only: "Use a safe screen in portrait. The pointer moves without clicking.", "请竖屏并停在安全画面。只移动指针，不点击。";
    verified: "Pointer position verified", "指针位置已验证";
    recovered: "Recalibrated and verified", "已自动校准并通过验证";
    no_frames: "No new frames. Check mirroring and try again.", "投屏画面未更新，请检查投屏后再试。";
    not_seen: "No pointer movement detected. Check the phone and the red pointer setting.", "未看到指针移动，请核对手机和红色指针设置。";
    drift: "Pointer drift detected. Verify and repair the pointer.", "指针有偏移，请验证并修复指针。";
    uncalibrated_hint: "Pointer not calibrated. Verify and repair it first.", "指针未校准，请验证并修复指针。";
    repair_failed: "Calibration failed verification. Check the red pointer and retry.", "自动校准未通过验证，请检查红色指针后再试。";
    incomplete: "Pointer verification incomplete.", "指针验证未完成。";
    scroll_speed: "Scroll speed", "滚动速度";
    guides: "Pointer Guides", "指针辅助";
    guides_hint: "Crosshair and coordinates", "显示十字准线与坐标";
    reverse: "Reverse scrolling", "反转滚动";
    speed_hint: "Double-click to reset to 100%. Use arrow keys to adjust.", "双击恢复 100%，方向键微调";

    // Board connection
    scanning: "Scanning USB devices", "正在查找 USB 设备";
    no_esp: "No ESP32 found", "未检测到 ESP32";
    pick_board: "Select a board", "请选择控制板";
    usb_cable: "Connect the board with a USB data cable.", "请用 USB 数据线接入控制板";
    refresh_ports: "Refresh serial ports", "刷新串口";
    bootloader: "The board is in download mode. Flash the firmware in Settings.", "控制板处于下载模式，请在「设置」中刷写固件。";
    ble_hid: "Bluetooth HID", "蓝牙 HID";
    pairing: "Awaiting pairing", "等待手机配对";
    auto_reconnect: "Reconnecting", "自动重连中";
    connecting: "Connecting", "连接中";
    disconnected: "Disconnected", "未连接";
    board: "ESP32 board", "ESP32 控制板";
    pair_hint: "Pair in iPhone Bluetooth settings, then check the connection.", "请在 iPhone 蓝牙设置中配对，再检查连接。";
    wait_usb: "Waiting for the saved USB board. Check the cable.", "等待上次连接的 USB 控制板，请检查数据线。";
    wait_wifi: "Waiting for the saved Wi-Fi board. Check the network.", "等待上次连接的 Wi-Fi 控制板，请检查网络。";
    stop_retry: "Stop reconnecting", "停止自动重连";
    serial: "USB serial", "USB 串口";
    address_hint: "Host or IP address and port", "主机名或 IP 地址和端口";
    control_key: "Control key", "控制密钥";
    connect_board: "Connect Board", "连接控制板";
    wifi_setup: "Set up Wi-Fi over USB in Settings before connecting.", "首次使用，请在「设置」中通过 USB 配置 Wi-Fi。";
    plug_in: "Connect the board with a USB data cable for automatic detection.", "用 USB 数据线接入控制板，插入后自动检测。";
    remember: "Reconnects at startup until you disconnect manually.", "下次启动时自动重连。手动断开后停止重连。";

    // Settings
    auto: "Auto", "自动";
    high: "High", "高清";
    balanced: "Balanced", "均衡";
    smooth: "Fast", "低延迟";
    high_hint: "Keep text and images sharp, up to 1920 px on the long side.", "优先保留文字和图像细节，长边最高 1920 px。";
    balanced_hint: "Balance clarity and motion, up to 1440 px on the long side.", "兼顾清晰度和流畅度，长边最高 1440 px。";
    smooth_hint: "Reduce latency and decoder load, up to 1080 px on the long side.", "减轻网络和解码负担，长边最高 1080 px。";
    sizing: "Screen size and pointer", "设备尺寸与指针归零";
    custom: "Custom", "自定义";
    manual_size: "Manual portrait coordinates", "手动设置的竖屏坐标";
    auto_size: "Portrait size is detected automatically. Choose a size to override it.", "自动识别竖屏坐标，可手动调整";
    calibrated_suffix: "  Calibrated", "  已校准";
    home_pointer: "Reset pointer", "指针归零";
    home_pointer_hint: "Move the pointer to the top left", "移动到屏幕左上角";
    reset_size: "Auto-detect", "恢复自动识别";
    usb_board: "USB board", "USB 控制板";
    diagnostics: "Diagnostics", "连接诊断";
    maintenance_hint: "Maintenance disconnects the current input link.", "维护将断开当前操控连接。";
    inspect: "Read status", "读取状态";
    wifi_backoff: "Wi-Fi is retrying. Check the network, password and signal.", "Wi-Fi 正在重试，请检查热点、密码和信号。";
    off: "Off", "已关闭";
    listening: "Listening", "监听中";
    authenticating: "Authenticating", "验证中";
    unknown: "Unknown", "未知";
    no_ip: "No IP yet", "暂无 IP";
    wifi_config: "Wi-Fi setup", "Wi-Fi 配置";
    ssid: "2.4 GHz network name", "2.4 GHz 网络名称";
    password: "Wi-Fi password", "Wi-Fi 密码";
    write_wifi: "Save Wi-Fi to board", "写入 Wi-Fi 配置";
    write_wifi_hint: "The password goes to the board over USB only. The control key is saved locally.", "密码仅通过 USB 发送至控制板，控制密钥保存在本机。";
    copy_key: "Copy control key", "复制控制密钥";
    firmware_update: "Firmware update", "固件更新";
    flash_warning: "This overwrites the bootloader, partition table and system. Back up first. Keep the board connected and the app open.", "将改写启动程序、分区表和系统。请先备份，更新中勿拔线或退出。";
    cancel: "Cancel", "取消";
    confirm_flash: "Confirm and flash", "确认型号并刷写";
    flash: "Flash bundled firmware", "刷写内置固件";

    // Keyboard
    single_line: "Enter a single line.", "请只输入单行文字。";
    ocr_install: "Install the Windows Simplified Chinese OCR pack and restart LumaPort.", "请安装 Windows 简体中文文字识别语言包并重启应用。";
    no_chinese_input: "Chinese input is unavailable on this system.", "此系统暂不支持中文输入。";
    chinese_portrait: "Confirm a portrait stream to type Chinese.", "中文输入需要竖屏投屏，请先连接并确认镜像。";
    type_hint: "English, Chinese or digits", "输入中文、英文或数字";
    typing_help: "Focus the iPhone text field. For English, use the English keyboard and press Enter. For Chinese, use Simplified Pinyin and click Send.", "先点选 iPhone 输入框。英文用英文键盘，按回车发送。中文用简体中文全拼，点「发送」。";
    typing_disabled: "Connect and pair the board, then resume input.", "先连接并配对控制板，恢复操控后即可输入";
    send: "Send", "发送";
    stop: "Stop", "停止";
    chinese_help: "Focus a field. Keep Simplified Pinyin candidates visible. Click Send for up to 128 characters on one line.", "请点选 iPhone 输入框，切到简体中文全拼，保持候选可见。点「发送」输入单行文字，最多 128 个字符。";
    switch_keyboard: "Switch Phone Keyboard", "切换手机输入法";
    switch_hint: "Send Ctrl+Space to the iPhone. Check the selected keyboard in the preview.", "向 iPhone 发送 Ctrl + 空格。请在投屏中确认已切到所需输入法。";
    switch_disabled: "Confirm the session, resume input and wait for the current action to finish.", "先确认投屏、恢复操控，并等待当前操作结束。";
    enter: "Enter", "回车";
    backspace: "Bksp", "退格";
    space: "Space", "空格";

    // MCP
    local_mcp: "Local MCP", "本机 MCP";
    online: "Online", "在线";
    offline: "Offline", "离线";
    starting: "Starting", "启动中";
    copy_url: "Copy URL", "复制地址";
    copy_url_hint: "Copy the full URL including the access key", "复制含访问密钥的完整地址";
    retry: "Retry", "重试";
    url_private: "Keep this local URL and its access key private.", "地址含访问密钥，仅供本机使用。";
    copy_json: "Copy JSON", "复制 JSON";
    copy_toml: "Copy TOML", "复制 Codex TOML";
    targeting: "Tap positioning", "点击定位";
    allow_fast: "Allow fast taps for this session", "允许本次投屏使用快速估算";
    fast_enabled: "Clients must set fast=true. Taps can drift. Use only for large, low-risk buttons.", "客户端需指定 fast=true。快速点击可能偏移，仅用于低风险的大按钮。";
    fast_disabled: "Calibrate in portrait to enable. Pausing or reconnecting restores visual correction.", "竖屏校准后可启用。暂停或重连后恢复视觉校正。";
    history: "Tool calls", "调用记录";
    last_twelve: "Last 12", "最近 12 次";
    history_empty: "Tool names and durations appear here. Input content is never saved.", "接入后显示工具名称和耗时，不保存输入内容。";
    failed: "Failed  ", "失败  ";

    // Diagnostics and activity
    read_only: "Read the board status without sending clicks or keystrokes", "只读取控制板状态，不发送点击或按键";
    copy_report: "Copy report", "复制诊断数据";
    checking: "Checking", "正在检查";
    usb_connected: "USB connected", "USB 已连接";
    wifi_connected: "Wi-Fi connected", "Wi-Fi 已连接";
    connected: "Connected", "已连接";
    reconnecting: "Reconnecting", "正在重连";
    ble_route: "Bluetooth HID connected", "蓝牙 HID 已连接";
    usb_route: "USB HID connected", "USB HID 已连接";
    waiting_phone: "Waiting for phone", "等待手机连接";
    unconfirmed: "Awaiting confirmation", "等待确认";
    mirroring: "Mirroring", "正在投屏";
    unchecked: "Not checked", "未检查";
    saved_calibration: "Calibration saved", "已保存校准";
    uncalibrated: "Not calibrated", "未校准";
    board_link: "Board link", "电脑与控制板";
    phone_input: "Phone input", "手机输入";
    screen_mirroring: "Screen mirroring", "屏幕镜像";
    pointer_calibration: "Pointer calibration", "指针校准";
    connect_bluetooth: "Connect the board in iPhone Bluetooth settings.", "请在 iPhone 蓝牙设置中连接控制板。";
    check_phone: "Check that the board controls the phone shown in the preview.", "请核对投屏与控制板连接的是同一部手机。";
    timings_hint: "Decode and preview times appear once mirroring starts.", "投屏后显示解码与预览耗时。";
    local_time: "Local timing", "本机耗时";
    median: "Median", "中位数";
    samples: "Samples", "样本数";
    local_gesture: "Gesture", "本机手势";
    mcp_tap: "MCP tap", "MCP 点击";
    move_ack: "Move reply", "移动应答";
    click_ack: "Click reply", "单击应答";
    status: "Link check", "连接检查";
    video_decode: "Decode", "视频解码";
    preview: "Preview", "预览准备";
    timings_help: "Gestures include positioning, holds and drags. MCP taps with screenshots include the wait for a frame. Timings include board replies.", "本机手势含定位、长按和拖动。MCP 点击返回截图时，耗时包含等待画面的时间。控制板应答已计入操作耗时。";
    report_help: "Preview time runs from decode completion to texture upload. Reports cover 120 frames and 64 samples per action or command. They exclude addresses, keys, input content and images.", "预览准备从解码完成计至界面提交纹理。保留最近 120 帧，各操作和指令分别保留最近 64 次。复制内容不含地址、密钥、输入内容或画面。";
    gesture: "Gesture", "手势";
    calibration: "Calibration", "校准";
    verify_pointer: "Pointer check", "验证指针";
    scroll: "Scroll", "滚动";
    type_text: "Typing", "文字输入";
    key: "Key", "按键";
    elapsed_hint: "Elapsed time from local processing to the result, including time spent holding the mouse button.", "从本机开始处理到操作返回。手势包含鼠标按住的时间。";
    paused: "Paused", "已暂停";
    pause_shortcut: "Esc  Pause input", "Esc  暂停操控";

    // Background tasks
    waiting_pair: "Waiting for pairing", "正在等待配对";
    linking: "Connecting", "正在连接";
    retrying: "Reconnecting", "正在自动重连";
    disconnecting: "Disconnecting", "正在释放连接";
    auto_calibrating: "Auto-calibrating pointer", "正在自动校准指针";
    calibrating: "Calibrating pointer", "正在校准指针";
    scrolling: "Scrolling", "正在滚动";
    detecting: "Detecting screen size", "正在自动适配设备";
    resizing: "Changing resolution", "正在切换分辨率";
    flashing: "Flashing. Keep USB connected", "正在更新固件，请勿拔线";
    configuring: "Setting up Wi-Fi", "正在配置网络";
    reading: "Reading board", "正在读取设备";
    controlling: "Sending input", "正在操控";
    checking_link: "Checking link", "正在检查连接";
    typing: "Typing", "正在输入";
    sending_key: "Sending key", "正在发送按键";
    homing: "Resetting pointer", "正在归零";
    going_home: "Going to Home Screen", "正在返回主屏幕";
    working: "Working", "正在执行";
}

use crate::{
    receiver::{QualityMode, QualityTier},
    video::NetworkHealth,
};

impl Labels {
    pub fn board_state(&self, state: &str) -> &'static str {
        match state {
            "disabled" | "off" => self.off,
            "connected" | "client" => self.connected,
            "connecting" => self.connecting,
            "backoff" => self.retrying,
            "disconnected" => self.disconnected,
            "listening" => self.listening,
            "authenticating" => self.authenticating,
            _ => self.unknown,
        }
    }

    pub fn mode(&self, mode: QualityMode) -> &'static str {
        match mode {
            QualityMode::Auto => self.auto,
            QualityMode::High => self.high,
            QualityMode::Balanced => self.balanced,
            QualityMode::Smooth => self.smooth,
        }
    }

    pub fn tier(&self, tier: QualityTier) -> &'static str {
        match tier {
            QualityTier::High => self.high,
            QualityTier::Balanced => self.balanced,
            QualityTier::Smooth => self.smooth,
        }
    }

    pub fn health(&self, health: NetworkHealth) -> &'static str {
        match health {
            NetworkHealth::Good => self.network_good,
            NetworkHealth::Fair => self.network_fair,
            NetworkHealth::Poor => self.network_poor,
        }
    }
}

// Rust checks the interpolation in both translations at compile time.
macro_rules! formats {
    ($($name:ident($($arg:ident: $ty:ty),*): $en:literal, $zh:literal;)+) => {
        impl Labels {
            $(pub fn $name(&self, $($arg: $ty),*) -> String {
                if self.chinese { format!($zh) } else { format!($en) }
            })+
        }
    }
}

formats! {
    mirror(name: &str): "Choose {name} in Screen Mirroring", "打开屏幕镜像，选择 {name}";
    next_size(w: u32): "Next {w} px", "下次长边  {w} px";
    max_fps(fps: u32): "Up to {fps} fps", "最高 {fps} fps";
    recommended(mode: &str): "Auto recommends {mode} for smooth playback.", "按画面流畅度选择画质，当前建议{mode}。";
    confirmed(count: usize, total: usize): "Confirmed {count} / {total}", "已确认 {count} / {total}";
    key_hint(combo: &str): "Send {combo}", "发送按键 {combo}";
    firmware(version: &str, wifi: &str): "Firmware {version}  ·  Wi-Fi {wifi}", "固件 {version}    ·    Wi-Fi {wifi}";
    max_error(text: &str, pt: f64): "{text}  Max deviation {pt:.1} pt", "{text}  位移最大偏差 {pt:.1} pt";
    frame_gap(gap: u32): "The longest gap in the last second was {gap} ms. Still images may pause the stream.", "上一秒最大帧间隔 {gap} ms。静止画面可能暂停送帧。";
    decode(ms: f64): "Decode {ms:.1} ms", "解码 {ms:.1} ms";
}

impl Labels {
    pub fn frame_details(&self, detail: &str, frame: &crate::video::Frame, idle: bool) -> String {
        let (w, h) = frame.rgb.dimensions();
        let health = self.health(frame.health);
        let rate = if idle { 0. } else { frame.bitrate_mbps };
        let ms = frame.decode.as_secs_f64() * 1000.;
        let gap = frame.max_gap_ms;
        let age = frame.at.elapsed().as_millis();
        if self.chinese {
            format!("{detail} · {w} × {h}，{health}，{rate:.1} Mbps，解码 {ms:.1} ms\n上一秒最大帧间隔 {gap} ms，当前帧已到达 {age} ms")
        } else {
            format!("{detail} · {w} × {h} · {health} · {rate:.1} Mbps · Decode {ms:.1} ms\nMax gap {gap} ms in the last second · Frame age {age} ms")
        }
    }
}
