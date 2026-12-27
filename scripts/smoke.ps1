# PowerShell 7. Run the packaged Windows app without opening a board or reading the phone screen.
param([Parameter(Mandatory=$true)][string]$Exe, [switch]$CheckWindow)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path -LiteralPath $Exe).Path
if (Get-Process -Name LumaPort -ErrorAction SilentlyContinue) {
    throw "Close the existing LumaPort window before running this test."
}
$config = Join-Path $HOME '.config/lumaport/settings.json'
$process = Start-Process -FilePath $binary -WindowStyle Normal -PassThru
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
        if (Test-Path $config) {
            $settings = Get-Content -Raw -LiteralPath $config | ConvertFrom-Json
            $listening = Get-NetTCPConnection -OwningProcess $process.Id -State Listen -ErrorAction SilentlyContinue
            $mcp = $listening | Where-Object { $_.LocalAddress -eq '127.0.0.1' -and $_.LocalPort -eq $settings.port }
            $air = $listening | Where-Object { $_.LocalPort -eq 47100 }
        }
    } until (($mcp -and $air) -or [DateTime]::UtcNow -ge $deadline)
    if (!$mcp -or !$air) { throw "Expected MCP and AirPlay listeners were not found" }
    $uri = "http://127.0.0.1:$($settings.port)/mcp/$($settings.mcp_key)"
    $init = Invoke-LumaPortRpc initialize @{protocolVersion='2025-06-18';capabilities=@{};clientInfo=@{name='desktop-test';version='1'}}
    if ($init.serverInfo.name -ne 'lumaport') { throw 'Unexpected server name' }
    $tools = (Invoke-LumaPortRpc 'tools/list' @{}).tools
    if ($tools.Count -ne 18 -or 'set_screen_size' -notin $tools.name -or 'tap' -notin $tools.name) { throw 'Unexpected tools/list' }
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
        $process.Refresh()
        [LumaPortWindowTest]::Check($process.MainWindowHandle)
    }
    $process.Refresh()
    Write-Output "MCP ready with $($tools.Count) tools, AirPlay listening, working set $([Math]::Round($process.WorkingSet64/1MB,1)) MiB"
} finally {
    $http.Dispose()
    if (!$process.HasExited) {
        $process.Refresh()
        if (!$process.CloseMainWindow()) { throw 'Cannot send the close request to the test window' }
        if (!$process.WaitForExit(10000)) { throw 'Application did not exit after closing the window' }
    }
}
if ($process.ExitCode -ne 0) { throw "Non-zero exit $($process.ExitCode)" }
Write-Output 'Clean shutdown'
