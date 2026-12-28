@echo off
rem  --- keep this file in CP932 (Shift-JIS) with CRLF line endings ---
chcp 932 >nul 2>&1
rem  DBビューア(EXE 版)  試しに起動する
rem  このフォルダの「試し用データ」の写しで動く。本番の設定・共有 DB・ログには書かない。
rem  ダブルクリックでデスクトップ版(窓)。ブラウザ版で試すときは  試しに起動.bat --browser
rem  やり直すときは、試し用データ\作業 のフォルダを消す(次に起動したとき作り直す)。
setlocal
set "HERE=%~dp0"
set "EXE=%HERE%DBビューア.exe"
if not exist "%EXE%" set "EXE=%HERE%DBViewer.exe"
if not exist "%EXE%" (
    echo [エラー] DBビューア.exe が見つかりません: %HERE%
    pause
    exit /b 1
)
if not exist "%HERE%試し用データ\user_config.json" (
    echo [エラー] 試し用データ が欠けています。zip を展開し直してください: %HERE%
    pause
    exit /b 1
)
set "WORK=%HERE%試し用データ\作業"
if not exist "%WORK%" mkdir "%WORK%"
if not exist "%WORK%\作業標準管理システム.sqlite3" copy /y "%HERE%試し用データ\作業標準管理システム.sqlite3" "%WORK%\作業標準管理システム.sqlite3" >nul
if not exist "%WORK%\user_config.json" copy /y "%HERE%試し用データ\user_config.json" "%WORK%\user_config.json" >nul
rem  設定・ローカル領域・ログ・配布設定を、すべて試しの作業フォルダへ向ける
set "DBVIEWER_CONFIG_PATH=%WORK%\user_config.json"
set "DBVIEWER_LOCAL_DIR=%WORK%\local"
set "DBVIEWER_LOG_DIR=%WORK%\logs"
set "DBVIEWER_DISTRIBUTION_DIR=%WORK%\配布設定"
start "" "%EXE%" %*
exit /b 0
