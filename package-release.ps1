$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# Read version from Cargo.toml
$cargoToml = Get-Content -Raw 'Cargo.toml'
if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $version = $Matches[1]
} else {
    $version = '0.1.0'
}

Write-Host "==> [1/4] Stopping running scout.exe (if any)..." -ForegroundColor Cyan
Get-Process scout -ErrorAction SilentlyContinue | Stop-Process -Force

Write-Host "==> [2/4] Running unit tests..." -ForegroundColor Cyan
cargo test
if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

Write-Host "==> [3/4] Building standalone release binaries (+crt-static, LTO, strip, EXE icon)..." -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }

$guiExe = Join-Path $PSScriptRoot 'target\release\scout.exe'
$cliExe = Join-Path $PSScriptRoot 'target\release\scout-cli.exe'

# Verify embedded Windows metadata & zero VCRUNTIME external dependency
$vi = (Get-Item $guiExe).VersionInfo
Write-Host ("    ProductName : {0}" -f $vi.ProductName)
Write-Host ("    Description : {0}" -f $vi.FileDescription)
Write-Host ("    FileVersion : {0}" -f $vi.FileVersion)
Write-Host ("    scout.exe   : {0:N2} MB" -f ((Get-Item $guiExe).Length / 1MB))
Write-Host ("    scout-cli   : {0:N2} MB" -f ((Get-Item $cliExe).Length / 1MB))

$bytes = [System.IO.File]::ReadAllBytes($guiExe)
$ascii = [System.Text.Encoding]::ASCII.GetString($bytes)
$badDlls = @('VCRUNTIME140.dll', 'VCRUNTIME140_1.dll', 'MSVCP140.dll') | Where-Object {
    $ascii.IndexOf($_, [System.StringComparison]::OrdinalIgnoreCase) -ge 0
}
if ($badDlls.Count -gt 0) {
    throw "Found dynamic VC++ runtime dependency: $($badDlls -join ', ')"
}
Write-Host "    CRT check   : OK (static CRT, no VCRUNTIME140.dll required)" -ForegroundColor Green

Write-Host "==> [4/4] Packaging portable ZIP..." -ForegroundColor Cyan
$distDir = Join-Path $PSScriptRoot 'dist'
$stageDir = Join-Path $distDir "scout-v$version-windows-x64"
$zipPath = Join-Path $distDir "scout-v$version-windows-x64.zip"

if (Test-Path $stageDir) { Remove-Item -Recurse -Force $stageDir }
if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

Copy-Item $guiExe -Destination $stageDir
Copy-Item $cliExe -Destination $stageDir

$readme = @"
Scout v$version — 초고속 Windows 디스크 분석기 & 파일 검색기
================================================================

1. 실행 방법 (설치 불필요 / Rust 불필요)
   - scout.exe 를 더블클릭하면 바로 실행됩니다.
   - 특정 폴더를 scout.exe 아이콘 위로 드래그 앤 드롭하면 해당 폴더만 즉시 분석합니다.
   - 터미널 사용자는 scout-cli.exe 도 함께 사용할 수 있습니다.

2. Windows SmartScreen 경고가 뜰 때
   - 처음 실행 시 "Windows의 PC 보호" 창이 표시될 수 있습니다(미서명 개인 배포 앱 기본 동작).
   - [추가 정보] -> [실행]을 누르면 정상 실행됩니다.

3. C:\ 드라이브 초고속 스캔(MFT 모드) 팁
   - 일반 실행: 모든 일반 폴더와 드라이브를 안전하게 스캔합니다.
   - 관리자 권한으로 실행(우클릭 -> 관리자 권한으로 실행):
     NTFS MFT를 직접 읽어 C:\ 전체(150만+ 파일)를 약 3초 만에 스캔합니다.

4. 주요 단축키
   - Ctrl+F : 즉시 파일 검색 (*.mp4, >100mb, !node_modules 문법 지원)
   - 방향키 / Enter : 트리·검색 결과 이동 및 실행
   - Delete : 휴지통으로 이동 (확인 창에서 영구 삭제로 전환 가능)
   - Shift+Delete : 영구 삭제 확인 창 바로 열기
   - 상단 휴지통 아이콘 / 정리 탭 : Windows 휴지통 용량 확인 및 휴지통 비우기
   - F5 : 전체 재스캔
"@
[System.IO.File]::WriteAllText((Join-Path $stageDir 'README.txt'), $readme, [System.Text.UTF8Encoding]::new($false))

Compress-Archive -Path "$stageDir\*" -DestinationPath $zipPath -CompressionLevel Optimal
$hash = (Get-FileHash -Algorithm SHA256 $zipPath).Hash
[System.IO.File]::WriteAllText("$zipPath.sha256", "$hash  $(Split-Path -Leaf $zipPath)`n", [System.Text.UTF8Encoding]::new($false))

Write-Host ""
Write-Host ("DONE! Portable package ready:") -ForegroundColor Green
Write-Host ("  ZIP    : {0} ({1:N2} MB)" -f $zipPath, ((Get-Item $zipPath).Length / 1MB))
Write-Host ("  SHA256 : {0}" -f $hash)
