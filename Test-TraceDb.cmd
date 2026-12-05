@echo off
setlocal DisableDelayedExpansion
if "%~1"=="" (
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\Test-TraceDb.ps1" -DbPath "%~dp0traces.db"
) else (
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\Test-TraceDb.ps1" %*
)
exit /b %errorlevel%
