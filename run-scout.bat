@echo off
setlocal
set "ROOT=%~dp0"
set "EXE=%ROOT%target\release\scout.exe"

if not exist "%EXE%" (
    echo [scout] Release binary not found. Building...
    pushd "%ROOT%"
    cargo build --release --bin scout
    if errorlevel 1 (
        popd
        pause
        exit /b 1
    )
    popd
)

if "%~1"=="" (
    start "" "%EXE%"
) else (
    start "" "%EXE%" "%~1"
)
