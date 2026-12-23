@echo off
setlocal EnableExtensions DisableDelayedExpansion
if not "%~2"=="" goto :usage
if "%~1"=="" goto :repo
if /i not "%~1"=="--build" goto :usage

:repo
pushd "%~dp0.." || goto :repo_failed
set "app=target\release\velocal-trainer-app.exe"
if "%~1"=="" goto :launch
where pnpm >nul 2>nul || goto :no_pnpm
call pnpm --dir app install --frozen-lockfile
if errorlevel 1 goto :build_failed
call pnpm --dir app tauri build --no-bundle -- --locked
if errorlevel 1 goto :build_failed

:launch
if not exist "%app%" goto :not_built
start "" /wait "%app%"
set "result=%errorlevel%"
if not "%result%"=="0" (
  echo Velocal Ride exited with code %result%. 1>&2
  if "%~1"=="" pause
)
popd
exit /b %result%

:not_built
echo No Windows build found. In PowerShell, from the checkout root, run: 1>&2
echo   .\scripts\start-windows.cmd --build 1>&2
if "%~1"=="" pause
goto :failed

:no_pnpm
echo pnpm was not found. See the Windows build prerequisites in README.md. 1>&2
goto :failed

:build_failed
echo Build failed. See the error above and the prerequisites in README.md. 1>&2

:failed
popd
exit /b 1

:repo_failed
echo Could not open the Velocal Ride source folder. 1>&2
if "%~1"=="" pause
exit /b 1

:usage
echo Usage: start-windows.cmd [--build] 1>&2
exit /b 2
