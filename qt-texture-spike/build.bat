@echo off
setlocal
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 exit /b 1

pushd "%~dp0"

cmake -S . -B build -G Ninja ^
  -DCMAKE_BUILD_TYPE=RelWithDebInfo ^
  -DCMAKE_PREFIX_PATH=D:/Qt/6.8.3/msvc2022_64
if errorlevel 1 goto :fail

cmake --build build
if errorlevel 1 goto :fail

popd
exit /b 0

:fail
popd
exit /b 1
