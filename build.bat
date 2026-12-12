@echo off
setlocal
rem HHD production build: release binaries for the Windows frontend (hhd-win32.exe) and the CLI (hhd-cli.exe)
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cd /d "%~dp0"
cargo build --release -p hhd-win32 -p hhd-cli --locked
if errorlevel 1 (
    echo.
    echo BUILD FAILED
    exit /b 1
)
echo.
echo Build OK:
dir /b target\release\hhd-win32.exe target\release\hhd-cli.exe
endlocal
