@echo off
rem Compiles include\ferrous_remote_dispatch.h with MSVC as C11 and as C++17, /W4 /WX.
rem Compile-only: nothing is linked or run.
rem
rem   crates\ferrous-remote-dispatch-ffi\tests\header\check.bat
rem
rem Set FERROUS_VCVARS to your vcvars64.bat if Visual Studio is not at the default location.
setlocal
if "%FERROUS_VCVARS%"=="" set "FERROUS_VCVARS=C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
call "%FERROUS_VCVARS%" >nul || (echo vcvars64.bat not found: set FERROUS_VCVARS & exit /b 1)

set "HERE=%~dp0"
set "INC=%HERE%..\..\include"
set "OUT=%TEMP%\ferrous-remote-dispatch-header-%RANDOM%"
mkdir "%OUT%" >nul 2>&1

echo == C (cl /TC /std:c11) ==
cl /nologo /W4 /WX /TC /std:c11 /I"%INC%" /c "%HERE%smoke.c" /Fo"%OUT%\smoke_c.obj" || exit /b 1
echo == C++ (cl /TP /std:c++17) ==
cl /nologo /W4 /WX /TP /std:c++17 /EHsc /I"%INC%" /c "%HERE%smoke.cpp" /Fo"%OUT%\smoke_cpp.obj" || exit /b 1

rmdir /s /q "%OUT%" >nul 2>&1
echo header check passed
