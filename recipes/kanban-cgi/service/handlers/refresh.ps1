$ErrorActionPreference = 'Stop'
$serviceDir = Split-Path -Parent $PSScriptRoot
$boardPath = Join-Path (Join-Path $serviceDir 'data') 'board.json'
$board = Get-Content -LiteralPath $boardPath -Raw | ConvertFrom-Json
$board | ConvertTo-Json -Depth 20 -Compress
