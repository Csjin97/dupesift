@echo off
setlocal

set "FORCE=0"
if /i "%~1"=="/force" set "FORCE=1"
if /i "%~1"=="-force" set "FORCE=1"
if /i "%~1"=="/f" set "FORCE=1"
if /i "%~1"=="-f" set "FORCE=1"

if "%FORCE%"=="1" (
    echo [WARN] Force killing dupesift-server.exe ...
    taskkill /f /im dupesift-server.exe 2>nul
    if %errorlevel% equ 0 (
        echo [OK] dupesift server killed forcefully.
    ) else (
        echo [INFO] dupesift server was not running.
    )
    exit /b 0
)

:: Check if server is running
tasklist /fi "imagename eq dupesift-server.exe" 2>nul | find /i "dupesift-server.exe" >nul
if errorlevel 1 (
    echo [INFO] dupesift server is not running.
    exit /b 0
)

if "%DUPESIFT_PORT%"=="" set DUPESIFT_PORT=8080
echo Requesting graceful shutdown of dupesift server via RPC (port %DUPESIFT_PORT%)...
powershell -NoProfile -ExecutionPolicy Bypass -Command "$headers = @{'Content-Type'='application/json'}; if ($env:DUPESIFT_API_TOKEN) { $headers['Authorization'] = 'Bearer ' + $env:DUPESIFT_API_TOKEN }; try { Invoke-RestMethod -Uri 'http://127.0.0.1:%DUPESIFT_PORT%/api/rpc/shutdown_server' -Method Post -Headers $headers -Body '{}' -TimeoutSec 3 | Out-Null; Write-Host '[INFO] Shutdown signal sent successfully.' } catch { Write-Host '[WARN] Could not reach shutdown RPC endpoint. Server might be already shutting down.' }"

echo Waiting up to 10 seconds for graceful shutdown to complete...
for /l %%i in (1,1,10) do (
    tasklist /fi "imagename eq dupesift-server.exe" 2>nul | find /i "dupesift-server.exe" >nul
    if errorlevel 1 (
        echo [OK] dupesift server stopped gracefully.
        exit /b 0
    )
    powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Sleep -Milliseconds 1000" >nul 2>&1
)

echo [WARN] Server did not stop within 10 seconds.
echo Run 'stop-web.bat /force' to terminate the process forcefully.
exit /b 1
