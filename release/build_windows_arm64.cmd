@echo off
setlocal EnableExtensions DisableDelayedExpansion
rem Use a local build shell when Windows PowerShell itself stalls on a mapped drive.
rem The selected account, execution policy and normal release checks still apply.
set "compiler=%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if not exist "%compiler%" (
    echo Windows .NET Framework compiler is required for this launcher. 1>&2
    exit /b 1
)
if not defined TEMP exit /b 1
set "work=%TEMP%\OcpArm64-%RANDOM%-%RANDOM%-%RANDOM%"
mkdir "%work%" || exit /b 1
"%compiler%" /nologo /target:exe /out:"%work%\build.exe" "%~dp0OcpArm64Build.cs"
if errorlevel 1 goto failed
"%work%\build.exe" "%~dp0." %*
set "result=%errorlevel%"
goto cleanup
:failed
set "result=1"
:cleanup
if exist "%work%\build.exe" del /q "%work%\build.exe"
rem A scanner can briefly hold the image after process exit. Never remove a non-empty folder.
for /l %%i in (1,1,3) do if exist "%work%\" rd "%work%" 2>nul
exit /b %result%
