DBビューア(EXE 版)の入口

このフォルダのファイルは、EXE 版の配布物(scripts\make_exe_dist.py が作る)で DBビューア.exe の隣に置くもの。
リポジトリの直下の Start.vbs / start.bat / stop.bat は Python 版(R10 まで残す)の入口で、別のもの。

  DBビューア.exe          デスクトップ版(窓。ポートを開かない)
  Start.vbs               ブラウザ版(DBビューア.exe --browser)
  start.bat               ブラウザ版の診断起動(経過を表示)
  stop.bat                止める(処理中・未保存なら止めない。stop.bat --force で強制)
  launcher_check.bat      ランチャー用の起動確認(DBビューア.exe --status --text)
  launcher_stop.bat       ランチャー用の停止(DBビューア.exe --stop)

Python 版と EXE 版は同じ PC で同時には動かない(同じ DB へ 2 つから書かないため。後から開いた方が理由を出して止まる)。
