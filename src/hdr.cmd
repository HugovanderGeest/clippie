@rem Vertaalt hdr.hlsl naar de drie .cso-bestanden die in het programma zitten.
@set FXC="C:\Program Files (x86)\Windows Kits\10\bin\10.0.22621.0\x64\fxc.exe" /nologo /O3 /Qstrip_reflect /Qstrip_debug
@cd /d "%~dp0"
%FXC% /T vs_5_0 /E vlak /Fo hdr_vlak.cso hdr.hlsl || exit /b 1
%FXC% /T ps_5_0 /E zet_om /Fo hdr_zet_om.cso hdr.hlsl || exit /b 1
%FXC% /T ps_5_0 /E meet /Fo hdr_meet.cso hdr.hlsl || exit /b 1
