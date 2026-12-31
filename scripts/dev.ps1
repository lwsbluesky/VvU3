. (Join-Path $PSScriptRoot 'env.ps1')
Push-Location $projectRoot
try {
    cargo build -p vvu3-ai-engine --locked
    if ($LASTEXITCODE -ne 0) { throw 'AI 引擎构建失败' }
    npm.cmd run dev
    if ($LASTEXITCODE -ne 0) { throw '桌面开发进程退出异常' }
} finally { Pop-Location }
