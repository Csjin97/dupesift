@echo off
setlocal

rem Release packages put this file next to dupesift-server.exe; in the repository it lives in
rem scripts\windows, two levels below the build output.
set "EXE_PATH=%~dp0dupesift-server.exe"
if not exist "%EXE_PATH%" (
    set "EXE_PATH=%~dp0..\..\target\release\dupesift-server.exe"
)
if not exist "%EXE_PATH%" (
    set "EXE_PATH=%~dp0..\..\target\debug\dupesift-server.exe"
)

if not exist "%EXE_PATH%" (
    echo [ERROR] dupesift-server.exe not found!
    echo Please build the project first with: cargo build --release -p dupesift-server
    pause
    exit /b 1
)

echo Starting dupesift Web Server from %EXE_PATH% ...
"%EXE_PATH%" %*
