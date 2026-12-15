@echo off
set "PATH=C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts\usr\bin;C:\Users\tomma\AppData\Local\Programs\Swift\Runtimes\6.4.3\usr\bin;C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts\usr\lib\swift\pm\ManifestAPI;%PATH%"
%TEMP%\manifest-test.exe > %TEMP%\mo.txt 2>&1
echo exit: %ERRORLEVEL%
for %%A in (%TEMP%\mo.txt) do echo taille: %%~zA
