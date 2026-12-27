@echo off
rem  --- keep this file in CP932 (Shift-JIS) with CRLF line endings ---
chcp 932 >nul 2>&1
rem  DBビューア(EXE 版)  診断起動(ブラウザ版・コンソールに経過を表示)
rem  Python 版の start.bat ではない(Python 版はリポジトリの直下。取り違えないこと)
setlocal
pushd "%~dp0" || (echo [エラー] フォルダに移動できません: %~dp0 & pause & exit /b 1)
title DBビューア(EXE 版) - 診断起動 (この窓は閉じないでください)
set "EXE="
if exist "DBビューア.exe" set "EXE=DBビューア.exe"
if not defined EXE if exist "DBViewer.exe" set "EXE=DBViewer.exe"
if not defined EXE (
    echo [エラー] DBビューア.exe が見つかりません。start.bat と同じフォルダに置いてください。
    pause
    exit /b 1
)
"%EXE%" --browser %*
echo.
echo 終了コード %errorlevel%
pause
popd
