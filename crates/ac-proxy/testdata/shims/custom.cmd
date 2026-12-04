@echo off
rem A hand-written script: not an npm shim, even though it runs a .js file.
node "%~dp0\server.js" %*
