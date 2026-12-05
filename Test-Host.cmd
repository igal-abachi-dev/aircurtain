@echo off
rem Guided real-host test (docs/testing/manual-hosts.md): one AI tool per run.
rem   Test-Host.cmd -HostName claude-desktop
rem   Test-Host.cmd -HostName claude-code [-Scope project|local] [-Workspace <dir>]
rem   Test-Host.cmd -HostName cursor | vscode | codex
rem The host needs one stdio MCP server in its config; the script checks everything it
rem can and asks yes/no for what only you can see. The report goes to the Desktop.
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\testing\Test-Host.ps1" %*
exit /b %errorlevel%
