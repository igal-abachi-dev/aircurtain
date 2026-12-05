@echo off
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\release\Build-Release.ps1" %*
exit /b %errorlevel%
