@echo off
rem Compile the GPUI shaders required by resmatch.exe with fxc.exe from the Windows SDK.
rem Usage: compile-shaders.bat <path to gpui_renderer_d3d11-0.3.0 crate> <output dir>
rem The crate path is usually under %USERPROFILE%\.cargo\registry\src\*\gpui_renderer_d3d11-0.3.0
setlocal enableextensions
set "SRC=%~1\src\shaders.hlsl"
set "OUT=%~2"
if not exist "%SRC%" (
  echo shaders.hlsl not found under "%~1"
  exit /b 1
)
if not exist "%OUT%" mkdir "%OUT%"

set FXC=
for %%D in ("%ProgramFiles(x86)%\Windows Kits\10\bin" "%ProgramFiles%\Windows Kits\10\bin") do (
  if exist "%%~D" (
    for /f "delims=" %%F in ('dir /b /s /a-d "%%~D\fxc.exe" 2^>nul') do if not defined FXC set "FXC=%%F"
  )
)
if not defined FXC (
  echo fxc.exe not found. Install the Windows SDK or Visual Studio Build Tools with the C++ workload.
  exit /b 1
)
echo Using %FXC%

for %%M in (quad opaque_quad shadow path_tile underline monochrome_sprite subpixel_sprite polychrome_sprite) do (
  "%FXC%" /nologo /T vs_4_1 /E "%%M_vs" /O3 /Fo "%OUT%\%%M_vs.cso" "%SRC%" || exit /b 1
  "%FXC%" /nologo /T ps_4_1 /E "%%M_ps" /O3 /Fo "%OUT%\%%M_ps.cso" "%SRC%" || exit /b 1
)
echo Shaders written to %OUT%
endlocal
