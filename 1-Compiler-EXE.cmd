@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"
echo ============================================================
echo  Fidelis Copy - compilation de fidelis.exe et fidelisc.exe
echo ============================================================

where cargo >nul 2>&1
if errorlevel 1 (
  echo.
  echo Rust n'est pas installé. Installez-le depuis https://rustup.rs
  echo ^(choisir l'option par défaut, avec les Build Tools Visual Studio C++^),
  echo puis rouvrez cette fenêtre et relancez ce script.
  goto :erreur
)

echo.
echo [1/3] Tests du moteur...
echo Les lignes "warning" sont de simples avertissements : seul le mot "error" ou
echo le message ECHEC signale un vrai problème.
cargo test --release --lib
if errorlevel 1 goto :erreur

echo.
echo [2/3] Compilation en mode release...
cargo build --release
if errorlevel 1 goto :erreur

echo.
echo [3/3] Copie des exécutables dans dist\
if not exist dist mkdir dist
copy /y target\release\fidelis.exe dist\ >nul || goto :erreur
copy /y target\release\fidelisc.exe dist\ >nul || goto :erreur

echo.
echo OK : dist\fidelis.exe et dist\fidelisc.exe sont prêts.
if /i not "%~1"=="/nopause" pause
exit /b 0

:erreur
echo.
echo ECHEC de la compilation. Lisez les messages ci-dessus.
if /i not "%~1"=="/nopause" pause
exit /b 1
