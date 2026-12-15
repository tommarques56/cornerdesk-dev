@echo off
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
set "PATH=C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts\usr\bin;%PATH%"
set "SDKROOT=C:\Users\tomma\AppData\Local\Programs\Swift\Platforms\6.4.3\Windows.platform\Developer\SDKs\Windows.sdk"
cd /d C:\Users\tomma\Downloads\DigUp-main\DigUp-main
echo print("bonjour") > %TEMP%\t.swift
swiftc %TEMP%\t.swift -o %TEMP%\t.exe
%TEMP%\t.exe
swift build -c release -v > build-log.txt 2>&1
echo exit: %ERRORLEVEL%
