@echo off
rem Compiles include\ferrous_diagnostics.h with MSVC as C11 and as C++17 (warnings are errors), then,
rem if the library is built, links and runs the smoke test.
rem
rem   cargo build -p ferrous-diagnostics-ffi        (optional, for the link-and-run step)
rem   crates\ferrous-diagnostics-ffi\tests\header\check.bat
rem
rem Set FERROUS_VCVARS to your vcvars64.bat if Visual Studio is not at the default location.
setlocal
if "%FERROUS_VCVARS%"=="" set "FERROUS_VCVARS=C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
call "%FERROUS_VCVARS%" >nul || (echo vcvars64.bat not found: set FERROUS_VCVARS & exit /b 1)

set "HERE=%~dp0"
set "INC=%HERE%..\..\include"
set "OUT=%TEMP%\ferrous_diagnostics_header_check"
if exist "%OUT%" rmdir /s /q "%OUT%"
mkdir "%OUT%"

echo == C (cl /TC /std:c11) ==
cl /nologo /W4 /WX /TC /std:c11 /I"%INC%" /c "%HERE%smoke.c" /Fo"%OUT%\smoke_c.obj" || exit /b 1
echo == C++ (cl /TP /std:c++17) ==
cl /nologo /W4 /WX /TP /std:c++17 /EHsc /I"%INC%" /c "%HERE%smoke.cpp" /Fo"%OUT%\smoke_cpp.obj" || exit /b 1

if "%CARGO_TARGET_DIR%"=="" set "CARGO_TARGET_DIR=%HERE%..\..\..\..\target"
set "IMPLIB=%CARGO_TARGET_DIR%\debug\ferrous_diagnostics_ffi.dll.lib"
set "DLL=%CARGO_TARGET_DIR%\debug\ferrous_diagnostics_ffi.dll"
if not exist "%IMPLIB%" (
  echo Library not built; compile checks passed, skipping link and run.
  exit /b 0
)
copy /y "%DLL%" "%OUT%\" >nul
echo == link and run (C) ==
link /nologo "%OUT%\smoke_c.obj" "%IMPLIB%" /OUT:pushd "%OUT%" && "%OUT%\smoke_c.exe" && popd || exit /b 1
pushd "%OUT%" && "%OUT%\smoke_c.exe" && popd || exit /b 1
echo == link and run (C++) ==
link /nologo "%OUT%\smoke_cpp.obj" "%IMPLIB%" /OUT:pushd "%OUT%" && "%OUT%\smoke_cpp.exe" && popd || exit /b 1
pushd "%OUT%" && "%OUT%\smoke_cpp.exe" && popd || exit /b 1
echo header check passed
