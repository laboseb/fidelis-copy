@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"
echo ============================================================
echo  Fidelis Copy - compilation de l'installeur (Inno Setup 7.1)
echo ============================================================

set ISCC=
for %%P in ("%ProgramFiles(x86)%\Inno Setup 7\ISCC.exe" "%ProgramFiles%\Inno Setup 7\ISCC.exe" "%LOCALAPPDATA%\Programs\Inno Setup 7\ISCC.exe") do (
  if exist %%P if not defined ISCC set ISCC=%%~P
)
if not defined ISCC (
  for /f "tokens=2,*" %%A in ('reg query "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 7_is1" /v InstallLocation 2^>nul ^| find "InstallLocation"') do set ISCC=%%BISCC.exe
)
if not defined ISCC (
  echo Inno Setup 7 introuvable. Indiquez le chemin de ISCC.exe :
  set /p ISCC=Chemin complet de ISCC.exe : 
)
if not exist "%ISCC%" (
  echo ISCC.exe introuvable : "%ISCC%"
  goto :erreur
)

if not exist dist\fidelis.exe (
  echo dist\fidelis.exe absent : lancez d'abord 1-Compiler-EXE.cmd
  goto :erreur
)
if not exist dist\fidelisc.exe (
  echo dist\fidelisc.exe absent : lancez d'abord 1-Compiler-EXE.cmd
  goto :erreur
)
if not exist dist\Manuel-Fidelis-Copy.pdf echo Attention : manuel PDF absent, l'installeur sera créé sans lui.

echo Utilise : %ISCC%
"%ISCC%" "installer\FidelisCopy.iss"
if errorlevel 1 goto :erreur

echo.
echo OK : dist\FidelisCopy-1.4.1-setup.exe est prêt.
if /i not "%~1"=="/nopause" pause
exit /b 0

:erreur
echo.
echo ECHEC de la création de l'installeur.
if /i not "%~1"=="/nopause" pause
exit /b 1
