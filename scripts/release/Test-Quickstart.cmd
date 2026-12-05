@echo off
rem Times docs/quickstart.md on a clean Windows VM (copy this folder there first).
rem   Test-Quickstart.cmd [-Tag v0.1.0] [-Cleanup]          PowerShell installer (main path)
rem   Test-Quickstart.cmd -InstallWith scoop -Tag v0.1.0-preview.1 [-Cleanup]
rem   Test-Quickstart.cmd -InstallWith winget            (once aircurtain is on winget)
rem   Test-Quickstart.cmd -InstallWith none              (already installed)
rem The report is written to the Desktop.
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Test-Quickstart.ps1" %*
exit /b %errorlevel%
