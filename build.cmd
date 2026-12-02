@echo off
rem Double-click or run from cmd: builds kernway for this Windows PC. Pass -Portable for a redistributable build.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\build.ps1" %*
