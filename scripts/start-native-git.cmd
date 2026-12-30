@echo off
setlocal
rem Use Git for Windows for this instance only. Preserve the parent environment.
set "VERIPORT_GIT="
if not exist "%~dp0..\bin\veriport-ui.exe" (
    echo Extract the entire VeriPort Windows package before starting it.
    exit /b 1
)
start "" "%~dp0..\bin\veriport-ui.exe"
