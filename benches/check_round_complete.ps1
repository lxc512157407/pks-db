# 归档防误判校验：本轮日志是否含完成标记（UTF-8）。
# 用法: check_round_complete.ps1 <log路径或通配>；退出码 0=完整轮，1=partial。
# 通配回退：bat 经 cmd→powershell 传含中文的路径会被 ANSI 码页转坏
# （Test-Path 假阴性 → 完整轮被误判 partial，2026-08-26 实证），
# 故 bat 传 ASCII 通配（main_sf05_run<N>_*.log），本脚本取最新匹配。
param(
    [Parameter(Mandatory = $true)]
    [string]$LogPath
)

if (-not (Test-Path -LiteralPath $LogPath)) {
    # 通配回退：仅当参数含通配符时尝试；纯字面路径失败仍报 log-missing
    if ($LogPath -match '[\*\?\[]') {
        $resolved = Get-Item $LogPath -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if ($null -ne $resolved) {
            $LogPath = $resolved.FullName
        } else {
            Write-Output "log-missing"
            exit 1
        }
    } else {
        Write-Output "log-missing"
        exit 1
    }
}
# 标记用码点构造，避免脚本经不同代码页转码后字面量损坏
$marker = -join ([char]0x57FA, [char]0x51C6, [char]0x5B8C, [char]0x6210) # 基准完成
$hit = Select-String -LiteralPath $LogPath -Pattern $marker -Encoding utf8 -Quiet
if ($hit) {
    Write-Output "complete"
    exit 0
} else {
    Write-Output "partial"
    exit 1
}
