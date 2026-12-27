/*
  health.js — 生存監視 (基盤仕様書 2.9)

  ブラウザ画面が開いていることと、バックエンドが動いていることは別。
  切れたら**画面に明示して**再接続の手段を出す。
  黙って古い表示を出し続けるほうが危険。
*/

import { api } from "./api.js";
import * as nav from "./nav.js";
import * as unsaved from "./unsaved.js";
import * as dirty from "./dirty.js";

// 何回続けて失敗したら「切れた」と見なすか。
// 1回の取りこぼしで赤帯を出すと、かえって信用されなくなる
const MISSES_BEFORE_OFFLINE = 2;

let misses = 0;
let banner = null;

function setOffline(offline) {
  if (!banner) banner = document.getElementById("offline");
  if (banner) banner.hidden = !offline;
}

async function beat() {
  try {
    const body = await api.get("/api/health");
    if (misses >= MISSES_BEFORE_OFFLINE) setOffline(false);
    misses = 0;
    // 保存していない図。タブを閉じるときに聞くため(`unsaved.js`)
    if (body && body.unsaved && typeof body.unsaved === "object") {
      unsaved.fromServer(body.unsaved);
    }
    // 画面ごとの見張りに渡す(一覧は `db_mtime` で「他の端末で更新」を出す)
    document.dispatchEvent(new CustomEvent("app:health", { detail: body || {} }));
  } catch {
    if (++misses === MISSES_BEFORE_OFFLINE) setOffline(true);
  }
}

/* ================================================================
   こちらが生きていることを伝える (基盤仕様書 2.8「自動終了」)

   **窓が無いアプリなので、タブを閉じたら終わったつもりになる。**
   ところが Python は動いたままで、次の起動が「すでに起動しています」
   と判定し、入れ替えた新しい版がいつまでも動かない。

   そこで、開いているあいだは心拍を送る。閉じたことは `sendBeacon` で
   即座に伝える ── 閉じる瞬間の `fetch` は破棄されることがあるが、
   `sendBeacon` はブラウザが送りきってくれる。
   ================================================================ */
function alive(body) {
  // このタブの番号も渡す(画面ごとに生き死にを数える)。`sendBeacon` は
  // ヘッダを付けられないので本文に入れる
  // 表か裏か(visible)と、保存していない変更(dirty)を必ず付ける(連携契約 v1。0.48.0)。
  // サーバは、最後の合図が「表」なら 3 分、「裏」なら 12 時間、合図が途切れるまで待ってから閉じたとみなす
  const payload = JSON.stringify({
    visible: isVisible(), ...(body || {}), dirty: dirty.isDirty(), screen_id: window.APP.screenId || "",
  });
  // 閉じる・裏に回る瞬間は `sendBeacon`。**このあとタブが固まっても**
  // ブラウザが送りきってくれる(`fetch` は捨てられることがある)
  if (body && (body.leaving || body.visible === false) && navigator.sendBeacon) {
    navigator.sendBeacon("/api/alive",
      new Blob([payload], { type: "application/json" }));
    return;
  }
  // **`keepalive` は付けない。** 閉じる瞬間は上の `sendBeacon` が担うので
  // ここには要らない。
  // **返ってきた中身は読み捨てる。** 読まないと本体の流れが開いたままで、
  // ブラウザは「まだ終わっていない要求」として接続を抱え続ける
  // (中身に用は無いが、閉じるために1度触る)
  fetch("/api/alive", {
    method: "POST", cache: "no-store",
    headers: { "Content-Type": "application/json" }, body: payload,
  }).then((res) => res.text())
    .catch(() => { /* 届かなくても画面は続く。次の心拍で取り戻す */ });
}

/*
  **裏に回っても、落とさせない。**

  ブラウザは裏に回ったタブのタイマーを間引く(Chrome は5分を過ぎると
  1分に1回以下、Edge の「スリープ中のタブ」やメモリ節約では止める)。
  別のツールで、これで心拍が途切れて**使っている最中にセッションが
  終わった**ことがあった。そこで:

    裏に回る   … 「隠れます」を送る(`visible:false`)。サーバはこの画面を
                   心拍が途切れても生きているものとして数える
    固まる     … Chrome の `freeze`。同じく「隠れます」
    表に戻る   … 「戻りました」を送り(`resumed`)、接続もすぐ確かめる
    スリープ   … タイマーの間隔が大きく空いたら、PCが寝ていたとみなして
                   「戻りました」(止まっていた長さも添える)
    戻り方いろいろ … `resume`(固まりから)・`pageshow`(戻る/進むの控えから)・
                   `focus`・`online` でも「戻りました」
*/
let lastTick = Date.now();
let lastPerf = performance.now();
let lastResume = 0;

/* 前の見張りから止まっていた長さ(ミリ秒)。**PC の時刻(Date.now)と経過時間(performance.now)の両方**で測る
   (0.35.0)。スリープから戻った直後は PC の時刻の直しが遅れたり巻き戻ったりするので、片方だけだと気づけない。 */
function sinceLastTick() {
  const now = Date.now();
  const perf = performance.now();
  const gap = Math.max(perf - lastPerf, Math.abs(now - lastTick));
  lastTick = now;
  lastPerf = perf;
  return gap;
}

function isVisible() {
  return document.visibilityState === "visible";
}

function comeBack(gapMs) {
  // 立て続けに来る(visibilitychange と focus と pageshow が同時に飛ぶ)ので間引く
  const now = Date.now();
  if (now - lastResume < 1000 && !gapMs) return;
  lastResume = now;
  sinceLastTick();
  alive({ resumed: true, visible: isVisible(), gap_ms: gapMs || 0 });
  // **戻ってきたらすぐ確かめる。** スリープ明けで繋がっていなければ、
  // ここで分かる
  misses = 0;
  beat();
}

function goAway() {
  alive({ visible: false });
}

function startAlive() {
  const period = window.APP.alivePollMs || 20000;
  alive({ visible: isVisible() });
  setInterval(() => {
    const gap = sinceLastTick();
    // 間隔が大きく空いた = PCが寝ていた(または固まっていた)。裏のタブは
    // 間引かれて1分ほど空くのが普通なので、それより十分長いときだけ
    if (gap > Math.max(period * 3, 120000)) {
      comeBack(gap);
      return;
    }
    alive({ visible: isVisible() });
  }, period);

  // 閉じた。`pagehide` は再読込でも飛ぶが、**戻ってくれば次の心拍で
  // 取り消される**(サーバ側が猶予を持っている)
  window.addEventListener("pagehide", (event) => {
    // 戻る/進むの控えに入るだけなら閉じたのではない。裏に回ったのと同じ
    if (event.persisted) goAway();
    else alive({ leaving: true });
  });
  window.addEventListener("pageshow", (event) => {
    if (event.persisted) comeBack(0);
  });
  document.addEventListener("visibilitychange", () => {
    if (isVisible()) comeBack(0);
    else goAway();
  });
  // Chrome のページ ライフサイクル。裏で固められる直前と、戻った直後
  document.addEventListener("freeze", goAway);
  document.addEventListener("resume", () => comeBack(0));
  window.addEventListener("focus", () => comeBack(0));
  window.addEventListener("online", () => comeBack(0));
  // 保存していない変更ができた・なくなった: すぐ知らせる(--stop がその場で正しく答えるように)
  document.addEventListener("app:dirty", () => alive({}));
}

export function startHeartbeat() {
  const period = window.APP.healthPollMs || 15000;
  beat();
  setInterval(beat, period);
  startAlive();

  const reconnect = document.getElementById("reconnect");
  if (reconnect) reconnect.addEventListener("click", () => { misses = 0; beat(); });
}
