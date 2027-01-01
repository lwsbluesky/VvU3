param(
    [ValidateSet('Install','Reinstall','Uninstall')]
    [string]$Mode = 'Install'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$statePath = Join-Path $root 'reports/installer-smoke.json'
$registryPath = 'HKCU:/Software/Microsoft/Windows/CurrentVersion/Uninstall/VvU3'
if ($Mode -eq 'Install') {
    if (Test-Path $registryPath) { throw '已有 VvU3 安装记录；不覆盖现有安装来测试' }
    $destination = Join-Path $root ('.tools/安装测试 ' + [guid]::NewGuid().ToString('N'))
    $state = [ordered]@{ path=$destination; installed=$false; reinstalled=$false; uninstalled=$false; data_preserved=$false; files_verified=$false }
} else {
    $state = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json -AsHashtable
    $destination = $state.path
}
$resolved = [IO.Path]::GetFullPath($destination)
$allowed = [IO.Path]::GetFullPath((Join-Path $root '.tools')) + [IO.Path]::DirectorySeparatorChar
if (!$resolved.StartsWith($allowed, [StringComparison]::OrdinalIgnoreCase)) { throw '测试目录越界' }
$state | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $statePath -Encoding utf8
if ($Mode -eq 'Uninstall') {
    $process = Start-Process -FilePath (Join-Path $destination 'uninstall.exe') -ArgumentList '/S' -PassThru -Wait -WindowStyle Hidden
    if ($process.ExitCode -ne 0) { throw "卸载失败：$($process.ExitCode)" }
    if (Test-Path (Join-Path $destination 'vvu3.exe')) { throw '主程序未删除' }
    if (Test-Path $registryPath) { throw '卸载注册记录未删除' }
    if (!(Test-Path (Join-Path $destination 'user-test-sentinel.txt'))) { throw '用户额外文件被删除' }
    $state.uninstalled = $true
    $state.data_preserved = $true
} else {
    $version = (Get-Content -Raw (Join-Path $root 'src-tauri/tauri.conf.json') | ConvertFrom-Json).version
    $installer = Join-Path $root "dist/VvU3-V$version-Setup.exe"
    $process = Start-Process -FilePath $installer -ArgumentList @('/S','/NS',('/D=' + $destination)) -PassThru -Wait -WindowStyle Hidden
    if ($process.ExitCode -ne 0) { throw "安装失败：$($process.ExitCode)" }
    $files = @{
        'vvu3-ai-engine.exe'='target/release/vvu3-ai-engine.exe'
        'libmpv-2.dll'='runtime/libmpv-2.dll'
        'whisper/whisper-cli.exe'='runtime/whisper/whisper-cli.exe'
        'whisper/whisper.dll'='runtime/whisper/whisper.dll'
        'test-greeting.wav'='runtime/test-greeting.wav'
        'licenses/libmpv-build.json'='runtime/dependency.json'
        'licenses/mpv-LICENSE.GPL'='runtime/licenses/mpv-LICENSE.GPL'
        'README.md'='README.md'
        'THIRD_PARTY_NOTICES.md'='THIRD_PARTY_NOTICES.md'
    }
    # Tauri patches the installed executable's bundle marker, then restores
    # the unbundled release executable. Only this exact marker may differ.
    $encoding = [Text.Encoding]::GetEncoding(28591)
    $installedBinary = $encoding.GetString([IO.File]::ReadAllBytes((Join-Path $destination 'vvu3.exe')))
    $releaseBinary = $encoding.GetString([IO.File]::ReadAllBytes((Join-Path $root 'target/release/vvu3.exe')))
    $marker = '__TAURI_BUNDLE_TYPE_VAR_NSS'
    if ($installedBinary.IndexOf($marker, [StringComparison]::Ordinal) -lt 0 -or $installedBinary.IndexOf($marker, [StringComparison]::Ordinal) -ne $installedBinary.LastIndexOf($marker, [StringComparison]::Ordinal)) { throw '安装类型标记数量异常' }
    if (![String]::Equals($installedBinary.Replace($marker, '__TAURI_BUNDLE_TYPE_VAR_UNK'), $releaseBinary, [StringComparison]::Ordinal)) { throw '安装版主程序除 Tauri 安装标记外仍有差异' }
    foreach ($name in $files.Keys) {
        if ((Get-FileHash -LiteralPath (Join-Path $destination $name)).Hash -ne (Get-FileHash -LiteralPath (Join-Path $root $files[$name])).Hash) { throw "安装文件不一致：$name" }
    }
    if (Test-Path (Join-Path $destination 'playback-smoke.exe')) { throw '测试工具混入安装包' }
    if (Test-Path (Join-Path $destination 'portable.flag')) { throw '安装包不应为便携模式' }
    $registered = (Get-ItemProperty -LiteralPath $registryPath).InstallLocation.Trim('"')
    if ($registered -ne $destination) { throw '安装注册目录不一致' }
    $state.files_verified = $true
    if ($Mode -eq 'Install') {
        Set-Content -LiteralPath (Join-Path $destination 'user-test-sentinel.txt') 'Synthetic user file: retain across reinstall/uninstall.'
        $state.installed = $true
    } else {
        if (!(Test-Path (Join-Path $destination 'user-test-sentinel.txt'))) { throw '重装未保留用户额外文件' }
        $state.reinstalled = $true
    }
}
$state | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $statePath -Encoding utf8
$state | ConvertTo-Json -Depth 5
