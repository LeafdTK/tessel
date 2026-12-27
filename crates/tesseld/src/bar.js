(() => {
  const script = document.currentScript;
  if (script) script.remove();
  if (window.top !== window || window.__tesselBar) return;
  window.__tesselBar = true;

  const KEY = "tessel-page";
  const kept = (() => { try { return JSON.parse(sessionStorage.getItem(KEY)) || {}; } catch { return {}; } })();
  const save = () => { try { sessionStorage.setItem(KEY, JSON.stringify(kept)); } catch {} };
  const root = document.documentElement;

  let state = null;
  let picking = false;
  let picked = [];
  let hover = null;
  let panel = kept.open ? "knobs" : null;
  let gone = false;
  let sending = false;
  let note = "";
  let noteAt = 0;
  let changedAt = 0;
  let stateAt = 0;
  const tweaks = new Map();
  const sent = new Map();
  const pick = kept.pick || { version: null, values: {} };

  const host = document.createElement("div");
  host.setAttribute("data-tessel-bar", "");
  host.style.cssText = "all:initial;position:fixed;inset:0;pointer-events:none;z-index:2147483647";
  const shadow = host.attachShadow({ mode: "open" });
  const css = document.createElement("style");
  css.textContent = `
:host{--bg:#fffdf9;--well:#f3eee5;--ink:#1f2125;--soft:#6f6a62;--line:rgba(31,33,37,.1);--on:#1f2125;--onink:#fffdf9;--blue:#3b6fd8;--green:#3d9a5b;--red:#d64545;--lift:#fffdf9;--knob:#ffffff;--shade:0 1px 2px rgba(31,33,37,.06),0 12px 32px rgba(31,33,37,.18)}
@media(prefers-color-scheme:dark){:host{--bg:#232427;--well:#2f3034;--ink:#eceae6;--soft:#a09c95;--line:rgba(255,255,255,.1);--on:#eceae6;--onink:#1f2125;--blue:#7ea2ee;--green:#63bd82;--red:#e87070;--lift:#46474d;--knob:#ffffff;--shade:0 1px 2px rgba(0,0,0,.3),0 12px 32px rgba(0,0,0,.5)}}
*{box-sizing:border-box;margin:0;font:13px/18px -apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI",system-ui,sans-serif;letter-spacing:0}
button,input,textarea,select{color:inherit;background:none;border:0;outline:0;padding:0}
button{cursor:pointer}
button:focus-visible,select:focus-visible,input[type=range]:focus-visible,input[type=color]:focus-visible{outline:2px solid var(--blue);outline-offset:1px}
.dock{position:fixed;left:50%;bottom:max(16px,env(safe-area-inset-bottom));transform:translateX(-50%);width:min(620px,calc(100vw - 24px));display:flex;flex-direction:column;gap:8px;pointer-events:none;color:var(--ink)}
.card{pointer-events:auto;background:var(--bg);border:1px solid var(--line);border-radius:14px;box-shadow:var(--shade)}
.bar{display:flex;align-items:flex-end;gap:4px;padding:6px}
.icon{width:32px;height:32px;flex:none;display:grid;place-items:center;border-radius:9px;color:var(--soft)}
.icon:hover{background:var(--well);color:var(--ink)}
.icon.on{background:var(--on);color:var(--onink)}
.icon svg{width:16px;height:16px;fill:none;stroke:currentColor;stroke-width:1.75;stroke-linecap:round;stroke-linejoin:round}
.say{flex:1;min-width:0;display:flex;flex-direction:column;padding:0 4px}
textarea{width:100%;resize:none;height:32px;max-height:120px;padding:7px 0;display:block;font-size:13px}
textarea::placeholder{color:var(--soft)}
.chips{display:flex;flex-wrap:wrap;gap:4px;padding-top:4px}
.chip{display:inline-flex;align-items:center;gap:4px;max-width:220px;height:22px;padding:0 4px 0 8px;border-radius:7px;background:var(--well)}
.chip span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:12px}
.chip button{width:16px;height:16px;display:grid;place-items:center;color:var(--soft)}
.chip svg{width:10px;height:10px;stroke:currentColor;stroke-width:2;fill:none}
.send{background:var(--on);color:var(--onink)}
.send:hover{background:var(--on);color:var(--onink);opacity:.88}
.send[disabled]{background:var(--well);color:var(--soft);opacity:1;cursor:default}
.text{height:32px;padding:0 10px;border-radius:9px;font-weight:500;flex:none}
.text:hover{background:var(--well)}
.log{padding:4px 6px 4px 12px;max-height:min(50vh,420px);overflow:auto}
.row{display:flex;align-items:center;gap:8px;min-height:32px}
.row.tall{align-items:flex-start;padding:6px 0}
.row.tall .dot{height:18px}
.body{flex:1;min-width:0}
.now{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.sub{color:var(--soft);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.answer{white-space:pre-wrap;overflow-wrap:anywhere}
.answer a{color:inherit;text-decoration:underline;text-underline-offset:2px}
.answer.cut{display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:3;overflow:hidden}
.time{flex:none;color:var(--soft);font-variant-numeric:tabular-nums;padding-right:6px}
.foot{display:flex;gap:10px;margin-top:2px;color:var(--soft)}
.foot button{color:var(--ink);font-weight:500}
.foot button:hover{text-decoration:underline}
.row .icon{width:24px;height:24px;border-radius:7px;margin:-3px 0}
.row .icon svg{width:12px;height:12px}
.dot.none svg{stroke:var(--soft)}
.dot.bad svg{stroke:var(--red)}
.row+.row{border-top:1px solid var(--line)}
.row.bad{color:var(--red)}
.dot{width:14px;height:14px;flex:none;display:grid;place-items:center}
.dot svg{width:14px;height:14px;stroke:var(--green);stroke-width:2;fill:none;stroke-linecap:round;stroke-linejoin:round}
.spin{width:12px;height:12px;border-radius:50%;border:2px solid var(--line);border-top-color:var(--blue);animation:turn .8s linear infinite}
@keyframes turn{to{transform:rotate(1turn)}}
@media(prefers-reduced-motion:reduce){.spin{animation:none;border-color:var(--blue)}}
.knobs{padding:10px 12px 12px;display:flex;flex-direction:column;gap:8px;max-height:min(46vh,380px);overflow:auto}
.tray{display:flex;gap:2px;padding:2px;border-radius:9px;background:var(--well);overflow-x:auto;scrollbar-width:none}
.tray button{flex:1 0 auto;height:26px;padding:0 10px;border-radius:7px;color:var(--soft);white-space:nowrap}
.tray button.on{background:var(--lift);color:var(--ink);box-shadow:0 1px 2px rgba(0,0,0,.12)}
.field{display:grid;grid-template-columns:104px 1fr 64px;align-items:center;gap:10px;min-height:28px}
.field label{color:var(--soft);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.field output,.num{text-align:right;font-variant-numeric:tabular-nums}
.num{width:64px;height:26px;padding:0 6px;border-radius:7px;background:var(--well)}
.field select{appearance:none;width:100%;height:28px;padding:0 28px 0 8px;border-radius:8px;background:var(--well)}
.pick{grid-column:2/4;position:relative;display:grid}
.pick svg{position:absolute;right:8px;top:8px;width:12px;height:12px;pointer-events:none;fill:none;stroke:var(--soft);stroke-width:2.500;stroke-linecap:round;stroke-linejoin:round}
.field input[type=color]{width:100%;height:26px;border-radius:7px;background:var(--well);padding:3px;cursor:pointer}
.field input[type=color]::-webkit-color-swatch-wrapper{padding:0}
.field input[type=color]::-webkit-color-swatch{border:0;border-radius:5px}
.field output.hex{font-size:12px}
input[type=range]{appearance:none;width:100%;height:20px;cursor:pointer;border-radius:6px}
input[type=range]::-webkit-slider-runnable-track{height:4px;border-radius:2px;background:linear-gradient(var(--on),var(--on)) 0/var(--at,0%) 100% no-repeat,var(--well)}
input[type=range]::-webkit-slider-thumb{appearance:none;width:16px;height:16px;margin-top:-6px;border-radius:50%;background:var(--knob);border:1px solid rgba(31,33,37,.14);box-shadow:0 1px 3px rgba(0,0,0,.3)}
input[type=range]::-moz-range-track{height:4px;border-radius:2px;background:var(--well)}
input[type=range]::-moz-range-progress{height:4px;border-radius:2px;background:var(--on)}
input[type=range]::-moz-range-thumb{width:14px;height:14px;border-radius:50%;background:var(--knob);border:1px solid rgba(31,33,37,.14)}
.switch{width:36px;height:22px;border-radius:11px;background:var(--well);position:relative;justify-self:start}
.switch::after{content:"";position:absolute;left:2px;top:2px;width:18px;height:18px;border-radius:50%;background:var(--bg);box-shadow:0 1px 2px rgba(0,0,0,.3);transition:left .12s}
.switch.on{background:var(--on)}
.switch.on::after{left:16px}
.head{display:flex;align-items:center;gap:4px;min-height:28px}
.head strong{font-weight:600;flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.head .text{height:28px}
.head .keep{background:var(--on);color:var(--onink)}
.head .keep:hover{opacity:.88}
.box{position:fixed;pointer-events:none;border:1.5px solid var(--blue);border-radius:3px}
.box.hover{border-style:dashed}
.box em{position:absolute;left:-1.5px;top:-22px;height:20px;padding:0 6px;border-radius:5px;background:#3b6fd8;color:#fff;font-style:normal;font-size:11px;line-height:20px;white-space:nowrap;max-width:260px;overflow:hidden;text-overflow:ellipsis}
.box.low em{top:auto;bottom:-22px}
.mini{align-self:center;display:flex;align-items:center;gap:8px;height:36px;padding:0 12px;border-radius:18px}
@media(min-width:900px){.knobs{position:fixed;right:max(16px,env(safe-area-inset-right));bottom:max(16px,env(safe-area-inset-bottom));width:320px;max-height:calc(100vh - 32px)}.knobs.left{right:auto;left:16px}.dock.aside{transform:none;left:16px;width:min(620px,calc(100vw - 368px))}.dock.aside.right{left:352px}.field{grid-template-columns:92px 1fr 58px}.num{width:58px}}
@media(max-width:560px){.field{grid-template-columns:84px 1fr 58px}.num{width:58px}textarea{font-size:16px}.dock{bottom:max(12px,env(safe-area-inset-bottom))}}
`;
  shadow.append(css);
  const boxes = document.createElement("div");
  const dock = document.createElement("div");
  dock.className = "dock";
  shadow.append(boxes, dock);

  const el = (tag, props = {}, ...kids) => {
    const n = document.createElement(tag);
    for (const [k, v] of Object.entries(props)) {
      if (v === undefined || v === null || v === false) continue;
      if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
      else if (k === "class") n.className = v;
      else if (k === "value") n.value = v;
      else n.setAttribute(k, v === true ? "" : v);
    }
    n.append(...kids.filter((k) => k !== null && k !== undefined && k !== false));
    return n;
  };
  const NS = "http://www.w3.org/2000/svg";
  const ICONS = {
    pick: ["M4 4l7 17 2.5-7.500L21 11z"],
    tune: ["M4 8h9", "M17 8h3", "M4 16h3", "M11 16h9", "M15 6v4", "M9 14v4"],
    up: ["M12 19V5", "M6 11l6-6 6 6"],
    x: ["M6 6l12 12", "M18 6L6 18"],
    down: ["M6 9l6 6 6-6"],
    check: ["M5 12.500l4.500 4.500L19 7.500"],
    same: ["M6 12h12"],
  };
  const OVER = { in: "Your changes are in", ready: "Your changes are ready to look at in Tessel", none: "Nothing was changed" };
  const icon = (name) => {
    const s = document.createElementNS(NS, "svg");
    s.setAttribute("viewBox", "0 0 24 24");
    s.setAttribute("aria-hidden", "true");
    for (const d of ICONS[name]) {
      const p = document.createElementNS(NS, "path");
      p.setAttribute("d", d);
      s.append(p);
    }
    return s;
  };

  const text = (n) => (n.innerText || n.getAttribute("aria-label") || n.getAttribute("alt") || n.getAttribute("placeholder") || "").trim().replace(/\s+/g, " ");
  const NAMES = { a: "link", img: "image", p: "text", h1: "heading", h2: "heading", h3: "heading", h4: "heading", ul: "list", ol: "list", li: "list item", nav: "navigation", td: "cell", th: "column heading", tr: "row", svg: "icon", input: "field", textarea: "field" };
  const what = (n) => {
    const tag = n.tagName.toLowerCase();
    const name = NAMES[tag] || (n.getAttribute("role") || tag);
    const own = text(n);
    const words = own.length > 40 ? own.slice(0, 40).trim() + "…" : own;
    return words ? `${name} “${words}”` : name;
  };
  const where = (n) => {
    const parts = [];
    for (let at = n; at && at !== document.body && at !== root && parts.length < 6; at = at.parentElement) {
      const tag = at.tagName.toLowerCase();
      if (at.id) { parts.unshift(`${tag}#${at.id}`); break; }
      const same = at.parentElement ? [...at.parentElement.children].filter((c) => c.tagName === at.tagName) : [];
      parts.unshift(same.length > 1 ? `${tag}:nth-of-type(${same.indexOf(at) + 1})` : tag);
    }
    return parts.join(" > ");
  };
  const code = (n) => {
    const names = [];
    let source = "";
    const tidy = (f) => String(f).replace(/^https?:\/\/[^/]+\//, "").replace(/^webpack-internal:\/\/\/(\([^)]*\)\/)?\.?\/?/, "").replace(/\?[^:)]*/, "");
    for (let at = n; at && !names.length; at = at.parentElement) {
      const key = Object.keys(at).find((k) => k.startsWith("__reactFiber$") || k.startsWith("__reactInternalInstance$"));
      if (key) {
        for (let f = at[key]; f && names.length < 4; f = f.return) {
          if (!source && f._debugSource) source = `${tidy(f._debugSource.fileName)}:${f._debugSource.lineNumber}`;
          if (!source && f._debugStack && f._debugStack.stack) {
            const line = f._debugStack.stack.split("\n").slice(1).find((l) => !/node_modules|react-dom|jsx-dev-runtime|chunk-/.test(l) && /\.(jsx?|tsx?)/.test(l));
            const hit = line && line.match(/\(?((?:https?|webpack-internal|file):[^)]+?):\d+:\d+\)?$/);
            if (hit) source = tidy(hit[1]);
          }
          const t = f.type;
          const name = t && (t.displayName || t.name || (t.render && t.render.name) || (t.type && t.type.name));
          if (typeof t !== "string" && name && !names.includes(name)) names.push(name);
        }
        if (names.length || source) break;
      }
      const vue = at.__vueParentComponent;
      if (vue) {
        source = tidy((vue.type && vue.type.__file) || "");
        names.push((vue.type && (vue.type.name || vue.type.__name)) || "component");
      }
      const svelte = at.__svelte_meta;
      if (svelte && svelte.loc) {
        source = `${tidy(svelte.loc.file)}:${svelte.loc.line + 1}`;
        names.push(svelte.loc.file.split("/").pop().replace(".svelte", ""));
      }
    }
    return { component: names.join(" < "), source };
  };
  const told = (n) => {
    const copy = n.cloneNode(false);
    if (n.children.length === 0) copy.textContent = text(n).slice(0, 120);
    const was = tweaks.get(n);
    if (was) for (const [prop, t] of was) copy.style.setProperty(prop, t.inline);
    if (!copy.getAttribute("style")) copy.removeAttribute("style");
    return { what: what(n), path: where(n), html: copy.outerHTML, ...code(n) };
  };

  const hex = (c) => {
    const m = String(c).match(/rgba?\(([\d.]+)[ ,]+([\d.]+)[ ,]+([\d.]+)(?:[ ,/]+([\d.]+))?/);
    if (!m) return /^#[0-9a-f]{6}$/i.test(c) ? c : "#000000";
    if (m[4] === "0") return "#ffffff";
    return "#" + [m[1], m[2], m[3]].map((v) => Math.round(Number(v)).toString(16).padStart(2, "0")).join("");
  };
  const FIELDS = [
    { prop: "color", name: "Text", kind: "color" },
    { prop: "background-color", name: "Background", kind: "color" },
    { prop: "font-size", name: "Text size", kind: "slider", min: 8, max: 96, step: 1 },
    { prop: "font-weight", name: "Weight", kind: "select", options: ["300", "400", "500", "600", "700", "800"] },
    { prop: "padding-block", name: "Padding Y", read: "padding-top", kind: "slider", min: 0, max: 96, step: 1 },
    { prop: "padding-inline", name: "Padding X", read: "padding-left", kind: "slider", min: 0, max: 96, step: 1 },
    { prop: "gap", name: "Gap", read: "row-gap", kind: "slider", min: 0, max: 96, step: 1, when: (s) => /flex|grid/.test(s.display) },
    { prop: "border-radius", name: "Corners", read: "border-top-left-radius", kind: "slider", min: 0, max: 48, step: 1 },
    { prop: "width", name: "Width", kind: "slider", min: 16, max: () => Math.max(400, innerWidth), step: 1, when: (s) => s.display !== "inline" },
    { prop: "text-align", name: "Align", kind: "select", options: ["start", "center", "end"], when: (s) => s.display !== "inline" },
  ];
  const valueOf = (n, f) => getComputedStyle(n).getPropertyValue(f.read || f.prop);
  const set = (f, value) => {
    for (const n of picked) {
      if (!tweaks.has(n)) tweaks.set(n, new Map());
      const mine = tweaks.get(n);
      const first = mine.get(f.prop) || { from: f.kind === "color" ? hex(valueOf(n, f)) : valueOf(n, f), inline: n.style.getPropertyValue(f.prop) };
      mine.set(f.prop, { ...first, to: value });
      n.style.setProperty(f.prop, value, "important");
    }
    outline();
  };
  const undo = (n) => {
    for (const [prop, t] of tweaks.get(n) || []) {
      n.style.removeProperty(prop);
      if (t.inline) n.style.setProperty(prop, t.inline);
    }
    tweaks.delete(n);
  };
  const undoAll = () => { for (const n of [...tweaks.keys()]) undo(n); };
  const letGo = () => {
    for (const [n, props] of sent) {
      for (const [prop, t] of props) {
        if (tweaks.get(n) && tweaks.get(n).has(prop)) continue;
        n.style.removeProperty(prop);
        if (t.inline) n.style.setProperty(prop, t.inline);
      }
    }
    sent.clear();
  };

  const knobs = () => (state && state.knobs) || null;
  const versions = () => ((knobs() || {}).versions || []).filter((v) => v && v.id).slice(0, 12);
  const controls = () => ((knobs() || {}).controls || []).filter((c) => c && c.id && (!Array.isArray(c.in) || c.in.includes(pick.version))).slice(0, 30);
  const safe = (id) => String(id).toLowerCase().replace(/[^a-z0-9-]/g, "-");
  let shownAs = "";
  const apply = () => {
    const vs = versions();
    if (vs.length && !vs.some((v) => v.id === pick.version)) pick.version = vs[0].id;
    if (!vs.length) pick.version = null;
    const values = {};
    for (const c of controls()) values[c.id] = c.id in pick.values ? pick.values[c.id] : c.value;
    const said = JSON.stringify([pick.version, values]);
    if (said === shownAs) return;
    shownAs = said;
    for (const a of [...root.attributes]) if (a.name.startsWith("data-tessel-") && a.name !== "data-tessel-bar") root.removeAttribute(a.name);
    for (const p of [...root.style]) if (p.startsWith("--tessel-")) root.style.removeProperty(p);
    if (pick.version) root.setAttribute("data-tessel-version", pick.version);
    for (const c of controls()) {
      const v = values[c.id];
      if (v === undefined || v === null) continue;
      root.setAttribute(`data-tessel-${safe(c.id)}`, String(v));
      root.style.setProperty(`--tessel-${safe(c.id)}`, `${v}${c.kind === "slider" ? c.unit || "" : ""}`);
    }
    window.tessel = { version: pick.version, values };
    kept.pick = pick;
    save();
    window.dispatchEvent(new CustomEvent("tessel:change", { detail: window.tessel }));
  };

  const ask = async (body) => {
    const r = await fetch("/__tessel/page", { method: "POST", headers: { "content-type": "application/json", "x-tessel-page": "1" }, body: JSON.stringify(body) });
    if (r.status === 401 || r.status === 404) gone = true;
    if (!r.ok) throw new Error(r.status === 503 ? "Tessel is restarting. Try again in a moment." : "That didn't reach tessel. Try again.");
    return r.json();
  };
  const heard = (next) => {
    const was = state;
    state = next;
    stateAt = Date.now();
    gone = Boolean(next.gone);
    if (next.error) say(next.error);
    const finished = was && next.asks && next.asks.some((a) => a.done && was.asks && was.asks.some((b) => b.id === a.id && !b.done));
    const tuned = next.knobs ? JSON.stringify(next.knobs) : "";
    if (tuned && tuned !== kept.knobs) { panel = "knobs"; kept.open = true; }
    if (tuned !== kept.knobs) { kept.knobs = tuned; save(); }
    if (finished && !next.asks.some((a) => !a.done)) {
      letGo();
      const quiet = changedAt < askedAt;
      setTimeout(() => { if (quiet && changedAt < askedAt) location.reload(); }, 1200);
    }
    apply();
    draw();
  };
  let askedAt = 0;
  let saying = "";
  const say = (words) => { note = words; noteAt = Date.now(); setTimeout(draw, 6100); };
  const context = () => ({ at: location.pathname + location.search, size: [innerWidth, innerHeight], pick: versions().length || controls().length ? window.tessel : undefined });
  const send = async (more) => {
    if (sending) return;
    sending = true;
    saying = more.text || (more.keep ? "Keep this one" : "Keep my changes");
    askedAt = Date.now();
    draw();
    try {
      heard(await ask({ do: "say", ...context(), ...more }));
      return !state.error;
    } catch (e) {
      say(e.message);
      return false;
    } finally {
      sending = false;
      draw();
    }
  };
  const submit = async () => {
    const words = input.value.trim();
    const changes = [...tweaks].flatMap(([n, props]) => [...props].map(([prop, t]) => ({ n, prop, from: t.from, to: t.to })));
    const all = [...new Set([...picked, ...changes.map((c) => c.n)])].filter((n) => n.isConnected);
    if (!words && !changes.length) return;
    const ok = await send({ text: words, picked: all.map(told), tweaks: changes.filter((c) => all.includes(c.n)).map((c) => ({ of: all.indexOf(c.n), prop: c.prop, from: c.from, to: c.to })) });
    if (!ok) return;
    for (const c of changes) {
      if (!sent.has(c.n)) sent.set(c.n, new Map());
      if (!sent.get(c.n).has(c.prop)) sent.get(c.n).set(c.prop, tweaks.get(c.n).get(c.prop));
    }
    tweaks.clear();
    input.value = "";
    grow();
    picked = [];
    panel = null;
    stop();
    outline();
    draw();
  };

  const input = el("textarea", { rows: 1, "aria-label": "What to change", onkeydown: (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); submit(); } }, oninput: () => { grow(); button(); } });
  const grow = () => { input.style.height = "32px"; if (input.scrollHeight > 34) input.style.height = `${Math.min(120, input.scrollHeight)}px`; };
  const sendButton = el("button", { class: "icon send", "aria-label": "Send", onclick: submit }, icon("up"));
  const button = () => { sendButton.disabled = sending || (!input.value.trim() && !tweaks.size); };

  const slider = (name, value, f, unit, change) => {
    const max = typeof f.max === "function" ? f.max() : f.max ?? 100;
    const min = f.min ?? 0;
    const at = (v) => `${((Math.min(max, Math.max(min, v)) - min) / (max - min || 1)) * 100}%`;
    const box = el("input", { class: "num", inputmode: "decimal", "aria-label": `${name}, exact`, value: `${value}${unit}` });
    const range = el("input", { type: "range", min, max, step: f.step ?? 1, value, "aria-label": name });
    range.style.setProperty("--at", at(value));
    range.addEventListener("input", () => { box.value = `${range.value}${unit}`; range.style.setProperty("--at", at(Number(range.value))); change(Number(range.value)); });
    box.addEventListener("change", () => { const v = parseFloat(box.value); if (Number.isNaN(v)) return; range.value = v; range.style.setProperty("--at", at(v)); box.value = `${v}${unit}`; change(v); });
    return el("div", { class: "field" }, el("label", { title: name }, name), range, box);
  };
  const color = (name, value, change) => {
    const out = el("output", { class: "hex" }, value);
    const c = el("input", { type: "color", value, "aria-label": name });
    c.addEventListener("input", () => { out.textContent = c.value; change(c.value); });
    return el("div", { class: "field" }, el("label", { title: name }, name), c, out);
  };
  const choose = (name, value, options, change) => {
    const s = el("select", { "aria-label": name }, ...options.map((o) => el("option", { value: o }, o[0].toUpperCase() + o.slice(1))));
    s.value = value;
    s.addEventListener("change", () => change(s.value));
    return el("div", { class: "field" }, el("label", { title: name }, name), el("span", { class: "pick" }, s, icon("down")));
  };
  const toggle = (name, on, change) => {
    const b = el("button", { class: `switch${on ? " on" : ""}`, role: "switch", "aria-checked": String(Boolean(on)), "aria-label": name });
    b.addEventListener("click", () => { on = !on; b.classList.toggle("on", on); b.setAttribute("aria-checked", String(on)); change(on); });
    return el("div", { class: "field" }, el("label", { title: name }, name), b);
  };

  const stylePanel = () => {
    const n = picked[picked.length - 1];
    if (!n) return null;
    const s = getComputedStyle(n);
    const fields = FIELDS.filter((f) => !f.when || f.when(s)).map((f) => {
      const now = valueOf(n, f);
      if (f.kind === "color") return color(f.name, hex(now), (v) => { set(f, v); button(); });
      if (f.kind === "select") return choose(f.name, f.options.includes(now) ? now : f.options[0], f.options, (v) => { set(f, v); button(); });
      return slider(f.name, Math.round(parseFloat(now) || 0), f, "px", (v) => { set(f, `${v}px`); button(); });
    });
    return el("div", { class: "card knobs", role: "group", "aria-label": "Style" },
      el("div", { class: "head" }, el("strong", {}, picked.length > 1 ? `${picked.length} things` : what(n)),
        el("button", { class: "text", onclick: () => { undoAll(); fresh(); } }, "Reset"),
        el("button", { class: "text keep", onclick: submit }, "Keep")),
      ...fields);
  };
  const knobPanel = () => {
    const vs = versions();
    const turn = (c) => {
      const now = c.id in pick.values ? pick.values[c.id] : c.value;
      const change = (v) => { pick.values[c.id] = v; apply(); };
      const name = String(c.name || c.id);
      if (c.kind === "slider") return slider(name, Number(now) || 0, c, c.unit || "", change);
      if (c.kind === "color") return color(name, hex(now), change);
      if (c.kind === "toggle") return toggle(name, Boolean(now), change);
      return choose(name, String(now), (c.options || []).map(String), change);
    };
    return el("div", { class: "card knobs", role: "group", "aria-label": "Versions" },
      el("div", { class: "head" }, el("strong", {}, vs.length ? "Versions" : "Controls"),
        el("button", { class: "text", onclick: () => { pick.values = {}; shownAs = ""; apply(); fresh(); } }, "Reset"),
        el("button", { class: "text keep", onclick: () => send({ keep: true }) }, vs.length ? "Keep this one" : "Keep these")),
      vs.length ? el("div", { class: "tray", role: "group" }, ...vs.map((v) => el("button", { class: v.id === pick.version ? "on" : "", "aria-pressed": String(v.id === pick.version), onclick: () => { pick.version = v.id; apply(); fresh(); } }, String(v.name || v.id)))) : null,
      ...controls().map(turn));
  };

  const DOING = { Edit: "Editing", Write: "Writing", MultiEdit: "Editing", Read: "Reading", Grep: "Searching the code", Glob: "Searching the code", WebFetch: "Reading a web page", WebSearch: "Searching the web" };
  const COMMANDS = [[/\bgit commit\b/, "Saving the change"], [/\b(test|vitest|playwright|jest)\b/, "Running tests"], [/\b(lint|check|tsc)\b/, "Checking the code"], [/\bsed -i\b|\bapply_patch\b|>\s*[\w./-]+\.\w+/, "Editing the code"], [/^\s*(cd [^;&]*(;|&&)\s*)*(cat|sed -n|head|tail|ls|grep|rg|find|wc|git (show|log|diff|ls-files|status))\b/, "Reading the code"]];
  const doing = () => {
    if (!state || !state.tool) return "Reading what you asked";
    if (!state.running) return "Thinking";
    const input = state.input || {};
    if (/browser/.test(state.tool)) return "Looking at the page";
    if (state.tool === "Bash") return input.description || (COMMANDS.find(([is]) => is.test(input.command || "")) || [0, "Running a command"])[1];
    const file = input.file_path || input.path;
    const word = DOING[state.tool] || "Working";
    return file && /Editing|Writing|Reading/.test(word) ? `${word} ${String(file).split("/").pop()}` : word;
  };
  const long = (ms) => { const s = Math.max(0, Math.round(ms / 1000)); return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${s % 60}s`; };
  const plain = (t) => String(t).replace(/```[\s\S]*?```/g, "").replace(/\*\*([^*]+)\*\*/g, "$1").replace(/`([^`]+)`/g, "$1").replace(/^#+\s*/gm, "").replace(/\n{3,}/g, "\n\n").trim();
  const linked = (t) => t.split(/(https:\/\/[^\s<>"')\]]*[^\s<>"')\].,;:!?])/).map((part, i) => (i % 2 ? el("a", { href: part, target: "_blank", rel: "noopener noreferrer" }, part.replace(/^https:\/\/(www\.)?/, "")) : part));
  let clock = null;
  let whole = null;
  const working = (a, line, sub) => {
    clock = el("span", { class: "time" }, long(a.ms + Date.now() - stateAt));
    clock.from = Date.now() - a.ms - (Date.now() - stateAt);
    return el("div", { class: "row tall" }, el("span", { class: "dot" }, el("span", { class: "spin" })), el("div", { class: "body" }, el("div", { class: "now" }, line), el("div", { class: "sub" }, sub)), clock);
  };
  const ended = (a) => {
    const same = a.files === 0;
    const answer = plain(a.answer || "") || (a.failed ? "It stopped before it was done. Send it again." : same ? "Nothing was changed." : "It's on the page.");
    const did = a.failed ? "Stopped" : same ? "No files changed" : a.files ? `${a.files} file${a.files === 1 ? "" : "s"} changed` : "Done";
    const open = whole === a.id;
    const cut = answer.length > 210 || answer.split("\n").length > 3;
    return el("div", { class: "row tall" }, el("span", { class: `dot${a.failed ? " bad" : same ? " none" : ""}` }, icon(a.failed ? "x" : same ? "same" : "check")),
      el("div", { class: "body" }, el("div", { class: `answer${cut && !open ? " cut" : ""}` }, ...linked(cut && !open ? answer.replace(/\s*\n+\s*/g, " ") : answer)),
        el("div", { class: "foot" }, el("span", {}, `${did} · ${long(a.ms)}`), cut ? el("button", { onclick: () => { whole = open ? null : a.id; draw(true); } }, open ? "Less" : "More") : null)),
      el("button", { class: "icon", "aria-label": "Hide", title: "Hide", onclick: () => { kept.hid = [...(kept.hid || []), a.id].slice(-30); save(); draw(true); } }, icon("x")));
  };
  const log = () => {
    const rows = [];
    clock = null;
    if (note && Date.now() - noteAt < 6000) rows.push(el("div", { class: "row bad", role: "alert" }, note));
    const asks = (state && state.asks) || [];
    const open = asks.filter((a) => !a.done);
    if (sending && saying) rows.push(working({ ms: Date.now() - askedAt }, "Sending", saying));
    for (const a of [...open].reverse().slice(0, 3)) {
      if (a === open[open.length - 1]) rows.push(working(a, doing(), (state && state.saying) || a.text));
      else rows.push(el("div", { class: "row" }, el("span", { class: "dot" }), el("div", { class: "body sub" }, a.text), el("span", { class: "time" }, "Next")));
    }
    const last = asks.find((a) => a.done);
    if (!open.length && !sending && last && !kept.hid?.includes(last.id)) rows.push(ended(last));
    return rows.length ? el("div", { class: "card log", "aria-live": "polite" }, ...rows) : null;
  };
  setInterval(() => { if (clock && clock.isConnected) clock.textContent = long(Date.now() - clock.from); }, 1000);

  let shape = "";
  let panelShape = "";
  let panelNode = null;
  const fresh = () => { panelShape = ""; draw(true); };
  const draw = (force) => {
    button();
    const vs = versions();
    const tuned = vs.length + controls().length;
    if (panel === "knobs" && state && !tuned) panel = null;
    if (panel === "style" && !picked.length) panel = null;
    const now = JSON.stringify([gone, kept.small, picking, picked.length, panel, tuned, note && Date.now() - noteAt < 6000 ? note : "", state && [state.asks && state.asks.map((a) => [a.id, a.done, a.text]), state.working && [doing(), state.saying], state.over, state.left, state.ends], sending]);
    const wantPanel = JSON.stringify([panel, picked.map(where), knobs(), tuned, panel === "knobs" ? pick.version : ""]);
    if (!force && now === shape && wantPanel === panelShape) return;
    shape = now;
    if (gone) {
      dock.replaceChildren(el("div", { class: "card mini" }, el("span", {}, "This link has ended. Ask for a new one.")));
      return;
    }
    if (kept.small) {
      const busy = state && state.working;
      dock.replaceChildren(el("button", { class: "card mini", onclick: () => { kept.small = false; save(); draw(true); } }, el("span", { class: "dot" }, busy ? el("span", { class: "spin" }) : icon("pick")), el("span", {}, busy ? doing() : "Change this page")));
      return;
    }
    if (state && state.over) {
      stop();
      dock.replaceChildren(el("div", { class: "card mini" }, el("span", { class: "dot" }, state.left ? icon(state.left === "none" ? "x" : "check") : el("span", { class: "spin" })), el("span", {}, OVER[state.left] || "Checking your changes")));
      return;
    }
    if (wantPanel !== panelShape) {
      panelShape = wantPanel;
      panelNode = panel === "style" ? stylePanel() : panel === "knobs" && tuned ? knobPanel() : null;
    }
    input.placeholder = picked.length ? "What to change about it" : innerWidth < 560 ? "What to change" : "What to change, or a few versions to compare";
    const low = picked.length ? picked[picked.length - 1].getBoundingClientRect() : null;
    const left = Boolean(panel === "style" && low && low.right > innerWidth - 344 && low.left > 344);
    if (panelNode) panelNode.classList.toggle("left", left);
    dock.className = `dock${panelNode && innerWidth < 1330 ? " aside" : ""}${left ? " right" : ""}`;
    const chips = picked.length ? el("div", { class: "chips" }, ...picked.map((n) => el("span", { class: "chip" }, el("span", {}, what(n)), el("button", { "aria-label": "Remove", onclick: () => { undo(n); picked = picked.filter((p) => p !== n); outline(); draw(true); } }, icon("x"))))) : null;
    const asked = state && state.asks && state.asks.length;
    const focused = shadow.activeElement === input;
    dock.replaceChildren(
      ...[log(), panelNode].filter(Boolean),
      el("div", { class: "card bar", role: "toolbar", "aria-label": "Change this page" },
        el("button", { class: `icon${picking ? " on" : ""}`, "aria-label": "Pick something on the page", title: "Pick something on the page", "aria-pressed": String(picking), onclick: () => (picking ? stop() : start()) }, icon("pick")),
        picked.length || tuned ? el("button", { class: `icon${panel ? " on" : ""}`, "aria-label": picked.length ? "Style" : "Versions", title: picked.length ? "Style" : "Versions", "aria-pressed": String(Boolean(panel)), onclick: () => { panel = panel ? null : picked.length ? "style" : "knobs"; kept.open = panel === "knobs"; save(); fresh(); } }, icon("tune")) : null,
        el("div", { class: "say" }, chips, input),
        sendButton,
        asked ? el("button", { class: "text", title: state.ends || "", onclick: finish }, "Done") : null,
        el("button", { class: "icon", "aria-label": "Make smaller", title: "Make smaller", onclick: () => { stop(); picked = []; panel = null; outline(); kept.small = true; save(); draw(true); } }, icon("down"))));
    if (focused) input.focus({ preventScroll: true });
  };
  const finish = async () => {
    if (tweaks.size) { say("Keep or reset what you set by hand first."); draw(true); return; }
    try { heard(await ask({ do: "done", ...context() })); } catch (e) { say(e.message); }
    draw(true);
  };

  const mark = (n, kind) => {
    const r = n.getBoundingClientRect();
    const b = el("div", { class: `box ${kind}${r.top < 26 ? " low" : ""}` }, el("em", {}, what(n)));
    b.style.cssText = `left:${r.left - 2}px;top:${r.top - 2}px;width:${r.width + 4}px;height:${r.height + 4}px`;
    return b;
  };
  const outline = () => {
    picked = picked.filter((n) => n.isConnected);
    boxes.replaceChildren(...picked.map((n) => mark(n, "")), ...(picking && hover && hover.isConnected && !picked.includes(hover) ? [mark(hover, "hover")] : []));
  };
  const ours = (e) => e.composedPath().includes(host);
  const under = (e) => { const n = document.elementsFromPoint(e.clientX, e.clientY).find((x) => x !== host); return n && n !== root && n !== document.body ? (n.closest("svg") || n) : null; };
  const over = (e) => { if (ours(e)) { hover = null; } else hover = under(e); outline(); };
  const hold = (e) => { if (!ours(e)) { e.preventDefault(); e.stopImmediatePropagation(); } };
  const take = (e) => {
    if (ours(e)) return;
    hold(e);
    const n = under(e);
    if (!n) return;
    if (e.shiftKey) picked = picked.includes(n) ? picked.filter((p) => p !== n) : [...picked, n];
    else { for (const p of picked) if (p !== n) undo(p); picked = [n]; }
    if (!e.shiftKey) stop();
    panel = "style";
    outline();
    fresh();
    input.focus({ preventScroll: true });
  };
  const HELD = ["pointerdown", "pointerup", "mousedown", "mouseup", "touchstart", "touchend"];
  const start = () => {
    picking = true;
    panel = null;
    root.style.setProperty("cursor", "crosshair");
    addEventListener("pointermove", over, true);
    addEventListener("click", take, true);
    HELD.forEach((k) => addEventListener(k, hold, { capture: true, passive: false }));
    draw(true);
  };
  const stop = () => {
    if (!picking) return;
    picking = false;
    hover = null;
    root.style.removeProperty("cursor");
    removeEventListener("pointermove", over, true);
    removeEventListener("click", take, true);
    HELD.forEach((k) => removeEventListener(k, hold, { capture: true }));
    outline();
    draw(true);
  };
  addEventListener("keydown", (e) => {
    if (e.key === "Escape" && (picking || picked.length)) {
      e.stopImmediatePropagation();
      e.preventDefault();
      if (picking) stop();
      else { undoAll(); picked = []; panel = null; outline(); draw(true); }
    }
  }, true);
  for (const k of ["keydown", "keyup", "keypress", "input", "paste", "pointerdown", "mousedown", "click", "focusin", "wheel"]) host.addEventListener(k, (e) => e.stopPropagation());
  addEventListener("scroll", outline, { capture: true, passive: true });
  addEventListener("resize", () => { outline(); draw(true); }, { passive: true });

  new MutationObserver((all) => { if (all.some((m) => m.target !== root && !host.contains(m.target))) { changedAt = Date.now(); if (picked.length) outline(); } }).observe(root, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["class", "src", "href"] });
  new MutationObserver(() => { if (!host.isConnected) root.append(host); }).observe(root, { childList: true });
  root.append(host);
  if (kept.pick) shownAs = "";
  draw(true);

  const look = async () => {
    if (!document.hidden && !gone && !sending) {
      try { heard(await ask({ do: "look", ...context() })); } catch {}
    }
    setTimeout(look, state && state.working ? 1000 : 2000);
  };
  look();
})();
