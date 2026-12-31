@echo off
rem Installs the common redistributables next to this file: the ones named as
rem arguments (dotnet directx openal vcredist xna), or all of them.
rem Hydra writes this file before each run and follows install.log, which
rem ends with "Installation complete".
setlocal EnableExtensions
cd /d "%~dp0"

rem "elevated" marks the copy started below. Without it a machine where
rem "net session" fails for administrators too would start copies forever.
if /i "%~1"=="elevated" goto elevated
net session >nul 2>&1
if not errorlevel 1 goto run

set "HYDRA_REDIST_SCRIPT=%~f0"
set "HYDRA_REDIST_ARGS=elevated %*"
powershell -NoProfile -Command "Start-Process -FilePath $env:HYDRA_REDIST_SCRIPT -ArgumentList $env:HYDRA_REDIST_ARGS -Verb RunAs -WindowStyle Hidden -Wait -ErrorAction Stop"
exit /b %errorlevel%

:elevated
shift /1

:run
rem Next to this file, not in %TEMP%: an administrator other than the current
rem user has a different %TEMP%.
set "LOG=%~dp0install.log"
if not "%~1"=="" goto next
for %%C in (dotnet directx openal vcredist xna) do call :%%C
goto done

:next
if "%~1"=="" goto done
call :%~1
shift /1
goto next

:done
>>"%LOG%" echo Installation complete
exit /b 0

:dotnet
if not exist "dotNetFx40_Full_setup.exe" exit /b 0
>>"%LOG%" echo Installing .NET Framework 4.0
start "" /wait "dotNetFx40_Full_setup.exe" /q /norestart
exit /b 0

:directx
if not exist "directx_Jun2010_redist.exe" exit /b 0
>>"%LOG%" echo Installing DirectX
rem The redistributable only extracts itself; DXSETUP does the install.
start "" /wait "directx_Jun2010_redist.exe" /Q /T:"%~dp0dx"
if exist "dx\DXSETUP.exe" start "" /wait "dx\DXSETUP.exe" /silent
if exist "dx" rd /s /q "dx"
exit /b 0

:openal
if not exist "oalinst.exe" exit /b 0
>>"%LOG%" echo Installing OpenAL
start "" /wait "oalinst.exe" /silent
exit /b 0

:vcredist
if not exist "VisualCppRedist_AIO_x86_x64.exe" exit /b 0
>>"%LOG%" echo Installing Visual C++ Redistributable AIO
start "" /wait "VisualCppRedist_AIO_x86_x64.exe" /ai /gm2
exit /b 0

:xna
if not exist "xnafx40_redist.msi" exit /b 0
>>"%LOG%" echo Installing XNA Framework 4.0
start "" /wait msiexec /i "%~dp0xnafx40_redist.msi" /quiet /norestart
exit /b 0
