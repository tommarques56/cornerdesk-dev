@echo off
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
set "PATH=C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts\usr\bin;C:\Users\tomma\AppData\Local\Programs\Swift\Runtimes\6.4.3\usr\bin;C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts\usr\lib\swift\pm\ManifestAPI;%PATH%"
set "SDKROOT=C:\Users\tomma\AppData\Local\Programs\Swift\Platforms\6.4.3\Windows.platform\Developer\SDKs\Windows.sdk"
cd /d C:\Users\tomma\Downloads\DigUp-main\DigUp-main
swift build -c release
