//! Messages can outlive a language change, including work completed on another
//! thread. Keep both forms until the UI renders them. Display preserves the
//! original diagnostic text for command-line and MCP callers.
use super::Language;
use std::{borrow::Cow, fmt};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    en: Cow<'static, str>,
    zh: Cow<'static, str>,
}

impl Message {
    const fn new(en: &'static str, zh: &'static str) -> Self {
        Self {
            en: Cow::Borrowed(en),
            zh: Cow::Borrowed(zh),
        }
    }

    fn formatted(en: String, zh: String) -> Self {
        Self {
            en: Cow::Owned(en),
            zh: Cow::Owned(zh),
        }
    }

    pub fn text(&self, language: Language) -> &str {
        if language.is_chinese() {
            &self.zh
        } else {
            &self.en
        }
    }

    // Keep actionable diagnostics without displaying file contents, paths or credentials.
    pub fn with_cause(self, error: &anyhow::Error) -> Self {
        if let Some(reason) = error.downcast_ref::<Message>() {
            Self::formatted(
                format!("{} {}", self.en, reason.en),
                format!("{}{}", self.zh, reason.zh),
            )
        } else if let Some(code) = error
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::raw_os_error)
        {
            Self::formatted(
                format!("{} (OS error {code})", self.en),
                format!("{}（系统错误 {code}）", self.zh),
            )
        } else {
            self
        }
    }
}

impl From<&'static str> for Message {
    fn from(name: &'static str) -> Self {
        Self::new(name, name)
    }
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.zh)
    }
}

impl std::error::Error for Message {}

// The receiver and the board's before-send hook pass plain strings. Recognize
// only exact, known diagnostics when reconstructing a message at those boundaries.
macro_rules! messages {
    ($($(#[$attr:meta])* $name:ident: $en:literal, $zh:literal;)+) => {
        $($(#[$attr])* pub const $name: Message = Message::new($en, $zh);)+

        fn known(text: &str) -> Option<Message> {
            match text {
                $($(#[$attr])* $zh => Some($name),)+
                _ => None,
            }
        }
    }
}

messages! {
    // Desktop notifications
    WRITING: "Writing to the board. Wait for it to finish.", "正在写入控制板，请等待完成";
    WRITING_CLOSE: "Writing to the board. Wait for it to finish before closing.", "正在写入控制板，请等待完成后再关闭";
    STOPPING: "Stopping receiver", "正在停止接收";
    INPUT_STOPPED: "Typing stopped. Check the text on your phone before continuing.", "输入已中止，请先核对手机上已显示的内容。";
    AUTO_CALIBRATED: "Pointer calibrated automatically", "指针已自动校准";
    CALIBRATED: "Pointer calibrated", "指针校准完成";
    BOARD_UPDATED: "Board information updated", "已更新控制板信息";
    FAST_REQUIRES_CALIBRATION: "Connect the board, mirror in portrait and calibrate the pointer first.", "请先连接控制板，竖屏投屏并完成指针校准";
    INPUT_BUSY: "Previous action in progress. No input sent.", "上个操作还在执行，本次未发送";
    PORTRAIT: "Turn the phone upright before continuing.", "请切换到竖屏再操作";
    REPORT_COPIED: "Diagnostics copied", "已复制诊断数据";
    FRAME_COPIED: "Frame copied to the clipboard", "画面已发送到剪贴板";
    FRAME_CHANGED: "The stream changed. No frame copied.", "投屏已变化，未复制画面";
    UNIDENTIFIED: "Board identity unavailable. Automatic reconnection disabled.", "无法识别控制板，已关闭自动重连";
    RECONNECTED: "Board reconnected automatically", "控制板已自动重连";
    RETRY_REJECTED: "Control key rejected. Reconnection stopped. Check the address and key.", "控制密钥验证失败，已停止自动重连。请检查地址和密钥。";
    DISCONNECTED: "Board disconnected. Please reconnect.", "控制板连接已断开，请重新连接。";
    CHECK_WIFI: "Check the Wi-Fi address and control key.", "请检查 Wi-Fi 地址和控制密钥。";
    KEY_COPIED: "Control key copied", "已复制控制密钥";
    URL_COPIED: "URL copied. It contains your key. Keep it private.", "已复制地址，含密钥，请勿分享";
    JSON_COPIED: "JSON configuration copied", "已复制 JSON 配置";
    TOML_COPIED: "Codex configuration copied", "已复制 Codex 配置";

    // Device jobs
    RELEASE_UNCONFIRMED: "Mouse release unconfirmed. Check your phone now. Disconnect and reconnect the board if needed.", "未确认鼠标松开。请立即检查手机，必要时断开控制板并重新连接。";
    PAIR_REQUIRED: "Phone not connected to the board. Pair it in iPhone Bluetooth settings.", "手机尚未连接控制板。请在 iPhone 蓝牙设置中完成配对。";
    KEY_REJECTED: "Control key rejected. Check the address and key, or set up Wi-Fi again over USB.", "控制密钥验证失败。请检查地址和密钥，或通过 USB 重新配置 Wi-Fi。";
    POINTER_LOST: "Pointer not found. Turn on AssistiveTouch, set the pointer to red and recalibrate.", "未找到可靠的指针。请开启辅助触控，将指针设为红色，然后重新校准。";
    STALE_FRAME: "No new frames. No press was sent. Swipe on the phone and check the preview before retrying.", "画面已停止更新，未发送按下操作。请在手机上滑动，确认预览同步后再试。";
    BOARD_BUSY: "The board is busy. Wait for the current action to finish.", "控制板正在执行其他操作。请等待完成后再试。";
    BOARD_TIMEOUT: "Board reply timed out. Check your phone before retrying to avoid repeating an action.", "控制板应答超时。请先检查手机上的执行结果，避免重复操作。";
    CONNECT_FAILED: "Could not connect to the board. Check the USB cable, serial port availability or Wi-Fi address.", "控制板连接失败。请检查 USB 数据线、串口占用或 Wi-Fi 地址。";
    LOST_RETRY: "Board connection lost. Check your phone before retrying to avoid repeating an action.", "已失去控制板连接。请先核对手机上的执行结果，避免重复操作。";
    LOST: "Board connection lost. Check the cable or network and reconnect.", "已失去控制板连接。请检查数据线或网络并重新连接。";
    TYPE_FAILED: "Typing incomplete. Check the phone keyboard and existing text before sending the rest.", "文字输入未完成。请检查手机输入法和已输入的内容，再发送剩余部分。";
    REJECTED: "The board rejected the action. Check Bluetooth pairing and the firmware version.", "控制板拒绝了操作。请检查蓝牙配对和固件版本。";
    FAILED: "Action incomplete. Check the preview, board connection and pointer calibration.", "操作未完成。请检查投屏画面、控制板连接和指针校准。";

    // Settings and background services
    HOME: "Could not locate the home directory.", "无法找到用户目录";
    SETTINGS_READ: "Could not read settings.json.", "无法读取 settings.json";
    SETTINGS_INVALID: "Invalid settings.json.", "settings.json 配置错误";
    SETTINGS_CLOSED: "Settings are closed.", "设置已关闭";
    SETTINGS_STOPPED: "The settings writer stopped.", "设置写入任务已停止";
    REPAIR_SETTINGS: "Repair the local settings file first.", "请先修复本机设置文件";
    KEY_NOT_SAVED: "Could not save the control key. Nothing was written to the board.", "控制密钥保存失败，未写入控制板";
    SETTINGS_SAVE: "Could not save settings. Check the settings file and write permissions.", "未能保存设置。请检查设置文件和读写权限。";
    SETTINGS_LOAD: "Using temporary settings. Check settings.json and its permissions.", "未能载入设置，当前使用临时配置。请检查 settings.json。";
    LISTEN_FAILED: "Could not start MCP. Check whether the port is in use.", "监听失败，请检查端口是否已被占用。";
    RECEIVER_FAILED: "Could not connect to the receiver. Check AirPlay ports and try again.", "接收器连接失败，请检查 AirPlay 端口后重试。";

    // Text input
    ASCII_LIMIT: "Enter up to 1,024 printable ASCII characters.", "英文输入最多 1024 个字符";
    HAN_LIMIT: "Chinese input is limited to 128 characters.", "中文输入最多 128 个字符";
    HAN_FORMAT: "Start with a Chinese character. Digits, spaces and common Chinese punctuation are allowed. Send English separately.", "中文输入请先输入汉字，支持数字、空格和常用中文标点，请分开发送英文";
    HAN_OCR: "Chinese input needs the Windows Simplified Chinese OCR pack.", "中文输入需要 Windows 简体中文文字识别语言包";
    HAN_APPROVAL: "Confirm a portrait stream before typing Chinese.", "中文输入需要确认竖屏投屏";
    HAN_ROUTE: "Connect the phone to the board before typing Chinese.", "中文输入请先连接手机与控制板";
    HAN_STREAM: "Chinese input stopped. Check the preview.", "中文输入已中断，请核对投屏";
    HAN_INTERRUPTED: "Chinese input stopped. Check the text on your phone.", "中文输入已中断，请核对手机内容";
    HAN_STOPPED: "Chinese input stopped.", "中文输入已中止";
    HAN_NOT_FOUND: "No matching candidate. Check full Pinyin and the pending syllables on your phone.", "中文输入未找到对应候选，请检查全拼和手机上待选的拼音";
    HAN_CHANGED: "The candidates changed. Check the Pinyin on your phone.", "中文输入候选已变化，请检查手机上的拼音";
    HAN_UNCONFIRMED: "Could not verify the selected text. Check the text on your phone.", "中文输入已选词但未能确认结果，请先核对手机内容";

    // USB and Wi-Fi
    PORT_LIST: "Could not list USB serial ports.", "无法读取 USB 串口列表";
    TAPVEO_SERIAL: "Connect a XIAO ESP32-S3 running Tapveo, then refresh the serial ports.", "请连接运行 Tapveo 固件的 XIAO ESP32-S3 并刷新串口";
    NO_REPLY: "No serial response. Check the cable and close other apps using this port.", "串口未响应。请检查数据线，关闭占用串口的程序。";
    HANDSHAKE: "No Tapveo handshake on this serial port.", "串口未返回 Tapveo 握手响应";
    VERSION_READ: "Could not read the firmware version.", "无法读取固件版本";
    UNKNOWN_FIRMWARE: "Unrecognized firmware. Operation stopped.", "无法识别此固件，已停止操作";
    VERSION_MISSING: "The firmware did not report its version.", "固件未返回版本号";
    WIFI_MISSING: "The firmware did not report Wi-Fi status.", "固件未返回 Wi-Fi 状态";
    TCP_MISSING: "The firmware did not report TCP status.", "固件未返回 TCP 状态";
    WIFI_READ: "Could not read Wi-Fi status.", "读取 Wi-Fi 状态失败";
    NETWORK_NAME: "Network name", "网络名";
    PASSWORD: "Password", "密码";
    CONTROL_KEY: "Control key", "控制密钥";
    ENTER_NETWORK: "Enter the name of a 2.4 GHz network.", "请输入 2.4 GHz 网络名";
    EMPTY_KEY: "Enter a control key.", "控制密钥不能为空";
    WIFI_CONFIG: "Could not read Wi-Fi settings.", "无法读取 Wi-Fi 配置";
    UPDATE_FIRST: "Update the Tapveo firmware first.", "请先更新 Tapveo 固件";
    WIFI_ENABLE: "Settings saved. Could not enable Wi-Fi.", "配置已写入，启用 Wi-Fi 失败";
    WIFI_RETRY: "Settings saved. Reconnection failed.", "配置已写入，重连失败";
    WIFI_CHECK: "Settings saved. Could not check the network connection.", "配置已写入，查询入网状态失败";
    USB_ABSENT: "No ESP32 running Tapveo found. Check the USB cable and firmware.", "未发现运行 Tapveo 固件的 ESP32，请检查 USB 数据线和固件";
    PICK_SERIAL: "Multiple boards found. Choose a serial port.", "发现多块控制板，请手动选定串口";
    USB_FIRMWARE: "Unrecognized firmware. Check the cable and close other apps using this port.", "无法识别此固件，请检查数据线，关闭占用串口的程序。";
    DEVICE_CHANGED: "Device changed. Refresh the ports and verify the selected board.", "设备已变更。请刷新串口并确认目标设备";

    // Firmware updates
    ENTER_ROM: "Not in download mode. Hold BOOT, press RESET and release BOOT. Refresh the ports and retry.", "未进入下载模式。按住 BOOT，按一下 RESET，松开 BOOT 后刷新串口并重试";
    DAMAGED_FIRMWARE: "Bundled firmware failed verification. Nothing was written. Reinstall LumaPort.", "内置固件校验失败，未写入设备。请重新安装 LumaPort";
    XIAO_REQUIRED: "Connect the XIAO ESP32-S3 and refresh the ports.", "请连接 XIAO ESP32-S3 并刷新串口";
    ONE_BOARD: "Multiple ESP devices detected. Connect only the XIAO ESP32-S3 you want to update.", "检测到多个 ESP 设备。请只连接需要更新的 XIAO ESP32-S3";
    PORT_OPEN: "Could not open the serial port. Close other control apps.", "无法打开串口，请关闭其他控制程序";
    ROM_OPEN: "Could not open the download port. Close serial monitors and re-enter download mode.", "无法打开下载端口，请关闭串口监视器并重新进入下载模式";
    ROM_LINK: "Could not connect to the ESP32-S3 download port.", "无法连接 ESP32-S3 下载端口。";
    SECURE_MODE: "Secure download mode detected. Nothing was written.", "设备处于安全下载模式，未写入设备";
    SECURITY_CHECK: "Could not verify device security settings. Update stopped.", "无法确认设备安全状态，已停止更新";
    SECURE_BOOT: "Secure boot or flash encryption enabled. Update stopped.", "设备启用了安全启动或闪存加密，已停止更新";
    DEVICE_INFO: "Could not read device information.", "读取设备信息失败";
    FLASH_SMALL: "Less than 8 MiB of flash. Update stopped.", "闪存容量不足 8 MiB，已停止更新";
    PORT_CHANGED: "Download port does not match the original device. Nothing was written.", "下载端口与原设备不匹配，未写入设备";
    FLASH_FAILED: "Update incomplete. Hold BOOT, press RESET, release BOOT and try again.", "更新未完成。请按住 BOOT 并按 RESET，松开 BOOT 后重试。";
    NO_FIRMWARE_PORT: "Flash verified, but no serial port appeared. Press RESET, refresh and read the version.", "写入校验通过，但未看到固件串口。按 RESET 后刷新并读取版本";
    FLASH_HANDSHAKE: "Flash verified, but the firmware handshake failed. Press RESET and read the version again.", "写入校验通过，但固件握手失败。按 RESET 后重新读取版本";

    // Device control and pointer tracking
    HOST: "Enter the ESP32 hostname or IP address.", "请输入 ESP32 的主机名或 IP 地址";
    TOKEN: "Enter the Wi-Fi control key for this board.", "请填写设备的 Wi-Fi 控制令牌";
    BUSY: "The board is busy. Wait for the current action to finish.", "busy: 控制板正在执行其他操作，请等待结果";
    CONTROL_FAILED: "Controller error. Restart LumaPort.", "控制器异常，请重启应用";
    LINK_BOARD: "Connect the board first.", "请先连接控制板";
    LINK_PHONE: "Connect your phone to the board first.", "请先连接手机与控制板";
    CALIBRATE_FIRST: "Calibrate the pointer first.", "请先校准指针";
    RESUME_FIRST: "Confirm a portrait stream and resume input first.", "请先确认竖屏投屏并恢复操控";
    NO_ESP: "ESP32 disconnected. Connect the board in LumaPort first.", "未连接 ESP32，请先在应用中连接控制板";
    APPROVE: "Confirm this compatibility session in LumaPort.", "请在 LumaPort 窗口确认本次兼容投屏";
    MIRROR: "Select LumaPort in Screen Mirroring in iPhone Control Center.", "请在 iPhone 控制中心通过屏幕镜像连接 LumaPort";
    CONTROL_ARGS: "Invalid phone input parameters.", "手机操控参数有误";
    STALE: "The image is out of date. Refresh or use Visual Correction.", "镜像画面过旧，请刷新画面或使用视觉校正";
    SIZE_CHANGED: "Screen size changed. Take a new screenshot.", "坐标尺寸已变化，请重新截图";
    NOT_CALIBRATED: "Calibrate this device first.", "当前设备未校准";
    STATUS_MISMATCH: "The board status does not match Tapveo firmware.", "控制板返回的状态与 Tapveo 固件不匹配";
    VERIFY_ONLY: "Only pointer movement is allowed during verification.", "指针验证仅允许移动";
    FRAME_ERROR: "Unexpected frame state. Check the preview.", "画面状态异常";
    FRAME_EXPIRED: "The frame expired. Press cancelled.", "投屏画面过期，已取消按下操作";
    ORIENTATION_CHANGED: "Screen orientation changed. Action cancelled.", "屏幕方向已变化，已取消动作";
    MIRROR_CHANGED: "The stream changed. Tap cancelled.", "投屏已变化，已取消点击";
    PORTRAIT_ONLY: "Coordinate input requires a phone in portrait orientation.", "坐标控制仅支持手机竖屏";
    MIRROR_FIRST: "Start mirroring before using visual positioning.", "请先连接屏幕镜像，再使用视觉定位";
    NO_MIRROR: "No active stream.", "未连接投屏";
    STREAM_CHANGED: "The stream or frame size changed. Action cancelled. Take a new screenshot.", "镜像连接或画面尺寸已变化，已取消动作，请重新截图";
    HOLD_LIMIT: "Hold limit reached. Release the mouse button.", "已超过长按上限，请松开鼠标";
    LATE_GESTURE: "Positioning took too long. Gesture cancelled.", "定位时间过长，已取消过期手势";
    USE_VISUAL: "Device not calibrated. Use Visual Correction.", "当前设备尚未校准，请使用视觉校正";
    NO_RING: "Pointer ring not configured.", "未配置指针圆环";
    KEEP_UPRIGHT: "Keep your phone in portrait.", "请保持手机竖屏";
    VERIFY_AGAIN: "The stream changed. Verify the pointer again.", "投屏已变化，请重新验证";
    DEVICE_VERIFY: "The board or stream changed. Verify the pointer again.", "控制板或投屏已变化，请重新验证";

    // Screen size and calibration
    VALID_SIZE: "Set a portrait size between 100 and 4096.", "请设置有效的竖屏坐标尺寸（100–4096）";
    BAD_CALIBRATION: "Cannot save an invalid pointer calibration.", "无法保存无效的指针标定";
    PROFILE_READ: "Could not read calibration for this resolution.", "无法读取该分辨率的标定数据";
    PROFILE_SAVE: "Could not save the calibration profile for this resolution.", "无法保存分辨率标定档案";
    CALIBRATION_SAVE: "Could not save the current pointer calibration.", "无法保存当前指针标定";
    CALIBRATION_READ: "Could not read the current calibration.", "无法读取当前标定数据";
    CALIBRATION_CONFIG: "Invalid calibration. Check motion.toml.", "当前标定参数无效，请检查 motion.toml";
    IMPORT_FAILED: "Could not save the imported pointer calibration.", "无法保存导入的指针标定";
    RING_CONFIG: "Invalid pointer ring settings. Check config.toml.", "指针圆环参数无效，请检查 config.toml";

    // Background receiver
    STOP_UNCONFIRMED: "Receiver shutdown was not confirmed.", "接收器未确认停止";
    STOP_TIMEOUT: "Timed out stopping the receiver.", "停止接收超时";
    RECEIVER_STOPPED: "Receiver stopped.", "接收器已停止";
    RECEIVER_LOST: "Receiver connection lost.", "接收器连接已断开";
    RECEIVER_RETRY: "Could not start the receiver. Try again.", "无法启动接收器，请重试";
    RECEIVER_INVALID: "Invalid receiver connection details.", "接收器连接信息无效";
    RECEIVER_READ: "Could not read receiver connection details.", "无法读取接收器连接信息";
    #[cfg(windows)]
    RECEIVER_PREPARE: "Could not prepare the receiver executable.", "无法准备接收器程序";
    RECEIVER_START: "Could not start the receiver.", "无法启动接收器";
    RECEIVER_INPUT: "Could not open the receiver input pipe.", "无法打开接收器输入";
    RECEIVER_EXIT: "Receiver exited.", "接收器已退出";
    RECEIVER_TIMEOUT: "Timed out waiting for the receiver to start.", "等待接收器启动超时";

    // Device names
    SE_SECOND: "iPhone SE (2nd gen.)", "iPhone SE (第 2 代)";
    SE_THIRD: "iPhone SE (3rd gen.)", "iPhone SE (第 3 代)";

    // Video decoding
    H264_DATA: "Incomplete H.264 data.", "H.264 数据不完整";
    H264_LARGE: "H.264 parameters are too long.", "H.264 参数过长";
    H264_CONFIG: "Invalid H.264 parameters.", "H.264 参数无效";
    H264_REQUIRED: "Only H.264 mirroring is supported. Reconnect your iPhone.", "接收器仅支持 H.264 镜像，请重新连接";
    BACKUP_DECODER: "Could not start the fallback decoder.", "备用解码器启动失败";
    WAIT_KEYFRAME: "Switched to the fallback decoder. Waiting for a keyframe.", "已切换备用解码器，等待关键帧";

    // Messages from the bundled board libraries
    DRAG_DISABLED: "The current mode does not allow live dragging.", "当前策略不允许实时拖动";
    DRAG_OFFSET: "The pointer moved away from the starting point. Press cancelled.", "指针偏离起点，已取消按下操作";
    EDGE_OFFSET: "Positioning near the edge was inaccurate. Press cancelled.", "边缘定位误差过大，已取消按下操作";
}

pub fn quality_changed(mode: crate::receiver::QualityMode) -> Message {
    Message::formatted(
        format!(
            "{} selected. Reconnect to apply.",
            Language::English.labels().mode(mode)
        ),
        format!(
            "已选{}，重新投屏后生效",
            Language::Chinese.labels().mode(mode)
        ),
    )
}

pub fn quality_adapted(tier: crate::receiver::QualityTier) -> Message {
    Message::formatted(
        format!(
            "Quality will switch to {} on the next connection to match network conditions.",
            Language::English.labels().tier(tier)
        ),
        format!(
            "已根据网络状况调整默认画质为「{}」（下次重连生效）",
            Language::Chinese.labels().tier(tier)
        ),
    )
}

pub fn size_changed((w, h): crate::video::Size) -> Message {
    Message::formatted(
        format!("Coordinate size changed to {w} × {h}"),
        format!("已切换坐标尺寸为 {w} × {h}"),
    )
}

pub fn partial_input(reason: Option<&Message>, confirmed: usize, total: usize) -> Message {
    let en = reason.map_or(String::new(), |r| format!("{} ", r.en));
    let zh = reason.map_or(String::new(), |r| {
        format!("{}。", r.zh.trim_end_matches('。'))
    });
    Message::formatted(
        format!("{en}Confirmed {confirmed} / {total} characters. Kept the rest. Check your phone before sending again."),
        format!("{zh}已确认 {confirmed} / {total} 个字符。已保留未确认部分，请核对手机后再发送。")
    )
}

pub fn flashed(version: &str, port: &str) -> Message {
    Message::formatted(
        format!("Installed and verified Tapveo {version} · {port}"),
        format!("已更新并验证 Tapveo {version} · {port}"),
    )
}

pub fn diagnostic(error: &anyhow::Error) -> Option<Message> {
    if let Some(message) = error.downcast_ref::<Message>() {
        return Some(message.clone());
    }
    if let Some(iphone_mcp_link::LinkError::BadCommand(reason)) = error.downcast_ref() {
        return known(reason);
    }
    known(&error.to_string())
}

pub fn from_error(error: &anyhow::Error) -> Message {
    diagnostic(error).unwrap_or(FAILED)
}

pub fn receiver_failure(error: &anyhow::Error) -> Message {
    error
        .downcast_ref::<Message>()
        .cloned()
        .unwrap_or(RECEIVER_FAILED)
}

// Receiver events can come from a background process launched by an older
// desktop. Translate at the IPC boundary, keeping its wire format unchanged.
pub fn receiver_event(error: &str) -> Message {
    match error.split_once(" · ") {
        Some(("AirPlay 连接失败", reason)) if reason.starts_with("crypto error: pairing") => {
            Message::new(
                "AirPlay pairing failed. Check the PIN and reconnect.",
                "AirPlay 配对失败，请核对配对码后重新连接。",
            )
        }
        Some(("AirPlay 连接失败", _)) => Message::new(
            "AirPlay connection failed. Check the network and reconnect.",
            "AirPlay 连接失败，请检查网络后重新连接。",
        ),
        Some(("视频解码失败", reason)) => {
            if let Some(message) = known(reason) {
                return message;
            }
            if let Some((w, h)) = reason
                .strip_prefix("不支持的画面尺寸 ")
                .and_then(|size| size.split_once(" × "))
                .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
            {
                return Message::formatted(
                    format!("Unsupported video size {w} × {h}"),
                    format!("不支持的画面尺寸 {w} × {h}"),
                );
            }
            Message::new(
                "Video decoding failed. Reconnect using H.264 mirroring.",
                "视频解码失败，请使用 H.264 镜像重新连接。",
            )
        }
        _ => RECEIVER_FAILED,
    }
}

pub fn field_limit(field: &Message, limit: usize) -> Message {
    Message::formatted(
        format!("{} must be at most {limit} UTF-8 bytes.", field.en),
        format!("{}最多 {limit} 个 UTF-8 字节", field.zh),
    )
}

pub fn control_characters(field: &Message) -> Message {
    Message::formatted(
        format!("{} cannot contain control characters.", field.en),
        format!("{}不能包含控制字符", field.zh),
    )
}

pub fn field_failed(field: &Message) -> Message {
    Message::formatted(
        format!(
            "{} could not be saved. Settings may be incomplete. Set up Wi-Fi again.",
            field.en
        ),
        format!("写入{}失败，配置可能只保存了一部分。请重新配网", field.zh),
    )
}

pub fn wifi_pending(wifi: &str, tcp: &str, reason: &str) -> Message {
    let en = Language::English.labels();
    let zh = Language::Chinese.labels();
    let reason = reason
        .parse::<u16>()
        .map_or_else(|_| "–".to_owned(), |n| n.to_string());
    Message::formatted(
        format!("Settings saved. Connection not confirmed. Wi-Fi {}, TCP {}, disconnect reason {reason}. Check the 2.4 GHz network and password.", en.board_state(wifi), en.board_state(tcp)),
        format!("已写入配置，尚未确认入网。Wi-Fi {}，TCP {}，断开原因 {reason}。请检查 2.4 GHz 网络和密码", zh.board_state(wifi), zh.board_state(tcp)),
    )
}

pub fn version_mismatch(version: &str) -> Message {
    Message::formatted(
        format!(
            "Flash verified, but the device reports version {version}. Check the boot partition."
        ),
        format!("写入校验通过，但设备报告的版本为 {version}。请检查启动分区"),
    )
}

pub fn invalid_profile(width: u32, height: u32) -> Message {
    Message::formatted(
        format!("Invalid calibration. Check profiles/{width}x{height}.toml."),
        format!("该分辨率的标定参数无效，请检查 profiles/{width}x{height}.toml"),
    )
}

pub fn receiver_exit(status: std::process::ExitStatus) -> Message {
    Message::formatted(
        format!("Receiver failed to start ({status}). Check the AirPlay ports."),
        format!("接收器启动失败 ({status})，请检查 AirPlay 端口"),
    )
}

pub fn saved_profile(w: u32, h: u32) -> Message {
    Message::formatted(
        format!("Saved profile ({w} × {h})"),
        format!("已保存档案 ({w} × {h})"),
    )
}

pub fn estimated_size(w: u32, h: u32) -> Message {
    Message::formatted(
        format!("Estimated ({w} × {h})"),
        format!("自动估算 ({w} × {h})"),
    )
}
