# 安全替换 plan7.md 中的旧铁律引用（UTF-8 编码保障）
$path = 'F:\datachain\pks-db\plans\plan7.md'

# 用 .NET API 以 UTF-8 读取
$content = [System.IO.File]::ReadAllText($path, [System.Text.Encoding]::UTF8)

# 替换旧值
$old = '1. 项目 17 条铁律（文件 ≤300、函数 ≤30、PksResult、禁止重复造轮子、写代码前查余量、测试分离、测试编写规范等）'
$new = '1. 项目 21 条铁律（文件 ≤400/600、函数 ≤50 行 AND 圈复杂度 ≤10、PksResult、禁止重复造轮子、写代码前查余量、测试分离、测试编写规范、CI 强制、错误链 Display/Debug 分离、环境变量覆盖、注释密度、代码重复度等）'

if ($content.Contains($old)) {
    $content = $content.Replace($old, $new)
    # 用 .NET API 以 UTF-8（无 BOM）写入
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($path, $content, $utf8NoBom)
    Write-Host "SUCCESS: plan7.md updated"
} else {
    Write-Host "ERROR: old string not found"
}
