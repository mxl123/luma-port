# PowerShell 7. Run the packaged Windows app without opening a board or reading the phone screen.
param([Parameter(Mandatory=$true)][string]$Exe)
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
