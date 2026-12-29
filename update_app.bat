@echo off
setlocal enabledelayedexpansion
cd /d "%~dp0"

echo [%date% %time%] Starting PDF2Img-Beta background update... > update.log

:: Wait briefly for running app to close, then ensure process is terminated
timeout /t 2 /nobreak >nul
taskkill /F /IM PDF2Img.exe >nul 2>&1
timeout /t 1 /nobreak >nul

:: Pull latest code & binary from GitHub main branch (config/ is gitignored & preserved)
git fetch origin main >> update.log 2>&1
if errorlevel 1 (
    echo [%date% %time%] ERROR: git fetch failed. >> update.log
    goto relaunch
)

git reset --hard origin/main >> update.log 2>&1
if errorlevel 1 (
    echo [%date% %time%] ERROR: git reset failed. >> update.log
    goto relaunch
)

echo [%date% %time%] Update completed successfully. >> update.log

:relaunch
start "" "%~dp0PDF2Img.exe"
exit /b 0
