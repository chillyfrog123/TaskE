@echo off
call "%ProgramFiles(x86)%\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" || exit /b 1
cd /d "%~dp0.."
if not exist dist mkdir dist
if not exist target mkdir target
cl /nologo /std:c++17 /EHsc /O2 /MT /DTASKE_TEST service\TaskENetwork.cpp /Fo:target\network-tests.obj /Fe:target\network-tests.exe || exit /b 1
target\network-tests.exe || exit /b 1
copy /y service\TaskENetwork.ps1 dist\ >nul
copy /y service\Install-TaskENetwork.cmd dist\ >nul
cl /nologo /std:c++17 /EHsc /O2 /MT /W4 /guard:cf service\TaskENetwork.cpp /Fo:target\TaskENetwork.obj /Fe:dist\TaskENetwork.exe /link /DYNAMICBASE /NXCOMPAT
