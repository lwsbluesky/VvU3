param([switch]$SkipTests)
. (Join-Path $PSScriptRoot 'env.ps1')
Push-Location $projectRoot
try {
    if (!(Test-Path runtime/libmpv-2.dll)) { throw '缺少 runtime/libmpv-2.dll，请按 README 准备依赖' }
    if (!(Test-Path node_modules/@tauri-apps/cli)) { npm.cmd ci --no-audit --no-fund; if ($LASTEXITCODE -ne 0) { throw '前端工具安装失败' } }
    if (!$SkipTests) {
        cargo test --workspace --locked
        if ($LASTEXITCODE -ne 0) { throw 'Rust 测试未通过' }
        node --check ui/loading.js
        if ($LASTEXITCODE -ne 0) { throw '动画逻辑语法检查未通过' }
        node --test scripts/test-loading.cjs scripts/test-replay.cjs
        if ($LASTEXITCODE -ne 0) { throw '动画时机或回看测试未通过' }
        node --check ui/app.js
        if ($LASTEXITCODE -ne 0) { throw '界面语法检查未通过' }
        node --check ui/features.js
        if ($LASTEXITCODE -ne 0) { throw '节目单/字幕界面语法检查未通过' }
        node --check ui/reservations.js
        if ($LASTEXITCODE -ne 0) { throw '节目预约界面语法检查未通过' }
        node --check ui/sources.js
        if ($LASTEXITCODE -ne 0) { throw '订阅源管理语法检查未通过' }
        node --check ui/studio.js
        if ($LASTEXITCODE -ne 0) { throw '扩展界面语法检查未通过' }
    }
    cargo build --release -p vvu3-ai-engine --locked
    if ($LASTEXITCODE -ne 0) { throw 'AI 引擎构建失败' }
    npm.cmd run build -- --ci
    if ($LASTEXITCODE -ne 0) { throw 'Tauri/NSIS 构建失败' }
    $packageArgs = @('-B', 'scripts/package_release.py', '--publish')
    if ($SkipTests) { $packageArgs += '--skip-tests' }
    python @packageArgs
    if ($LASTEXITCODE -ne 0) { throw '打包或产物验证失败' }
    Write-Host ('开发预览产物已生成：' + (Join-Path $projectRoot 'dist'))
} finally { Pop-Location }
