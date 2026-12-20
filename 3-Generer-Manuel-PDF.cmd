@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"
echo ============================================================
echo  Fidelis Copy - génération du manuel PDF (Microsoft Edge)
echo ============================================================
set EDGE=%ProgramFiles(x86)%\Microsoft\Edge\Application\msedge.exe
if not exist "%EDGE%" set EDGE=%ProgramFiles%\Microsoft\Edge\Application\msedge.exe
if not exist "%EDGE%" (
  echo Microsoft Edge introuvable. Le PDF déjà fourni dans dist\ reste utilisable.
  goto :erreur
)
if not exist dist mkdir dist
set SRC=%~dp0docs\manuel\manuel.html
set SRC=%SRC:\=/%
"%EDGE%" --headless --disable-gpu --no-pdf-header-footer --allow-file-access-from-files --print-to-pdf="%~dp0dist\Manuel-Fidelis-Copy.pdf" "file:///%SRC%"
if not exist dist\Manuel-Fidelis-Copy.pdf goto :erreur
echo OK : dist\Manuel-Fidelis-Copy.pdf
if /i not "%~1"=="/nopause" pause
exit /b 0

:erreur
if /i not "%~1"=="/nopause" pause
exit /b 1
