"use strict";
const $ = (q) => document.querySelector(q);
if (location.hash.length > 1) {
  sessionStorage.token = location.hash.slice(1);
  history.replaceState(null, "", "/"); // out of the address bar and history
}
let state = null, drag = null, view = null;

async function call(action, body) {
  const answer = await fetch("/api/" + (action || "state"), {
    method: action ? "POST" : "GET",
    headers: { "X-Hopdesk-Token": sessionStorage.token || "", "Content-Type": "application/json" },
    body: action ? JSON.stringify(body || {}) : undefined,
  });
  const value = await answer.json();
  if (answer.status === 401) throw new Error("Open this page from the hopdesk menu, or run: hopdesk settings");
  if (!answer.ok) throw Object.assign(new Error(value.error), { leave: value.leave });
  return value;
}
async function act(action, body) {
  try {
    const value = await call(action, body);
    if (value.devices) show(value);
    return value;
  } catch (error) {
    tell(error.message, true);
    // Linked already: the same again, but leaving the others.
    if (error.leave) $("#result").append(" ", make("button", "Leave them and link", { onclick: () => link({ ...body, leave: true }) }));
  }
}
async function link(body) {
  tell("Asking the other device…");
  if (await act("link", body)) $("#link").reset();
}
function tell(text, bad) {
  $("#result").textContent = text;
  $("#result").className = bad ? "bad" : "";
}
function make(tag, text, props) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  return Object.assign(node, props);
}

function show(next) {
  const before = state;
  state = next;
  $("#status").textContent = next.status;
  $("#hotkey").textContent = next.hotkey;
  $("#permission").hidden = !next.permission;
  $("#permission p").textContent = next.permission || "";
  $("#permission button").textContent = next.os === "linux" ? "Allow" : "Open System Settings";
  $("#files-barred").hidden = !next.files_barred;
  $("#files-barred p").textContent = next.files_barred || "";
  $("#files-barred button").hidden = next.os !== "macos";
  if (!drag) drawDesk();
  drawDevices(before);
  drawFound(before);
  drawMeet(next.meet);
  $("#code").hidden = !next.code;
  // A code made before this page was opened is not left where nobody sees it.
  if (next.code && !(before && before.code)) $("#code").closest("details").open = true;
  if (next.code) {
    $("#code textarea").value = next.code.text;
    drawSquares(next.code.squares);
    $("#code-life").textContent = `Works once, for ${Math.max(1, Math.ceil((next.code.expires - Date.now() / 1000) / 60))} more min`;
  }
  const told = JSON.stringify(next.link_result);
  if (next.link_result && (!before || told !== JSON.stringify(before.link_result)))
    tell(next.link_result.ok ? "Linked." : next.link_result.reason, !next.link_result.ok);
  for (const box of document.querySelectorAll("[data-set]")) box.checked = next.settings[box.dataset.set];
  $("#autostart").checked = next.autostart;
  $("#admin").hidden = next.admin == null;
  if (!$("#admin input").disabled) $("#admin input").checked = !!next.admin;
  if (document.activeElement !== $("#terminals")) $("#terminals").value = next.settings.terminals.join(", ");
  drawVirtual(next.virtual);
}

function drawSquares(rows) {
  const dark = rows.flatMap((row, y) => [...row].map((dot, x) => dot === "1" ? `M${x + 4} ${y + 4}h1v1h-1z` : ""));
  $("#qr").setAttribute("viewBox", `0 0 ${rows.length + 8} ${rows.length + 8}`); // four empty ones around it
  $("#qr path").setAttribute("d", dark.join(""));
}

function drawDevices(before) {
  const same = before && JSON.stringify(before.devices) === JSON.stringify(state.devices);
  if (same && $("#devices").children.length) return;
  $("#devices").replaceChildren(...state.devices.map((d) => {
    const row = make("li");
    row.append(make("b", d.name), make("small", d.this ? "This device" : d.state[0].toUpperCase() + d.state.slice(1)));
    if (!d.this) {
      if (d.state === "connected") row.append(make("button", "Test speed", { onclick: (e) => speed(e.target, d) }));
      row.append(make("button", "Unlink", { onclick: () => act("unlink", { address: d.address }) }));
    }
    return row;
  }));
  if (state.devices.length < 2) $("#devices").append(make("li", "No other device is linked yet."));
}

const SYSTEMS = { macos: "Mac", windows: "Windows", linux: "Linux", android: "Phone" };
function drawFound(before) {
  const list = (s) => JSON.stringify([s.found, s.meet && s.meet.address]);
  if (before && list(before) === list(state) && $("#found").children.length) return;
  const others = state.found.filter((d) => !state.meet || d.address !== state.meet.address);
  $("#found").replaceChildren(...others.map((d) => {
    const row = make("li");
    row.append(make("b", d.name), make("small", SYSTEMS[d.os] || ""),
      make("button", "Link", { ariaLabel: `Link with ${d.name}`, onclick: () => { tell(""); act("ask", { address: d.address }); } }));
    return row;
  }));
  if (!others.length && !state.meet)
    $("#found").append(make("li", "Looking for other devices. Start hopdesk on them, on this same network.", { className: "none" }));
}

// Linking with a device that was found: the one that asked shows a number, and it
// is typed on the other.
function drawMeet(m) {
  $("#meet").hidden = !m;
  const own = m && (m.wanted || m.yes);
  document.title = m && !own ? `“${m.name}” wants to link` : "hopdesk";
  if (!m) return;
  // Written only when it changes, so that a screen reader says it once.
  const put = (q, text) => { if ($(q).textContent !== text) $(q).textContent = text; };
  put("#meet-what", m.what);
  put("#meet-number", m.number || "");
  put("#meet-hint", m.hint);
  const label = m.type ? "Link" : "Yes, link";
  put("#meet-yes", m.leaves ? `${m.type ? "Leave" : "Yes, leave"} the others and link` : label);
  put("#meet-no", own ? "Cancel" : "No");
  // Anyone nearby can make this show, so No stands out unless the user asked.
  $("#meet-yes").className = own ? "main" : "";
  $("#meet-no").className = own ? "" : "main";
  $("#meet-yes").hidden = !(m.number || m.type) || m.yes;
  $("#meet-typed").hidden = !m.type;
  // Another request has another number.
  if ($("#meet-form").dataset.question !== m.question) $("#meet-form").reset();
  $("#meet-form").dataset.question = m.question;
  $("#meet-no").hidden = m.linking;
  $("#meet-form").onsubmit = (e) => {
    e.preventDefault();
    if ($("#meet-yes").hidden) return;
    tell("");
    act("answer", { yes: true, number: m.type ? $("#meet-typed").value : m.number });
  };
  $("#meet-no").onclick = () => act("answer", { yes: false });
}

async function speed(button, device) {
  button.disabled = true;
  button.textContent = "Testing…";
  const value = await act("speedtest", { address: device.address, seconds: 10 });
  button.disabled = false;
  button.textContent = "Test speed";
  if (!value) return;
  const r = value.report, box = $("#speed");
  const line = (name, s) => make("div", `${name}: half within ${s.p50_ms} ms, 95% within ${s.p95_ms} ms, 99% within ${s.p99_ms} ms, ${s.sent - s.echoed} of ${s.sent} lost`);
  box.replaceChildren(
    make("b", r.met ? `Round trips to ${device.name} meet the 20 ms target` : `Round trips to ${device.name} miss the 20 ms target`),
    line("Pointer", r.pointer), line("Keys", r.keys), make("div", `This app used ${r.cpu_percent}% of a CPU core`));
  box.hidden = false;
}

// -- arranging screens. Positions are in shared units, as the app keeps them.
const box = (id, place) => {
  const m = state.desk[id].monitors;
  return {
    x: place[0], y: place[1],
    w: Math.max(...m.map((r) => r[0] + r[2])), h: Math.max(...m.map((r) => r[1] + r[3])),
  };
};
const overlap = (a, b) => a.x < b.x + b.w - 1 && b.x < a.x + a.w - 1 && a.y < b.y + b.h - 1 && b.y < a.y + a.h - 1;

function drawDesk() {
  const desk = $("#desk"), ids = Object.keys(state.desk);
  const all = ids.map((id) => box(id, state.desk[id].place));
  const left = Math.min(...all.map((b) => b.x)), top = Math.min(...all.map((b) => b.y));
  const w = Math.max(...all.map((b) => b.x + b.w)) - left, h = Math.max(...all.map((b) => b.y + b.h)) - top;
  const scale = Math.min(desk.clientWidth * 0.7 / w, desk.clientHeight * 0.62 / h);
  view = { scale, x: (desk.clientWidth - w * scale) / 2 - left * scale, y: (desk.clientHeight - h * scale) / 2 - top * scale };
  desk.replaceChildren(...ids.map((id, n) => {
    const info = state.devices.find((d) => d.address === id);
    const active = state.role === "controlling" ? id === state.peer : id === state.me;
    const node = make("div", null, { className: "device" + (active ? " active" : "") + (info && info.state !== "connected" ? " away" : "") });
    for (const [x, y, mw, mh] of state.desk[id].monitors) {
      const screen = make("i");
      Object.assign(screen.style, { left: x * scale + "px", top: y * scale + "px", width: mw * scale + "px", height: mh * scale + "px" });
      node.append(screen);
    }
    node.append(make("span", info ? info.name + (info.this ? " (this device)" : "") : "This device"));
    Object.assign(node.style, { width: all[n].w * scale + "px", height: all[n].h * scale + "px" });
    put(node, state.desk[id].place);
    node.onpointerdown = (e) => {
      if (ids.length < 2) return;
      node.setPointerCapture(e.pointerId);
      node.classList.add("held");
      drag = { id, node, from: [e.clientX, e.clientY], place: state.desk[id].place.slice(), at: null };
    };
    node.onpointermove = (e) => {
      if (!drag || drag.node !== node) return;
      drag.at = [drag.place[0] + (e.clientX - drag.from[0]) / scale, drag.place[1] + (e.clientY - drag.from[1]) / scale];
      put(node, drag.at);
    };
    node.onpointerup = node.onpointercancel = async () => {
      if (!drag || drag.node !== node) return;
      const { at } = drag;
      const places = Object.fromEntries(ids.map((i) => [i, state.desk[i].place]));
      if (at) places[id] = snap(id, at, ids);
      drag = null;
      if (at) await act("places", { places });
      drawDesk();
    };
    return node;
  }));
}
function put(node, place) {
  node.style.left = view.x + place[0] * view.scale + "px";
  node.style.top = view.y + place[1] * view.scale + "px";
}
// The nearest spot where this device touches another and covers none.
function snap(id, at, ids) {
  const me = box(id, at), others = ids.filter((i) => i !== id).map((i) => box(i, state.desk[i].place));
  const clamp = (v, lo, hi) => Math.min(Math.max(v, lo), hi);
  const near = (v, ...to) => to.find((t) => Math.abs(t - v) < 60) ?? v;
  let best = null;
  for (const o of others) {
    const keep = 80; // how much of an edge they must share
    const y = near(clamp(me.y, o.y - me.h + keep, o.y + o.h - keep), o.y, o.y + o.h - me.h);
    const x = near(clamp(me.x, o.x - me.w + keep, o.x + o.w - keep), o.x, o.x + o.w - me.w);
    for (const [px, py] of [[o.x - me.w, y], [o.x + o.w, y], [x, o.y - me.h], [x, o.y + o.h]]) {
      const spot = { ...me, x: px, y: py };
      if (others.some((other) => overlap(spot, other))) continue;
      const far = Math.hypot(px - me.x, py - me.y);
      if (!best || far < best.far) best = { far, place: [px, py] };
    }
  }
  return best ? best.place : state.desk[id].place;
}

function drawVirtual(v) {
  $("#virtual").hidden = !v;
  if (!v) return;
  $("#screen").style.aspectRatio = `${v.w} / ${v.h}`;
  $("#screen pre").textContent = v.text;
  const dot = $("#screen i");
  dot.style.left = 100 * v.x / v.w + "%";
  dot.style.top = 100 * v.y / v.h + "%";
  dot.className = v.buttons.length ? "down" : "";
  $("#virtual-facts").textContent =
    `Pointer ${v.x}, ${v.y}. Keys held: ${v.keys}. Buttons held: ${v.buttons.length}. Scrolled ${v.scrolled[0]}, ${v.scrolled[1]}. Clipboard: ${v.clipboard ? v.clipboard.length + " characters" : "empty"}.`;
}

document.addEventListener("click", (e) => { if (e.target.dataset.do) act(e.target.dataset.do); });
$("#link").onsubmit = (e) => {
  e.preventDefault();
  link({ code: e.target.code.value.trim() });
};
$("#copy").onclick = async () => {
  await navigator.clipboard.writeText($("#code textarea").value);
  $("#copy").textContent = "Copied";
  setTimeout(() => ($("#copy").textContent = "Copy"), 1500);
};
for (const input of document.querySelectorAll("[data-set]"))
  input.onchange = () => act("settings", { [input.dataset.set]: input.checked });
$("#autostart").onchange = (e) => act("autostart", { on: e.target.checked });
$("#admin input").onchange = async (e) => {
  const box = e.target;
  box.disabled = true;
  if (await act("admin", { on: box.checked })) tell("hopdesk is starting again. Open this page from its icon by the clock.");
  box.disabled = false;
};
$("#terminals").onchange = (e) => act("settings", { terminals: e.target.value.split(",") });
addEventListener("resize", () => state && !drag && drawDesk());

(async function poll() {
  try { show(await call()); }
  catch (error) { $("#status").textContent = error instanceof TypeError ? "hopdesk is not running" : error.message; }
  setTimeout(poll, state && state.virtual ? 80 : 1000);
})();
