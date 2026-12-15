@echo off
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
set "PATH=C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts\usr\bin;%PATH%"
set "SDKROOT=C:\Users\tomma\AppData\Local\Programs\Swift\Platforms\6.4.3\Windows.platform\Developer\SDKs\Windows.sdk"
cd /d C:\Users\tomma\Downloads\DigUp-main\DigUp-main
set "TC=C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts"
set "PL=C:\Users\tomma\AppData\Local\Programs\Swift\Platforms\6.4.3\Windows.platform\Developer"
swiftc -L "%TC%\usr\lib\swift\pm\ManifestAPI" -lPackageDescription -sdk "%SDKROOT%" -libc MD -use-ld=lld -swift-version 6 -I "%TC%\usr\lib\swift\pm\ManifestAPI" -package-description-version 6.2.0 Package.swift -o %TEMP%\manifest-test.exe 2>&1
echo exit: %ERRORLEVEL%
%TEMP%\manifest-test.exe 2>&1 | Select-Object -First 3
