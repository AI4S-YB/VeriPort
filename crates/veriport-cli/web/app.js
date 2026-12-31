// VeriPort in the browser. The program decides and words almost everything (see src/web/view.rs);
// this file lays it out, keeps what is being typed, and shows the terminal.
//
// Text from the program, the models and the files is only ever set as text, never as HTML.
"use strict";

// ───────────── building and updating the page ─────────────

const EVENTS = ["onclick", "oninput", "onkeydown", "onsubmit"];
const SVG = "http://www.w3.org/2000/svg";

/** h("div.card.big", {onclick}, child, …): children may be nodes, strings, arrays or empty. */
function h(spec, ...rest) {
  const [tag, ...classes] = spec.split(".");
  const node = document.createElement(tag || "div");
  if (classes.length) node.className = classes.join(" ");
  if (rest.length && rest[0] && rest[0].constructor === Object) {
    for (const [name, value] of Object.entries(rest.shift())) {
      if (EVENTS.includes(name)) node[name] = value;
      else if (name === "class") node.className += " " + value;
      else if (name === "value") node.value = value;
      else if (value === true) node.setAttribute(name, "");
      else if (value !== false && value != null) node.setAttribute(name, value);
    }
  }
  node.append(...rest.flat(9).filter((child) => child != null && child !== false && child !== ""));
  if (tag === "button" && !node.hasAttribute("type")) node.type = "button";
  return node;
}

/** Make `old` look like `next` without replacing what stays: focus, selection, scrolling and input methods survive. */
function patch(old, next) {
  if (old.nodeType !== next.nodeType || old.nodeName !== next.nodeName || (old.nodeType === 1 && old.getAttribute("data-key") !== next.getAttribute("data-key"))) {
    old.replaceWith(next);
    return;
  }
  if (old.nodeType !== 1) {
    if (old.nodeValue !== next.nodeValue) old.nodeValue = next.nodeValue;
    return;
  }
  for (const { name } of [...old.attributes]) if (!next.hasAttribute(name)) old.removeAttribute(name);
  for (const { name, value } of [...next.attributes]) if (old.getAttribute(name) !== value) old.setAttribute(name, value);
  for (const name of EVENTS) old[name] = next[name];
  if (["INPUT", "TEXTAREA"].includes(old.nodeName) && old.value !== next.value) old.value = next.value;
  if (old.hasAttribute("data-keep")) return;
  const [before, after] = [[...old.childNodes], [...next.childNodes]];
  after.forEach((child, at) => (before[at] ? patch(before[at], child) : old.append(child)));
  before.slice(after.length).forEach((child) => child.remove());
}

/** Pixel pictures: one character per cell. */
function pixels(rows, paint, side) {
  const svg = document.createElementNS(SVG, "svg");
  for (const [name, value] of Object.entries({ width: side, height: side, viewBox: `0 0 ${rows.length} ${rows.length}`, "shape-rendering": "crispEdges", "aria-hidden": "true" })) svg.setAttribute(name, value);
  const cells = {};
  rows.forEach((row, y) => [...row].forEach((cell, x) => {
    const color = paint(cell);
    if (color) cells[color] = (cells[color] || "") + `M${x} ${y}h1v1h-1z`;
  }));
  for (const [color, d] of Object.entries(cells)) {
    const path = document.createElementNS(SVG, "path");
    path.setAttribute("fill", color);
    path.setAttribute("d", d);
    svg.append(path);
  }
  return svg;
}

function tint(color, keep) {
  const parts = [1, 3, 5].map((at) => Math.round(parseInt(color.slice(at, at + 2), 16) * keep + 255 * (1 - keep)));
  return "#" + parts.map((part) => part.toString(16).padStart(2, "0")).join("");
}

const LOGO = ["............", "..........o.", ".........oo.", "........ooo.", ".......ooo..", ".m....ooo...", ".mm..ooo....", ".mmmooo.....", "..mmoo......", "...mo.......", "............", "............"];
const ICONS = {
  setup: ["...oo....", "ooooooooo", "...oo....", ".........", "......oo.", "ooooooooo", "......oo.", ".........", "........."],
  models: ["..o.o.o..", ".ooooooo.", "oo.....oo", ".o.ooo.o.", "oo.ooo.oo", ".o.ooo.o.", "oo.....oo", ".ooooooo.", "..o.o.o.."],
  run: [".oo......", ".oooo....", ".oooooo..", ".oooooooo", ".oooooooo", ".oooooo..", ".oooo....", ".oo......", "........."],
  terminal: [".........", "ooooooooo", "o.......o", "o.o.....o", "o..o....o", "o.o..oo.o", "o.......o", "ooooooooo", "........."],
  decide: ["........o", ".......oo", "oooooooo.", "o....oo..", "o.oooo.o.", "o..oo..o.", "o......o.", "oooooooo.", "........."],
  documents: [".oooooo..", ".o....oo.", ".o.oo..o.", ".o.....o.", ".o.ooo.o.", ".o.....o.", ".o.ooo.o.", ".o.....o.", ".ooooooo."],
  overview: [".........", "......oo.", "......oo.", "...oo.oo.", "...oo.oo.", "oo.oo.oo.", "oo.oo.oo.", "oo.oo.oo.", "........."],
  timeline: ["oo.......", "oo.oooooo", ".........", "oo.......", "oo.oooo..", ".........", "oo.......", "oo.oooooo", "........."],
  history: ["..oooo...", ".o....o..", "o..o...o.", "o..o...o.", "o..ooo.o.", "o......o.", ".o....o..", "..oooo...", "........."],
};

// ───────────── state ─────────────

/** What the program last said. */
let S = null;
/** The roles: names, duties, pictures; fetched again when the language changes. */
let P = null;
let E = { hidden: 0, rows: [] };
/** The snapshots of the project and what changed since the last one; null until read. */
let H = null;
/** The document that is open: its text and layout; null until read. */
let D = null;
/** What only this page knows: where the user is and what is half filled in. */
const ui = {
  tab: null, busy: "", toast: "", offline: false,
  source: "",
  editing: false, viaLogin: null, url: null, key: "", keyTouched: false, picking: null, filter: "", provider: "",
  request: null, mode: "acceptEdits", hours: 3, confirm: false,
  target: null, waiting: false, question: "",
  name: null, pick: null, answer: "", note: "", reading: null, outcome: null, questions: new Map(),
  group: "", actor: "", newest: false, open: new Set(),
  folders: null,
  back: null, returned: null, remove: null, removed: null,
  after: null,
  // doc: the open document of each project; edits: unsaved text by project and document; told: saved but not yet passed on.
  doc: {}, raw: false, edits: {}, told: null,
};
let token = localStorage.getItem("veriport-token") || "";

const T = (en, zh) => (S && S.lang === "zh" ? zh : en);

class Refused extends Error {}

async function call(path, body, raw) {
  const options = { headers: { "X-VeriPort-Token": token } };
  if (body) Object.assign(options, { method: "POST", body: JSON.stringify(body) });
  const response = await fetch(path, options);
  if (response.status === 403) throw new Refused();
  if (raw && response.ok) return response;
  const answer = await response.json();
  if (!response.ok) throw new Error(answer.error || response.statusText);
  return answer;
}

/** Do something in the program and show the new state. Returns what it said, or undefined when it failed. */
async function act(name, body = {}) {
  try {
    const answer = await call("/api/" + name, body);
    accept(answer.state);
    return answer.said ?? true;
  } catch (error) {
    fail(error);
  }
}

function fail(error) {
  if (error instanceof Refused) return gate();
  if (error instanceof TypeError) ui.offline = true;
  else ui.toast = error.message;
  render();
}

let stateText = "";
function accept(state) {
  ui.offline = false;
  const text = JSON.stringify(state);
  if (text === stateText) return;
  stateText = text;
  const before = S;
  S = state;
  if (!before || before.workdir !== S.workdir) {
    ui.request = S.config.request;
    if (!before) Object.assign(ui, { mode: S.config.permission_mode, hours: S.config.max_hours, confirm: S.config.confirm_contract, parallel: S.config.parallel, name: S.desk.researcher });
    Object.assign(ui, { target: null, pick: null, reading: null, outcome: null, questions: new Map(), question: "", remove: null, after: null });
  } else if (before.dir !== S.dir) {
    Object.assign(ui, { pick: null, reading: null, outcome: null, questions: new Map(), question: "", open: new Set() });
  }
  if (ui.reading && (before.lang !== S.lang || !S.desk.items.some(isReading))) ui.reading = null;
  if (ui.pick && !S.desk.items.some((item) => item.id === ui.pick.id && item.revision === ui.pick.revision)) ui.pick = null;
  if (ui.url === null || (before && before.connection.url !== S.connection.url && !ui.editing)) ui.url = S.connection.url;
  if (ui.tab === null) {
    ui.tab = location.hash.slice(1) in ICONS ? location.hash.slice(1) : S.summary ? "overview" : S.firstTime && !S.runs.length ? "setup" : "run";
  }
  // Without the agent there is nothing to run yet.
  if (!S.server && !S.environment?.route.scheduler && !before?.detection && S.detection && !agentTool().path && ui.tab === "run") ui.tab = "setup";
  const names = providers();
  if (!names.includes(ui.provider)) ui.provider = provider(S.config.model) && names.includes(provider(S.config.model)) ? provider(S.config.model) : names[0] || "";
  if (!before || before.eventCount !== S.eventCount || before.dir !== S.dir || before.lang !== S.lang) loadEvents();
  if (before && before.dir !== S.dir) Object.assign(ui, { back: null, told: null });
  if (ui.tab === "documents") loadDocument();
  if (ui.tab === "history" && (!before || ["snapshot", "eventCount", "dir", "lang"].some((key) => before[key] !== S[key]))) loadHistory();
  render();
}

async function loadEvents() {
  try {
    E = await call("/api/events");
    render();
  } catch { /* the next poll says so */ }
}

async function loadHistory() {
  try {
    H = await call("/api/history");
    render();
  } catch (error) {
    fail(error);
  }
}

/** The documents that have unsaved changes on this page. */
const editKey = (rel) => `${S.dir}\n${rel}`;
const dirty = (edit) => !!edit && edit.text !== edit.before;
const chosenDoc = () => S.docs.rows.find((doc) => doc.rel === ui.doc[S.dir]) || S.docs.rows[0];

/** Read the open document again when it is another one, or when its file changed. */
async function loadDocument() {
  const doc = chosenDoc();
  if (!doc) return void (D = null);
  const [dir, lang] = [S.dir, S.lang];
  const current = (page) => page && page.dir === dir && page.lang === lang && page.doc.rel === doc.rel && page.doc.modified === doc.modified && page.doc.access === doc.access;
  if (current(D)) return;
  try {
    const page = await call(`/api/document?dir=${encodeURIComponent(dir)}&rel=${encodeURIComponent(doc.rel)}`);
    // Another document may have been chosen while this one was being read.
    if (S.dir === dir && chosenDoc()?.rel === doc.rel) D = { ...page, dir, lang };
    render();
  } catch (error) {
    if (error instanceof Refused || error instanceof TypeError) fail(error);
    // The file is gone or was moved: the next poll brings the new list.
  }
}

async function poll() {
  for (;;) {
    if (!document.hidden && token) {
      try {
        // While a decision is being made the program does not switch to the project of a new run.
        accept(await call("/api/state" + (["decide", "history"].includes(ui.tab) || (ui.tab === "documents" && Object.values(ui.edits).some(dirty)) ? "?hold=1" : "")));
      } catch (error) {
        if (error instanceof Refused) return gate();
        ui.offline = true;
        render();
      }
    }
    const quick = S && (S.job?.running || S.detecting || S.testing || (ui.tab === "decide" && S.desk.items.some((item) => item.busy)));
    await new Promise((done) => {
      const timer = setTimeout(done, ui.offline ? 1500 : quick ? 500 : 2500);
      wake = () => { clearTimeout(timer); done(); };
    });
  }
}
let wake = () => {};
document.addEventListener("visibilitychange", () => document.hidden || wake());

function go(tab) {
  ui.tab = tab;
  history.replaceState(null, "", "#" + tab);
  document.querySelector("main")?.scrollTo(0, 0);
  if (tab === "history") loadHistory();
  if (tab === "documents") loadDocument();
  render();
}

// ───────────── small parts ─────────────

const persona = (key) => P.cast.find((one) => one.key === key) || P.cast.find((one) => one.key === "terminal");

function avatar(key, side = 24) {
  const who = persona(key);
  const paint = (cell) => (cell === "o" ? who.color : cell === "+" ? tint(who.color, 0.35) : P.paint[cell]);
  return h("span.avatar", { style: `padding:${Math.round(side / 8)}px;background:${tint(who.color, 0.14)}` }, pixels(who.sprite, paint, side));
}

const chip = (key) => h("span.chip", { style: `color:${persona(key).color}` }, avatar(key), persona(key).name);
const title = (text, note) => h("div", h("h1", text), note && h("p", note));
const badge = (text, color) => h("span.badge", { class: color }, text);
const mark = (ok) => h("span.mark", { class: ok === true ? "green" : ok === false ? "red" : "amber" }, ok === true ? "✓" : ok === false ? "✗" : "!");
const pill = (text, onclick, more = {}) => h("button.pill", { onclick, ...more }, text);
/** A button without a border, for rows that hold several actions. */
const quiet = (text, onclick, more = {}) => h("button.quiet", { onclick, ...more }, text);
const flip = (key) => { ui.open.has(key) ? ui.open.delete(key) : ui.open.add(key); render(); };
const primary = (text, onclick, ready = true) => h("button.primary", { onclick, disabled: !ready }, text);
const segments = (options, current, choose) => h("div", h("div.segments", options.map(([value, text]) => h("button", { class: value === current ? "on" : "", "aria-pressed": String(value === current), onclick: () => choose(value) }, text))));
const field = (name, ...content) => h("div.field", h("label", name), h("div.grow", ...content));
const set = (values) => { Object.assign(ui, values); render(); };

function textInput(name, placeholder, more = {}) {
  return h("input", { type: "text", spellcheck: "false", autocomplete: "off", placeholder, "aria-label": placeholder, value: ui[name] ?? "", oninput: (event) => set({ [name]: event.target.value }), ...more });
}

/** Enter submits, but not the Enter that ends an input method's composition. */
const onEnter = (action) => (event) => { if (event.key === "Enter" && !event.isComposing) action(); };

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const area = h("textarea", { style: "position:fixed;opacity:0" });
    area.value = text;
    document.body.append(area);
    area.select();
    document.execCommand("copy");
    area.remove();
  }
}

// ───────────── setup ─────────────

/** The agent that does the work: pi (the default) or Claude Code. */
const withPi = () => S.config.agent === "pi";
const agentName = (agent = S.config.agent) => (agent === "pi" ? "pi" : "Claude Code");
const agentTool = (agent = S.config.agent) => S.detection[agent === "pi" ? "pi" : "claude"];
const PI_INSTALL = "npm install -g --ignore-scripts @earendil-works/pi-coding-agent";

function missing() {
  const found = S.detection;
  return [[!agentTool().path, agentName()], [S.environment?.local_build && !found.cargo.path, "Rust"], [S.environment?.local_evaluator && !found.evaluator, T("the evaluator", "评估方")]].filter(([absent]) => absent).map(([, name]) => name);
}

function jobProgress(details = true) {
  const { running, step, download, fraction, outcome } = S.job;
  return h("div.col",
    h("div.row",
      running ? null : mark(outcome.ok),
      running
        ? h("div.grow", h("div.strong", step), h("div.muted", download))
        : h("div.grow", { class: outcome.ok ? "" : "red" }, outcome.ok ? T("Installation finished", "安装完成") : outcome.text),
      running && pill(T("Cancel", "取消"), () => act("cancel")),
      details && pill(T("Details", "看过程"), () => { ui.target = "setup"; go("terminal"); })),
    running && fraction != null && h("div.bar.blocks", h("i", { style: `width:${(fraction * 100).toFixed(1)}%` })));
}

function setupPage() {
  const head = [title(T("Setup", "环境"), T("Choose where to edit, run and evaluate this project.", "选择当前项目的调度、运行和独立验收环境。")), environmentControls(true)];
  if (!S.environment || S.environment.route.scheduler) return head;
  const localBuild = S.environment.local_build;
  const found = S.detection;
  if (!found) return [head, h("div.card.big", h("div.muted", T("Checking what is installed on this computer…", "正在检查这台电脑上装了什么…")))];
  const absent = missing();
  const tooOld = withPi() && found.piTooOld;
  const blocked = (localBuild && !found.linker) || !found.curl || !found.git.path;
  let top;
  if (S.job?.running) {
    top = h("div.card.big", jobProgress());
  } else if (absent.length) {
    top = h("div.card.big",
      h("div.row", avatar("implementer", 36),
        h("div.grow", h("h2", T(`Still missing: ${absent.join(", ")}`, `还缺：${absent.join("、")}`)), h("div.muted", T("VeriPort installs them for you. No administrator rights needed.", "由 VeriPort 来装，不需要管理员权限。"))),
        primary(T("Set up everything", "一键配置"), () => act("install", { source: ui.source }), found.curl)),
      !withPi() && !found.claude.path && h("div.row.wrap", h("span.muted", T("Download Claude Code from", "Claude Code 从哪里下载")),
        segments([["", T("Fastest for you", "自动选最快的")], ...S.sources.map((source) => [source.id, source.label])], ui.source, (source) => set({ source }))),
      S.job && !S.job.outcome.ok && jobProgress());
  } else if (tooOld) {
    top = h("div.card.big", h("div.row", mark(false), h("div.grow", h("h2", T("Update pi first", "先升级 pi")), h("div.muted", tooOld))));
  } else if (!blocked) {
    top = h("div.card.big", h("div.row", avatar("main", 36),
      h("div.grow", h("h2", T("This computer is ready", "这台电脑已经准备好了")), h("div.muted", T("Next, connect a model.", "接下来接上模型。"))),
      primary(T("Next: models", "下一步：模型"), () => go("models"))));
  }
  const manual = blocked && h("div.card.big",
    h("div.row", mark(null), h("div.grow",
      h("h2", localBuild ? T("Install the build tools", "安装编译工具") : T("Check Git and curl", "检查 Git 和 curl")),
      h("div.muted", !localBuild ? T("Install Git and curl here. The worker supplies the compiler.", "请在这里安装 Git 和 curl。编译器由执行机提供。") : found.compilerCommand
        ? T("They need the administrator password, so run this yourself in a terminal. Then check again.", "这一步要管理员密码，所以请你自己在终端里运行下面这行，装好后点“重新检查”。")
        : T("Install a C compiler, curl and git with the system's package manager, then check again.", "请用系统的包管理器安装 C 编译器、curl 和 git，再点“重新检查”。"))),
      pill(S.detecting ? T("Checking…", "检查中…") : T("Check again", "重新检查"), () => act("detect"))),
    localBuild && found.compilerCommand && h("div.command", h("code", found.compilerCommand), pill(T("Copy", "复制"), () => copy(found.compilerCommand))));
  const item = (ok, name, what, ...detail) => h("div.line", mark(ok), h("div.what", h("div.strong", name), h("div.muted", what)), h("div.grow", ...detail));
  const tool = ({ path, version }) => (path ? [h("div.mono.cut", path), h("div.muted.cut", version)] : [h("span.muted", T("not installed", "没有安装"))]);
  return [head, manual, top,
    h("div.panel",
      ...(withPi() ? ["pi", "claude"] : ["claude", "pi"]).map((agent, index) => {
        const found = agentTool(agent);
        const old = agent === "pi" && S.detection.piTooOld;
        const detail = old ? [h("div.mono.cut", found.path), h("span.muted", old)]
          : found.path || agent !== "pi" ? tool(found)
          : [h("span.muted", T(`not installed; needs Node.js 22.19 or later: ${PI_INSTALL}`, `没有安装；需要 Node.js 22.19 以上：${PI_INSTALL}`))];
        // The chosen agent is required; the other one is optional.
        return item(index ? (found.path && !old ? true : null) : !!found.path && !old, agentName(agent), index
          ? (agent === "pi" ? T("the default agent; choose it on New task", "默认的 Agent，在“新建任务”里选") : T("the alternative agent; choose it on New task", "备选的 Agent，在“新建任务”里选"))
          : T("does the porting work", "移植工作由它来做"), ...detail);
      }),
      localBuild && item(!!found.cargo.path, "Rust", T("builds the port", "构建写出来的实现"), ...tool(found.cargo)),
      localBuild && item(!!found.linker && !!found.curl, T("Build tools", "编译工具"), T("Rust and the reference software need them", "Rust 和参考软件都要用"),
        h("span.muted", !found.linker || !found.curl ? T(`missing: ${[!found.linker && "C compiler", !found.curl && "curl"].filter(Boolean).join(", ")}`, `缺少：${[!found.linker && "C 编译器", !found.curl && "curl"].filter(Boolean).join("、")}`) : T("installed", "已安装"))),
      item(!!found.git.path, "Git", T("keeps the versions of a project, so you can go back", "保存项目的各个版本，可以退回"), ...(found.git.path ? tool(found.git) : [h("span.muted", T(`not installed; ${found.gitInstall}`, `没有安装；${found.gitInstall}`))])),
      found.hostTools && item(null, T("Local tools", "本机工具"), T("Optional for reference software", "按参考软件需要选用"), h("span.muted", found.hostTools)),
      S.environment.local_evaluator && item(found.evaluator ? true : null, T("Evaluator", "评估方"), T("checks the results independently and signs them", "独立核对结果并签名"),
        found.evaluator ? h("div.mono.cut", found.evaluator) : h("span.muted", T(`will be a folder on this computer: ${found.evaluatorHome}`, `会放在本机的一个目录里：${found.evaluatorHome}`))),
      !found.complete && item(false, "VeriPort", T("its own files", "自己的文件"),
        h("span.note.red", T("the plugin files are missing next to the program: unpack VeriPort again and keep its files together", "程序旁边缺少插件文件：请重新解压 VeriPort，不要把里面的文件拆开")))),
    h("div", pill(S.detecting ? T("Checking…", "检查中…") : T("Check again", "重新检查"), () => act("detect")))];
}

// ───────────── models ─────────────

const provider = (model) => (model.includes("/") ? model.split("/")[0] : model ? T("other", "其他") : "");
const providers = () => [...new Set((S.detection?.gateway.models || []).map((model) => provider(model.id)))];

function modelsReady() {
  if (!S.detection) return null;
  return S.connection.ownLogin ? S.connection.loggedIn !== false : S.detection.gateway.reachable && !!S.config.model;
}

/** The key and everything the model reads travel unencrypted to another machine. */
function inClear(url) {
  const rest = /^\s*http:\/\/(\[[^\]]*\]|[^/:?]*)/i.exec(url || "");
  return !!rest && !["127.0.0.1", "localhost", "[::1]"].includes(rest[1].toLowerCase());
}

async function connect() {
  const body = { url: ui.url };
  if (ui.keyTouched) body.key = ui.key;
  if (await act("connect", body)) {
    set({ editing: false, viaLogin: null, key: "", keyTouched: false, url: S.connection.url });
    wake();
  }
}

function connectionCard() {
  const { url, hasKey, ownLogin, loggedIn } = S.connection;
  const gateway = S.detection?.gateway;
  const viaLogin = ui.viaLogin ?? ownLogin;
  if (!ownLogin && !viaLogin && !ui.editing && url && gateway && (gateway.reachable || S.detecting)) {
    const count = gateway.models.length;
    const [ok, text] = S.detecting ? [null, T("Connecting…", "正在连接…")]
      : count ? [true, T(`Connected, ${count} models`, `已连接，${count} 个模型`)]
      : [null, T(`Reachable; ${gateway.problem}`, `地址能访问；${gateway.problem}`)];
    return h("div.panel", h("div.line", mark(ok), h("div.grow", h("div.mono.cut", url), h("div.muted", text)), pill(T("Change", "更改"), () => set({ editing: true }))));
  }
  const mode = segments([[false, T("Base URL and API key", "Base URL 和 API Key")], [true, withPi() ? T("pi's own sign-in", "pi 自己的登录") : T("Claude account", "Claude 账号")]], viaLogin, (value) => set({ viaLogin: value }));
  let body;
  if (viaLogin && !ownLogin) {
    body = field(T("Account", "账号"), h("div.row", h("div.grow.muted", url ? T("The saved address and key will be removed.", "存下的地址和密钥会随之去掉。") : withPi() ? T("Use the services you signed in to in pi.", "用你在 pi 里登录的服务。") : T("Use your own Claude subscription.", "用你自己的 Claude 订阅。")), primary(withPi() ? T("Use pi's own sign-in", "改用 pi 自己的登录") : T("Use my Claude account", "改用 Claude 账号"), async () => { if (await act("own-login")) set({ viaLogin: null, url: "", key: "", keyTouched: false, editing: false }); })));
  } else if (viaLogin) {
    body = field(T("Account", "账号"), withPi()
      ? h("div.muted", T("pi uses the services you signed in to in pi itself (run `pi`, then /login). VeriPort neither reads nor changes that sign-in.", "pi 用你在 pi 里登录的服务（运行 `pi`，输入 /login）。VeriPort 不读取也不改动这份登录。"))
      : !S.detection?.claude.path
      ? h("div", T("Install Claude Code on the Setup page first.", "先到“环境”页安装 Claude Code。"))
      : h("div.row", h("span", { class: loggedIn ? "green" : loggedIn === false ? "amber" : "gray" }, loggedIn ? T("Signed in", "已登录") : loggedIn === false ? T("Not signed in", "还没有登录") : T("Checking…", "正在检查…")),
          loggedIn === false && primary(T("Sign in in the browser", "在浏览器里登录"), async () => { if (await act("login")) { ui.target = "setup"; go("terminal"); } })));
  } else {
    const kept = hasKey && !ui.keyTouched && ui.url === url;
    const state = S.detecting ? ["gray", T("Connecting…", "正在连接…")] : url && gateway && !gateway.reachable ? ["red", T(`Not connected: ${gateway.problem}`, `没有连上：${gateway.problem}`)] : null;
    body = [
      field("Base URL", textInput("url", "https://api.example.com/anthropic", { onkeydown: onEnter(connect) }),
        h("div.muted", T("The address your provider gives for Claude Code (Anthropic Messages API).", "服务方给 Claude Code 用的地址（兼容 Anthropic Messages 接口）。")),
        inClear(ui.url) && h("div.note.red", T("This is plain http to another machine: the key and everything the model reads travel unencrypted.", "这是连到另一台机器的明文 http：密钥和模型读到的内容在路上都没有加密。"))),
      field("API Key", textInput("key", kept ? T("Saved; leave empty to keep it", "已保存；不改就留空") : T("Paste the key here", "把密钥粘贴到这里"), { type: "password", autocomplete: "new-password", onkeydown: onEnter(connect), oninput: (event) => set({ key: event.target.value, keyTouched: event.target.value !== "" }) }),
        h("div.muted", T("Stored on this computer, readable only by you, and sent only to the address above.", "存在本机，只有你本人可读，只会发给上面这个地址。"))),
      field("", h("div.row", primary(T("Save and connect", "保存并连接"), connect, !!(ui.url || "").trim()), url && ui.editing && pill(T("Cancel", "取消"), () => set({ editing: false, url, key: "", keyTouched: false })), state && h("div.grow", { class: state[0] }, state[1]))),
    ];
  }
  return h("div.card.big", field(T("Connect with", "连接方式"), mode), body);
}

const ownModel = (role) => (role === P.narrator ? S.config.summary_model : role ? S.config.role_models[role] ?? S.config.subagent_model : S.config.model);

function pickModel(model) {
  ui.filter = "";
  act("model", { role: ui.picking, model });
}

function modelsPage() {
  const chosen = S.connection.ownLogin || S.detection?.gateway.reachable || S.config.model;
  return [title(T("Models", "模型"), T("Connect a model service, then decide who uses which model.", "先接上模型服务，再决定谁用哪个模型。")),
    connectionCard(), chosen && h("div.panel.roster", team(), picker()),
    modelsReady() && h("div", primary(T("Next: start a port", "下一步：启动移植"), () => go("run")))];
}

function team() {
  return h("div.team", [null, ...P.roles, ...(S.connection.ownLogin ? [] : [P.narrator])].map((role) => {
    const [who, own, on] = [persona(role || "main"), ownModel(role), ui.picking === role];
    const text = role === P.narrator && own === P.noSummary ? h("div.muted", T("off", "不汇报")) : own ? h("div.mono.cut", own)
      : role ? h("div.muted", T("same as the supervisor", "同监督者"))
      : S.connection.ownLogin ? h("div.muted", T(`${agentName()}'s default`, `${agentName()} 的默认模型`))
      : h("div.note.amber", T("choose a model", "请选一个模型"));
    return h("button.role", { style: on ? `background:${tint(who.color, 0.1)}` : null, onclick: () => set({ picking: role, filter: "" }) }, avatar(role || "main"),
      h("div.grow", h("div.strong", { style: on ? `color:${who.color}` : null }, who.name), text));
  }));
}

function picker() {
  const [who, picked] = [persona(ui.picking || "main"), ownModel(ui.picking)];
  const own = S.connection.ownLogin;
  const effective = S.models[ui.picking || "main"];
  const option = (label, on, model, blocked) => h("button.option", { class: on ? "on" : "", disabled: !!blocked, onclick: () => pickModel(model) }, h("span.radio"), h("span.grow.cut", label));
  const options = [];
  if (ui.picking) options.push(option(S.config.model ? T(`Same as the supervisor (${S.config.model})`, `同监督者（${S.config.model}）`) : T("Same as the supervisor", "同监督者"), !picked, ""));
  else if (own) options.push(option(T(`${agentName()}'s default`, `${agentName()} 的默认模型`), !picked, ""));
  if (ui.picking === P.narrator) options.push(option(T("No progress reports", "不汇报"), picked === P.noSummary, P.noSummary));
  let families = null;
  const all = own ? [] : S.detection?.gateway.models || [];
  const typed = ui.filter.trim();
  if (own && withPi()) {
    // What pi is signed in to is pi's own business: the model is typed the way pi names it.
    options.push(h("div.muted", T("Type the model the way pi names it, provider/id; `pi --list-models` lists what your sign-in offers.", "按 pi 的写法填模型：服务方/模型名。`pi --list-models` 会列出你登录的服务提供哪些模型。")));
    if (picked && !typed) options.push(option(h("span.mono", picked), true, picked));
  } else if (own) {
    options.push(...S.aliases.map((alias) => option(h("span.mono", alias), picked === alias, alias)));
  } else {
    const names = providers();
    if (names.length > 1 && !typed) families = segments(names.map((name) => [name, `${name} ${all.filter((model) => provider(model.id) === name).length}`]), ui.provider, (value) => set({ provider: value }));
    for (const model of all) {
      if (typed ? !model.id.toLowerCase().includes(typed.toLowerCase()) : provider(model.id) !== ui.provider) continue;
      options.push(option(h("span.mono", model.blocked ? T(`${model.id} (excluded)`, `${model.id}（已排除）`) : model.id), picked === model.id, model.id, model.blocked));
    }
    if (picked && picked !== P.noSummary && !typed && !all.some((model) => model.id === picked)) options.push(option(h("span.mono", picked), true, picked));
  }
  if (typed && !all.some((model) => model.id === typed)) options.push(option(T(`Use “${typed}”`, `就用“${typed}”`), false, typed));
  const separate = Object.keys(S.config.role_models).length || S.config.subagent_model;
  return h("div.picker",
    h("div.row", avatar(who.key, 36), h("div", h("h2", who.name), h("div.muted", who.duty))),
    families,
    textInput("filter", T("Filter the list, or type a model name", "在这里筛选，或者直接写模型名"), { onkeydown: onEnter(() => typed && pickModel(typed)) }),
    h("div.options", options),
    h("div.row.small.wrap",
      !own && pill(S.testing ? T("Testing…", "测试中…") : T("Test this model", "测试这个模型"), () => act("test", { model: effective }), { disabled: S.testing || !effective }),
      ui.picking && ui.picking !== P.narrator && picked && pill(T("Use it for all eight roles", "八个角色都用它"), () => act("model-all", { model: picked })),
      separate && pill(T("Everyone same as the supervisor", "全部改回同监督者"), () => act("model-all", { model: "" }))),
    S.tested && h("div.note", { class: S.tested.ok ? "green" : "red" }, (S.tested.ok ? "✓ " : "✗ ") + S.tested.text),
    !own && ui.picking !== P.narrator && effective && tuningBlock(effective));
}

// How the chosen model runs: thinking level, context, output limit. A change applies to every role that uses the model.
function tuningBlock(model) {
  if (!withPi()) return h("div.tuning", h("div.muted", T("With Claude Code, thinking and context size are up to Claude Code.", "用 Claude Code 时，思考和上下文大小由 Claude Code 决定。")));
  const how = S.tuning?.[model];
  if (!how) return h("div.tuning", h("div.muted", T("How this model runs is shown once the model service is connected.", "连上模型服务后，这里显示这个模型怎么运行。")));
  return h("div.tuning",
    h("div.strong", T("How this model runs", "这个模型怎么运行")),
    h("div.muted", T(`${model}: applies to every role that uses it, from the next run on.`, `${model}：对用它的每个角色都有效，从下一次运行开始。`)),
    how.rows.map((row) => field(row.name, segments(row.choices.map((choice) => [choice.value, choice.label]), row.choices.find((choice) => choice.chosen)?.value, (value) => act("tune", { model, key: row.key, value })))),
    how.note && h("div.note.amber", how.note));
}

// ───────────── run ─────────────

function modelsLine(models) {
  // Whether thinking is on and how large the context is has to be visible before the start.
  const how = (model) => S.tuning?.[model] && h("div.muted", S.tuning[model].text);
  const groups = new Map();
  for (const role of ["main", ...P.roles]) groups.set(models[role], [...(groups.get(models[role]) || []), role]);
  return h("div.row.wrap.grow", [...groups].map(([model, roles]) => h("span.row.small", roles.map((role) => avatar(role)),
    model ? h("span", h("span.mono", model), how(model)) : S.connection.ownLogin ? h("span.muted", T(`${agentName()}'s default`, `${agentName()} 的默认模型`)) : h("span.note.amber", T("not chosen yet", "还没有选")))));
}

const wholeFromOne = (text) => /^[1-9]\d{0,3}$/.test(String(text).trim());

async function start() {
  if (ui.busy) return;
  set({ busy: "start" });
  const id = await act("start", { request: ui.request, permissionMode: ui.mode, maxHours: ui.hours, confirmContract: ui.confirm, parallel: Number(ui.parallel), after: ui.after?.id || "" });
  ui.busy = "";
  if (id) { ui.after = null; ui.target = id; go("terminal"); } else render();
}

/** The request is one paragraph, but the one suggested for a next round is too long for a single line. */
function requestInput() {
  const hint = T("One sentence, e.g. rewrite fastx_trimmer in Rust", "一句话，例如：用 Rust 重写 fastx_trimmer");
  const width = [...(ui.request || "")].reduce((sum, letter) => sum + (letter.charCodeAt(0) > 255 ? 2 : 1), 0);
  return h("textarea.large", { rows: String(Math.min(8, Math.max(1, Math.ceil(width / 72)))), spellcheck: "false", placeholder: hint, "aria-label": hint, value: ui.request ?? "",
    onkeydown: (event) => event.key === "Enter" && !event.isComposing && event.preventDefault(),
    oninput: (event) => set({ request: event.target.value.replace(/\s*\n\s*/g, " ") }) });
}

/** Start the next round from a run: fill in the suggested request, which the user can still change. */
function nextRound(run) {
  set({ after: { id: run.id, round: run.round + 1 }, request: run.review?.prompt || run.request });
  document.querySelector("textarea.large")?.scrollIntoView({ block: "center", behavior: "smooth" });
}

/** What came of a round that has ended, and what to do next. */
function reviewCard(run) {
  if (run.running) return null;
  if (run.reviewing) return h("div.muted", T("Writing the review of this round; this takes a few minutes…", "正在写这一轮的总结，要几分钟…"));
  const review = run.review;
  const failed = review?.problem && h("div.note.amber", T(`The review could not be written: ${review.problem}`, `总结没有写成：${review.problem}`));
  if (!review?.ready) return failed || null;
  const list = (name, items) => items.length > 0 && h("div", h("div.strong", name), h("ul", items.map((item) => h("li", item))));
  const key = `review-${run.id}`;
  const open = ui.open.has(key);
  const later = S.runs.find((one) => one.after === run.id);
  const use = (later ? pill : primary)(T("Use this request for the next round", "用这个任务做下一轮"), () => nextRound(run));
  const head = h("div.row.small.wrap", h("span.strong", T("Review", "总结")), badge(T(`Next round: ${review.direction}`, `下一轮：${review.direction}`), "gray"),
    later && badge(T(`Continued in round ${later.round}`, `已接着做第 ${later.round} 轮`), "blue"), h("span.grow"), quiet(open ? T("Show less", "收起") : T("Read it all", "看全文"), () => flip(key)));
  if (!open) return h("div.review.col.close", head, h("div.gray.clamp", review.summary), failed, !later && h("div.row", use));
  return h("div.review.col.close", head,
    h("div", review.summary),
    list(T("Learned", "经验"), review.lessons),
    h("div", h("div.strong", T("Why", "为什么这样建议")), review.why),
    h("div", h("div.strong", T("Suggested request", "建议的任务")), h("div.suggested", review.prompt)),
    list(T("Left for later rounds", "留给后面几轮"), review.later),
    failed,
    h("div.row.wrap", use, quiet(T("Copy the request", "复制任务"), () => copy(review.prompt)),
      !run.reviewProblem && quiet(T("Write it again", "重新总结"), () => act("review", { run: run.id })),
      h("span.muted", T(`Written by ${review.model} from the log, ${review.at}. It does not count toward the verdict.`, `${review.model} 根据记录写成，${review.at}。不影响结论。`))));
}

function startCard() {
  const problems = [...(S.problems || [T("still checking this computer", "正在检查这台电脑")])];
  if (!(ui.request || "").trim()) problems.push(T("say above what to port", "还没有写要移植什么"));
  if (!wholeFromOne(ui.parallel)) problems.push(T("milestones at the same time: write a whole number from 1 up", "同时做几个里程碑：写一个不小于 1 的整数"));
  const mode = (value, name, what, color) => h("button.mode", { class: ui.mode === value ? "on" : "", "aria-pressed": String(ui.mode === value), onclick: () => set({ mode: value }) }, h("span.strong", name), h("span.note", { class: ui.mode === value ? color : "" }, what));
  return h("div.card.big",
    ui.after && h("div.row.next", h("div.grow",
      h("div.strong", T(`Round ${ui.after.round}`, `第 ${ui.after.round} 轮`)),
      h("div.muted", T("Continues the task below. The new supervisor gets a handoff: how far it got, what was learned, what is still open. Change the request as you like.", "接着之前的任务做。新的监督者会收到一份交接：上一轮做到哪里、学到了什么、还有什么没解决。任务可以随意改。"))),
      pill(T("Start from scratch instead", "不接了，从头开始"), () => set({ after: null }))),
    requestInput(),
    field(T("Directory", "工作目录"), h("div.row", h("span.mono.cut", S.workdirShort), !S.server && pill(T("Choose…", "选择…"), () => openFolders(S.workdir))),
      S.workdirSlow && h("div.note.amber", T("This is on the Windows disk, which is several times slower from WSL. A directory under ~ is better.", "这个目录在 Windows 磁盘上，从 WSL 里读写会慢好几倍。放在 ~ 下面更好。"))),
    field(T("Models", "模型"), h("div.row", modelsLine(S.models), pill(T("Change", "更改"), () => go("models")))),
    field("Agent", segments([["pi", "pi"], ["claude", "Claude Code"]], S.config.agent, (agent) => act("agent", { agent })),
      h("div.muted", withPi()
        ? T("The open-source pi agent. The supervisor and each role run as separate pi processes; watch them on the Terminal page.", "开源的 pi。监督者和每个角色各是一个独立的 pi 进程，在“终端”页看它们做什么。")
        : T("Claude Code runs in its own terminal, which you can watch and type into on the Terminal page.", "Claude Code 在它自己的终端里运行，可以在“终端”页观看并输入。"))),
    field(T("Mode", "方式"), h("div.modes",
      withPi()
        ? mode("acceptEdits", T("Trial run", "试运行"), T("pi reads and edits files and runs veriport commands. Every other command is refused, so nothing gets built or tested.", "pi 可以读写文件、运行 veriport 命令；其他命令一律拒绝，所以不会构建和测试。"), "")
        : mode("acceptEdits", T("Ask me each time", "逐条确认"), T("Claude Code asks in the terminal before it runs a command. Stay at the computer.", "每次要运行命令，Claude Code 都在终端里问你。需要你守在电脑前。"), ""),
      mode("bypassPermissions", T("On its own", "自动运行"), T("The model runs any command without asking. Use it only in a directory and on a machine you are willing to hand over.", "模型不经确认就能运行任何命令。只在你愿意交给它的目录和机器上用。"), "red"))),
    field(T("Contract", "契约"), segments([[false, T("Approved automatically", "自动批准")], [true, T("Wait for me", "等我批准")]], ui.confirm, (confirm) => set({ confirm })),
      h("div.muted", ui.confirm
        ? T("The run stops when the contract is drafted. Read it and the specs on the Documents page, change what you want, then approve it on the Decisions page.", "契约（做什么、做到什么程度）写好后停下，你在“文档”页看契约和规格，想改就改，再到“决定”页批准。")
        : T("The contract says what is ported and how good it has to be. The run goes on as soon as it is drafted.", "契约写明做什么、做到什么程度。写好后不等你，直接往下做。"))),
    field(T("Time limit", "时间上限"), segments([[1, T("1 hour", "1 小时")], [3, T("3 hours", "3 小时")], [8, T("8 hours", "8 小时")], [0, T("No limit", "不限")]], ui.hours, (hours) => set({ hours }))),
    field(T("Milestones at once", "同时做的里程碑"), h("div.row", textInput("parallel", "2", { type: "number", min: "1", step: "1", style: "width:88px", "aria-label": T("Milestones at once", "同时做的里程碑") }),
      h("span.muted.grow", T("Up to this many are worked on side by side, each on its own git branch, and merged one at a time after a review. More finish sooner and use up the model quota faster.", "最多同时做这么多个，各在自己的 git 分支上，审查之后一个一个合并。数字越大越快，额度也用得越快。")))),
    field("", h("div.row", primary(ui.busy === "start" ? T("Starting…", "正在启动…") : T("Start", "启动"), start, !problems.length && !ui.busy),
      h("div.grow", problems.length
        ? h("span.note.amber", T(`Cannot start yet: ${problems.join("; ")}`, `还不能启动：${problems.join("；")}`))
        : h("span.muted", S.wsl
          ? T("Runs in the background and keeps going if you close this page. Keep the WSL window open.", "在后台运行，关掉网页也会继续。WSL 的窗口不要关。")
          : T("Runs in the background and keeps going if you close this page.", "在后台运行，关掉这个网页也会继续。")))),
      (S.detection?.warnings || []).map((warning) => h("div.note.amber", T(`Note: ${warning} (see the Setup page)`, `注意：${warning}（见“环境”页）`)))));
}

const stop = (id) => pill(T("Stop", "停止"), () => confirm(T("Stop this run?", "停止这次运行？")) && act("stop", { run: id }));

/** Show what a task left behind before asking what to delete. */
async function askRemove(id) {
  if (ui.remove?.working) return;
  if (ui.remove?.id === id) return set({ remove: null });
  set({ remove: { id, plan: null, chosen: [] }, removed: null });
  try {
    const plan = await call("/api/leftovers?run=" + encodeURIComponent(id));
    if (ui.remove?.id === id) set({ remove: { ...ui.remove, plan } });
  } catch (error) {
    if (ui.remove?.id === id) ui.remove = null;
    fail(error);
  }
}

async function remove(name) {
  const { id, chosen } = ui.remove;
  set({ remove: { ...ui.remove, working: true } });
  const said = await act(name, { run: id, dir: S.workdir, projects: chosen });
  set({ remove: null, removed: said ? { workdir: S.workdir, said } : null });
}

function removeCard({ id, plan, chosen, working }) {
  if (!plan) return h("div.muted", T("Adding up what this task left behind…", "正在统计这个任务留下的文件…"));
  const toggle = (path) => set({ remove: { ...ui.remove, chosen: chosen.includes(path) ? chosen.filter((one) => one !== path) : [...chosen, path] } });
  return h("div.col.close.confirm",
    h("div", T(`The task's record and conversations (${plan.records}, runs: ${plan.attempts}) are deleted. Choose what else goes:`, `会删掉这个任务的记录和会话（${plan.records}，共运行 ${plan.attempts} 次）。要一起删的文件夹，请自己勾选：`)),
    plan.projects.map((one) => h("button.leftover", { "data-key": one.path, role: "checkbox", "aria-checked": String(chosen.includes(one.path)), disabled: working || !!one.problem, onclick: () => toggle(one.path) },
      h("span.tick", chosen.includes(one.path) && "✓"),
      h("span.grow",
        h("div", T(`Project folder ${one.name}`, `项目文件夹 ${one.name}`), " ", h("span.muted", one.size)),
        h("div.muted.mono", one.short),
        one.parts.length > 0 && h("div.muted", T(`together with ${one.parts.join(", ")}`, `连同 ${one.parts.join("、")}`)),
        one.others.length > 0 && h("div.note.amber", T(`Another task also worked on it: ${one.others.join("; ")}`, `另有任务也做过它：${one.others.join("；")}`)),
        one.problem && h("div.note.amber", T(`Cannot be deleted: ${one.problem}`, `不能删：${one.problem}`))))),
    !plan.projects.length && h("div.muted", T("No project folder of this task was found.", "没有找到这个任务的项目文件夹。")),
    h("div.muted", T("Everything goes to the trash and can be put back. Hold-out data on the evaluator's side is not touched. The build cache is deleted for good, compiled programs included; compiling again brings it back.", "都移到废纸篓，可以找回。评估方那边的留出数据不动。构建缓存是直接删除的，编译好的程序也在里面，重新编译就有。")),
    plan.projects.some((one) => !chosen.includes(one.path)) && h("div.note.amber", T("Folders left unticked stay on disk. Once the record is gone they can no longer be deleted from here.", "没有勾选的文件夹会留在磁盘上。记录删掉以后，就不能再从这里删它们了。")),
    h("div.row.wrap",
      primary(working ? T("Working…", "正在处理…") : chosen.length ? T("Move the record and folders to the trash", "把记录和文件夹移到废纸篓") : T("Move the record to the trash", "把记录移到废纸篓"), () => remove("delete"), !working),
      !working && plan.cache && pill(T(`Only delete the build cache (${plan.cache})`, `只清构建缓存（${plan.cache}）`), () => remove("clean")),
      !working && pill(T("Cancel", "取消"), () => set({ remove: null }))));
}

function runsCard() {
  return h("div.col.close", h("h2", T("Runs in this directory", "这个目录里的运行")),
    S.runs.map((run) => h("div.card.task", { "data-key": run.id },
      h("div.row.small.top", badge(run.label, run.color), run.round > 1 && badge(T(`Round ${run.round}`, `第 ${run.round} 轮`), "gray"), h("span.grow.strong.clamp", run.request), h("span.muted", run.elapsed)),
      run.recent.length > 0 && h("div.recent", run.recent.slice(-4).map((step, index, all) => h("div.row.small", h("span.by", step.who && step.who !== all[index - 1]?.who && chip(step.who)), h("span.grow.cut.muted", step.text)))),
      run.result && h("div.gray", run.result),
      run.errors && h("div.note", { class: run.color === "gray" ? "amber" : "red", style: "white-space:pre-wrap" }, run.errors),
      reviewCard(run),
      h("div.row.small.wrap",
        (run.running ? pill : quiet)(run.running ? T("Watch", "看进展") : T("Log", "看记录"), () => { ui.target = run.id; go("terminal"); }),
        run.project && quiet(T("Results", "看结果"), async () => { if (await act("project", { run: run.id })) go("overview"); }),
        !run.running && !run.review?.ready && !run.reviewing && !run.reviewProblem && quiet(T("Review", "总结"), () => act("review", { run: run.id })),
        !run.running && !run.review?.ready && quiet(T("Next round", "下一轮"), () => nextRound(run)),
        h("span.grow"),
        run.running ? stop(run.id) : quiet(T("Delete…", "删除…"), () => askRemove(run.id))),
      ui.remove?.id === run.id && removeCard(ui.remove))));
}

function runPage() {
  const head = [title(T("Run", "运行"), S.server ? T("This page controls the project on the scheduling server.", "这里管理调度服务器上的项目。") : T("Build the selected project or start an agent.", "编译当前项目或启动 Agent。")), environmentControls(false)];
  if (!S.environment || S.environment.route.scheduler) return head;
  const removed = ui.removed?.workdir === S.workdir && h("div.card", h("div.row", mark(true), h("div.grow", ui.removed.said), pill(T("Close", "关闭"), () => set({ removed: null }))));
  if (!S.runs.length) return [head, removed, startCard()];
  return S.runs.some((run) => run.running) ? [head, removed, runsCard(), startCard()] : [head, startCard(), removed, runsCard()];
}

async function openFolders(path) {
  try {
    const folders = await call("/api/dirs?path=" + encodeURIComponent(path || ""));
    set({ folders: { ...folders, typed: folders.path } });
  } catch (error) {
    fail(error);
  }
}

function folderDialog() {
  const { path, parent, names, home, typed } = ui.folders;
  const close = () => set({ folders: null });
  const change = (value) => set({ folders: { ...ui.folders, typed: value } });
  const inside = (name) => (path === "/" ? "/" : path + "/") + name;
  return h("div.veil", { onclick: (event) => event.target === event.currentTarget && close(), onkeydown: (event) => event.key === "Escape" && close() },
    h("div.dialog", { role: "dialog", "aria-modal": "true" },
      h("h2", T("Choose the working directory", "选择工作目录")),
      h("div.muted", T("The port is created here. Write a new name at the end to make a new folder.", "移植的项目会建在这里。在末尾写一个新名字，就会新建这个目录。")),
      h("div.row", h("input", { type: "text", spellcheck: "false", "aria-label": T("Path", "路径"), value: typed, oninput: (event) => change(event.target.value), onkeydown: onEnter(() => openFolders(ui.folders.typed)) }), pill(T("Home", "家目录"), () => openFolders(home))),
      h("div.folders", { "data-key": path }, parent && h("button", { onclick: () => openFolders(parent) }, "↑ .."), names.map((name) => h("button", { onclick: () => openFolders(inside(name)) }, name)),
        !names.length && h("div.muted", { style: "padding:8px 12px" }, T("No folders in here.", "里面没有子目录。"))),
      h("div.row", h("div.grow"), pill(T("Cancel", "取消"), close), primary(T("Use this directory", "用这个目录"), async () => { if (await act("workdir", { path: ui.folders.typed })) close(); }, !!typed.trim()))));
}

// ───────────── terminal ─────────────

/** Claude Code's own screen, in one run. */
class Screen {
  constructor(run, box) {
    this.run = run;
    this.box = box;
    this.queue = "";
    this.sending = false;
    this.live = false;
    this.closed = false;
    const theme = { background: "#10161d", foreground: "#e6edf3", cursor: "#e6edf3", selectionBackground: "#3b5170" };
    ["#484f58", "#ff7b72", "#7ee787", "#e3b341", "#79c0ff", "#d2a8ff", "#76e3ea", "#d0d7de", "#6e7681", "#ffa198", "#a5f3ad", "#f2cc60", "#a5d6ff", "#e2c5ff", "#b3f0ff", "#ffffff"]
      .forEach((color, at) => { theme[["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"][at % 8].replace(/^./, (c) => (at < 8 ? c : "bright" + c.toUpperCase()))] = color; });
    this.term = new Terminal({ fontSize: 13, fontFamily: getComputedStyle(document.documentElement).getPropertyValue("--mono"), theme, scrollback: 5000, allowProposedApi: true, macOptionIsMeta: true });
    this.fit = new FitAddon.FitAddon();
    this.term.loadAddon(this.fit);
    this.term.loadAddon(new Unicode11Addon.Unicode11Addon());
    this.term.unicode.activeVersion = "11";
    this.term.open(box);
    // Old content holds questions that were answered long ago: say nothing until it has all been shown.
    this.term.onData((data) => this.live && this.type(data));
    this.term.onBinary((data) => this.live && this.type(data));
    this.term.onTitleChange((text) => set({ waiting: text.startsWith("✳") }));
    this.term.onWriteParsed(() => this.look());
    // Claude Code asks the terminal to put selected text on the clipboard.
    this.term.parser.registerOscHandler(52, (data) => {
      const text = data.split(";")[1];
      if (this.live && text && text !== "?") {
        try { copy(new TextDecoder().decode(Uint8Array.from(atob(text), (c) => c.charCodeAt(0)))); } catch { /* not text */ }
      }
      return true;
    });
    this.term.attachCustomKeyEventHandler((event) => {
      if (event.type !== "keydown" || event.isComposing) return true;
      const mod = event.ctrlKey || event.metaKey;
      if (mod && event.key.toLowerCase() === "c" && this.term.hasSelection()) {
        copy(this.term.getSelection());
        this.term.clearSelection();
        event.preventDefault();
        return false;
      }
      // Leave pasting to the browser: it hands over the text without asking for permission.
      if (mod && event.key.toLowerCase() === "v") return false;
      if (event.key === "Enter" && event.shiftKey) {
        event.preventDefault();
        this.type("\x1b\r");
        return false;
      }
      return true;
    });
    this.observer = new ResizeObserver(() => this.resize());
    this.observer.observe(box);
    this.focused = () => document.hidden || this.resize(true);
    window.addEventListener("focus", this.focused);
    this.resize(true);
    this.term.focus();
    this.follow();
  }

  resize(force) {
    if (this.closed || !this.box.clientWidth) return;
    this.fit.fit();
    const { cols, rows } = this.term;
    if (!force && this.size === `${cols}x${rows}`) return;
    this.size = `${cols}x${rows}`;
    call("/api/keys", { run: this.run, cols, rows }).catch(() => { this.size = ""; });
  }

  type(text) {
    this.queue += text;
    this.send();
  }

  /** One request at a time, so keys arrive in the order they were typed. */
  async send() {
    if (this.sending) return;
    this.sending = true;
    while (this.queue) {
      const keys = this.queue;
      this.queue = "";
      try { await call("/api/keys", { run: this.run, keys }); } catch { /* the run has just ended */ }
    }
    this.sending = false;
  }

  async follow() {
    let [file, from, end] = ["0", 0, null];
    while (!this.closed) {
      if (document.hidden) {
        await new Promise((done) => document.addEventListener("visibilitychange", done, { once: true }));
        continue;
      }
      let response, bytes;
      try {
        response = await call(`/api/screen?run=${encodeURIComponent(this.run)}&file=${file}&from=${from}`, null, true);
        bytes = new Uint8Array(await response.arrayBuffer());
      } catch (error) {
        if (error instanceof Refused) return gate();
        await new Promise((done) => setTimeout(done, 1000));
        continue;
      }
      if (this.closed) return;
      const head = (name) => response.headers.get(name);
      if (bytes.length) {
        if (head("X-File") !== file) {
          if (file !== "0") this.term.reset();
          file = head("X-File");
          if (end === null) end = Number(head("X-End"));
        }
        await new Promise((done) => this.term.write(bytes, done));
      }
      from = Number(head("X-Next"));
      if (!this.live && (end === null ? !bytes.length : from >= end)) {
        this.live = true;
        this.resize(true);
      }
      if (head("X-Ended")) return wake();
    }
  }

  /** Two questions Claude Code asks before it starts; both begin on “No”, so a plain Enter would quit. */
  look() {
    const buffer = this.term.buffer.active;
    let shown = "";
    for (let row = 0; row < this.term.rows; row++) shown += buffer.getLine(buffer.baseY + row)?.translateToString(true) ?? "";
    shown = shown.replace(/\s+/g, "");
    const question = shown.includes("Yes,Itrustthisfolder") ? "trust" : shown.includes("Yes,Iaccept") ? "accept" : "";
    if (question !== ui.question) set({ question });
  }

  close() {
    this.closed = true;
    this.observer.disconnect();
    window.removeEventListener("focus", this.focused);
    this.term.dispose();
    Object.assign(ui, { waiting: false, question: "" });
  }
}

/** The line-by-line record of a run without a screen, or of the installation. */
class Log {
  constructor(target, box) {
    Object.assign(this, { target, box, count: 0, closed: false, lang: S.lang });
    this.follow();
  }

  async follow() {
    while (!this.closed) {
      let more = false;
      try {
        const answer = document.hidden ? null : await call(`/api/log?target=${encodeURIComponent(this.target)}&from=${this.count}`);
        if (this.closed) return;
        if (answer) {
          more = answer.more;
          this.add(answer);
        }
      } catch (error) {
        if (error instanceof Refused) return gate();
      }
      await new Promise((done) => setTimeout(done, more ? 0 : this.writing ? 250 : 600));
    }
  }

  add({ start, lines, live = [] }) {
    const box = this.box;
    const atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
    // What is being written right now is not in the log yet: it is redrawn at the end on every poll.
    box.querySelectorAll(".writing").forEach((row) => row.remove());
    this.lines({ start, lines });
    this.writing = live.length > 0;
    if (this.writing) box.querySelector(".idle")?.remove();
    box.append(...live.map(([who, text, thinking]) => {
      const name = persona(who);
      return h("div.writing", { class: thinking ? "thinking" : "" },
        h("span.at", "···"), h("span.who", { style: `color:${tint(name.color, 0.55)}` }, name.name),
        h("span.text", text.split("\n").slice(-8).join("\n"), h("span.caret", "▍")));
    }));
    if (atEnd) box.scrollTop = box.scrollHeight;
  }

  lines({ start, lines }) {
    const box = this.box;
    if (start !== this.count) {
      box.replaceChildren();
      if (start) box.append(h("div", h("span.text.output", T(`… ${start} earlier lines are not shown`, `… 更早的 ${start} 行没有显示`))));
    }
    this.count = start + lines.length;
    if (!lines.length) return;
    box.querySelector(".idle")?.remove();
    box.append(...lines.map(([kind, who, at, text]) => {
      const lead = at && !["output", "failure"].includes(kind);
      const name = lead && who ? persona(who) : null;
      return h("div", { class: lead ? "lead" : "" },
        this.target !== "setup" && [h("span.at", lead ? at : " "), h("span.who", { style: name ? `color:${tint(name.color, 0.55)}` : null }, name ? name.name : " ")],
        h("span.text", { class: kind }, linked(text)));
    }));
    while (box.childElementCount > 12000) box.firstElementChild.remove();
  }

  close() {
    this.closed = true;
  }
}

/** Addresses become links: signing in prints one to open. */
function linked(text) {
  return text.split(/(https?:\/\/[^\s"'<>]+)/).map((part, at) => (at % 2 ? h("a", { href: part, target: "_blank", rel: "noreferrer noopener" }, part) : part));
}

let viewer = null;

function currentTarget() {
  if (ui.target === "setup" ? S.job : S.runs.some((run) => run.id === ui.target)) return ui.target;
  return S.job?.running ? "setup" : S.runs[0]?.id ?? (S.job ? "setup" : null);
}

function terminalPage() {
  const target = currentTarget();
  const run = S.runs.find((one) => one.id === target);
  const live = !!run?.screen;
  const choices = S.runs.map((one) => [one.id, (one.running ? "● " : "") + one.id.replace(/^\d{4}(\d\d)(\d\d)-(\d\d)(\d\d).*/, "$1-$2 $3:$4")]);
  if (S.job) choices.push(["setup", T("Installation", "安装过程")]);
  const working = new Set(run?.running ? Object.keys(run.crew).filter((role) => run.crew[role]) : []);
  if (live && !ui.waiting) working.add("main");
  const waits = live && (ui.waiting || ui.question);
  const question = { trust: T("Claude Code asks whether you trust this directory. To go on: press ↓ to choose Yes, then Enter.", "Claude Code 在问：是否信任这个目录。要继续，按 ↓ 选中 Yes，再按回车。"),
    accept: T("Claude Code asks whether it may run commands without asking each time. To go on: press ↓ to choose Yes, then Enter.", "Claude Code 在问：是否允许它不经逐条确认就运行命令。同意就按 ↓ 选中 Yes，再按回车。") }[ui.question];
  return [
    h("div.row.top", h("div.grow", title(T("Terminal", "终端"), live
      ? T("This is Claude Code itself. Watch it direct the agents, or click it and type.", "这就是 Claude Code 本身：看它怎么分派各个角色，点一下就能打字。")
      : target === "setup" ? T("What is being downloaded and installed, step by step.", "逐步看下载和安装了什么。")
      : run?.agent === "pi" ? T("What pi and its role agents do and are writing right now. While it runs you can say something to the supervisor at the bottom.", "看 pi 和各个角色做了什么、现在正在写什么。运行中可以在底部对监督者说话。")
      : T("What Claude Code did, line by line.", "逐行看 Claude Code 做了什么。"))),
      choices.length > 1 && segments(choices, target, (value) => set({ target: value }))),
    run && h("div.row", waits ? badge(T("waiting for you", "等你操作"), "amber") : badge(run.label, run.color), h("span.grow.cut.strong", run.request), h("span.muted", run.elapsed), run.running && stop(run.id)),
    target === "setup" && jobProgress(false),
    run && h("div.panel.crew", ["main", ...P.roles].map((role) => {
      const who = persona(role);
      const seen = role === "main" || role in run.crew;
      return h("div.member", { class: seen ? "" : "absent", style: working.has(role) ? `background:${tint(who.color, 0.18)}` : null, title: who.duty }, avatar(role),
        h("span.cut", { style: `color:${who.color}` }, who.name), h("span.mono.cut", run.models[role] ? run.models[role].split("/").pop() : T("default", "默认")));
    })),
    run && progressReport(run),
    live && question && h("div.note.amber", question),
    h("div.screen", { "data-key": `${target}-${live}-${live || S.lang}` },
      !live && target && h("div.tools",
        h("button", { onclick: () => copy([...document.querySelectorAll(".log .text")].map((line) => line.textContent).join("\n")) }, T("Copy all", "复制全部")),
        h("button", { onclick: () => { const log = document.querySelector(".log"); log.scrollTop = log.scrollHeight; } }, T("Jump to latest", "回到最新"))),
      live ? h("div.live", { "data-keep": true }) : target ? h("div.log", { "data-keep": true }, h("div.idle", run && !run.running ? T("This run left no output.", "这次运行没有留下输出。") : T("Waiting for the first line…", "等待第一行输出…")))
        : h("div.idle", T("Nothing to show yet. Start a port on the Run page and follow it here.", "还没有内容。在“运行”页启动一次移植，就能在这里看着它做。")),
      run?.errors && h("div.log.failure", { style: "flex:none;padding:8px 16px;white-space:pre-wrap" }, h("span.text.failure", run.errors)),
      run?.listens && h("div.say",
        h("div.row", avatar("researcher"), textInput("say", T("Say something to the supervisor of this run…", "对这次运行的监督者说一句话…"), { class: "grow", onkeydown: onEnter(() => say(run.id)) }),
          primary(T("Send", "发送"), () => say(run.id), !!(ui.say || "").trim())),
        h("div.hint", T("The supervisor reads it after its current step. While a role agent is working, that is when the agent reports back.", "监督者做完当前这一步后看到。它正在等某个角色干活时，要等那个角色交回来。"))))];
}

/** How far the project is, in a few words from a model that does none of the work. */
function progressReport({ brief, running }) {
  if (!brief || !(brief.text || brief.problem || running)) return null;
  const who = persona(P.narrator);
  return h("div.panel.brief", avatar(P.narrator), h("span.strong", { style: `color:${who.color}` }, who.name),
    h("div.grow",
      brief.text ? h("div", brief.text) : !brief.problem && h("div.muted", T("The first progress report comes about 10 minutes into the run.", "运行约 10 分钟后给出第一次进度汇报。")),
      brief.problem && h("div.note.amber", T(`The latest report failed: ${brief.problem}`, `最近一次汇报没有做成：${brief.problem}`))),
    brief.at && h("span.muted", brief.at));
}

/** Hand what was typed to the supervisor of a running pi run. */
async function say(run) {
  const text = (ui.say || "").trim();
  if (text && await act("say", { run, text })) set({ say: "" });
}

/** Attach the terminal or the log to the box that the page has for it now. */
function attach() {
  const box = document.querySelector(".screen [data-keep]");
  if (viewer && viewer.box !== box) {
    viewer.close();
    viewer = null;
  }
  if (box && !viewer) viewer = box.className === "live" ? new Screen(currentTarget(), box) : new Log(currentTarget(), box);
}

// ───────────── decisions ─────────────

function pick(id, choice) {
  if (ui.reading?.id !== id) ui.reading = null;
  const revision = S.desk.items.find((item) => item.id === id)?.revision;
  const other = ui.pick?.id !== id || ui.pick.revision !== revision;
  set({ pick: { id, choice, revision }, outcome: null, ...(other ? { answer: "", note: "" } : {}) });
}

const named = () => { const name = (ui.name || "").trim(); return name && name !== "auto"; };

async function settle(name, body) {
  const said = await act(name, { dir: S.dir, by: ui.name.trim(), ...body });
  if (said) set({ outcome: said, pick: null });
}

const isReading = (item) => ui.reading?.id === item.id && ui.reading.revision === item.revision;
const evidenceLabel = () => T("Code and output", "代码与输出");

function closeReview() {
  const opener = ui.reading?.opener;
  set({ reading: null });
  requestAnimationFrame(() => opener?.focus());
}

function openReview(item, tab, opener) {
  if (isReading(item) && ui.reading.tab === tab) return closeReview();
  if (!isReading(item)) ui.reading = { id: item.id, revision: item.revision, index: 0 };
  ui.reading.opener = opener;
  reviewTab(tab, true);
}

function reviewTab(tab, fromCard = false) {
  const reading = ui.reading;
  reading.tab = tab;
  // Asking only needs the conversation already in the desk, even if the file is unavailable.
  if (tab !== "ask" && !reading.review && !reading.loading && !reading.error) loadReview(reading);
  render();
  requestAnimationFrame(() => {
    if (ui.reading !== reading) return;
    const pane = document.querySelector(".review-pane");
    if (!pane) return;
    if (fromCard) reading.opener.scrollIntoView({ block: "nearest" });
    if (tab === "ask") pane.querySelector(".turn:last-child")?.scrollIntoView({ block: "start" });
    if (fromCard || tab === "ask") (pane.querySelector("textarea") || pane).focus({ preventScroll: true });
  });
}

async function loadReview(reading) {
  reading.loading = true;
  reading.error = "";
  const query = new URLSearchParams({ dir: S.dir, id: reading.id, revision: reading.revision });
  try {
    const review = await call("/api/decision-review?" + query);
    // The request can finish after the user has closed the pane or switched records.
    if (reading !== ui.reading) return;
    reading.review = review;
    const source = review.snippets.findIndex((file) => file.kind === "source" && file.lines.length);
    reading.index = source >= 0 ? source : Math.max(0, review.snippets.findIndex((file) => file.lines.length));
  } catch (error) {
    if (reading !== ui.reading) return;
    if (error instanceof Refused) return gate();
    reading.error = error.message || T("Could not load the record.", "无法读取这条记录。");
  }
  reading.loading = false;
  render();
}

function readButton(item, tab) {
  const active = isReading(item) && ui.reading.tab === tab;
  const count = item.turns.length;
  let text;
  if (tab === "evidence") text = evidenceLabel();
  else if (tab === "file") text = active ? T("Hide the file", "收起原文") : T("Read the file", "看原文");
  else if (item.busy) text = T("Checking…", "正在查证…");
  else text = count ? T(`Questions (${count})`, `追问记录（${count}）`) : T("Ask why", "追问原因");
  return pill(text, (event) => openReview(item, tab, event.currentTarget), { class: active ? "on" : "", "aria-expanded": String(active), "aria-controls": active && "review-pane" });
}

function evidenceView(item, reading) {
  const { snippets } = reading.review;
  const askForEvidence = !item.busy && !S.desk.askProblem && pill(T("Ask for evidence", "追问证据"), () => {
    if (!ui.questions.get(item.revision)) ui.questions.set(item.revision, T("Which input triggers this? Show the command, actual output and corresponding lines of code.", "什么输入会触发这个问题？请给出复现命令、实际输出和对应的源码行。"));
    reviewTab("ask");
  });
  const file = snippets[reading.index];
  if (!file) return h("div.review-missing",
    h("div.strong", T("No preview available", "没有可预览的证据")),
    h("div.gray", T("Check the original record for a file and line number or a saved output before deciding.", "请先核对原文，确认源码位置或实际输出后再决定。")), askForEvidence);
  const { path, lines, notice } = file;
  return [
    h("div.review-files", snippets.map((one, index) => h("button", { title: one.path, "aria-pressed": String(index === reading.index),
      onclick: () => { reading.index = index; render(); } },
      h("span", one.kind === "source" ? T("Code", "代码") : T("Output", "输出")), h("span.cut", one.path.split(/[\\/]/).pop())))),
    h("div.review-path.mono", path),
    lines.some((line) => line.cited) && h("div.review-legend", T("Blue marks the cited lines", "蓝色标出记录引用的行")),
    notice && h("div.review-warning", notice),
    !lines.length ? h("div.review-missing", !notice && T("No text to preview.", "没有可预览的文本。"), askForEvidence)
      : h("div.review-code", { "data-key": "snippet-" + reading.index, tabindex: 0 }, lines.map(({ number, text, cited }, index) => [
        index > 0 && number > lines[index - 1].number + 1 && h("div.review-gap", T("… lines omitted …", "… 中间行省略 …")),
        h("div.code-line", { class: cited ? "cited" : "" }, h("span", { "aria-hidden": "true" }, number), h("code", text)),
      ])),
  ];
}

function reviewPane(item) {
  const reading = ui.reading;
  const { review, error, tab } = reading;
  let content;
  if (tab === "ask") content = inquiry(item);
  else if (error) content = h("div.review-missing", h("div.note.red", { role: "alert" }, error), pill(T("Retry", "重试"), () => { loadReview(reading); render(); }));
  else if (!review) content = h("div.muted", { role: "status" }, T("Loading…", "正在读取…"));
  else if (tab === "file") content = [h("div.review-path.mono", review.path), h("pre.whole", { tabindex: 0 }, review.text)];
  else content = evidenceView(item, reading);
  return h("aside.review-pane", { "data-key": item.revision, id: "review-pane", tabindex: -1, "aria-label": T("Review ", "核对 ") + item.id,
    onkeydown: (event) => { if (event.key === "Escape" && !event.isComposing) closeReview(); } },
    h("div.row.small", badge(item.id, "blue"), h("h2.grow.clamp", { title: item.title }, item.title), quiet(T("Close", "关闭"), closeReview)),
    segments([["evidence", evidenceLabel()], ["file", T("Original record", "原文")], ["ask", T("Questions", "追问")]], tab, reviewTab),
    content);
}

const factList = (facts) => facts.length > 0 && h("div.col.tight", facts.map(([name, text]) => h("div.fact", name && h("span", name), h("span.grow", text))));

async function ask(item, question) {
  if (item.busy || !question.trim()) return;
  const drafts = ui.questions;
  if (!await act("ask", { dir: S.dir, id: item.id, question })) return;
  if (drafts.get(item.revision) === question) drafts.delete(item.revision);
  render();
  requestAnimationFrame(() => {
    if (isReading(item)) document.querySelector(".review-pane .turn:last-child")?.scrollIntoView({ block: "start" });
  });
}

/** Questions about a decision, answered by an agent that only reads. */
function inquiry(item) {
  const question = ui.questions.get(item.revision) || "";
  const ready = !item.busy && !S.desk.askProblem;
  const turns = item.turns.map((turn, index) => {
    const last = index === item.turns.length - 1;
    const facts = [turn.model, turn.at, turn.looked > 0 && T(`looked at ${turn.looked} places`, `查了 ${turn.looked} 处`)].filter(Boolean).join(" · ");
    return h("div.turn", { "data-key": turn.at + index },
      h("div.row.top", avatar("researcher"), h("div.grow.strong", turn.question)),
      turn.blocks.length > 0 && h("div.document", turn.blocks.map(paper)),
      turn.problem && h("div.note.amber", T(`Not answered: ${turn.problem}`, `没有答成：${turn.problem}`)),
      last && item.busy ? h("div.muted.cut", turn.looking ? T(`Looking into it: ${turn.looking}`, `正在查：${turn.looking}`) : T("Looking into it; this can take a few minutes…", "正在查，可能要几分钟…"))
        : h("div.row.wrap", h("span.muted.grow", facts), last && pill(T("Have the agents find out", "让 Agent 去查"), () => pass(turn.pass))));
  });
  return h("div.inquiry",
    h("div.conversation", { tabindex: 0 }, turns.length ? turns : [
      h("h2", T("Ask about this record", "围绕这条记录追问")),
      item.suggestions.map((text) => pill(text, () => ask(item, text), { disabled: !ready })),
    ]),
    !item.busy && h("div.col.close",
      h("textarea", { rows: 3, maxlength: 2000, spellcheck: "false", value: question, "data-key": "ask-" + item.id,
        placeholder: item.turns.length ? T("Ask further…", "接着问…") : T("What do you need to know before you can decide?", "要弄清什么，才好决定？"),
        "aria-label": T("Your question", "要问的问题"),
        oninput: (event) => { ui.questions.set(item.revision, event.target.value); render(); },
        onkeydown: (event) => {
          if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
            event.preventDefault();
            if (ready) ask(item, event.target.value);
          }
        } }),
      h("div.row", h("div.grow", S.desk.askProblem ? h("div.note.amber", S.desk.askProblem)
        : h("div.muted", T("A read-only agent answers. You make the decision.", "Agent 只读文件，回答供你参考。决定由你记录。"))),
        primary(T("Ask", "提问"), () => ask(item, question), ready && !!question.trim()))));
}

function itemCard(item) {
  const mine = ui.pick?.id === item.id && ui.pick.revision === item.revision ? ui.pick : null;
  const evidence = item.facts[item.evidenceIndex];
  const facts = item.facts.filter((_, index) => index !== item.evidenceIndex);
  const option = (key, label, means) => h("button.choice", { class: mine?.choice === key ? "on" : "", "aria-pressed": String(mine?.choice === key), onclick: () => pick(item.id, key) }, h("span.radio"), h("span.strong", label), h("span.grow.gray", means));
  const options = item.choices.map((choice) => option(choice.key, choice.label, choice.means));
  if (item.open) options.push(option("", options.length ? T("Something else", "都不选，自己写") : T("Write your decision", "写下你的决定"), ""));
  const answered = mine && (mine.choice || ui.answer.trim());
  return h("div.card.wide.decision", { "data-key": item.id, class: isReading(item) ? "reading" : "" },
    h("div.row.small", badge(item.id, "amber"), h("span.muted.grow", item.kind), readButton(item, "file")),
    h("h2", item.title),
    factList(facts),
    (evidence || item.type === "issue" || item.type === "finding") && h("div.decision-evidence",
      readButton(item, "evidence"),
      evidence ? h("div.grow.mono", evidence[1]) : h("span.grow.muted", T("No evidence cited in this record.", "这条记录未注明证据。"))),
    h("div.row.small", h("span.grow.strong", item.type === "issue" ? T("Should the port preserve this behavior?", "移植时要保留这种行为吗？") : T("Your decision", "你的决定")),
      readButton(item, "ask")),
    h("div.col.close", options),
    mine && h("div.col.close",
      !mine.choice && textInput("answer", T("Write what you decide", "写下你的决定")),
      textInput("note", T("Reason (optional)", "理由（可以不写）")),
      h("div.row.wrap", primary(T("Record", "记录"), () => settle("decide", { id: item.id, revision: mine.revision, decision: mine.choice || ui.answer, note: ui.note }), named() && answered), pill(T("Cancel", "取消"), () => set({ pick: null })),
        !named() ? h("span.note.amber", T("Write your name above first.", "先在上面写上你的名字。")) : !answered && h("span.note.amber", T("Write what you decide first.", "先写下你的决定。")))));
}

function contractCard({ reference, facts }) {
  return h("div.card.wide", { "data-key": "contract" },
    h("div.row.top", badge(T("Contract", "契约"), "amber"), h("div.grow", h("h2", T(`Approve the contract for ${reference}`, `批准 ${reference} 的移植契约`)), h("div.muted", T("What will be ported, and how good it has to be", "移植什么，做到什么程度"))), pill(T("Read and edit", "查看和修改"), () => openDoc("veriport/contract.yaml"))),
    factList(facts),
    h("div.row", primary(T("Approve and lock", "批准并锁定"), () => settle("approve", {}), named() && !S.desk.drafting),
      S.desk.drafting ? h("span.note.amber", T("The spec-writer is still working on it.", "规格 Agent 还在写，等它写完。"))
        : !named() ? h("span.note.amber", T("Write your name above first.", "先在上面写上你的名字。"))
        : h("span.muted", T("Once locked, no agent can change it.", "锁定之后，任何 Agent 都不能再改。"))));
}

/** Fill in the request that continues this project; starting it is left to the user. */
function goOn(more = "") {
  const name = S.dir.split("/").pop();
  ui.request = T(`The project ${name} already exists; continue from the position recorded in veriport/ledger.md`, `${name} 这个项目已经建好，从 veriport/ledger.md 记录的位置接着做`) + (more && T(". ", "。") + more);
  go("run");
}

function outcomeCard() {
  if (!ui.outcome) return null;
  const [next, button] = S.desk.liveRun
    ? [S.runs.find((one) => one.id === S.desk.liveRun)?.agent === "pi"
        ? T("The run does not notice by itself. Tell its supervisor on the Terminal page, in the box at the bottom.", "正在进行的运行不会自己发现。去“终端”页，在底部的输入框里告诉监督者一声。")
        : T("The run does not notice by itself. Tell Claude Code to continue in the terminal.", "正在进行的运行不会自己发现。去终端对 Claude Code 说一声“继续”。"), pill(T("Go to the terminal", "去终端"), () => { ui.target = S.desk.liveRun; go("terminal"); })]
    : [T("Nothing is running. To have the agents go on from here, start another run.", "现在没有在进行的运行。要让各个角色接着做，再启动一次。"),
      pill(T("Continue the port", "接着做"), () => goOn())];
  return h("div.card", h("div.row", mark(true), h("div.grow", h("div", ui.outcome), h("div.muted", next)), button));
}

function decidePage() {
  const { items, draft, problem, waiting } = S.desk;
  const head = title(T("Decisions", "决定"), T("Review the evidence before choosing. Only you can record a decision, and your choice stays a draft until you do.", "先核对证据再选择，点击“记录”才会生效。只有你能记录决定。"));
  if (!items.length && !draft && !problem) {
    return [head, outcomeCard(), h("div.card.empty", avatar("researcher", 44), h("h2", T("Nothing to decide yet", "现在没有要你决定的事")), h("div.muted", T("When a port needs you, it appears here and is counted in the sidebar.", "移植过程中需要你的时候，会列在这里，左边也会显示数字。")))];
  }
  const decided = items.filter((item) => item.ruling);
  const reading = items.find(isReading);
  const list = h("div.scroll", outcomeCard(), problem && h("div.note.red", problem),
      h("h2", waiting ? T(`Waiting for you (${waiting})`, `等你决定（${waiting}）`) : T("Nothing is waiting for you", "没有在等你的事")),
      draft && contractCard(draft),
      items.filter((item) => !item.ruling).map(itemCard),
      decided.length > 0 && h("h2", T("Decided", "已经决定")),
      decided.length > 0 && h("div.panel", decided.map((item) => {
        const { decision, by, at, note } = item.ruling;
        if (ui.pick?.id === item.id) return h("div.line", { "data-key": item.id }, h("div.grow", itemCard(item)));
        const own = !item.choices.some((choice) => choice.key === decision);
        return h("div.line", { "data-key": item.id }, badge(item.id, "gray"), h("div.grow", h("div.cut", item.title), h("div.muted.cut", [by, at, note].filter(Boolean).join(" · "))), badge((item.decided || "").slice(0, 24), "green"),
          pill(T("Change", "更改"), () => { pick(item.id, own ? "" : decision); if (own) set({ answer: decision }); }));
      })));
  return [head,
    h("div.card.decider", h("div.row.small", avatar("researcher", 30), h("span.strong", T("Decided by", "决定人")), h("div.grow", textInput("name", T("Your name, recorded with every decision", "你的名字，会和每个决定记在一起"))), h("span.muted.cut", S.dirShort))),
    h("div.decision-layout", list, reading && reviewPane(reading))];
}

// ───────────── documents ─────────────

function openDoc(rel) {
  ui.doc[S.dir] = rel;
  document.querySelector(".paper")?.scrollTo(0, 0);
  go("documents");
}

/** Put a message where the agents will read it: the box of a running pi, the terminal of Claude Code, or a new run. */
function pass(text) {
  const run = S.runs.find((one) => one.id === S.desk.liveRun);
  if (!run) return goOn(text);
  ui.target = run.id;
  if (run.agent === "pi") ui.say = text;
  else copy(text);
  go("terminal");
}

const inline = (spans) => spans.map(({ text, bold, italic, code }) => (code ? h("code", text) : bold || italic ? h("span", { class: (bold ? "bold " : "") + (italic ? "italic" : "") }, text) : text));

function paper(block, index) {
  const indent = block.depth ? `margin-left:${(block.depth - 1) * 20}px` : null;
  if (block.kind === "heading") return h("div.head", { class: "l" + block.level, "data-at": index, role: "heading", "aria-level": block.level }, inline(block.spans));
  if (block.kind === "code") return h("pre", { style: indent }, block.text);
  if (block.kind === "rule") return h("hr");
  if (block.kind === "table") {
    return h("div.sheet", h("table", h("thead", h("tr", block.head.map((cell) => h("th", inline(cell))))), h("tbody", block.rows.map((row) => h("tr", row.map((cell) => h("td", inline(cell))))))));
  }
  return h("div.para", { class: block.quote ? "quote" : "", style: indent }, block.depth > 0 && h("span.marker", block.marker), h("span.words", inline(block.spans)));
}

/** The laid out document, built once per version: it can be long, and the page is drawn often. */
let drawn = { page: null, node: null };
function laidOut(page) {
  if (drawn.page !== page) drawn = { page, node: h("div.document", page.blocks.map(paper)) };
  return drawn.node.cloneNode(true);
}

function startEdit() {
  ui.edits[editKey(D.doc.rel)] = { version: D.version, before: D.text, text: D.text, problem: "", conflict: false };
  render();
  // The page is drawn in the next frame. Start at the top, where reading starts.
  requestAnimationFrame(() => {
    const area = document.querySelector("textarea.source");
    if (!area) return;
    area.setSelectionRange(0, 0);
    area.focus({ preventScroll: true });
    area.scrollTop = 0;
  });
}

async function saveEdit(rel) {
  const [key, edit] = [editKey(rel), ui.edits[editKey(rel)]];
  const changed = [...new Set([...(ui.told?.changed || []), rel])];
  try {
    const { said, state } = await call("/api/document", { dir: S.dir, rel, version: edit.version, text: edit.text, changed });
    if (said.saved === "conflict") Object.assign(edit, { conflict: true, problem: "" });
    else {
      delete ui.edits[key];
      if (said.saved === "done") ui.told = { changed, text: said.tell };
    }
    accept(state);
    render();
  } catch (error) {
    if (error instanceof Refused || error instanceof TypeError) return fail(error);
    Object.assign(edit, { problem: error.message, conflict: false });
    render();
  }
}

/** The file changed since it was opened. Keep this text and save it over the new content, on the user's word. */
async function keepMine(rel) {
  const edit = ui.edits[editKey(rel)];
  try {
    const now = await call(`/api/document?dir=${encodeURIComponent(S.dir)}&rel=${encodeURIComponent(rel)}`);
    Object.assign(edit, { version: now.version, conflict: false });
    await saveEdit(rel);
  } catch (error) {
    fail(error);
  }
}

const dropEdit = (rel) => { delete ui.edits[editKey(rel)]; render(); };

function editor(doc, edit) {
  return [
    edit.conflict && h("div.row.wrap.note.amber", h("span.grow", T("This file was changed while you were editing, probably by an agent. Nothing was saved.", "你修改期间这个文件又变了，多半是 Agent 改的。还没有保存。")),
      pill(T("Save mine over it", "用我的盖掉它"), () => keepMine(doc.rel)), pill(T("Drop mine, show the new one", "放弃我的，看新的"), () => dropEdit(doc.rel))),
    edit.problem && h("div.note.red.wordy", edit.problem),
    h("textarea.source", { "data-key": doc.rel, spellcheck: "false", "aria-label": doc.title, value: edit.text,
      oninput: (event) => { edit.text = event.target.value; render(); },
      onkeydown: (event) => { if ((event.metaKey || event.ctrlKey) && event.key === "s") { event.preventDefault(); if (dirty(edit) && !S.docs.writing) saveEdit(doc.rel); } } }),
    h("div.row", primary(T("Save", "保存"), () => saveEdit(doc.rel), dirty(edit) && !S.docs.writing), pill(dirty(edit) ? T("Discard changes", "放弃修改") : T("Close", "关闭"), () => dropEdit(doc.rel)),
      S.docs.writing ? h("span.note.amber", T("The spec-writer is still working. You can save when it is done.", "规格 Agent 还在写，等它写完才能保存。")) : h("span.muted", T("The previous version stays in the history.", "改之前的内容会留在历史里。"))),
  ];
}

function toldCard() {
  if (!ui.told) return null;
  const run = S.runs.find((one) => one.id === S.desk.liveRun);
  const [note, label] = !run ? [T("Nothing is running. The next run reads the new content.", "现在没有在进行的运行，下一次启动会读到新的内容。"), T("Continue the port", "接着做")]
    : run.agent === "pi" ? [T("The run does not notice by itself.", "正在进行的运行不会自己发现。"), T("Tell the supervisor", "去告诉监督者")]
    : [T("The run does not notice by itself. The message is copied; paste it in the terminal.", "正在进行的运行不会自己发现。会把要说的话复制好，去终端粘贴。"), T("Copy and go to the terminal", "复制并去终端")];
  return h("div.card.saved", h("div.row", mark(true), h("div.grow", h("div", T(`Saved: ${ui.told.changed.join(", ")}`, `已保存：${ui.told.changed.join("、")}`)), h("div.muted", note)),
    pill(label, () => { const { text } = ui.told; ui.told = null; pass(text); }), quiet(T("Close", "关闭"), () => set({ told: null }))));
}

function documentsPage() {
  const head = title(T("Documents", "文档"), T("What is being ported and how it is judged, why, and how it went. You can change the specs, and the contract until it is approved.", "移植什么、怎么算对、理由和经过都在这里。规格可以改，契约在批准之前也可以改。"));
  const rows = S.docs.rows;
  if (!rows.length) {
    return [head, h("div.card.empty", avatar("spec-writer", 44), h("h2", T("No documents yet", "还没有文档")),
      h("div.muted", T("The profile comes first, then the contract and the specs. They appear here as soon as they are written.", "先有画像，再有契约和规格，写出来就会显示在这里。")))];
  }
  const doc = chosenDoc();
  const page = D && D.dir === S.dir && D.doc.rel === doc.rel ? D : null;
  const edit = ui.edits[editKey(doc.rel)];
  const outline = !edit && !ui.raw && page?.blocks ? page.blocks.map((block, at) => ({ ...block, at })).filter((block) => block.kind === "heading" && block.level > 1 && block.level < 4) : [];
  const jump = (at) => document.querySelector(`.paper [data-at="${at}"]`)?.scrollIntoView({ block: "start" });
  const groups = [...new Set(rows.map((row) => row.group))];
  const state = { edit: [T("editable", "可以改"), "green"], locked: [T("locked", "已锁定"), "gray"], read: [T("read only", "只读"), "gray"] }[doc.access];
  return [head, toldCard(), h("div.library",
    h("div.shelf", groups.map((group) => [h("div.group", { "data-key": group }, group), rows.filter((row) => row.group === group).map((row) => [
      h("button.book", { "data-key": row.rel, class: row === doc ? "on" : "", "aria-current": row === doc ? "true" : null, title: row.rel, onclick: () => openDoc(row.rel) }, h("span.grow.cut", row.title), dirty(ui.edits[editKey(row.rel)]) && h("i.dot", { title: T("not saved", "还没有保存") })),
      row === doc && outline.length > 2 && h("div.outline", { "data-key": "outline" }, outline.map((block) => h("button", { class: "l" + block.level, onclick: () => jump(block.at) }, block.spans.map((span) => span.text).join("")))),
    ])])),
    h("div.desk", { "data-key": doc.rel },
      h("div.row.top", h("div.grow", h("div.row.small", h("h2.cut", doc.title), badge(...state)), h("div.muted.wordy", h("span.mono", doc.rel), ` · ${doc.when} · ${doc.note}`)),
        !edit && page?.blocks && segments([[false, T("Layout", "排版")], [true, T("Source", "原文")]], ui.raw, (raw) => set({ raw })),
        !edit && doc.access === "edit" && pill(T("Ask the agents", "请 Agent 改"), () => pass(page?.ask || ""), { disabled: !page }),
        !edit && doc.access === "edit" && primary(T("Edit", "修改"), startEdit, !!page && !S.docs.writing)),
      !edit && doc.access === "edit" && S.docs.writing && h("div.note.amber", T("The spec-writer is still working on these documents.", "规格 Agent 还在写这些文档，等它写完再改。")),
      edit ? editor(doc, edit) : h("div.paper", !page ? h("div.muted", T("Reading…", "正在读取…")) : ui.raw || !page.blocks ? h("pre.whole", page.text) : laidOut(page))))];
}

window.addEventListener("beforeunload", (event) => { if (Object.values(ui.edits).some(dirty)) event.preventDefault(); });

// ───────────── results ─────────────

function nothingYet(name) {
  return [title(name), h("div.card.empty", h("div.row.small.wrap", ["main", ...P.roles].map((role) => avatar(role, 36))), h("h2", T("Nobody has started working yet", "大家还没有开工")),
    h("div.gray", T("Start a port, and its results and history appear here.", "启动一次移植之后，结果和过程会显示在这里。")), primary(T("Start a port", "启动移植"), () => go("run")), h("div.muted", `${S.dirShort}: ${S.summaryProblem || ""}`))];
}

const resultsHead = (s) => h("div.row.top", h("div.grow", title(s.title, s.request)), pill(T("Recheck", "重新校验"), () => act("recheck")));
const failures = (rows) => rows.map((row) => h("div.row.small.wrap", badge(row.layer, "red"), h("span.gray", row.case), h("span", row.name), row.stage && badge(row.stage, "amber"), h("span.muted", row.matched)));

/** Fits in half the width; a Chinese character is as wide as two letters. */
const brief = (text) => [...text].reduce((sum, char) => sum + (char.charCodeAt(0) > 255 ? 2 : 1), 0) <= 68;

/** Some reasons list every file concerned. */
function blocker(text) {
  if (text.length <= 400) return h("div", "· " + text);
  const all = ui.open.has(text);
  return h("div.col.tight", h("div", "· " + (all ? text : text.slice(0, 300) + "…")),
    h("div", pill(all ? T("Show less", "收起") : T("Show all", "显示全部"), () => { all ? ui.open.delete(text) : ui.open.add(text); render(); })));
}

/** Findings are grouped: the same check failing on many cases is one row, opened with a click. */
function findingsCard(s) {
  const group = (section, one) => {
    const key = `found-${section.key}-${one.what}`;
    const open = ui.open.has(key);
    return h("div", { "data-key": key },
      h("button.cluster", { onclick: () => flip(key), "aria-expanded": String(open) }, h("span.arrow", open ? "▾" : "▸"), h("span.what.cut", one.what), h("span.muted.grow.cut", one.preview), h("span.muted", one.milestones), h("b", one.rows.length)),
      open && h("div.members", one.rows.map((row) => h("div.row.small.top", h("span.muted.mono", row.id), h("div.grow", row.place, row.problems.map((text) => h("div.note.amber", text))),
        row.severity && badge(row.severity, row.serious ? "amber" : "gray"), row.affects && h("span.muted", T(`affects ${row.affects}`, `涉及 ${row.affects}`))))));
  };
  return h("div.card", h("div.row.small", h("h2.grow", T("Findings", "发现记录")), h("span.muted", s.findingsNote)),
    !s.findings.length && h("div.muted", T("No open findings.", "没有未解决的发现。")),
    s.findings.map((section) => h("div.section", { "data-key": section.key },
      h("div.row.small", badge(section.count, section.color), h("span.strong", section.label), h("span.muted.grow", section.note), section.waiting && pill(T("Decide", "去决定"), () => go("decide"))),
      section.groups.map((one) => group(section, one)))));
}

function overviewPage() {
  const s = S.summary;
  if (!s) return nothingYet(T("Overview", "总览"));
  return [resultsHead(s),
    h("div.verdict", { class: s.color }, h("b", s.verdict), h("div", s.science), h("div.muted", s.worth)),
    h("div.panel.tiles", s.tiles.map((tile) => h("div", h("div.muted", tile.name), h("div.value", { class: tile.color || "" }, tile.value), h("div.muted", tile.note)))),
    s.blockers.length > 0 && h("div.card", h("h2", T("Reasons the contract is not met", "未达标的原因")), h("div.milestones", s.blockers.filter(brief).map(blocker)), s.blockers.filter((text) => !brief(text)).map(blocker)),
    h("div.card", h("h2", s.milestonesTitle), !s.milestones.length && h("div.muted", T("None defined yet. They appear here once the contract is drafted.", "尚未定义。契约起草完成后会出现在这里。")),
      s.milestones.length > 0 && h("div.steps", s.milestones.map((row) => h("i", { class: row.color }))),
      h("div.milestones", s.milestones.map((row) => h("div.row.small", h("span.muted.id", row.id), h("span.grow.cut", { class: row.color === "gray" ? "muted" : "" }, row.title), row.checks && h("span.muted", row.checks), badge(row.status, row.color))))),
    findingsCard(s),
    s.layers
      ? h("div.card", h("div.row.small.wrap", avatar("evaluator"), h("h2", T("Five-layer validation", "五层验证")), badge(s.layers.kind, s.layers.color), h("span.muted", s.layers.note)),
          h("div.five", s.layers.rows.map((row) => h("div", h("div.strong", row.label), h("div.value", { class: row.color }, row.text), h("div.muted", row.note)))), s.layers.accepted && h("div.muted", s.layers.accepted), failures(s.layers.failed))
      : h("div.card", h("h2", T("Five-layer validation", "五层验证")), h("div.muted", T("No evaluation results yet.", "还没有评估结果。"))),
    h("div.half",
      h("div.card", h("h2", T("Cross-check", "交叉检验")), h("div.muted", s.crosscheck)),
      h("div.card", h("h2", T("Thickness of the acceptance list", "验收清单的厚度")), s.thickness.map((text) => h("div.muted", text)))),
    h("div.card", h("div.row.small", avatar("researcher"), h("h2.grow", T("Once the port agrees: for the researcher to decide", "一致之后：由研究者决定")), pill(T("Decide", "去决定"), () => go("decide"))), s.after.map((text) => h("div.muted", text))),
    h("div.muted", s.integrity)];
}

const involves = (row, key) => row.who === key || (key === "evaluator" && row.evaluator);

function trend() {
  const evals = E.rows.filter((row) => row.eval);
  const card = (...rest) => h("div.card", h("div.row.small.wrap", h("h2", T(`Evaluations (${evals.length})`, `历次评估（${evals.length} 次）`)), h("span.muted", T("Each column is one evaluation, oldest on the left. Green: every check in the layer passed; red: a check failed; gray: the layer did not run.", "每一列是一次评估，从左到右按时间。绿：该层全部通过；红：有检查未通过；灰：该层没有运行。"))), ...rest);
  if (!evals.length) return card(h("div.muted", T("No evaluations yet.", "还没有评估。")));
  return card(h("div.trend", h("div", P.layers.map((layer) => h("span", { style: "text-align:left" }, layer)), h("span", { style: "text-align:left" }, T("env", "环境"))),
    evals.slice(-40).map((row) => h("div", row.eval.layers.map((layer) => h("i", { class: layer.color, title: layer.text })), h("span", { class: row.eval.independent ? "green" : "" }, row.eval.independent ? T("I", "独") : T("L", "本"))))),
    h("div.muted", T("\"I\" is a result signed by the independent evaluation environment, \"L\" is a local evaluation on the development machine. Only the former counts toward the report.", "“独”是独立评估环境签名的结果，“本”是开发机上的本地评估。只有前者计入报告。")));
}

function eventRow(row) {
  const all = ui.open.has(row.index);
  const failed = row.eval?.failed || [];
  return h("div.event", { "data-key": row.index }, h("time", row.clock), h("div.rail", h("i", { class: row.color })),
    h("div.grow.col.tight", h("div.row.small.wrap", chip(row.who), row.evaluator && chip("evaluator"), h("span.grow.strong", row.title),
      row.oversight === "research" && pill(T("Review evidence", "查看裁决依据"), () => go("decide"))),
      row.eval && [h("div.row.small.wrap", badge(row.eval.independent ? T("Independent evaluation, signature valid", "独立评估，签名有效") : T("Local evaluation", "本地评估"), row.eval.independent ? "green" : "gray"), row.eval.layers.map((layer) => badge(layer.text, layer.color))), row.eval.since && h("div.muted", row.eval.since)],
      failures(all ? failed : failed.slice(0, 4)),
      failed.length > 4 && h("div", pill(all ? T("Show less", "收起") : T(`${failed.length - 4} more failed`, `还有 ${failed.length - 4} 项未通过`), () => { all ? ui.open.delete(row.index) : ui.open.add(row.index); render(); })),
      row.detail && h("div.muted", { style: "white-space:pre-wrap;overflow-wrap:anywhere" }, row.detail)));
}

function timelinePage() {
  if (!S.summary) return nothingYet(T("Timeline", "时间线"));
  const audit = E.rows.findLast((row) => row.oversight);
  const count = (group) => E.rows.filter((row) => row.group === group).length;
  let rows = E.rows.filter((row) => (!ui.group || row.group === ui.group) && (!ui.actor || involves(row, ui.actor)));
  const earlier = E.hidden + Math.max(0, rows.length - 400);
  rows = rows.slice(-400);
  if (ui.newest) rows.reverse();
  const list = [];
  let section = "";
  for (const row of rows) {
    const key = `${row.date} ${row.iteration}`;
    if (key !== section) list.push(h("div.round", { "data-key": key }, h("span.strong", row.iteration ? T(`Iteration ${row.iteration}`, `第 ${row.iteration} 轮`) : T("Preparation", "准备阶段")), h("span.muted", row.date)));
    section = key;
    list.push(eventRow(row));
  }
  return [resultsHead(S.summary),
    audit && !ui.actor && !ui.group && h("div.card",
      h("div.row.small.wrap", avatar("auditor"), h("h2.grow", T("Latest independent review", "最近的独立审计")),
        h("span.muted", audit.date + " " + audit.clock),
        pill(T("All reviews", "全部审计记录"), () => set({ actor: "auditor", group: "" }))),
      h("div.row.small.wrap", h("span.strong.grow", { class: audit.color, style: "overflow-wrap:anywhere" }, audit.title),
        audit.oversight === "research" && pill(T("Review evidence", "查看裁决依据"), () => go("decide"))),
      audit.detail && h("div.muted", { style: "white-space:pre-wrap;overflow-wrap:anywhere" }, audit.detail)),
    h("div.card", h("div.row.small.wrap", h("h2", T("Roles", "角色")), h("span.muted", T("Click a role to see only its events.", "点一个角色只看它的事件。"))),
      h("div.roles", P.cast.filter((who) => who.key !== "agent" && who.key !== P.narrator).map((who) => {
        const [total, on] = [E.rows.filter((row) => involves(row, who.key)).length, ui.actor === who.key];
        return h("button", { class: total ? "" : "none", title: who.duty, style: on ? `border-color:${who.color};background:${tint(who.color, 0.08)}` : null, onclick: () => set({ actor: on ? "" : who.key }) }, avatar(who.key, 36),
          h("div.grow", h("div.cut.strong", { style: `color:${who.color}` }, who.name), h("div.muted.cut", T(`${who.nick} · ${total}`, `${who.nick} · ${total} 条`))));
      }))),
    trend(),
    h("div.row.wrap", h("div.grow", segments([["", T(`All ${E.rows.length}`, `全部 ${E.rows.length}`)], ["eval", T(`Evaluations ${count("eval")}`, `评估 ${count("eval")}`)], ["denied", T(`Blocked ${count("denied")}`, `被拦下 ${count("denied")}`)], ["agent", T(`Delegation ${count("agent")}`, `角色调度 ${count("agent")}`)], ["progress", T(`Other ${count("progress")}`, `其他 ${count("progress")}`)]], ui.group, (group) => set({ group }))),
      pill(ui.newest ? T("Newest first", "最新在上") : T("Oldest first", "最早在上"), () => set({ newest: !ui.newest }))),
    h("div.card", earlier > 0 && h("div.muted", T(`${earlier} earlier events are not shown; see all of them with veriport log.`, `更早的 ${earlier} 条没有显示，用 veriport log 查看全部。`)), list.length ? h("div", list) : h("div.muted", T("No events of this kind yet.", "这一类还没有事件。")))];
}

// ───────────── history ─────────────

/** Ask what going back to a snapshot would change, before asking whether to do it. */
async function askBack(id) {
  if (ui.back?.id === id) return set({ back: null });
  set({ back: { id, plan: null } });
  try {
    const plan = await call(`/api/rollback?dir=${encodeURIComponent(S.dir)}&id=${id}`);
    if (ui.back?.id === id) set({ back: { id, plan } });
  } catch (error) {
    ui.back = null;
    fail(error);
  }
}

async function goBack(id) {
  set({ back: { ...ui.back, working: true } });
  const said = await act("rollback", { dir: S.dir, id });
  set({ back: null, ...(said ? { returned: { dir: S.dir, said } } : {}) });
}

const fileList = (files) => files.rows.length > 0 && h("div.files", files.rows.map((file) => h("div", h("b", { class: { A: "green", D: "red" }[file.mark] || "amber" }, file.mark), h("span.grow", { class: file.own ? "" : "gray" }, file.path), h("span.muted", file.lines))),
  files.more > 0 && h("div.muted", T(`and ${files.more} more; veriport history <id> lists them all`, `另有 ${files.more} 个，用 veriport history <编号> 查看全部`)));

function backCard({ id, plan, working }) {
  if (!plan) return h("div.muted", T("Comparing with the files as they are now…", "正在和现在的文件比较…"));
  if (!plan.count) return h("div.row", h("span.grow.muted", T("The implementation is already the same as in this version.", "实现已经和这个版本一样。")), pill(T("Close", "关闭"), () => set({ back: null })));
  return h("div.col.close.confirm",
    h("div.strong", T(`Going back would change these implementation files (${plan.count}):`, `退回会改动 ${plan.count} 个实现文件：`)), fileList(plan.files),
    plan.withdrawn.length > 0 && h("div.note.amber", T(`Milestones that would no longer count as passed: ${plan.withdrawn.join(", ")}`, `不再算通过的里程碑：${plan.withdrawn.join("、")}`)),
    h("div.muted", T("The acceptance criteria, your decisions, the findings and the event log stay as they are now. The code has to be evaluated again. The current state is saved first, so you can come back to it.", "验收标准、你的决定、发现记录和事件日志保持现在的样子。代码要重新评估。现在的样子会先存一份，之后可以再回来。")),
    h("div.row", primary(working ? T("Rolling back…", "正在退回…") : T("Yes, go back to this version", "确定，退回到这一版"), () => goBack(id), !working), pill(T("Cancel", "取消"), () => set({ back: null }))));
}

function historyPage() {
  if (!S.summary) return nothingYet(T("History", "历史"));
  const head = h("div.row.top", h("div.grow", title(T("History", "历史"), T("VeriPort saves the project at every evaluation, passed milestone and approval. You can go back to any of these versions; agents cannot.", "每次评估、里程碑通过和批准契约时，VeriPort 都会存一份项目。你可以退回到其中任何一版，Agent 不能。"))),
    pill(T("Refresh", "刷新"), loadHistory));
  if (!H) return [head, h("div.muted", T("Reading…", "正在读取…"))];
  const returned = ui.returned?.dir === S.dir && h("div.card", h("div.row", mark(true), h("div.grow", h("div", ui.returned.said), h("div.muted", T("No evaluation covers this code yet.", "现在还没有针对这份代码的评估。"))), pill(T("Close", "关闭"), () => set({ returned: null }))));
  if (H.problem) return [head, returned, h("div.card", h("div.row", mark(false), h("div.grow", H.problem)))];
  if (!H.rows.length) return [head, h("div.card.empty", h("h2", T("No versions yet", "还没有版本")), h("div.muted", T("The next evaluation saves the first one.", "下一次评估会存下第一份。")))];
  const busy = !!S.desk.liveRun;
  return [head, returned,
    h("div.card", h("div.row.small.wrap", h("h2", T("Since the last version", "最新版本之后")), h("span.muted", H.unsaved.text)), fileList(H.unsaved)),
    busy && h("div.note.amber", T("A run is working on this project. Stop it before going back to an earlier version.", "有一次运行正在做这个项目，先停下它，才能退回。")),
    h("div.panel", H.rows.map((row, at) => {
      const [open, back] = [ui.open.has(row.id), ui.back?.id === row.id ? ui.back : null];
      return h("div.line.version", { "data-key": row.id },
        h("div.row", h("span.mono.muted", row.short), h("span.muted.when", row.when), h("div.grow", h("div.row.small", h("i.dot", { class: row.color }), h("span.strong", row.title)), h("div.muted", row.files.text, row.skipped > 0 && T(`; large files not saved: ${row.skipped}`, `；${row.skipped} 个大文件没有存`))),
          row.files.rows.length > 0 && pill(open ? T("Hide files", "收起文件") : T("Files", "看文件"), () => { open ? ui.open.delete(row.id) : ui.open.add(row.id); render(); }),
          (at > 0 || H.edited) && pill(T("Roll back to this version", "退回到这一版"), () => askBack(row.id), { disabled: busy, "aria-expanded": String(!!back) })),
        open && fileList(row.files), back && backCard(back));
    }))];
}

// ───────────── the whole page ─────────────

/** Which project these pages are about, and the others in the directory to switch to. */
function projectBar() {
  if (S.server || !["setup", "run", "decide", "documents", "overview", "timeline", "history"].includes(ui.tab) || !S.projects.length) return null;
  const dot = (one) => one.running && h("i.dot.busy");
  return h("div.row.small.wrap.projects", h("span.muted", T("Project", "项目")),
    S.projects.length > 1
      ? S.projects.map((one) => h("button.pill", { "data-key": one.dir, class: one.shown ? "on" : "", "aria-pressed": String(one.shown), onclick: () => one.shown || act("project", { dir: one.dir }) }, dot(one), one.name))
      : h("span.strong", dot(S.projects[0]), S.projects[0].name),
    S.projects.some((one) => one.running) && h("span.muted", T("Blue dot: a run is working on it", "蓝点：有运行正在做它")));
}

const PAGES = { setup: setupPage, models: modelsPage, run: runPage, terminal: terminalPage, decide: decidePage, documents: documentsPage, overview: overviewPage, timeline: timelinePage, history: historyPage };

function sidebar() {
  const found = S.detection;
  const ready = S.environment && (S.environment.route.scheduler || (found && !missing().length && !(withPi() && found.piTooOld) && (!S.environment.local_build || found.linker) && found.curl && found.git.path && found.complete));
  const todo = (ok) => (ok == null ? null : ok ? h("b.green", "✓") : h("i.dot"));
  const count = (number, color) => number > 0 && h("b", { class: color }, number);
  const nav = (tab, name, hint) => h("button.nav", { class: ui.tab === tab ? "on" : "", "aria-current": ui.tab === tab ? "page" : null, title: name, onclick: () => go(tab) }, pixels(ICONS[tab], (cell) => (cell === "o" ? "currentColor" : null), 18), h("span", name), hint);
  const other = S.lang === "zh" ? ["en", "English"] : ["zh", "中文"];
  return h("nav.side",
    h("div.brand", h("span.logo", pixels(LOGO, (cell) => ({ o: "#e8743b", m: "#9aa4af" })[cell], 24)), h("div", "VeriPort", h("span.release", "v" + S.version))),
    h("div.group", T("Get ready", "准备")), nav("setup", T("Setup", "环境"), todo(found && ready)), nav("models", T("Models", "模型"), todo(modelsReady())),
    h("div.group", T("Work", "工作")), nav("run", T("Run", "运行"), count(S.runs.filter((run) => run.running).length, "blue")), nav("terminal", T("Terminal", "终端")), nav("decide", T("Decisions", "决定"), count(S.desk.waiting, "amber")),
    nav("documents", T("Documents", "文档"), Object.entries(ui.edits).some(([key, edit]) => key.startsWith(S.dir + "\n") && dirty(edit)) && h("i.dot")),
    h("div.group", T("Results", "结果")), nav("overview", T("Overview", "总览")), nav("timeline", T("Timeline", "时间线"), count(S.eventCount, "gray")), nav("history", T("History", "历史")),
    h("button.nav.lang", { onclick: () => setLang(other[0]) }, h("span.gray", other[1])));
}

async function setLang(lang) {
  if (!(await act("lang", { lang }))) return;
  P = await call("/api/personas");
  Object.assign(ui, { outcome: null, returned: null });
  render();
}

let queued = false;
function render() {
  if (queued || !S || !P) return;
  queued = true;
  requestAnimationFrame(() => {
    queued = false;
    if (!token) return;
    document.documentElement.lang = S.lang;
    document.title = (S.desk.waiting ? `(${S.desk.waiting}) ` : "") + "VeriPort";
    const fixed = ["terminal", "decide", "documents"].includes(ui.tab);
    const next = h("div", { id: "app" }, h("div.shell", sidebar(), h("main", { class: fixed ? "fixed" : "", "data-key": ui.tab },
      ui.offline && h("div.offline", S.server ? T("Connection lost. Reconnect from the desktop and check the job ID.", "连接中断，请从桌面重新连接并核对原任务编号。") : T("VeriPort has stopped. Start veriport web again in the terminal and open the new link.", "VeriPort 已经停了。在终端里重新运行 veriport web，再打开新的链接。")),
      h("div.page", { class: ["overview", "timeline", "history"].includes(ui.tab) ? "tight" : ui.tab === "decide" && ui.reading ? "reviewing" : "" }, projectBar(), PAGES[ui.tab]()))),
      ui.folders && folderDialog(), ui.toast && h("div.toast", { role: "alert", onclick: () => set({ toast: "" }) }, ui.toast));
    patch(document.getElementById("app"), next);
    attach();
  });
}

/** Shown without access: before a link is opened, after it was used elsewhere, or after VeriPort was restarted. */
function gate() {
  token = "";
  localStorage.removeItem("veriport-token");
  viewer?.close();
  viewer = null;
  document.getElementById("app").replaceChildren(h("div.gate", h("div.card.big",
    h("h1", "VeriPort"),
    h("div", "链接已用过或已失效。请从桌面重新连接，或在运行 veriport web 的终端按回车获取新链接。"),
    h("div.gray", "This link has expired or was used. Reconnect from the desktop or press Enter in the veriport web terminal."))));
}

const CODE = /^[0-9a-f]{32}$/;
// A new link pasted into this same tab changes only the part after #, which does not load the page again.
window.addEventListener("hashchange", () => CODE.test(location.hash.slice(1)) && location.reload());

async function enter() {
  const code = location.hash.slice(1);
  if (CODE.test(code)) {
    history.replaceState(null, "", "/");
    try {
      token = (await call("/api/enter", { code })).token;
      localStorage.setItem("veriport-token", token);
    } catch { /* used before: this browser may still have access */ }
  }
  if (!token) return gate();
  try {
    P = await call("/api/personas");
    accept(await call("/api/state"));
    if (!S.langChosen && navigator.language.startsWith("zh") && S.lang !== "zh") await setLang("zh");
  } catch (error) {
    if (error instanceof Refused) return gate();
  }
  poll();
}

enter();
