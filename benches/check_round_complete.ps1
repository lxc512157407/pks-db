# 归档防误判校验：本轮日志是否含完成标记（UTF-8）。
# 用法: check_round_complete.ps1 <log路径>；退出码 0=完整轮，1=partial。
param(
    [Parameter(Mandatory = $true)]
    [string]$LogPath
)

if (-not (Test-Path -LiteralPath $LogPath)) {
    Write-Output "log-missing"
    exit 1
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
