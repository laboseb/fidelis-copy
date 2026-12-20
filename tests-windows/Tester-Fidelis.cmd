@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"
echo ============================================================
echo  Fidelis Copy - tests automatiques sous Windows
echo ============================================================
echo.
echo [1/3] Tests du moteur (chemins longs, 4 modes, empreintes, revérification)...
fidelis-tests.exe --test-threads=1 > resultat-tests.txt 2>&1
type resultat-tests.txt | findstr /C:"test " /C:"panicked" /C:"test result"
echo.
echo [2/3] Copie réelle en ligne de commande avec un chemin de plus de 260 caractères...
set T=%TEMP%\fidelis-essai
if exist "%T%" rmdir /s /q "\\?\%T%"
set D=%T%\source
for /L %%i in (1,1,6) do call set D=%%D%%\dossier_avec_un_nom_assez_long_pour_depasser_la_limite_%%i
mkdir "\\?\%D%"
echo contenu de test> "\\?\%D%\fichier_profond.txt"
fsutil file createnew "\\?\%T%\source\gros_fichier.bin" 104857600 >nul
"%~dp0..\dist\fidelisc.exe" copy "%T%\source" --to "%T%\destination" --name "Essai Windows" --mode all --hash sha256
echo Code de retour : %errorlevel%  (0 = succès)
echo.
echo [3/3] Revérification de la copie...
for /f "delims=" %%d in ('dir /b /ad /o-d "%LOCALAPPDATA%\FidelisCopy\runs" 2^>nul') do (
  "%~dp0..\dist\fidelisc.exe" verify "%LOCALAPPDATA%\FidelisCopy\runs\%%d"
  goto :fin
)
:fin
echo.
echo Résultat complet des tests : %~dp0resultat-tests.txt
echo Merci d'envoyer ce fichier et une capture de cette fenêtre.
pause
