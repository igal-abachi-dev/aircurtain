@echo off
rem Verifies a published release on a clean Windows VM (copy this folder there first).
rem   Test-Release.cmd -Tag v0.1.0-preview.1 [-InstallScoop] [-Keep]
rem   Test-Release.cmd -Tag v0.1.0 [-Keep]
rem The report is written to the Desktop.
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Test-Release.ps1" %*
exit /b %errorlevel%
