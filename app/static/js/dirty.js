/*
  dirty.js — 「保存していない変更」をサーバへ知らせる(連携契約 v1。0.48.0)

  ランチャーの「停止」(--stop)・デスクトップ版の ×・自動終了は、保存していない変更がある
  あいだは止めない。止めると、画面に入れたものが消えるため。何が未保存かは画面しか知らないので、
  心拍(`/api/alive`)に `dirty` を付けて送る(health.js)。

  【数えるもの】(閉じると入力が消えるもの)
    - レコード画面: 新規・修正で値を変えて、まだ「実行」していない
    - かんたん設定: 「未保存」の印が出ている列
    - 設定画面の各区切り(設定ファイル・接続先・出力・参照・動作・Access の取り込み・ログ・配布):
      利用者が欄を変えて、まだその区切りの保存(btn--commit)が通っていない
    - アクセス権限の行の編集(足す・直すの欄)
    - なぜなぜシート・表を持ってくる(窓の中の欄): 開いて書いて、まだ残していない(窓を閉じたら捨てたことになる)
  【数えないもの】
    - 開いただけの画面(利用者が何も変えていない) … 数えると止める頼みが必ず断られる
    - 絞り込み・検索の欄(ログの記録番号・期間・PC・言葉、一覧の絞り込み)… 見るためのもので、データではない
    - パスワードの欄 … 残す値ではない
    - 一覧のマスの直し … その場で保存される

  変わったかどうかは、**利用者の操作(isTrusted の input / change)だけ**で決める。画面が自分で
  値を入れた(サーバから読んだ値を入れた)だけでは未保存にしない。
*/

const sources = new Map();          // 名前 → () => bool(レコード画面・かんたん設定など、画面が自分で判断するもの)
const areas = [];                   // {name, root, dirty}
let last = false;

const IGNORE = "[type=password], [type=search], [data-no-dirty], #logQ, #logRid, #logPc, #logDays, #browsePath";

/** 画面が自分で判断する未保存を足す */
export function register(name, fn) {
  sources.set(name, fn);
  changed();
}

/** 欄の入れ物を見張る。`root` の中で利用者が欄を変えたら未保存。`.btn--commit` を押した保存が通ったら戻す */
export function watchArea(name, root) {
  if (!root || areas.some((a) => a.root === root)) return;
  const area = { name, root, dirty: false };
  areas.push(area);
  const mark = (event) => {
    if (!event.isTrusted) return;
    const t = event.target;
    if (!(t instanceof Element) || t.closest(IGNORE)) return;
    if (t.readOnly || t.disabled) return;
    // 入れ子の入れ物(区切りの中のフォーム・窓)は、そちらで数える
    if (innermost(t) !== area) return;
    if (!area.dirty) { area.dirty = true; changed(); }
  };
  root.addEventListener("input", mark, true);
  root.addEventListener("change", mark, true);
  // 窓(dialog)は閉じたら、書いたものを捨てたことになる
  if (root.tagName === "DIALOG") root.addEventListener("close", () => clean(root));
}

function innermost(el) {
  let best = null;
  for (const a of areas) {
    if (a.root.contains(el) && (!best || best.root.contains(a.root))) best = a;
  }
  return best;
}

/** その入れ物(か、その入れ物を含むもの)を「保存した」にする */
export function clean(root) {
  let any = false;
  for (const a of areas) {
    if ((a.root === root || a.root.contains(root)) && a.dirty) { a.dirty = false; any = true; }
  }
  if (any) changed();
}

/** 保存が通った(api.js が呼ぶ)。押したボタンが `.btn--commit` なら、その入れ物を戻す */
export function saved(button) {
  if (!(button instanceof Element) || !button.matches(".btn--commit, [type=submit]")) return;
  const a = innermost(button);
  if (a) clean(a.root);
}

/** いま保存していない変更があるか */
export function isDirty() {
  for (const fn of sources.values()) {
    try { if (fn()) return true; } catch { /* 数えられないものは数えない */ }
  }
  return areas.some(areaDirty);
}

/** 隠した入れ物(「やめる」で閉じたフォームなど)は、書いたものを捨てたことになる */
function areaDirty(a) {
  if (a.dirty && (!a.root.isConnected || a.root.hidden)) a.dirty = false;
  return a.dirty;
}

/** 未保存の名前(記録・画面の文言用) */
export function names() {
  const out = [];
  for (const [n, fn] of sources) { try { if (fn()) out.push(n); } catch { /* */ } }
  for (const a of areas) if (areaDirty(a)) out.push(a.name);
  return out;
}

/** 変わったかもしれない: 心拍をすぐ送ってもらう(health.js が受ける) */
export function changed() {
  const now = isDirty();
  if (now === last) return;
  last = now;
  document.dispatchEvent(new CustomEvent("app:dirty", { detail: { dirty: now } }));
}

// 画面が自分で判断するもの(印の付け外し)は、ときどき見直す
setInterval(changed, 2000);
