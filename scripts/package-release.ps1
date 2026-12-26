#Requires -Version 5.1
<#
.SYNOPSIS
    组装 deskrawl_auto 的 Windows x64 发布包（docs/app-spec.md 第 6 节，流程见 docs/release.md）。

.DESCRIPTION
    要求工作区干净。依次运行全部质量门槛、release 构建，组装
    dist/deskrawl_auto-<版本>-windows-x64/，生成 THIRD_PARTY_LICENSES.md，打成 zip，
    并写出覆盖 zip 的 dist/SHA256SUMS。不签名：维护者另行运行 deskrawl-adapt release-sign。

    本文件含中文，须保存为带 BOM 的 UTF-8，Windows PowerShell 5 才能正确读取。
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
$Target = 'x86_64-pc-windows-msvc'
$ShippedPackages = @('deskrawl-app', 'deskrawl-adapt-cli', 'deskrawl-executor')
$Binaries = @('deskrawl_auto.exe', 'deskrawl-adapt.exe', 'deskrawl_executor.dll')
$Documents = @('LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'README.md', 'README.en.md', 'CHANGELOG.md')
$OptionalDocuments = @('README.en.md')
$LicenseFilePattern = '^(licen[cs]e|copying|unlicense|notice)'
# crate 未随包附带许可证文件时，MIT 标准文本的版权行；以下四项已按上游仓库 LICENSE 核对（P-004）。
$MitCopyrightOverrides = @{
    'webview2-com'       = 'Copyright (c) 2021 Bill Avery'
    'webview2-com-sys'   = 'Copyright (c) 2021 Bill Avery'
    'webview2-com-macros' = 'Copyright (c) 2021 Bill Avery'
    'iced-x86'           = 'Copyright (C) 2018-present iced project and contributors'
}
$Utf8 = New-Object System.Text.UTF8Encoding($false)

# 原生命令（cargo metadata 等）以 UTF-8 输出；Windows PowerShell 5 默认按控制台代码页解码，
# 富依赖图中的中文描述会被错误解码，导致 ConvertFrom-Json 失败。脚本期间统一按 UTF-8 解码，
# 结束时恢复；没有控制台句柄时设置会失败，忽略即可（此时输出也不会被截获）。
$previousOutputEncoding = $null
try {
    $previousOutputEncoding = [Console]::OutputEncoding
    [Console]::OutputEncoding = $Utf8
} catch {
    $previousOutputEncoding = $null
}

$MitText = @'
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
'@

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

# Windows PowerShell 5 在标准错误被重定向时会把原生命令的 stderr 行当作错误记录，
# 在 Stop 模式下会直接中止；这里临时改为 Continue，只按退出码判断成败。
function Invoke-Native {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$File,
        [string[]]$Arguments = @()
    )
    Write-Step $Name
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $File @Arguments | Out-Host
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
    }
    if ($code -ne 0) {
        throw "$Name 失败（退出码 $code）。"
    }
}

function Get-NativeOutput {
    param(
        [Parameter(Mandatory)][string]$File,
        [string[]]$Arguments = @()
    )
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & $File @Arguments 2>$null
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
    }
    if ($code -ne 0) {
        throw "$File $($Arguments -join ' ') 失败（退出码 $code）。"
    }
    return ($output -join "`n")
}

function Assert-CleanWorktree([string]$When) {
    $status = Get-NativeOutput -File 'git' -Arguments @('status', '--porcelain', '--untracked-files=normal')
    if ($status.Trim().Length -ne 0) {
        throw "工作区不干净（$When），请先提交或清理以下改动：`n$status"
    }
}

function ConvertTo-LfText([string]$Text) {
    return ($Text -replace "`r`n", "`n" -replace "`r", "`n").TrimEnd()
}

function Get-Sha256([byte[]]$Bytes) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        return ([System.BitConverter]::ToString($sha.ComputeHash($Bytes)) -replace '-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function Get-Fence([string]$Text) {
    $longest = 2
    foreach ($match in [regex]::Matches($Text, '`+')) {
        if ($match.Length -gt $longest) {
            $longest = $match.Length
        }
    }
    return ('`' * ($longest + 1))
}

function Format-Cell([string]$Text) {
    if ([string]::IsNullOrWhiteSpace($Text)) {
        return '—'
    }
    return ($Text -replace '\|', '\|' -replace "[`r`n]+", ' ').Trim()
}

# 发布的两个可执行文件在 Windows 目标上的全部普通与构建依赖（不含 dev 依赖与工作区自身）。
function Get-ShippedDependencies($Metadata) {
    $workspace = @{}
    foreach ($id in $Metadata.workspace_members) {
        $workspace[$id] = $true
    }
    $packages = @{}
    foreach ($package in $Metadata.packages) {
        $packages[$package.id] = $package
    }
    $nodes = @{}
    foreach ($node in $Metadata.resolve.nodes) {
        $nodes[$node.id] = $node
    }
    $seen = @{}
    $queue = New-Object System.Collections.Queue
    foreach ($package in $Metadata.packages) {
        if ($ShippedPackages -contains $package.name -and $workspace[$package.id]) {
            $seen[$package.id] = $true
            $queue.Enqueue($package.id)
        }
    }
    if ($queue.Count -ne $ShippedPackages.Count) {
        throw "cargo metadata 中找不到全部发布包：$($ShippedPackages -join '、')。"
    }
    while ($queue.Count -gt 0) {
        $id = $queue.Dequeue()
        foreach ($dep in $nodes[$id].deps) {
            $shipped = $false
            foreach ($kind in $dep.dep_kinds) {
                if ($null -eq $kind.kind -or $kind.kind -eq 'build') {
                    $shipped = $true
                }
            }
            if ($shipped -and -not $seen.ContainsKey($dep.pkg)) {
                $seen[$dep.pkg] = $true
                $queue.Enqueue($dep.pkg)
            }
        }
    }
    $sorted = New-Object 'System.Collections.Generic.SortedDictionary[string,object]' ([System.StringComparer]::Ordinal)
    foreach ($id in $seen.Keys) {
        if (-not $workspace[$id]) {
            $package = $packages[$id]
            $sorted.Add("$($package.name) $($package.version) $id", $package)
        }
    }
    return , @($sorted.Values)
}

# 每个依赖的许可证文本：crate 目录下的许可证文件、LICENSES/ 目录与 license-file 字段；
# crate 未附带任何文件时，MIT 依赖使用标准文本并以 Cargo.toml 的 authors 作为版权人，
# 其他情况直接报错，保证不遗漏。
function Get-LicenseTexts($Package) {
    $dir = Split-Path -Parent $Package.manifest_path
    $files = New-Object 'System.Collections.Generic.List[string]'
    foreach ($file in Get-ChildItem -LiteralPath $dir -File) {
        if ($file.Name -match $LicenseFilePattern) {
            $files.Add($file.FullName)
        }
    }
    $licensesDir = Join-Path $dir 'LICENSES'
    if (Test-Path -LiteralPath $licensesDir -PathType Container) {
        foreach ($file in Get-ChildItem -LiteralPath $licensesDir -File) {
            $files.Add($file.FullName)
        }
    }
    if ($Package.license_file) {
        $declared = [System.IO.Path]::GetFullPath((Join-Path $dir $Package.license_file))
        if (-not (Test-Path -LiteralPath $declared -PathType Leaf)) {
            throw "$($Package.name) $($Package.version) 声明的 license-file 不存在：$declared"
        }
        if (-not ($files | Where-Object { $_.Equals($declared, [System.StringComparison]::OrdinalIgnoreCase) })) {
            $files.Add($declared)
        }
    }
    $files.Sort([System.StringComparer]::OrdinalIgnoreCase)
    $texts = New-Object 'System.Collections.Generic.List[object]'
    foreach ($path in $files) {
        $text = ConvertTo-LfText ([System.IO.File]::ReadAllText($path, $Utf8))
        $relative = if ($path.StartsWith($dir + '\', [System.StringComparison]::OrdinalIgnoreCase)) {
            $path.Substring($dir.Length + 1) -replace '\\', '/'
        } else {
            Split-Path -Leaf $path
        }
        $texts.Add([pscustomobject]@{ Source = $relative; Text = $text })
    }
    if ($texts.Count -eq 0) {
        if ($Package.license -notmatch '\bMIT\b') {
            throw "$($Package.name) $($Package.version)（$($Package.license)）没有随 crate 附带许可证文件，无法生成全文。"
        }
        $authors = @($Package.authors | Where-Object { $_ }) -join ', '
        if ($MitCopyrightOverrides.ContainsKey($Package.name)) {
            $copyright = $MitCopyrightOverrides[$Package.name]
            $note = 'crate 未附带许可证文件：MIT 标准文本，版权行取自上游仓库 LICENSE（P-004 核对）'
        } elseif ($authors) {
            $copyright = "Copyright (c) $authors"
            $note = 'crate 未附带许可证文件：MIT 标准文本，版权人取自 Cargo.toml 的 authors'
        } elseif ($Package.repository) {
            $copyright = "Copyright (c) $($Package.name) contributors ($($Package.repository))"
            $note = 'crate 未附带许可证文件，也没有 authors：MIT 标准文本，版权人以仓库地址注明'
        } else {
            throw "$($Package.name) $($Package.version) 没有许可证文件、authors 与仓库地址，无法确定版权人。"
        }
        $text = "MIT License`n`n$copyright`n`n" + (ConvertTo-LfText $MitText)
        $texts.Add([pscustomobject]@{ Source = $note; Text = $text })
    }
    return , $texts.ToArray()
}

function New-ThirdPartyLicenses($Dependencies, [string]$Version) {
    $textIds = @{}
    $textList = New-Object 'System.Collections.Generic.List[object]'
    $rows = New-Object 'System.Collections.Generic.List[string]'
    foreach ($package in $Dependencies) {
        if ([string]::IsNullOrWhiteSpace($package.license) -and -not $package.license_file) {
            throw "$($package.name) $($package.version) 没有声明许可证。"
        }
        $ids = New-Object 'System.Collections.Generic.List[int]'
        foreach ($entry in Get-LicenseTexts $package) {
            $hash = Get-Sha256 ($Utf8.GetBytes($entry.Text))
            if (-not $textIds.ContainsKey($hash)) {
                $textList.Add([pscustomobject]@{
                        Text     = $entry.Text
                        Sources  = New-Object 'System.Collections.Generic.List[string]'
                        Packages = New-Object 'System.Collections.Generic.List[string]'
                    })
                $textIds[$hash] = $textList.Count
            }
            $id = $textIds[$hash]
            $record = $textList[$id - 1]
            $record.Packages.Add("$($package.name) $($package.version)（$($entry.Source)）")
            if (-not $ids.Contains($id)) {
                $ids.Add($id)
            }
        }
        $license = if ($package.license) { $package.license } else { "见 $($package.license_file)" }
        $refs = ($ids | ForEach-Object { "文本 $_" }) -join '、'
        $rows.Add("| $(Format-Cell $package.name) | $(Format-Cell $package.version) | $(Format-Cell $license) | $(Format-Cell $package.repository) | $refs |")
    }

    $out = New-Object System.Text.StringBuilder
    [void]$out.AppendLine('# 第三方许可证 / Third-party licenses')
    [void]$out.AppendLine()
    [void]$out.AppendLine("本文件由 ``scripts/package-release.ps1`` 根据 ``cargo metadata`` 生成，请勿手工编辑。范围：``deskrawl_auto`` $Version 的 ``deskrawl_auto.exe``、``deskrawl-adapt.exe`` 与 ``deskrawl_executor.dll`` 在 ``$Target`` 目标上的全部普通依赖与构建依赖（不含开发依赖），共 $($Dependencies.Count) 个。许可证全文取自各 crate 随附的文件，内容相同的文本只列一次。")
    [void]$out.AppendLine()
    [void]$out.AppendLine("Generated by ``scripts/package-release.ps1`` from ``cargo metadata``; do not edit. Covers all $($Dependencies.Count) normal and build dependencies (no dev dependencies) of ``deskrawl_auto.exe``, ``deskrawl-adapt.exe``, and ``deskrawl_executor.dll`` $Version for ``$Target``. License texts come from the files shipped in each crate; identical texts are listed once.")
    [void]$out.AppendLine()
    [void]$out.AppendLine('## 依赖 / Dependencies')
    [void]$out.AppendLine()
    [void]$out.AppendLine('| 名称 / Name | 版本 / Version | 许可证 / License | 仓库 / Repository | 全文 / Text |')
    [void]$out.AppendLine('| --- | --- | --- | --- | --- |')
    foreach ($row in $rows) {
        [void]$out.AppendLine($row)
    }
    [void]$out.AppendLine()
    [void]$out.AppendLine('## 许可证全文 / License texts')
    for ($i = 0; $i -lt $textList.Count; $i++) {
        $record = $textList[$i]
        $fence = Get-Fence $record.Text
        [void]$out.AppendLine()
        [void]$out.AppendLine("### 文本 $($i + 1)")
        [void]$out.AppendLine()
        [void]$out.AppendLine("适用于 / Used by：$($record.Packages -join '；')")
        [void]$out.AppendLine()
        [void]$out.AppendLine("${fence}text")
        [void]$out.AppendLine($record.Text)
        [void]$out.AppendLine($fence)
    }
    return ($out.ToString() -replace "`r`n", "`n")
}

function New-DeterministicZip([string]$SourceDir, [string]$EntryPrefix, [string]$ZipPath, [DateTimeOffset]$Stamp) {
    Add-Type -AssemblyName System.IO.Compression
    $files = New-Object 'System.Collections.Generic.List[string]'
    foreach ($file in Get-ChildItem -LiteralPath $SourceDir -File) {
        $files.Add($file.Name)
    }
    $files.Sort([System.StringComparer]::Ordinal)
    $stream = [System.IO.File]::Open($ZipPath, [System.IO.FileMode]::CreateNew)
    try {
        $zip = New-Object System.IO.Compression.ZipArchive($stream, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($name in $files) {
                $entry = $zip.CreateEntry("$EntryPrefix/$name", [System.IO.Compression.CompressionLevel]::Optimal)
                $entry.LastWriteTime = $Stamp
                $writer = $entry.Open()
                try {
                    $bytes = [System.IO.File]::ReadAllBytes((Join-Path $SourceDir $name))
                    $writer.Write($bytes, 0, $bytes.Length)
                } finally {
                    $writer.Dispose()
                }
            }
        } finally {
            $zip.Dispose()
        }
    } finally {
        $stream.Dispose()
    }
}

Push-Location $Root
try {
    Write-Step '检查工作区'
    Assert-CleanWorktree '开始前'
    $commit = Get-NativeOutput -File 'git' -Arguments @('rev-parse', 'HEAD')
    $commitTime = [long](Get-NativeOutput -File 'git' -Arguments @('log', '-1', '--format=%ct'))

    Invoke-Native -Name 'cargo fmt' -File 'cargo' -Arguments @('fmt', '--all', '--check')
    Invoke-Native -Name 'cargo clippy' -File 'cargo' -Arguments @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
    Invoke-Native -Name 'cargo test' -File 'cargo' -Arguments @('test', '--workspace', '--locked')
    Invoke-Native -Name 'cargo build --release --workspace' -File 'cargo' -Arguments @('build', '--release', '--workspace', '--locked')
    Invoke-Native -Name 'cargo deny' -File 'cargo' -Arguments @('deny', 'check')
    Invoke-Native -Name 'node --test' -File 'node' -Arguments @('--test', 'crates/deskrawl-http/web-tests/*.test.mjs')

    Write-Step '读取 cargo metadata'
    $local = Get-NativeOutput -File 'cargo' -Arguments @('metadata', '--format-version', '1', '--no-deps', '--locked') | ConvertFrom-Json
    $app = $local.packages | Where-Object { $_.name -eq 'deskrawl-app' }
    $version = $app.version

    # cargo 按修改时间判断产物是否过期；构建目录与其他检出共用时，可能把别的检出构建的
    # 可执行文件当作最新。发布构建因此每次在独立目录中从头进行。
    $packageTarget = Join-Path $local.target_directory 'package-release'
    if (Test-Path -LiteralPath $packageTarget) {
        Remove-Item -LiteralPath $packageTarget -Recurse -Force
    }
    Invoke-Native -Name 'cargo build --release（独立目录，从头构建）' -File 'cargo' -Arguments @('build', '--release', '--locked', '-p', 'deskrawl-app', '-p', 'deskrawl-adapt-cli', '-p', 'deskrawl-executor', '--target-dir', $packageTarget)
    $releaseDir = Join-Path $packageTarget 'release'
    Assert-CleanWorktree '构建之后'

    $full = Get-NativeOutput -File 'cargo' -Arguments @('metadata', '--format-version', '1', '--locked', '--filter-platform', $Target) | ConvertFrom-Json
    $dependencies = Get-ShippedDependencies $full

    $bundleName = "deskrawl_auto-$version-windows-x64"
    $dist = Join-Path $Root 'dist'
    $bundleDir = Join-Path $dist $bundleName
    $zipName = "$bundleName.zip"
    $zipPath = Join-Path $dist $zipName
    $sumsPath = Join-Path $dist 'SHA256SUMS'

    Write-Step "组装 dist/$bundleName"
    foreach ($stale in @($bundleDir, $zipPath, $sumsPath, (Join-Path $dist 'SHA256SUMS.sig'))) {
        if (Test-Path -LiteralPath $stale) {
            Remove-Item -LiteralPath $stale -Recurse -Force
        }
    }
    New-Item -ItemType Directory -Path $bundleDir -Force | Out-Null
    foreach ($binary in $Binaries) {
        $source = Join-Path $releaseDir $binary
        if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
            throw "找不到构建产物：$source"
        }
        Copy-Item -LiteralPath $source -Destination $bundleDir
    }
    $executorDll = Join-Path $bundleDir 'deskrawl_executor.dll'
    $executorHash = Get-Sha256 ([System.IO.File]::ReadAllBytes($executorDll))
    [System.IO.File]::WriteAllText((Join-Path $bundleDir 'deskrawl_executor.dll.sha256'), "$executorHash  deskrawl_executor.dll`n", $Utf8)
    foreach ($document in $Documents) {
        $source = Join-Path $Root $document
        if (Test-Path -LiteralPath $source -PathType Leaf) {
            Copy-Item -LiteralPath $source -Destination $bundleDir
        } elseif ($OptionalDocuments -notcontains $document) {
            throw "缺少文件：$document"
        }
    }

    Write-Step "生成 THIRD_PARTY_LICENSES.md（$($dependencies.Count) 个依赖）"
    $licenses = New-ThirdPartyLicenses $dependencies $version
    [System.IO.File]::WriteAllText((Join-Path $bundleDir 'THIRD_PARTY_LICENSES.md'), $licenses, $Utf8)

    Write-Step "打包 dist/$zipName"
    New-DeterministicZip $bundleDir $bundleName $zipPath ([DateTimeOffset]::FromUnixTimeSeconds($commitTime))

    Write-Step '写出 dist/SHA256SUMS'
    $hash = Get-Sha256 ([System.IO.File]::ReadAllBytes($zipPath))
    [System.IO.File]::WriteAllText($sumsPath, "$hash  $zipName`n", $Utf8)

    $rustc = Get-NativeOutput -File 'rustc' -Arguments @('-V')
    $cargo = Get-NativeOutput -File 'cargo' -Arguments @('-V')
    $size = (Get-Item -LiteralPath $zipPath).Length
    Write-Host ''
    Write-Host "提交：    $commit"
    Write-Host "工具链：  $rustc；$cargo"
    Write-Host "发布包：  $zipPath（$size 字节）"
    Write-Host "SHA256SUMS："
    Write-Host "  $hash  $zipName"
    Write-Host ''
    Write-Host '未签名。维护者签名与核对：'
    Write-Host '  deskrawl-adapt release-sign --key <私钥> --in dist/SHA256SUMS --out dist/SHA256SUMS.sig'
    Write-Host '  deskrawl-adapt release-verify --public-key <发布公钥> --in dist/SHA256SUMS --sig dist/SHA256SUMS.sig'
} finally {
    if ($null -ne $previousOutputEncoding) {
        try { [Console]::OutputEncoding = $previousOutputEncoding } catch { }
    }
    Pop-Location
}
