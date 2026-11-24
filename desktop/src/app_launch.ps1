$ProgressPreference = 'SilentlyContinue'

# 先统一全半角、分隔符和大小写，再把请求名称与系统搜索结果比较。
function Normalize-Label([string] $label) {
    return ($label.Normalize([Text.NormalizationForm]::FormKC) -replace '[^\p{L}\p{N}]', '').ToLowerInvariant()
}

function Get-Sha256([byte[]] $bytes) {
    $hash = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($hash.ComputeHash($bytes)) }
    finally { $hash.Dispose() }
}

function Compare-OneEdit([string] $first, [string] $second) {
    if ($first.Length -gt $second.Length) { $first, $second = $second, $first }
    if ($first.Length -lt 4 -or $second.Length - $first.Length -gt 1) { return $false }
    $different = 0
    $skipped = 0
    for ($i = 0; $i -lt $first.Length; $i++) {
        if ($first[$i] -eq $second[$i + $skipped]) { continue }
        $different++
        if ($different -gt 1) { return $false }
        if ($second.Length -gt $first.Length) {
            $skipped = 1
            if ($first[$i] -ne $second[$i + 1]) { return $false }
        }
    }
    return $true
}

function Find-Shortcuts([string[]] $roots, [int] $priority) {
    foreach ($root in ($roots | Where-Object { $_ } | Sort-Object -Unique)) {
        Get-ChildItem -LiteralPath $root -File -Recurse:($priority -eq 1) -ErrorAction SilentlyContinue |
            Where-Object { $_.Extension -in '.lnk', '.url' -and -not ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) } |
            ForEach-Object {
                [pscustomobject]@{ Label = $_.BaseName.Trim(); Source = $_.FullName; Kind = $_.Extension; Priority = $priority }
            }
    }
}

function Resolve-Name {
    $entries = @(
        Find-Shortcuts @([Environment]::GetFolderPath('DesktopDirectory'), [Environment]::GetFolderPath('CommonDesktopDirectory')) 0
        Find-Shortcuts @([Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('CommonPrograms')) 1
        Get-StartApps -ErrorAction SilentlyContinue | ForEach-Object {
            [pscustomobject]@{ Label = ([string]$_.Name).Trim(); Source = [string]$_.AppID; Kind = 'registered'; Priority = 2 }
        }
    )
    $names = @($request.name)
    if ($request.wechat) { $names += @('WeChat', 'Weixin') }
    $matches = @($entries | Where-Object { $_.Label -in $names })
    if (!$matches.Count) {
        $key = Normalize-Label $request.name
        if (!$key.Length) { throw '请输入有效的应用名称。' }
        $matches = @($entries | Where-Object { (Normalize-Label $_.Label) -eq $key })
        if (!$matches.Count -and !$request.wechat) {
            if ($key.Length -ge 3) {
                $matches = @($entries | Where-Object { (Normalize-Label $_.Label).Contains($key) })
            }
            if (!$matches.Count -and $key.Length -ge 4) {
                $matches = @($entries | Where-Object { Compare-OneEdit $key (Normalize-Label $_.Label) })
            }
            if (@($matches | ForEach-Object { Normalize-Label $_.Label } | Sort-Object -Unique).Count -gt 1) {
                throw '有多个相近的应用，请使用桌面或开始菜单上的完整名称。'
            }
        }
    }
    if (!$matches.Count) { throw "找不到「$($request.name)」。请使用桌面快捷方式或开始菜单上的名称。" }
    $priority = ($matches | Measure-Object -Property Priority -Minimum).Minimum
    $preferred = @($matches | Where-Object { $_.Priority -eq $priority } | Sort-Object -Property Source -Unique)
    if ($preferred.Count -ne 1) { throw "找到多个「$($request.name)」的启动项，请使用能区分它们的完整名称。" }
    return $preferred[0]
}

function Resolve-Target($item) {
    $target = $item.Source
    $source = $item.Source
    $kind = 'executable'
    $parameters = ''
    $directory = ''
    $digest = ''
    if ($item.Kind -in '.lnk', '.url') {
        $file = Get-Item -LiteralPath $item.Source
        if ($file.Length -gt 65536) { throw '快捷方式内容超出 Windows 启动工具的大小限制。' }
        $digest = Get-Sha256 ([IO.File]::ReadAllBytes($item.Source))
    }
    if ($item.Kind -eq '.lnk') {
        $link = (New-Object -ComObject WScript.Shell).CreateShortcut($item.Source)
        $target = $link.TargetPath
        $parameters = [string]$link.Arguments
        $directory = [string]$link.WorkingDirectory
    } elseif ($item.Kind -eq '.url') {
        $lines = @(Get-Content -LiteralPath $item.Source | Where-Object { $_ -match '^\s*URL=' })
        if ($lines.Count -ne 1) { throw '快捷方式中的网址无效。' }
        $target = ($lines[0] -replace '^\s*URL=', '').Trim()
        $uri = $null
        if (![Uri]::TryCreate($target, [UriKind]::Absolute, [ref]$uri) -or $uri.UserInfo -or
            !($uri.Scheme -in 'http', 'https' -or $target -match '^steam://(?:rungameid|run)/\d+/?$')) {
            throw '该快捷方式使用了当前启动工具不接受的网址协议。'
        }
        $kind = 'url'
    } elseif ($target -cmatch '^[A-Za-z0-9_.-]+![A-Za-z0-9_.-]+$') {
        $kind = 'registered'
        $source = 'Windows 开始菜单'
    }
    if ($kind -eq 'executable') {
        if ($target -notmatch '^[a-zA-Z]:[\\/]' -or [IO.Path]::GetExtension($target) -ine '.exe' -or
            !(Test-Path -LiteralPath $target -PathType Leaf)) { throw 'Windows 启动项没有指向现存的本机可执行程序。' }
        $file = [IO.Path]::GetFileName($target)
        if ($file -in 'cmd.exe', 'powershell.exe', 'pwsh.exe', 'wscript.exe', 'cscript.exe', 'mshta.exe', 'rundll32.exe', 'regsvr32.exe', 'msiexec.exe', 'explorer.exe') {
            throw '该快捷方式指向命令解释器或系统执行入口。'
        }
        if ($directory -notmatch '^[a-zA-Z]:[\\/]' -or !(Test-Path -LiteralPath $directory -PathType Container)) {
            $directory = [IO.Path]::GetDirectoryName($target)
        }
    }
    if ($request.wechat -and ($kind -ne 'executable' -or [IO.Path]::GetFileName($target) -notin 'Weixin.exe','WeChat.exe')) {
        throw '找到的启动项没有指向微信客户端。'
    }
    return [ordered]@{ label=$item.Label; source=$source; target=$target; arguments=$parameters; directory=$directory; kind=$kind; digest=$digest }
}

try {
    $entry = Resolve-Name
    $launch = Resolve-Target $entry
    $identity = $launch | ConvertTo-Json -Compress
    $fingerprint = Get-Sha256 ([Text.Encoding]::UTF8.GetBytes($identity))
    if ($null -eq $request.expected) {
        $launch.fingerprint = $fingerprint
        $launch | ConvertTo-Json -Compress
        return
    }
    if ($request.expected -cne $fingerprint) { throw '启动目标从审批后已改变，请重新发起请求。' }
    if ($launch.kind -eq 'registered') {
        Start-Process -FilePath (Join-Path $env:SystemRoot 'explorer.exe') -ArgumentList "shell:AppsFolder\$($launch.target)"
    } elseif ($launch.kind -eq 'url') {
        Start-Process -FilePath $launch.target
    } else {
        $options = @{ FilePath=$launch.target; WorkingDirectory=$launch.directory }
        if ($launch.arguments) { $options.ArgumentList = $launch.arguments }
        Start-Process @options
    }
    Write-Output "已向 Windows 提交打开「$($launch.label)」的请求。"
} catch {
    Write-Output $_.Exception.Message
    exit 1
}
