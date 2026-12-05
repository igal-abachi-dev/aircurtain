@echo off
rem Checks a release tag is ready to push and prints the Sourcetree steps (no git changes).
rem   Prepare-Release.cmd                        next v0.1.0-preview.N tag
rem   Prepare-Release.cmd -Tag v0.1.0 -RunChecks dist release, with the local gates
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\release\Prepare-Release.ps1" %*
exit /b %errorlevel%
