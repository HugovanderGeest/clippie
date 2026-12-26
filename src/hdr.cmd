@rem Compiles hdr.hlsl into the three .cso files that are built into the program.
@set FXC="C:\Program Files (x86)\Windows Kits\10\bin\10.0.22621.0\x64\fxc.exe" /nologo /O3 /Qstrip_reflect /Qstrip_debug
@cd /d "%~dp0"
%FXC% /T vs_5_0 /E quad /Fo hdr_quad.cso hdr.hlsl || exit /b 1
%FXC% /T ps_5_0 /E convert /Fo hdr_convert.cso hdr.hlsl || exit /b 1
%FXC% /T ps_5_0 /E measure /Fo hdr_measure.cso hdr.hlsl || exit /b 1
