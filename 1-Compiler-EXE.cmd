@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"
if /i "%~1"=="/interne" goto :travail

rem Tout ce qui s'affiche est aussi enregistré dans compilation.log.
powershell -NoProfile -ExecutionPolicy Bypass -Command "[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false; $w = New-Object IO.StreamWriter((Join-Path $pwd 'compilation.log'), $false, (New-Object Text.UTF8Encoding $true)); $w.AutoFlush = $true; cmd /d /c '.\1-Compiler-EXE.cmd /interne 2>&1' | ForEach-Object { Write-Host $_; $w.WriteLine($_) }; $c = $LASTEXITCODE; $w.Close(); exit $c"
set CODE=%errorlevel%
echo.
echo Affichage complet enregistré dans : %~dp0compilation.log
if not "%CODE%"=="0" echo En cas de problème, envoyez ce fichier.
if /i not "%~1"=="/nopause" pause
exit /b %CODE%

:travail
echo ============================================================
echo  Fidelis Copy - compilation de fidelis.exe et fidelisc.exe
echo ============================================================
echo %date% %time%
ver

where cargo >nul 2>&1
if errorlevel 1 (
  echo.
  echo Rust n'est pas installé. Installez-le depuis https://rustup.rs
  echo ^(choisir l'option par défaut, avec les Build Tools Visual Studio C++^),
  echo puis rouvrez cette fenêtre et relancez ce script.
  goto :erreur
)
cargo --version
net session >nul 2>&1 && echo Fenêtre administrateur || echo Fenêtre ordinaire
powershell -NoProfile -Command "$o = Get-CimInstance Win32_OperatingSystem; 'Mémoire : {0:N1} Go au total, {1:N1} Go libres, {2:N1} Go libres avec le fichier d''échange' -f ($o.TotalVisibleMemorySize/1MB), ($o.FreePhysicalMemory/1MB), ($o.FreeVirtualMemory/1MB)"

echo.
echo [1/3] Compilation des programmes...
cargo build --release --lib --bin fidelisc
if errorlevel 1 goto :erreur
rem fidelis.exe demande environ 3,5 Go de mémoire : il est compilé seul, une étape à la fois.
echo Assemblage de fidelis.exe : plusieurs minutes sans nouvel affichage, c'est normal.
cargo build --release -j 1
if errorlevel 1 goto :memoire

echo.
echo [2/3] Copie des exécutables dans dist\
if not exist dist mkdir dist
copy /y target\release\fidelis.exe dist\ >nul || goto :occupe
copy /y target\release\fidelisc.exe dist\ >nul || goto :occupe
findstr /i /m "VCRUNTIME140 MSVCP140" dist\fidelis.exe dist\fidelisc.exe >nul && goto :dependant
echo Programmes autonomes : rien à installer sur l'ordinateur où ils tournent.

echo.
echo [3/3] Contrôles automatiques sur ce PC...
cargo test --release --lib
if errorlevel 1 goto :controle

echo.
echo OK : dist\fidelis.exe et dist\fidelisc.exe sont prêts, tous les contrôles sont passés.
exit /b 0

:controle
echo.
echo ATTENTION : dist\fidelis.exe et dist\fidelisc.exe sont compilés,
echo mais un contrôle n'a pas réussi sur ce PC. Envoyez compilation.log avant de les utiliser.
exit /b 0

:dependant
echo.
echo Les programmes dépendent de VCRUNTIME140.dll et ne démarreraient pas sur un Windows neuf.
echo Le dossier .cargo du projet manque sans doute : décompressez de nouveau tout le ZIP.
goto :erreur

:occupe
echo.
echo Copie dans dist\ impossible : fermez Fidelis Copy s'il est ouvert, puis relancez ce script.
goto :erreur

:memoire
echo.
echo Si le message ci-dessus contient « out of memory » : fermez les autres logiciels
echo ^(il faut environ 4 Go de mémoire libre^), puis relancez ce script. Il reprendra où il s'est arrêté.

:erreur
echo.
echo ECHEC de la compilation. Lisez les messages ci-dessus.
exit /b 1
