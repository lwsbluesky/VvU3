. (Join-Path $PSScriptRoot 'env.ps1')
Push-Location $projectRoot
try {
    New-Item -ItemType Directory -Force reports/fixtures | Out-Null
    ffmpeg -hide_banner -loglevel error -f lavfi -i 'testsrc2=size=640x360:rate=25' -t 8 -c:v libx264 -pix_fmt yuv420p -an -y reports/fixtures/test-pattern.mp4
    if ($LASTEXITCODE -ne 0) { throw '生成无声测试图失败' }
    cargo build -p vvu3 --example playback-smoke --locked
    if ($LASTEXITCODE -ne 0) { throw '播放测试工具构建失败' }
    & ./target/debug/examples/playback-smoke.exe (Join-Path $projectRoot 'runtime/libmpv-2.dll') (Join-Path $projectRoot 'reports/fixtures/test-pattern.mp4') | Set-Content reports/playback-smoke.json -Encoding utf8
    if ($LASTEXITCODE -ne 0) { throw '本地播放验证失败' }
} finally { Pop-Location }
