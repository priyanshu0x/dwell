@echo off
setlocal
pushd "%~dp0.." || exit /b 1
if "%~1"=="" (cargo dwell help) else (cargo dwell %*)
set "rc=%ERRORLEVEL%"
popd
exit /b %rc%
