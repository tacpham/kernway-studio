@echo off
rem Windows double-click entry point: everything happens in kernway-agent.ps1.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0kernway-agent.ps1" %*
