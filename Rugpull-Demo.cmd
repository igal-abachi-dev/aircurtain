@echo off
rem The rug-pull demo (E09-S01-T02): builds aircurtain and the demo host, opens RPC Optics
rem in the browser, and runs the same rug pull twice: without and with the lockfile.
rem   Rugpull-Demo.cmd                 debug build, 2 s between steps
rem   Rugpull-Demo.cmd -Release        release build (smoother for recording the GIF)
rem   Rugpull-Demo.cmd -Pause 4        slower narration
rem
rem What to check in the browser (the task's acceptance criterion):
rem   Run 1 (dev mode): the poisoned send_email description reaches the host.
rem   Run 2 (wrap --lock): within 10 seconds of the rug pull, a red "Lock alert" banner
rem   appears in the UI, send_email is gone from the host's tool list, and calling it is
rem   refused with -32011. Note the time it took for the task's log.
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\demo\rugpull.ps1" %*
exit /b %errorlevel%
