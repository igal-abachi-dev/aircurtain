@echo off
rem Tries the core workflow in a few seconds (README "Try the workflow"): the repository's
rem test server behind a policy that allows only `echo`; checks the handshake, the tool
rem list, the echo call, and that an unlisted `add` call is refused.
rem   Try-Policy.cmd [-Aircurtain <path>] [-Fixture <path>]
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\testing\Try-Policy.ps1" %*
exit /b %errorlevel%
