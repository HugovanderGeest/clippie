@rem Compiles convert.hlsl into the four .cso files that are built into the program.
@set FXC="C:\Program Files (x86)\Windows Kits\10\bin\10.0.22621.0\x64\fxc.exe" /nologo /O3 /Qstrip_reflect /Qstrip_debug
@cd /d "%~dp0"
%FXC% /T vs_5_0 /E quad /Fo convert_quad.cso convert.hlsl || exit /b 1
%FXC% /T ps_5_0 /E luma /Fo convert_luma.cso convert.hlsl || exit /b 1
%FXC% /T ps_5_0 /E chroma /Fo convert_chroma.cso convert.hlsl || exit /b 1
%FXC% /T ps_5_0 /E measure /Fo convert_measure.cso convert.hlsl || exit /b 1
