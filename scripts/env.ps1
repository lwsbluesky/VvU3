$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path $PSScriptRoot -Parent
if (Test-Path (Join-Path $projectRoot '.tools/cargo/bin/cargo.exe')) {
    $env:CARGO_HOME = Join-Path $projectRoot '.tools/cargo'
    $env:RUSTUP_HOME = Join-Path $projectRoot '.tools/rustup'
    $env:PATH = (Join-Path $env:CARGO_HOME 'bin') + ';' + $env:PATH
}
$portableCompiler = Join-Path $projectRoot '.tools/msvc'
if (Test-Path (Join-Path $portableCompiler 'setup_x64.bat')) {
    $vc = Get-ChildItem (Join-Path $portableCompiler 'VC/Tools/MSVC') -Directory | Sort-Object Name -Descending | Select-Object -First 1
    $sdk = Get-ChildItem (Join-Path $portableCompiler 'Windows Kits/10/Lib') -Directory | Sort-Object Name -Descending | Select-Object -First 1
    $sdkRoot = Join-Path $portableCompiler 'Windows Kits/10'
    $env:VSCMD_ARG_TGT_ARCH = 'x64'
    $env:VSCMD_ARG_HOST_ARCH = 'x64'
    $env:VCINSTALLDIR = Join-Path $portableCompiler 'VC'
    $env:VCToolsInstallDir = $vc.FullName + '\'
    $env:WindowsSdkDir = $sdkRoot + '\'
    $env:WindowsSDKVersion = $sdk.Name + '\'
    $env:PATH = (Join-Path $vc.FullName 'bin/Hostx64/x64') + ';' + (Join-Path $sdkRoot ('bin/' + $sdk.Name + '/x64')) + ';' + $env:PATH
    $env:INCLUDE = (Join-Path $vc.FullName 'include') + ';' + ((@('ucrt','shared','um','winrt','cppwinrt') | ForEach-Object { Join-Path $sdkRoot ('Include/' + $sdk.Name + '/' + $_) }) -join ';')
    $env:LIB = (Join-Path $vc.FullName 'lib/x64') + ';' + (Join-Path $sdkRoot ('Lib/' + $sdk.Name + '/ucrt/x64')) + ';' + (Join-Path $sdkRoot ('Lib/' + $sdk.Name + '/um/x64'))
}
New-Item -ItemType Directory -Force (Join-Path $projectRoot '.tools/temp') | Out-Null
$env:TEMP = Join-Path $projectRoot '.tools/temp'
$env:TMP = $env:TEMP
