@echo off
chcp 65001 >nul
cd /d "%~dp0"
where cargo >nul 2>nul || set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

echo 正在編譯磚河（第一次會比較久，請稍候）...
rem The Rust compiler occasionally crashes on this machine (STATUS_ACCESS_VIOLATION);
rem a retry picks up where it stopped, so try a few times before giving up.
set TRIES=0
:build
set /a TRIES+=1
cargo build --release -p tileriver-client
if not errorlevel 1 goto copy
if %TRIES% lss 3 (
    echo.
    echo 編譯中斷，自動重試第 %TRIES% 次...
    goto build
)
echo.
echo 編譯失敗，請把上面的錯誤訊息複製給開發者。
pause
exit /b 1

:copy
if not exist "發行版" mkdir "發行版"
copy /y "target\release\tileriver.exe" "發行版\磚河.exe" >nul

echo.
echo 完成！遊戲在「發行版\磚河.exe」，點兩下就能玩。
echo 要給別台電腦玩，只要把 磚河.exe 這一個檔案複製過去即可。
pause
