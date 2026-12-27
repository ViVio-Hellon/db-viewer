/*
  かんたん設定(設定 → かんたん設定)。決めるのは 設定ファイル(権限・かんたん設定・接続先。0.22.0)と、
  列ごとの 表示・入力・印刷・クリック、アクセス権限の行。
  判断(誰が書けるか・値の確かめ)はサーバ(easy_setup.py / simple_table.py)。ここは選ばせて送るだけ。
*/
import * as dirty from "../dirty.js";
import { api } from "../api.js";
import { toast, toastError } from "../toast.js";
import { confirmBox } from "../askbox.js";

const el = {};
let st = null;                    // /api/easy/state
let rights = null;                // /api/easy/rights(0.16.0: 編集可 / 閲覧のみ)
let access = null;                // /api/easy/access/rows(0.17.0: アクセス権限を直す)
let editing = null;               // 直している行(新しい行は {})

function show(id, on) { el[id].hidden = !on; }

async function load(table = "") {
  try {
    st = await api.post("/api/easy/state", table ? { table } : (st ? { table: st.table } : {}));
  } catch (err) {
    show("easyBody", false);
    show("easyProblem", true); el.easyProblem.textContent = err.message;
    return;
  }
  show("easyProblem", false); show("easyBody", true);
  render();
}

function option(value, label, selected) {
  const o = document.createElement("option");
  o.value = value; o.textContent = label; o.selected = selected;
  return o;
}

function render() {
  el.easyDb.textContent = st.db || "(接続先が決まっていません)";
  el.easyTable.replaceChildren(...st.tables.map((t) =>
    option(t.name, `${t.name}(${t.rows >= 0 ? t.rows.toLocaleString() : "?"} 件)`, t.name === st.table)));
  el.easyColsWhere.textContent = `[${st.table}] の ${st.columns.length} 列`;
  show("easyLegacy", st.from_vba);
  el.easyLegacy.textContent = st.from_vba
    ? `この表の入力の種類は、VBA 版の [${st.table}_設定] から読んでいます。保存すると かんたん設定 に移ります。`
    : "";
  show("easyVbaCard", st.vba_tables.length > 0);
  el.easyVbaList.textContent = st.vba_tables.join("・");
  el.easyRetire.disabled = !st.can_write;
  el.easyCols.replaceChildren(...st.columns.map(columnRow));
  el.easyColsSave.disabled = !st.can_write;
  el.easyColsHint.textContent = st.can_write ? "" : "閲覧のみです(保存は 編集可 の権限で)。";
}

/* ---------------- 権限(設定ファイルの「アクセス権限」)・設定ファイル ---------------- */
async function loadRights() {
  try { rights = await api.post("/api/easy/rights", {}); } catch (err) { toastError(err); return; }
  const me = rights.me || {};
  el.rightsWho.textContent = `${me.login_id || "?"} / ${me.pc || "?"}`;
  el.rightsNow.textContent = me.label || "-";
  el.rightsNow.style.color = me.edit ? "var(--ok)" : "";
  el.rightsWhy.textContent = me.reason || "";
  const o = rights.master || {};
  el.rightsUsing.textContent = `${o.path || "?"}` + (o.found ? ` の「${o.table}」・ ${o.rows} 行` : ` ・ 読めません: ${o.problem}`);
  const rows = o.edit_rows || [];
  el.rightsHint.textContent = !o.found ? ""
    : !o.rows ? "アクセス権限の表に行がまだありません(誰でも 編集可)。下の「アクセス権限を直す」で行を足すと効き始めます。"
    : rows.length ? `権限が ${o.permission} の行(この行に当てはまる ID・PC が 編集可):`
    : `権限が ${o.permission} の行がありません(誰も直せません。管理者パスワードで行を足してください)。`;
  // 設定ファイル(0.22.0)
  const f = rights.file || {};
  el.sfNow.textContent = `いまの設定ファイル: ${f.path || "?"}${f.configured ? "" : "(この PC の既定の場所)"}`;
  const c = f.counts || {};
  el.sfCounts.textContent = f.problem ? `開けません: ${f.problem}`
    : `接続先 ${c["接続先"] ?? 0} 件 ・ かんたん設定 ${c["かんたん設定"] ?? 0} 表 ・ アクセス権限 ${c["アクセス権限"] ?? 0} 行`;
  if (document.activeElement !== el.sfText) el.sfText.value = f.configured || "";
  el.sfSave.disabled = el.sfDefault.disabled = !rights.can_change;
  el.sfSave.title = rights.can_change ? "" : "編集可 の権限か、管理者パスワードの鍵が要ります";
  el.rightsRowsWrap.hidden = !rows.length;
  el.rightsRows.replaceChildren(...rows.map((r) => {
    const tr = document.createElement("tr");
    for (const k of ["管理番号", "ログインID", "PC名", "有効", "備考"]) {
      const td = document.createElement("td"); td.textContent = r[k] ?? ""; tr.appendChild(td);
    }
    return tr;
  }));
}

async function saveSettingsFile(path) {
  try {
    const res = await api.post("/api/easy/settings-file", { path });
    // 権限・かんたん設定・接続先 が替わるので、画面ごと読み直す
    try { sessionStorage.setItem("dbviewer.dbswitch.note", res.message || ""); } catch (_) { /* 出せないだけ */ }
    location.reload();
  } catch (err) { toastError(err, "warn"); }
}

async function recheckRights() {
  try {
    const s = await api.post("/api/login", {});
    const lv = document.getElementById("rb-level");          // 上の帯の権限も替える
    if (lv) lv.textContent = s.label;
    await loadRights();
    await load(st ? st.table : "");
  } catch (err) { toastError(err); }
}

function columnRow(c) {
  const tr = document.createElement("tr");
  tr.dataset.name = c.name;
  tr.classList.toggle("is-off", !c.show);
  const name = document.createElement("td");
  name.className = "name";
  const b = document.createElement("b"); b.textContent = c.name;
  const small = document.createElement("small"); small.textContent = c.type || "";
  // 直したけれどまだ保存していない(0.38.0。行ぜんぶを塗ると、どの行を設定しているか分からなかった)
  const unsaved = document.createElement("span"); unsaved.className = "unsaved"; unsaved.textContent = "未保存";
  unsaved.hidden = true;
  name.append(b, small, unsaved);

  const box = (f, on, label) => {
    const td = document.createElement("td");
    const x = document.createElement("input"); x.type = "checkbox"; x.checked = on; x.dataset.f = f;
    x.setAttribute("aria-label", `${c.name} を${label}`);
    x.disabled = !st.can_write;
    td.appendChild(x);
    return td;
  };
  const kind = document.createElement("td");
  const pick = document.createElement("div"); pick.className = "pick";
  const sel = document.createElement("select"); sel.className = "input"; sel.dataset.f = "input";
  sel.setAttribute("aria-label", `${c.name} の入力`);
  for (const [v, label] of st.inputs) sel.appendChild(option(v, label, v === c.input));
  const stepLab = document.createElement("label"); stepLab.className = "checkline";
  const step = document.createElement("input"); step.className = "input"; step.dataset.f = "step";
  step.type = "number"; step.min = "0"; step.step = "any"; step.value = c.step || "1"; step.style.width = "6em";
  step.setAttribute("aria-label", `${c.name} の刻み`);
  stepLab.append(document.createTextNode("刻み "), step);
  stepLab.hidden = c.input !== "spin";
  // 入力の種類ごとの使い方(0.38.0。コンボボックスの使い方が分からなかった)
  const howto = document.createElement("small"); howto.className = "inputhow";
  // コンボボックスの選択肢(0.39.0)。1 行に 1 つ。空なら列に入っている値から選ぶ(打ってもよい)
  const optBox = document.createElement("div"); optBox.className = "optbox";
  const opts = document.createElement("textarea"); opts.className = "input"; opts.dataset.f = "options";
  opts.rows = Math.min(8, Math.max(3, (c.options || []).length + 1));
  opts.value = (c.options || []).join("\n");
  opts.placeholder = "選択肢を 1 行に 1 つ(例: 共通 / HVC / L-1作業場)。空なら、この列にいま入っている値から選びます";
  opts.setAttribute("aria-label", `${c.name} の選択肢`);
  const fill = document.createElement("button"); fill.type = "button"; fill.className = "btn btn--find";
  fill.textContent = "いま入っている値を入れる";
  fill.title = "この列にいま入っている値(重ならない・500 まで)を選択肢に入れます。あとで直せます";
  fill.addEventListener("click", async () => {
    try {
      const r = await api.post("/api/easy/values", { table: st.table, column: c.name });
      opts.value = r.values.join("\n");
      opts.rows = Math.min(8, Math.max(3, r.values.length + 1));
      opts.dispatchEvent(new Event("change", { bubbles: true }));
    } catch (err) { toastError(err); }
  });
  optBox.append(opts, fill);
  const sayHow = () => {
    howto.textContent = inputHow(sel.value, c);
    howto.hidden = !howto.textContent;
    optBox.hidden = sel.value !== "combo";
  };
  sayHow();
  sel.addEventListener("change", () => { stepLab.hidden = sel.value !== "spin"; sayHow(); });
  sel.disabled = step.disabled = opts.disabled = fill.disabled = !st.can_write;
  pick.append(sel, stepLab, optBox, howto);
  kind.appendChild(pick);
  // クリック(0.12.0・0.13.0): 値を押したときにすること。開くときは「場所」({値} にマスの値が入る。空なら値そのもの)
  const clickTd = document.createElement("td");
  clickTd.className = "click";
  const clickPick = document.createElement("div"); clickPick.className = "pick";
  const click = document.createElement("select"); click.className = "input"; click.dataset.f = "click";
  click.setAttribute("aria-label", `${c.name} を押したとき`);
  for (const [v, label] of st.clicks || []) click.appendChild(option(v, label, v === (c.click || "")));
  // 長いパス(\\server\…\{作業NO}_{作業名})も全部見えるよう、折り返す欄にする(0.25.0)。改行は入れさせない
  const place = document.createElement("textarea"); place.className = "input"; place.dataset.f = "place";
  place.rows = 2; place.value = c.place || ""; place.spellcheck = false;
  place.addEventListener("keydown", (e) => { if (e.key === "Enter") e.preventDefault(); });
  place.addEventListener("input", () => { if (/[\r\n]/.test(place.value)) place.value = place.value.replace(/[\r\n]+/g, ""); });
  place.placeholder = "場所: 空 = 値そのもの / 例 手順書\\{作業NO}_{作業名} ・ 手順書\\{作業NO}_* ・ 図面\\*{品番}*";
  place.id = `place-${placeSeq++}`;
  place.dataset.keepName = "1";                      // 「フォルダを選ぶ…」でファイル名の所を残す
  place.title = "開くもの(Excel・Word・PDF・URL)は、値か この場所 から決まります。{値} にマスの値、"
    + "{列名} に同じ行のその列の値が入ります。拡張子を書かなければ、フォルダの中から 全角・半角・大文字小文字を問わず "
    + "Excel → Word → PDF の順に探します。* は「何文字でもよい」(0.26.0)";
  place.setAttribute("aria-label", `${c.name} の開く場所`);
  const opens = () => ["open", "preview"].includes(click.value);
  // 探し方(0.39.0): 同じ名前 / 文字列で探す(0-1-1 で 0-1-1_ハンマーの取り扱い.xls が当たる)
  const matchLab = document.createElement("label"); matchLab.className = "checkline matchline";
  const match = document.createElement("select"); match.className = "input"; match.dataset.f = "match";
  for (const [v, label] of st.matches || []) match.appendChild(option(v, label, v === (c.match || "")));
  match.setAttribute("aria-label", `${c.name} の探し方`);
  match.disabled = !st.can_write;
  matchLab.append(document.createTextNode("探し方 "), match);
  const help = placeHelp(c, place, match);
  const showPlace = () => {
    place.hidden = help.hidden = matchLab.hidden = !opens();
    tr.classList.toggle("is-open", opens());          // 場所の欄が開いている行は、ひとまとまりに囲む
  };
  showPlace();
  click.addEventListener("change", showPlace);
  click.disabled = place.disabled = !st.can_write;
  clickPick.append(click, place, matchLab, help);
  clickTd.appendChild(clickPick);
  tr.append(name, box("show", c.show, "表示"), kind, box("print", c.print, "印刷"), clickTd);
  tr.addEventListener("change", () => {
    tr.classList.add("is-changed");
    unsaved.hidden = false;
    tr.classList.toggle("is-off", !tr.querySelector('[data-f="show"]').checked);
  });
  return tr;
}

/* 入力の種類ごとの使い方(0.38.0)。一覧のマスをダブルクリックしたとき・行の窓で、どう入れるか */
function inputHow(kind, c) {
  const ex = (c.examples || []).filter((v) => v !== "");
  const more = c.kinds > ex.length ? ` ほか(全部で ${c.kinds > 500 ? "500 以上" : c.kinds} 種類)` : "";
  switch (kind) {
    case "combo":
      return "上の欄に選択肢を 1 行に 1 つ書くと、一覧・行の窓ではその中から選ぶだけになります(ほかの値は入りません)。"
        + "空のままなら、この列にいま入っている値から選べて、新しい値を打つこともできます。"
        + (ex.length ? ` いま入っている値: ${ex.join(" / ")}${more}` : "");
    case "check":
      return "一覧でマスをダブルクリックすると はい ⇔ いいえ が切り替わり、すぐ保存されます(はい は ✓)。"
        + "書く形は列に入っている値に合わせます(-1/0・1/0・TRUE/FALSE・はい/いいえ…)。"
        + (ex.length ? ` いま入っている値: ${ex.join(" / ")}` : "");
    case "spin": return "数だけ。▲▼ で「刻み」ずつ増減します。";
    case "calendar": return "日付を選ぶ欄になります(2026/10/15 の形で書きます)。";
    case "file": return "ダブルクリックでファイルをプレビュー(場所は行の窓で直す)。";
    default: return "";
  }
}

/* ---------------- 場所の決まりの案内(0.26.0) ----------------
   ボタンで {列名}・{値}・* を入れる / フォルダを選ぶ / この表の行で作った例を見る / 本当に探してみる(試す) */
let placeSeq = 0;

function fillExample(place, colName) {
  const sample = (st && st.sample) || {};
  const value = String(sample[colName] ?? "");
  if (!place.trim()) return value;
  let out = place.split("{値}").join(value);
  out = out.replace(/\{([^{}]+)\}/g, (m, n) => (n in sample ? String(sample[n] ?? "") : m));
  return out;
}

function insertAt(area, text) {
  const start = area.selectionStart ?? area.value.length;
  const end = area.selectionEnd ?? area.value.length;
  area.value = area.value.slice(0, start) + text + area.value.slice(end);
  area.focus();
  area.selectionStart = area.selectionEnd = start + text.length;
  area.dispatchEvent(new Event("input", { bubbles: true }));
  area.dispatchEvent(new Event("change", { bubbles: true }));
}

function listingBox(l) {
  const box = document.createElement("details");
  box.className = "placehelp__list";
  const sum = document.createElement("summary");
  if (!l.reached) {
    sum.textContent = `フォルダに届かないので、ファイル名を 1 つも集められていません: ${l.folder}`;
    box.appendChild(sum);
    const first = (l.tried || [])[0];
    if (l.why && !(first && first.reached)) {          // 途中まで辿れたときは、下の一覧と同じことなので出さない
      const p = document.createElement("p");
      p.className = "placehelp__why";
      p.textContent = l.why;
      box.appendChild(p);
    }
    // どこまで辿れて、そこに何があるか(書いた場所と、読み替えの候補。0.29.0)
    const ul = document.createElement("ul");
    for (const t of l.tried || []) {
      const li = document.createElement("li");
      const place = document.createElement("div");
      place.className = "placehelp__place";
      place.textContent = t.place;
      li.appendChild(place);
      const say = document.createElement("div");
      if (t.found) say.textContent = `→ 有ります: ${t.found}`;
      else if (t.reached) say.textContent = `→ 「${t.reached}」までは有ります。その中に「${t.missing}」がありません。`;
      else say.textContent = `→ いちばん上の「${t.missing}」に届きません(PC 名・共有名・ドライブを確かめてください)。`;
      li.appendChild(say);
      if (t.children && t.children.length) {
        const kids = document.createElement("div");
        kids.className = "placehelp__kids";
        kids.textContent = `そこにあるフォルダ(近い順): ${t.children.join(" / ")}`;
        li.appendChild(kids);
      }
      ul.appendChild(li);
    }
    if (ul.children.length) box.appendChild(ul);
    box.open = true;
    return box;
  }
  sum.textContent = `集めたファイル名 ${l.collected.toLocaleString()} 個(見たフォルダ ${l.dirs} 個)── 「${l.for}」に近い順`;
  box.appendChild(sum);
  const ol = document.createElement("ol");
  for (const c of l.closest) {
    const li = document.createElement("li");
    li.textContent = `${c.match ? "当たり" : `${c.score}%`}  ${c.folder ? `${c.folder} / ` : ""}${c.name}`;
    if (c.match) li.className = "is-hit";
    ol.appendChild(li);
  }
  if (!l.closest.length) {
    const li = document.createElement("li");
    li.textContent = "(開ける形式のファイルが 1 つもありません)";
    ol.appendChild(li);
  }
  box.appendChild(ol);
  box.open = true;
  return box;
}

function placeHelp(c, place, match) {
  const box = document.createElement("div");
  box.className = "placehelp";
  const chips = document.createElement("div");
  chips.className = "placehelp__chips";
  const chip = (label, title, onClick) => {
    const b = document.createElement("button");
    b.type = "button"; b.className = "phchip"; b.textContent = label; b.title = title;
    b.disabled = !st.can_write;
    b.addEventListener("click", onClick);
    chips.appendChild(b);
    return b;
  };
  const folder = chip("▸ フォルダを選ぶ…", "探すフォルダを選ぶ(ファイル名の所はそのまま。サブフォルダは自動で探します)", () => {});
  folder.dataset.browse = place.id;
  folder.dataset.browseFor = `${c.name} を探すフォルダ`;
  for (const col of st.columns.map((x) => x.name)) {
    chip(`{${col}}`, `同じ行の「${col}」の値を入れる`, () => insertAt(place, `{${col}}`));
  }
  chip("{値}", "押したマスの値を入れる", () => insertAt(place, "{値}"));
  chip("*", "何文字でもよい(名前の付け方が決まっていない所)", () => insertAt(place, "*"));
  const example = document.createElement("small");
  example.className = "placehelp__ex";
  const tryRow = document.createElement("div");
  tryRow.className = "placehelp__try";
  const tryBtn = document.createElement("button");
  tryBtn.type = "button"; tryBtn.className = "btn btn--find"; tryBtn.textContent = "試す";
  tryBtn.title = "この決まりで、表の先頭の行(20 行まで)のファイルを本当に探してみる(保存はしません)";
  const result = document.createElement("span");
  result.className = "placehelp__result";
  tryRow.append(tryBtn, result);
  box.append(chips, example, tryRow);
  const showExample = () => {
    const ex = fillExample(place.value, c.name);
    example.textContent = ex ? `例(この表の行で): ${ex}` : "";
    result.textContent = ""; result.className = "placehelp__result";
  };
  place.addEventListener("input", showExample);
  showExample();
  tryBtn.addEventListener("click", async () => {
    result.textContent = "探しています…"; result.className = "placehelp__result";
    try {
      const r = await api.post("/api/easy/try-place", { table: st.table, column: c.name, place: place.value.trim(),
                                                         match: match ? match.value : "" });
      const lines = [r.message];
      if (r.example && r.example.found.length) {
        const f = r.example.found[0];
        lines.push(`見つかった例: ${r.example.value} → ${f.folder === "(このフォルダ)" ? "" : f.folder + " / "}${f.name}`
          + (r.example.found.length > 1 ? `(ほか ${r.example.found.length - 1} 件。押したときに選びます)` : ""));
      }
      if (r.missing) {
        lines.push(`見つからない例: ${r.missing.value} → ${r.missing.why}`);
        if (r.missing.near && r.missing.near.length) {
          lines.push(`似た名前: ${r.missing.near.map((n) => n.name).join("、")}(名前の付け方が違うなら * を使うと拾えます)`);
        }
      }
      result.textContent = lines.join("\n");
      result.className = `placehelp__result ${!r.ok ? "is-ng" : r.hit === r.tried ? "is-ok" : "is-warn"}`;
      // 0.28.0: 本当に探したか。集めたファイル名の数と、探す名前に近い順
      if (r.listing) result.appendChild(listingBox(r.listing));
      if (r.suggest && st.can_write) {                    // 書いた場所に届かず、この PC の同じフォルダで見つかった
        const fix = document.createElement("button");
        fix.type = "button"; fix.className = "btn btn--commit"; fix.style.marginTop = "4px";
        fix.textContent = "場所をこのフォルダに直す";
        fix.title = r.suggest;
        fix.addEventListener("click", () => {
          place.value = r.suggest;
          place.dispatchEvent(new Event("input", { bubbles: true }));
          place.dispatchEvent(new Event("change", { bubbles: true }));
          toast("場所を直しました。「列の設定を保存」を押すと効きます。", "info");
        });
        result.appendChild(document.createElement("br"));
        result.appendChild(fix);
      }
    } catch (err) {
      result.textContent = err.message;
      result.className = "placehelp__result is-ng";
    }
  });
  return box;
}

function collect() {
  return [...el.easyCols.children].map((tr) => {
    const f = (name) => tr.querySelector(`[data-f="${name}"]`);
    return { name: tr.dataset.name, show: f("show").checked, input: f("input").value,
             step: f("step").value, print: f("print").checked,
             click: f("click").value,
             place: ["open", "preview"].includes(f("click").value) ? f("place").value.trim() : "",
             options: f("input").value === "combo" ? f("options").value.split(/\r?\n/).map((s) => s.trim()).filter(Boolean) : [],
             match: ["open", "preview"].includes(f("click").value) ? f("match").value : "" };
  });
}

async function saveColumns() {
  try {
    const res = await api.post("/api/easy/columns", { table: st.table, rows: collect() });
    toast(res.message, "ok");
    await load(st.table);
  } catch (err) { toastError(err, "warn"); }
}

async function retireVba() {
  if (!(await confirmBox(`VBA 版の設定の表(${st.vba_tables.join("・")})を消します。入力の種類は かんたん設定 に取り込みます。よろしいですか？`,
                         { ok: "取り込んで消す", danger: true }))) return;
  try {
    const res = await api.post("/api/easy/retire", {});
    toast(res.message, "ok");
    await load(st.table);
  } catch (err) { toastError(err, "warn"); }
}

/* ---------------- アクセス権限を直す(管理者パスワードで鍵を開けたとき。0.17.0) ---------------- */
const COLS = ["管理番号", "ログインID", "PC名", "権限", "有効", "備考"];
const isOn = (v) => !["0", "false", "×", "無効", "no", "off"].includes(String(v ?? "").trim().toLowerCase());

async function loadAccess() {
  try { access = await api.post("/api/easy/access/rows", {}); } catch (err) {
    access = null;
    el.accRows.replaceChildren();
    el.accNote2.textContent = err.message;
    showLock(false);
    return;
  }
  el.accNote2.textContent = `${access.path} の「アクセス権限」(${access.rows.length} 行)`;
  const keep = el.accPerm.value;
  el.accPerm.replaceChildren(...access.permissions.map((p) => option(p, p, p === keep)));
  showLock(access.admin);
  renderAccess();
}

function showLock(open) {
  el.accLocked.hidden = open;
  el.accOpen.hidden = !open;
  if (!open) { el.accForm.hidden = true; editing = null; }
}

function renderAccess() {
  if (!access) return;
  const me = access.me || {};
  const rows = access.rows;
  el.accRows.replaceChildren(...rows.map((r) => {
    const tr = document.createElement("tr");
    const mine = (!r["ログインID"] || String(r["ログインID"]).toLowerCase() === String(me.login_id).toLowerCase())
      && (!r["PC名"] || String(r["PC名"]).toLowerCase() === String(me.pc).toLowerCase())
      && (r["ログインID"] || r["PC名"]);
    tr.classList.toggle("is-mine", Boolean(mine));
    tr.classList.toggle("is-off", !isOn(r["有効"]));
    if (mine) tr.title = "この PC に当てはまる行";
    for (const k of COLS) {
      const td = document.createElement("td");
      td.textContent = k === "有効" ? (isOn(r[k]) ? "1" : "0") : (r[k] ?? "");
      tr.appendChild(td);
    }
    const ops = document.createElement("td"); ops.className = "ops";
    if (access.admin) {
      const ed = document.createElement("button"); ed.type = "button"; ed.className = "btn btn--find"; ed.textContent = "直す";
      ed.addEventListener("click", () => editRow(r));
      const del = document.createElement("button"); del.type = "button"; del.className = "btn btn--danger"; del.textContent = "消す";
      del.addEventListener("click", () => deleteRow(r));
      ops.append(ed, " ", del);
    }
    tr.appendChild(ops);
    return tr;
  }));
}

function editRow(r) {
  editing = r ? { ...r } : {};
  el.accNo.textContent = r ? String(r["管理番号"]) : "(新しい行)";
  el.accLogin.value = r ? (r["ログインID"] ?? "") : "";
  el.accPc.value = r ? (r["PC名"] ?? "") : "";
  const perm = r ? String(r["権限"] ?? "") : "編集可";
  if (perm && ![...el.accPerm.options].some((o) => o.value === perm)) el.accPerm.appendChild(option(perm, perm, false));
  el.accPerm.value = perm;
  el.accOn.checked = r ? isOn(r["有効"]) : true;
  el.accNote.value = r ? (r["備考"] ?? "") : "";
  el.accForm.hidden = false;
  el.accLogin.focus();
}

async function saveRow(event) {
  event.preventDefault();
  if (!editing) return;
  const row = { "管理番号": editing["管理番号"] ?? "", "ログインID": el.accLogin.value.trim(), "PC名": el.accPc.value.trim(),
                "権限": el.accPerm.value.trim(), "有効": el.accOn.checked ? 1 : 0, "備考": el.accNote.value.trim() };
  try {
    const res = await api.post("/api/easy/access/save", { row, seen: editing["管理番号"] ? editing : null });
    toast(res.message + (res.backup ? "(先に控えを取りました)" : ""), "ok");
    afterWrite(res);
  } catch (err) {
    toastError(err, "warn");
    if (err.status === 409 || err.status === 403) await loadAccess();
  }
}

async function deleteRow(r) {
  if (!(await confirmBox(`${r["管理番号"]} 番の行(${r["ログインID"] || "誰でも"} / ${r["PC名"] || "どの PC でも"} / ${r["権限"]})を消しますか？`,
                         { ok: "消す", danger: true }))) return;
  try {
    const res = await api.post("/api/easy/access/delete", { no: r["管理番号"], seen: r });
    toast(res.message, "warn");
    afterWrite(res);
  } catch (err) {
    toastError(err, "warn");
    if (err.status === 409 || err.status === 403) await loadAccess();
  }
}

async function afterWrite(res) {
  el.accForm.hidden = true;
  editing = null;
  const lv = document.getElementById("rb-level");             // 自分の権限が変わったかもしれない
  if (lv && res.label) lv.textContent = res.label;
  await loadAccess();
  await loadRights();
  await load(st ? st.table : "");
}

async function unlock() {
  try {
    const res = await api.post("/api/easy/access/unlock", { password: el.accPass.value });
    el.accPass.value = "";
    toast(res.message, "ok");
    await loadAccess();
    await loadRights();
  } catch (err) { toastError(err, "warn"); el.accPass.select(); }
}

async function lockAgain() {
  try { await api.post("/api/easy/access/unlock", { lock: true }); } catch (err) { toastError(err); }
  toast("鍵を掛けました。", "info");
  await loadAccess();
  await loadRights();
}

async function changePassword() {
  try {
    const res = await api.post("/api/easy/access/password", {
      current: el.accPwCur.value, new: el.accPwNew.value, confirm: el.accPwNew2.value });
    toast(res.message, "ok");
    el.accPwCur.value = el.accPwNew.value = el.accPwNew2.value = "";
  } catch (err) { toastError(err, "warn"); }
}

/* 見えない文字の点検(0.42.0) */
async function runCharCheck() {
  if (!st) return;
  const sum = document.getElementById("ccSummary");
  const wrap = document.getElementById("ccWrap");
  const rows = document.getElementById("ccRows");
  sum.textContent = "点検しています…";
  try {
    const r = await api.post("/api/easy/char-check", { table: st.table });
    document.getElementById("ccHead").textContent = r.head || "行";
    const canClean = r.total > 0 && st.can_write;
    for (const id of ["ccClean", "ccAposLab", "ccCleanWhy"]) document.getElementById(id).hidden = !canClean;
    if (!r.total) {
      sum.textContent = `[${r.table}] の ${r.rows.toLocaleString()} 行を見ました。見えない文字・前後の空白のある値はありません。`;
      wrap.hidden = true;
      return;
    }
    const cols = Object.entries(r.by_column).map(([c, n]) => `${c} ${n}`).join("・");
    const kinds = Object.entries(r.by_kind).map(([k, n]) => `${k} ${n}`).join("・");
    sum.textContent = `[${r.table}] の ${r.rows.toLocaleString()} 行を見ました。気になる値が ${r.total.toLocaleString()} 個あります`
      + `(列ごと: ${cols} / 種類: ${kinds})。` + (r.truncated ? ` 先頭 ${r.findings.length} 個だけ出しています。` : "");
    rows.replaceChildren(...r.findings.map((f) => {
      const tr = document.createElement("tr");
      for (const [text, cls] of [[f.head, "t"], [f.column, "t"], [f.shown, "t v"], [f.kinds.join(" / "), "t k"]]) {
        const td = document.createElement("td"); td.className = cls; td.textContent = text; tr.appendChild(td);
      }
      return tr;
    }));
    wrap.hidden = false;
  } catch (err) { sum.textContent = ""; toastError(err); }
}

async function runCharClean() {
  if (!st) return;
  const apos = document.getElementById("ccApos").checked;
  const ok = await confirmBox(`[${st.table}] の値から、前後の空白類と見えない文字${apos ? "・先頭の '" : ""}を取り除きます。`
    + "書く前に DB の控えを取ります。値の途中の改行は残します。よろしいですか？", { ok: "取り除く", danger: true });
  if (!ok) return;
  try {
    const r = await api.post("/api/easy/char-clean", { table: st.table, apostrophe: apos });
    toast(r.message, "ok");
    await runCharCheck();                              // 結果を見直す
  } catch (err) { toastError(err); }
}

export function start() {
  // かんたん設定の「未保存」の印(列ごと)。閉じると消えるので、保存していない変更に数える(dirty.js)
  dirty.register("かんたん設定", () => Boolean(document.querySelector("#easyCols .unsaved:not([hidden])")));
  for (const id of ["easyProblem", "easyBody", "easyDb", "easyGoSource", "easyTable", "easyColsWhere",
                    "easyLegacy", "easyCols", "easyColsSave", "easyColsHint", "easyVbaCard", "easyVbaList",
                    "rightsWho", "rightsNow", "rightsWhy", "rightsRecheck", "rightsUsing",
                    "sfNow", "sfCounts", "sfText", "sfSave", "sfDefault",
                    "rightsHint", "rightsRowsWrap", "rightsRows",
                    "accLocked", "accPass", "accUnlock", "accOpen", "accNew", "accLock", "accForm", "accNo",
                    "accLogin", "accMyId", "accPc", "accMyPc", "accPerm", "accOn", "accNote", "accCancel",
                    "accRows", "accNote2", "accPwCur", "accPwNew", "accPwNew2", "accPwChange",
                    "easyRetire"]) {
    el[id] = document.getElementById(id);
  }
  if (!el.easyBody) return;
  el.easyTable.addEventListener("change", async () => {
    if (el.easyCols.querySelector(".is-changed")
        && !(await confirmBox("保存していない変更があります。表を替えますか？", { ok: "替える" }))) {
      el.easyTable.value = st.table; return;
    }
    load(el.easyTable.value);
  });
  el.easyColsSave.addEventListener("click", saveColumns);
  document.getElementById("ccRun")?.addEventListener("click", runCharCheck);
  document.getElementById("ccClean")?.addEventListener("click", runCharClean);
  el.sfSave.addEventListener("click", () => saveSettingsFile(el.sfText.value.trim()));
  el.sfDefault.addEventListener("click", () => saveSettingsFile(""));
  el.rightsRecheck.addEventListener("click", recheckRights);
  el.accUnlock.addEventListener("click", unlock);
  el.accPass.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); unlock(); } });
  el.accLock.addEventListener("click", lockAgain);
  el.accNew.addEventListener("click", () => editRow(null));
  el.accCancel.addEventListener("click", () => { el.accForm.hidden = true; editing = null; });
  el.accForm.addEventListener("submit", saveRow);
  el.accMyId.addEventListener("click", () => { el.accLogin.value = (access && access.me.login_id) || ""; });
  el.accMyPc.addEventListener("click", () => { el.accPc.value = (access && access.me.pc) || ""; });
  el.accPwChange.addEventListener("click", changePassword);
  el.easyRetire.addEventListener("click", retireVba);
  el.easyGoSource.addEventListener("click", () => document.getElementById("tab-source")?.click());
  // タブを開くたびに読み直す(接続先で DB を替えたかもしれない)
  document.getElementById("tab-easy")?.addEventListener("click", () => { load(); loadRights(); loadAccess(); });
  load();
  loadRights();
  loadAccess();
}
