//! 開発と試験のための入口(ブラウザ版だけ。窓は src-tauri の DBViewer.exe)。
//! 引数は DBViewer.exe と同じ(`--browser` は付けなくてもブラウザ版)。

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(dbviewer::app_main::cli(&args, false));
}
