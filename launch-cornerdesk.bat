@echo off
rem CornerDesk: quit any old instance, then launch the app (with the Swift runtime on PATH).
taskkill /IM cornerdesk-shell.exe /F >nul 2>&1
set "PATH=C:\Users\tomma\AppData\Local\Programs\Swift\Runtimes\6.4.3\usr\bin;%PATH%"
start "" "%~dp0shell\src-tauri\target\debug\cornerdesk-shell.exe"