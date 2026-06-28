# 以 UTF-8 读取损坏的 plan4.md，输出到临时文件
$path = 'plans\plan4.md'
$outPath = 'plans\plan4_recovered.md'

# 用 UTF-8 读取
$content = [System.IO.File]::ReadAllText($path, [System.Text.Encoding]::UTF8)

# 统计损坏的 '?' 数量（0x3F 在中文上下文中通常代表损坏的字节）
$questionCount = ($content.ToCharArray() | Where-Object { $_ -eq '?' }).Count
Write-Host "Total '?' characters: $questionCount"
Write-Host "Total characters: $($content.Length)"

# 输出前 20 行看看
$lines = $content -split "`n"
Write-Host "Total lines: $($lines.Count)"
Write-Host "`n--- First 20 lines ---"
for ($i = 0; $i -lt 20 -and $i -lt $lines.Count; $i++) {
    Write-Host "$($i+1): $($lines[$i])"
}
