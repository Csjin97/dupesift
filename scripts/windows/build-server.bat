@echo off
echo ===================================================
echo   dupesift Web Server Build
echo ===================================================

echo Stopping running server if any...
taskkill /f /im dupesift-server.exe 2>nul

rem This script lives in scripts\windows; the repository root is two levels up.
set "ROOT=%~dp0..\..\"

cd /d "%ROOT%app"
call npm.cmd run build
if %errorlevel% neq 0 (
    echo [ERROR] Frontend build failed
    pause
    exit /b %errorlevel%
)

cd /d "%ROOT%"
cargo build -p dupesift-server --release
if %errorlevel% neq 0 (
    echo [ERROR] Server build failed
    pause
    exit /b %errorlevel%
)
if exist "%ROOT%vendor\ffmpeg\windows-x86_64\ffmpeg.exe" (
    echo Bundling FFmpeg binaries for hardware-accelerated decoding...
    copy /y "%ROOT%vendor\ffmpeg\windows-x86_64\*" "%ROOT%target\release\" >nul
)

echo.
echo [SUCCESS] target\release\dupesift-server.exe build complete!
pause