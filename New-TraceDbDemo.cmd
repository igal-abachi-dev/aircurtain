@echo off
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\New-TraceDbDemo.ps1" -OutputDirectory "%~dp0target\dbeaver-demo-2"
exit /b %errorlevel%
