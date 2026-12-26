//! 印刷(Python 版 `dbviewer/printing.py`・`dbviewer/reports/render.py` の画面の表・`app/routes/report.py` の
//! `/api/print`・`/report/preview`)。
//!
//! Excel を使わず、HTML + 印刷用 CSS で紙面を作る(`@page` で用紙・向き・余白)。紙の端から 6mm より内側に
//! しか描かない。見た目の決まった部分(CSS・印刷の帯)は Python から作った型紙 `assets/print_*`
//! (差分試験が古さを見張る)。

use crate::files::h;
use crate::list::{body_obj, refuse, truthy};
use crate::web::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock, Mutex};

type St = Arc<AppState>;

pub const SAFE_MARGIN_MM: f64 = 6.0;
pub const LANDSCAPE: &str = "landscape";
pub const PORTRAIT: &str = "portrait";
const MAX_PREVIEWS: usize = 10;
const MAX_PRINT_ROWS: usize = 20_000;

fn lf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

static PAGE: LazyLock<String> = LazyLock::new(|| lf(include_str!("../assets/print_page.html")));
pub static REPORT_CSS: LazyLock<String> = LazyLock::new(|| lf(include_str!("../assets/print_report.css")));
static VIEW_CSS: LazyLock<String> = LazyLock::new(|| lf(include_str!("../assets/print_view.css")));

/// Python の `str(float)`(6.0 → "6.0")。
pub fn py_float(f: f64) -> String {
    crate::trace::py_json(&json!(f))
}

/// Python の `round(x, 3)`。
pub fn round3(x: f64) -> f64 {
    format!("{x:.3}").parse().unwrap_or(x)
}

/// VBA `PageSetup` に対応する紙面設定。
pub struct PageSetup {
    pub paper: &'static str,
    pub orientation: &'static str,
    pub margin_mm: f64,
    pub extra_css: String,
}

impl PageSetup {
    pub fn effective_margin_mm(&self) -> f64 {
        self.margin_mm.max(SAFE_MARGIN_MM)
    }

    /// 向きを入れた用紙の (幅, 高さ)。
    pub fn paper_size_mm(&self) -> (f64, f64) {
        let (w, h) = match self.paper {
            "A3" => (297.0, 420.0),
            "B5" => (182.0, 257.0),
            _ => (210.0, 297.0),
        };
        if self.orientation == LANDSCAPE { (h, w) } else { (w, h) }
    }

    fn to_css(&self) -> String {
        format!("@page {{ size: {} {}; margin: {}mm; }}", self.paper, self.orientation, py_float(self.effective_margin_mm()))
    }

    fn screen_css(&self) -> String {
        let (w, hh) = self.paper_size_mm();
        let m = py_float(self.effective_margin_mm());
        format!("@media screen {{\n  .sheet {{ position: relative; width: {}mm; min-height: {}mm; padding: {m}mm; }}\n  .sheet::after {{ content: ''; position: absolute; inset: {m}mm; border: 1px dashed #c7ccd4; pointer-events: none; }}\n}}\n", py_float(w), py_float(hh))
    }
}

/// 帳票を HTML 文字列にする(Python `render_html`。直せる欄の無い形)。`sheets` の 1 つが 1 ページ。
pub fn render_html(title: &str, setup: &PageSetup, sheets: &[String]) -> String {
    let body: String = sheets.iter().map(|s| format!("<div class=\"sheet\">{s}</div>")).collect::<Vec<_>>().join("\n");
    let mut out = String::with_capacity(PAGE.len() + body.len());
    let mut rest = PAGE.as_str();
    while let Some(i) = rest.find("@@") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let j = after.find("@@").expect("型紙の印");
        match &after[..j] {
            "TITLE" => out.push_str(&h(title)),
            "PAGECSS" => out.push_str(&setup.to_css()),
            "SCREENCSS" => out.push_str(&setup.screen_css()),
            "EXTRACSS" => out.push_str(&setup.extra_css),
            "SHEETS" => out.push_str(&body),
            other => panic!("型紙の知らない印: {other}"),
        }
        rest = &after[j + 2..];
    }
    out.push_str(rest);
    out
}

/// 文字列の幅のあたり(mm)。全角は 1 字 = 字の大きさ、半角は その 0.55 倍。
fn text_mm(text: &str, pt: f64) -> f64 {
    let em = pt * 0.3528;
    let mut w = 0.0;
    for ch in text.chars() {
        let c = ch as u32;
        w += em * if (0xFF61..=0xFF9F).contains(&c) { 0.5 } else if c > 0x2E80 { 1.0 } else { 0.55 };
    }
    w
}

/// 画面に出している表を A4 横で印刷する(Python `view_html`)。
pub fn view_html(title: &str, columns: &[String], rows: &[Vec<String>], note: &str, numeric: &[bool]) -> String {
    let pt = 8.0;
    let setup = PageSetup { paper: "A4", orientation: LANDSCAPE, margin_mm: SAFE_MARGIN_MM, extra_css: VIEW_CSS.replace("@@PT@@", &py_float(pt)) };
    let mut widths = Vec::new();
    for (j, c) in columns.iter().enumerate() {
        let mut w = text_mm(c, pt);
        for r in rows.iter().take(500) {
            w = w.max(text_mm(r.get(j).map(String::as_str).unwrap_or(""), pt));
        }
        widths.push((w + 3.0).max(8.0).min(80.0));
    }
    let printable = (setup.paper_size_mm().0 - 2.0 * setup.effective_margin_mm()) * 0.97;
    let total: f64 = widths.iter().sum();
    let zoom = if total <= printable { 1.0 } else { round3(printable / total) };
    let mut parts = vec![
        format!("<div class=\"vh\"><b>{}</b><span>{}</span></div>", h(title), h(note)),
        format!("<table class=\"vw\"{}>", if zoom < 1.0 { format!(" style=\"zoom:{}\"", py_float(zoom)) } else { String::new() }),
        format!("<colgroup>{}</colgroup>", widths.iter().map(|w| format!("<col style=\"width:{w:.1}mm\">")).collect::<String>()),
        format!("<thead><tr>{}</tr></thead><tbody>", columns.iter().map(|c| format!("<th>{}</th>", h(c))).collect::<String>()),
    ];
    for r in rows {
        let cells: String = (0..columns.len())
            .map(|j| format!("<td class=\"{}\">{}</td>", if numeric.get(j).copied().unwrap_or(false) { "n" } else { "" }, h(r.get(j).map(String::as_str).unwrap_or(""))))
            .collect();
        parts.push(format!("<tr>{cells}</tr>"));
    }
    parts.push("</tbody></table>".into());
    render_html(title, &setup, &[parts.concat()])
}

// ------------------------------------------------------------------
// 作った印刷用 HTML(プロセスに数枚だけ持つ)
// ------------------------------------------------------------------
static PREVIEWS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

pub fn keep(html: String) -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let mut g = PREVIEWS.lock().unwrap_or_else(|e| e.into_inner());
    g.push((id.clone(), html));
    while g.len() > MAX_PREVIEWS {
        g.remove(0);
    }
    id
}

fn print_inner(hd: &HeaderMap, raw: &[u8]) -> Response {
    let b = match body_obj(hd, raw) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let Some((columns, rows)) = crate::export::table_of(&b) else { return refuse("bad_table", "印刷する表の指定が正しくありません。", StatusCode::BAD_REQUEST) };
    if rows.is_empty() {
        return refuse("empty", "印刷する行がありません。", StatusCode::UNPROCESSABLE_ENTITY);
    }
    if rows.len() > MAX_PRINT_ROWS {
        return refuse("too_many", &format!("一度に印刷できるのは {} 行までです。絞り込んでください。", crate::db_files::comma(MAX_PRINT_ROWS as i64)), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let numeric: Vec<bool> = match b.get("numeric") {
        Some(Value::Array(a)) => a.iter().map(|v| truthy(Some(v))).collect(),
        Some(v) if truthy(Some(v)) => match v {
            Value::String(s) => s.chars().map(|_| true).collect(),
            Value::Object(m) => m.keys().map(|k| !k.is_empty()).collect(),
            _ => vec![],
        },
        _ => vec![],
    };
    let title = if truthy(b.get("title")) { crate::pyval::str_of(&b["title"]) } else { "一覧".to_string() };
    let note = if truthy(b.get("note")) { crate::pyval::str_of(&b["note"]) } else { String::new() };
    let html = view_html(&title, &columns, &rows, &note, &numeric);
    let shown = if truthy(b.get("title")) { crate::pyval::str_of(&b["title"]) } else { String::new() };
    crate::trace::event("print", &shown, "INFO", Some(json!({"rows": rows.len(), "columns": columns})), &[]);
    Json(json!({"ok": true, "preview": format!("/report/preview?id={}", keep(html)), "rows": rows.len()})).into_response()
}

pub async fn api_print(State(_st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || print_inner(&headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

/// 印刷用 HTML(余白 6mm、Ctrl+P で印刷)。
pub async fn page_preview(uri: Uri) -> Response {
    let id = crate::web::query_get(uri.query(), "id").unwrap_or_default();
    let got = PREVIEWS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == id).map(|x| x.1.clone());
    let (status, ctype, body) = match got {
        Some(html) => (StatusCode::OK, "text/html; charset=utf-8", html),
        None => (StatusCode::NOT_FOUND, "text/plain; charset=utf-8", "この印刷用の画面はもうありません。一覧から作り直してください。".to_string()),
    };
    let mut r = (status, body).into_response();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_like_python() {
        assert_eq!(py_float(6.0), "6.0");
        assert_eq!(py_float(297.0), "297.0");
        assert_eq!(round3(0.12345), 0.123);
        assert!(!PAGE.contains('\r'));
        assert_eq!(PAGE.matches("@@").count(), 10);
    }
}
