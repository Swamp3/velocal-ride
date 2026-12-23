@echo off
setlocal EnableExtensions DisableDelayedExpansion
rem Sits next to velocal-trainer.exe. The report is written to the same folder.
pushd "%~dp0" || goto :failed
if not exist "velocal-trainer.exe" goto :missing
"%~dp0velocal-trainer.exe" report
set "result=%errorlevel%"
popd
pause
exit /b %result%

:missing
popd
echo velocal-trainer.exe was not found. Extract the whole ZIP file first. 1>&2

:failed
pause
exit /b 1
