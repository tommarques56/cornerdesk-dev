@echo off
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
dumpbin /dependents %TEMP%\manifest-test.exe | findstr /i ".dll"
echo ---
set "PATH=C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts\usr\bin;%PATH%"
%TEMP%\manifest-test.exe >nul 2>&1
echo exit avec PATH swift: %ERRORLEVEL%
