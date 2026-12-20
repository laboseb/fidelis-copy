@echo off
chcp 65001 >nul
cd /d "%~dp0"
call 1-Compiler-EXE.cmd /nopause || goto :erreur
call 3-Generer-Manuel-PDF.cmd /nopause
call 2-Compiler-Setup.cmd /nopause || goto :erreur
echo.
echo ============================================================
echo  Terminé : tout est dans le dossier dist\
echo ============================================================
explorer dist
pause
exit /b 0
:erreur
echo.
echo Compilation interrompue.
pause
exit /b 1
