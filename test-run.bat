@echo off
set "PATH=C:\Users\tomma\AppData\Local\Programs\Swift\Toolchains\6.4.3+Asserts\usr\bin;%PATH%"
%TEMP%\manifest-test.exe > %TEMP%\manifest-out.txt 2> %TEMP%\manifest-err.txt
echo exit: %ERRORLEVEL%
type %TEMP%\manifest-err.txt
for %%A in (%TEMP%\manifest-out.txt) do echo taille sortie: %%~zA
