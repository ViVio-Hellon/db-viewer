' ===================================================================
'  DBビューア(EXE 版)  ブラウザ版で起動(コンソールを出さない)
'  同じフォルダの exe を --browser で起こします。窓(デスクトップ版)は DBビューア.exe をそのまま開きます。
'  起動しないときは start.bat を使うと理由が表示されます。
'  Python 版の Start.vbs ではない(Python 版はリポジトリの直下。取り違えないこと)
'  --- keep this file in CP932 (Shift-JIS) with CRLF line endings ---
' ===================================================================
Option Explicit
Const APP_NAME = "DBビューア"
Dim shell, fso, here, exe, name
Set shell = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
here = fso.GetParentFolderName(WScript.ScriptFullName)
exe = ""
For Each name In Array("DBビューア.exe", "DBViewer.exe")
    If exe = "" And fso.FileExists(fso.BuildPath(here, name)) Then exe = fso.BuildPath(here, name)
Next
If exe = "" Then
    MsgBox "DBビューア.exe が見つかりません。" & vbCrLf & "Start.vbs と同じフォルダに置いてください。" & vbCrLf & here, vbCritical, APP_NAME
    WScript.Quit 1
End If
shell.CurrentDirectory = here
shell.Run """" & exe & """ --browser", 0, False
