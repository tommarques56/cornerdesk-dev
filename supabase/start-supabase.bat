@echo off
rem CornerDesk's Composio proxy: Docker Desktop, then the local Supabase stack.
rem Double-click this when the search panel's Connectors tab says the proxy can't be reached.
cd /d "%~dp0"

docker info >nul 2>nul
if not errorlevel 1 goto started
if not exist "%LOCALAPPDATA%\Programs\DockerDesktop\Docker Desktop.exe" (
  echo Docker Desktop isn't installed here.
  pause
  exit /b 1
)
start "" "%LOCALAPPDATA%\Programs\DockerDesktop\Docker Desktop.exe"
echo Waiting for Docker...
:wait
timeout /t 5 /nobreak >nul
docker info >nul 2>nul
if errorlevel 1 goto wait

:started
set SUPABASE_CLI=%USERPROFILE%\tools\supabase\supabase.exe
if not exist "%SUPABASE_CLI%" set SUPABASE_CLI=supabase
echo Starting Supabase (the first run takes a minute)...
call "%SUPABASE_CLI%" start
pause