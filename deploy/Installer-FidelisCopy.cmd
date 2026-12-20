@echo off
rem Fidelis Copy - installation silencieuse pour déploiement par GPO (script de démarrage ordinateur)
rem Placez ce fichier et FidelisCopy-1.0.0-setup.exe dans un partage lisible par "Ordinateurs du domaine",
rem par exemple \\domaine\NETLOGON\FidelisCopy\ ou \\serveur\Logiciels$\FidelisCopy\
setlocal
set VERSION=1.0.0
set SETUP=%~dp0FidelisCopy-%VERSION%-setup.exe
set LOG=%WINDIR%\Temp\FidelisCopy-install.log

rem Déjà installé dans cette version ? On ne fait rien.
reg query "HKLM\Software\FidelisCopy" /v Version 2>nul | find "%VERSION%" >nul
if %errorlevel%==0 goto :eof

if not exist "%SETUP%" (
  echo Installateur introuvable : %SETUP% >> "%LOG%"
  goto :eof
)

rem /TASKS : explorer = intégration Explorateur, addpath = fidelisc dans le PATH (retirez-les si non voulus)
"%SETUP%" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /ALLUSERS /TASKS="explorer,addpath" /LOG="%LOG%"
endlocal
