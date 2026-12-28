# PowerShell 7. Run the packaged Windows app without opening a board or reading the phone screen.
param([Parameter(Mandatory=$true)][string]$Exe, [switch]$CheckWindow, [switch]$CheckRestart)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path -LiteralPath $Exe).Path
if ((Get-Process -Name LumaPort,LumaPort-Receiver -ErrorAction SilentlyContinue) -or
    (Get-NetTCPConnection -LocalPort 47100 -State Listen -ErrorAction SilentlyContinue)) {
    throw "An existing desktop, receiver or AirPlay listener is active. Skipping the smoke test."
}
$config = Join-Path $HOME '.config/lumaport/settings.json'
$endpoint = Join-Path $HOME '.config/lumaport/receiver.json'
if (Test-Path -LiteralPath $config) {
    try {
        $savedBoard = (Get-Content -Raw -LiteralPath $config | ConvertFrom-Json).reconnect
    } catch {
        throw 'Cannot verify that board auto-reconnect is off. Use an isolated test profile.'
    }
    if ($null -ne $savedBoard) {
        throw 'This profile would reconnect a board. Run the smoke test in an isolated test profile.'
    }
}
# A visible input-method window can be picked as Process.MainWindowHandle.
# Only address the titled, visible desktop window in the process we started.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class LumaPortDesktop {
    delegate bool EnumCallback(IntPtr hwnd, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumCallback callback, IntPtr data);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    static extern int GetWindowTextW(IntPtr hwnd, StringBuilder title, int capacity);
    [DllImport("user32.dll", ExactSpelling = true)]
    static extern bool PostMessageW(IntPtr hwnd, uint message, IntPtr w, IntPtr l);

    public static IntPtr Find(uint pid) {
        IntPtr result = IntPtr.Zero;
        EnumWindows((hwnd, _) => {
            GetWindowThreadProcessId(hwnd, out uint owner);
            if (owner != pid || !IsWindowVisible(hwnd)) return true;
            var title = new StringBuilder(128);
            GetWindowTextW(hwnd, title, title.Capacity);
            if (title.ToString() != "LumaPort · 映控") return true;
            result = hwnd;
            return false;
        }, IntPtr.Zero);
        return result;
    }

    public static bool Close(uint pid) {
        var hwnd = Find(pid);
        return hwnd != IntPtr.Zero && PostMessageW(hwnd, 0x10, IntPtr.Zero, IntPtr.Zero); // WM_CLOSE
    }
}
'@
function Start-LumaPortTestDesktop {
    # Only the test app inherits CI. Restore the caller's environment even
    # when the desktop cannot start.
    $previous = $env:CI
    try {
        $env:CI = 'true'
        Start-Process -FilePath $binary -WindowStyle Normal -PassThru
    } finally {
        $env:CI = $previous
    }
}
$process = Start-LumaPortTestDesktop
$http = [Net.Http.HttpClient]::new()
$http.Timeout = [TimeSpan]::FromSeconds(3)
$http.DefaultRequestHeaders.Add("Accept", "application/json, text/event-stream")
function Invoke-LumaPortRpc([string]$Method, [hashtable]$Parameters) {
    $packet = @{jsonrpc='2.0'; id=1; method=$Method; params=$Parameters} | ConvertTo-Json -Depth 6 -Compress
    $content = [Net.Http.StringContent]::new($packet, [Text.Encoding]::UTF8, 'application/json')
    try {
        $response = $http.PostAsync($uri, $content).GetAwaiter().GetResult()
        if ([int]$response.StatusCode -ne 200) { throw "HTTP status $([int]$response.StatusCode)" }
        $message = $response.Content.ReadAsStringAsync().GetAwaiter().GetResult() | ConvertFrom-Json
        if ($message.error -or $message.result.isError) { throw "RPC method $Method failed" }
        return $message.result
    } finally {
        $content.Dispose()
    }
}
try {
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    do {
        Start-Sleep -Milliseconds 250
        if ($process.HasExited) { throw "Startup exited with $($process.ExitCode)" }
        if (!(Test-Path -LiteralPath $config) -or !(Test-Path -LiteralPath $endpoint)) { continue }
        try {
            $settings = Get-Content -Raw -LiteralPath $config | ConvertFrom-Json | Select-Object port,mcp_key
            $bridge = Get-Content -Raw -LiteralPath $endpoint | ConvertFrom-Json | Select-Object pid,port
        } catch {
            throw 'Could not read LumaPort settings or receiver endpoint'
        }
        if ($bridge.pid -eq $process.Id) { throw 'Receiver and desktop must run in separate processes' }
        $receiver = Get-Process -Id $bridge.pid -ErrorAction SilentlyContinue
        if ($receiver.ProcessName -ne 'LumaPort-Receiver') { continue }
        $listening = Get-NetTCPConnection -OwningProcess $process.Id,$receiver.Id -State Listen -ErrorAction SilentlyContinue
        $mcp = $listening | Where-Object { $_.OwningProcess -eq $process.Id -and $_.LocalAddress -eq '127.0.0.1' -and $_.LocalPort -eq $settings.port }
        $air = $listening | Where-Object { $_.OwningProcess -eq $receiver.Id -and $_.LocalAddress -eq '127.0.0.1' -and $_.LocalPort -eq 47100 }
        $ipc = $listening | Where-Object { $_.OwningProcess -eq $receiver.Id -and $_.LocalAddress -eq '127.0.0.1' -and $_.LocalPort -eq $bridge.port }
    } until (($mcp -and $air -and $ipc) -or [DateTime]::UtcNow -ge $deadline)
    if (!$mcp -or !$air -or !$ipc) { throw 'Expected desktop MCP, receiver AirPlay and loopback listeners were not found' }
    $udp = Get-NetUDPEndpoint -OwningProcess $receiver.Id -ErrorAction SilentlyContinue
    if (@($listening) + @($udp) | Where-Object { $_ -and $_.LocalAddress -notin '127.0.0.1','::1' }) {
        throw 'Smoke test exposed a non-loopback listener'
    }
    # Keep the process handle for exit-code checks even if the receiver exits first.
    $null = $receiver.Handle
    $uri = "http://127.0.0.1:$($settings.port)/mcp/$($settings.mcp_key)"
    $init = Invoke-LumaPortRpc initialize @{protocolVersion='2025-06-18';capabilities=@{};clientInfo=@{name='desktop-test';version='1'}}
    if ($init.serverInfo.name -ne 'lumaport') { throw 'Unexpected server name' }
    $tools = (Invoke-LumaPortRpc 'tools/list' @{}).tools
    if ($tools.Count -ne 19 -or 'set_screen_size' -notin $tools.name -or
        'tap' -notin $tools.name -or 'verify_pointer' -notin $tools.name) { throw 'Unexpected tools/list' }
    $info = Invoke-LumaPortRpc 'tools/call' @{name='screen_info';arguments=@{}}
    $screen = $info.content[0].text | ConvertFrom-Json
    if (!$screen.width -or !$screen.height) { throw 'Invalid screen_info' }
    if ($CheckWindow) {
        # Only query the window started by this script. No cursor movement, clicks
        # or screen capture. Ask USER32 what the actual top-level window returns.
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class LumaPortWindowTest {
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int X, Y, Width, Height; }
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr hwnd, ref Point point);
    [DllImport("user32.dll")] static extern bool IsZoomed(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr mode);
    [DllImport("user32.dll", ExactSpelling = true)]
    static extern IntPtr SendMessageTimeoutW(IntPtr hwnd, uint message, IntPtr w,
        IntPtr l, uint flags, uint milliseconds, out UIntPtr result);

    static void Hit(IntPtr hwnd, string name, int x, int y, uint expected) {
        Point p = new Point { X=x, Y=y };
        if (!ClientToScreen(hwnd, ref p)) throw new Exception("Cannot map " + name);
        IntPtr coordinates = new IntPtr((p.X & 65535) | (p.Y << 16));
        UIntPtr code;
        if (SendMessageTimeoutW(hwnd, 0x84, IntPtr.Zero, coordinates, 2, 2000, out code) == IntPtr.Zero)
            throw new Exception("WM_NCHITTEST failed for " + name);
        if (code.ToUInt64() != expected)
            throw new Exception(name + ": expected " + expected + ", got " + code);
    }

    public static string Check(IntPtr hwnd) {
        IntPtr previous = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect rect;
            uint dpi = GetDpiForWindow(hwnd);
            if (dpi == 0 || !GetClientRect(hwnd, out rect))
                throw new Exception("Missing LumaPort client window");
            int w = rect.Width, h = rect.Height;
            Func<int, int> px = n => (int)Math.Round(n * dpi / 96.0);
            int y = px(24);
            // HTCAPTION=2, HTCLIENT=1, HTMAXBUTTON=9, HTTOPLEFT=13, HTBOTTOMRIGHT=17.
            Hit(hwnd, "title drag", px(170), y, 2);
            Hit(hwnd, "board", w-px(280), y, 1);
            Hit(hwnd, "settings", w-px(190), y, 1);
            Hit(hwnd, "minimize", w-px(115), y, 1);
            Hit(hwnd, "maximize/snap", w-px(69), y, 9);
            Hit(hwnd, "close", w-px(23), y, 1);
            Hit(hwnd, "preview", w/2, h/2, 1);
            if (!IsZoomed(hwnd)) {
                Hit(hwnd, "upper left grip", 1, 1, 13);
                Hit(hwnd, "lower right grip", w-2, h-2, 17);
            }
            return "Native window hit tests passed at " + w + "x" + h + ", " + dpi + " DPI";
        } finally {
            if (previous != IntPtr.Zero) SetThreadDpiAwarenessContext(previous);
        }
    }
}
'@
        [LumaPortWindowTest]::Check([LumaPortDesktop]::Find($process.Id))
    }
    if ($CheckRestart) {
        # No phone is streaming in this test. Reopen within the idle grace period.
        $first = $process.Id
        if (![LumaPortDesktop]::Close($first) -or !$process.WaitForExit(10000) -or $process.ExitCode -ne 0) {
            throw 'First desktop could not close cleanly'
        }
        $process = Start-LumaPortTestDesktop
        $deadline = [DateTime]::UtcNow.AddSeconds(15)
        do {
            Start-Sleep -Milliseconds 100
            if ($process.HasExited -or $receiver.HasExited) { throw 'Desktop or original receiver exited during restart' }
            $link = Get-NetTCPConnection -State Established -OwningProcess $process.Id -RemoteAddress '127.0.0.1' -RemotePort $bridge.port -ErrorAction SilentlyContinue
            $window = [LumaPortDesktop]::Find($process.Id)
        } until (($link -and $window -ne [IntPtr]::Zero) -or [DateTime]::UtcNow -ge $deadline)
        if (!$link -or $window -eq [IntPtr]::Zero -or $first -eq $process.Id) {
            throw 'New desktop did not connect to the original receiver'
        }
        $again = Invoke-LumaPortRpc initialize @{protocolVersion='2025-06-18';capabilities=@{};clientInfo=@{name='restart-test';version='1'}}
        if ($again.serverInfo.name -ne 'lumaport') { throw 'MCP did not restart' }
        Write-Output "Desktop restarted ($first to $($process.Id)) with the same receiver ($($receiver.Id))"
    }
    $process.Refresh()
    Write-Output "MCP ready with $($tools.Count) tools, separate AirPlay receiver listening, desktop working set $([Math]::Round($process.WorkingSet64/1MB,1)) MiB"
} finally {
    $http.Dispose()
    if (!$process.HasExited) {
        if (![LumaPortDesktop]::Close($process.Id)) { throw 'Cannot send the close request to the test window' }
        if (!$process.WaitForExit(10000)) { throw 'Application did not exit after closing the window' }
    }
}
if ($process.ExitCode -ne 0) { throw "Non-zero exit $($process.ExitCode)" }
if (!$receiver.WaitForExit(15000)) { throw 'Idle receiver did not exit after the desktop closed' }
if ($receiver.ExitCode -ne 0 -or (Test-Path -LiteralPath $endpoint)) { throw 'Receiver shutdown was incomplete' }
Write-Output 'Clean shutdown'
