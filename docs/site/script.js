const root = document.documentElement;
const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
const fine = matchMedia("(hover: hover) and (pointer: fine)").matches;
const $ = (q, el = document) => el.querySelector(q);
const $$ = (q, el = document) => [...el.querySelectorAll(q)];
const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
const mix = (a, b, t) => a + (b - a) * t;
/* Progress of `p` between a and b, eased at both ends */
const part = (p, a, b) => { const t = clamp((p - a) / (b - a)); return .5 - Math.cos(t * Math.PI) / 2; };
if (reduce) root.classList.add("still");

/* Header and menu */
const nav = $(".nav"), menu = $(".menu");
const setMenu = (open) => { nav.classList.toggle("open", open); menu.setAttribute("aria-expanded", String(open)); };
menu.addEventListener("click", () => setMenu(!nav.classList.contains("open")));
$$(".nav-links a").forEach((a) => a.addEventListener("click", () => setMenu(false)));
addEventListener("keydown", (e) => { if (e.key === "Escape") setMenu(false); });

/* Statement: one span per word, lit as it scrolls past */
const statement = $(".statement-text");
statement.innerHTML = statement.textContent.split(/\s+/).map((w) => `<span class="sw">${w}</span>`).join(" ");
const words = $$(".sw", statement);

/* Scroll scenes */
const intro = $(".intro"), part2 = $(".say"), slide = $(".slide");
const canvas = $(".field"), laptop = $(".laptop"), hole = $(".screen-hole"), rings = $(".laptop .rings");
const introHead = $(".intro-head"), notes = $$(".notes li"), introEnd = $(".intro-end"), percent = $(".percent"), loadword = $(".loadword"), scrollHint = $(".intro .br");
const sayA = $(".say-a"), sayB = $(".say-b"), tile = $(".say-tile"), tileLeaf = $(".say-tile .leaf"), tileImg = $(".say-tile img"), sayCopy = $(".say-copy");
const track = $(".track"), sheetNow = $(".sheet-now"), rulerMark = $(".ruler span"), sheets = $$(".sheet");
const rail = $(".steps-rail span"), steps = $$(".step"), finalBox = $(".final");
const scene = { time: 0, wipe: 0, ring: .46, fill: 0, shown: 1, open: 0, x: 0, y: 0, width: 0, turn: 0, tiltX: 0, tiltY: 0 };
const aim = { x: 0, y: 0 }, lean = { x: 0, y: 0 };
let field = null;
try { field = window.leafField(canvas); } catch (e) {}
if (!field) root.classList.add("flat");
else field.load.then((ok) => { if (!ok) { field = null; root.classList.add("flat"); } else wake(); });

/* The wheel sets a goal and the page glides there, so its steps are never seen. A touchpad already sends fine steps and gets a shorter glide. */
let goal = null, lead = 0, at = 0, glide = 95, last = 0, step = 16, moving = false;
const stopGlide = () => (goal = null);
if (!reduce) addEventListener("wheel", (e) => {
  if (e.ctrlKey || e.defaultPrevented || !e.cancelable || Math.abs(e.deltaX) > Math.abs(e.deltaY) || nav.classList.contains("open")) return;
  e.preventDefault();
  const by = e.deltaY * [1, 34, innerHeight][e.deltaMode];
  if (goal === null) goal = lead = at = scrollY;
  glide = Math.abs(by) < 50 ? 35 : 95;
  goal = clamp(goal + by, 0, root.scrollHeight - innerHeight); wake();
}, { passive: false });
["pointerdown", "keydown", "touchstart", "resize"].forEach((n) => addEventListener(n, stopGlide, { passive: true }));
const follow = (from, to, ms) => from + (to - from) * (1 - Math.exp(-step / ms));
function glideOn() {
  if (goal === null) return;
  if (Math.abs(scrollY - at) > 3) return stopGlide();
  /* Following twice gives the glide a soft start as well as a soft stop */
  lead = follow(lead, goal, glide); at = follow(at, lead, glide);
  if (Math.abs(goal - at) < .3) { scrollTo({ top: goal, behavior: "instant" }); return stopGlide(); }
  scrollTo({ top: at, behavior: "instant" }); moving = true;
}

/* A scene trails the scroll slightly, which also softens keys, touch and the scroll bar */
const trail = new Map();
function eased(el) {
  const to = clamp(progress(el)), was = trail.get(el);
  let p = was === undefined ? to : follow(was, to, 70);
  if (Math.abs(to - p) < .00004) p = to; else moving = true;
  trail.set(el, p);
  return p;
}

/* How far a pinned section has been scrolled, 0 to 1; beyond that range it is off screen */
const progress = (el) => { const r = el.getBoundingClientRect(); return -r.top / Math.max(1, r.height - innerHeight); };
const visible = (el) => { const r = el.getBoundingClientRect(); return r.bottom > 0 && r.top < innerHeight; };

function drawIntro(now) {
  const p = reduce ? 0 : eased(intro), W = innerWidth, H = intro.firstElementChild.clientHeight, phone = W <= 700;
  const load = clamp(p / .30), leave = part(p, .30, .56), shrink = part(p, .44, .74), show = part(p, .70, .86), blobs = part(p, .76, .95);
  percent.textContent = `${String(Math.round(load * 100)).padStart(3, "0")}%`;
  loadword.textContent = load < 1 ? "Starting system" : "System ready"; scrollHint.style.opacity = 1 - part(p, .02, .1);

  introHead.style.transform = `translateX(${-leave * 110}vw)`; introHead.style.visibility = leave >= 1 ? "hidden" : "";
  notes.forEach((n, i) => { const t = part(p, .04 + i * .04, .24 + i * .04); n.style.opacity = 1 - part(p, .28, .42); n.style.transform = `translateY(${(1 - t) * (phone ? 0 : -26)}px)`; });

  const zoom = 7 ** (1 - part(p, .42, .76));
  laptop.style.visibility = p > .42 ? "visible" : "hidden"; laptop.style.setProperty("--zoom", zoom.toFixed(4)); rings.style.opacity = 1 - blobs;
  hole.setAttribute("r", (show * 640).toFixed(1));
  introEnd.style.opacity = part(p, .84, .95); introEnd.style.transform = `translateY(${(1 - part(p, .82, .97)) * 60}px)`;

  if (!field) return;
  const box = laptop.getBoundingClientRect(), stage = intro.firstElementChild.getBoundingClientRect(), unit = Math.min(W, H);
  const big = Math.min(W * (phone ? .92 : .47), H * .80), centre = [W * .5, H * (phone ? .52 : .61)], screen = [box.left + box.width * .5, box.top - stage.top + box.height * .431];
  scene.time = reduce ? 3 : now / 1000; scene.wipe = part(p, .02, .34); scene.open = blobs;
  scene.ring = blobs > 0 ? mix(.05, phone ? .60 : .42, blobs) : mix(.44, .33, load); scene.fill = blobs > 0 ? 1 : 0; scene.shown = blobs > 0 ? 1 : 1 - part(p, .26, .44);
  scene.width = mix(big, unit * .16, shrink); scene.x = mix(centre[0], screen[0], shrink); scene.y = mix(centre[1], screen[1], shrink);
  scene.turn = mix(-.32, .0, shrink) + Math.sin(scene.time * .5) * .02; scene.tiltX = lean.x * .45 + Math.sin(p * 9) * .22; scene.tiltY = lean.y * .35 + Math.cos(p * 7) * .12;
  if (show >= 1) scene.width = 1;
  field.draw(scene);
}

function drawSay() {
  const p = eased(part2), W = innerWidth, H = part2.firstElementChild.clientHeight, phone = W <= 700;
  const grow = part(p, .02, .52), move = part(p, .46, .86), line = sayA.offsetHeight;
  const small = mix(phone ? 60 : 84, Math.min(W * .42, H * .42), grow), endW = phone ? W - 32 : Math.min(W * .50, (H - 130) * 1.6);
  const w = mix(small, endW, move), h = mix(small, endW / 1.6, move), open = part(p, .0, .16), gap = open * (14 + h * .5);
  sayA.style.transform = `translateY(${-line - gap}px)`; sayB.style.transform = `translateY(${gap}px)`;
  sayA.style.opacity = sayB.style.opacity = 1 - part(p, .32, .54);
  const x = mix(0, phone ? 0 : W * .5 - endW / 2 - W * .045, move), y = mix(0, phone ? -H * .2 : 0, move);
  tile.style.width = `${w}px`; tile.style.height = `${h}px`; tile.style.opacity = part(p, .08, .17);
  tile.style.transform = `translate(calc(-50% + ${x}px), calc(-50% + ${y}px))`;
  tileLeaf.style.transform = `rotate(${mix(-40, 8, grow)}deg)`; tileImg.style.opacity = part(p, .54, .78);
  const copy = part(p, .68, .92); sayCopy.style.opacity = copy; sayCopy.style.visibility = copy > .01 ? "visible" : "hidden"; if (!phone) sayCopy.style.transform = `translate(${(1 - copy) * -40}px, -50%)`; else sayCopy.style.transform = `translateY(${(1 - copy) * 30}px)`;
}

function drawSlide() {
  const p = eased(slide), run = Math.max(0, track.scrollWidth - innerWidth), x = clamp((p - .03) / .94) * run;
  track.style.transform = `translateX(${-x}px)`; rulerMark.style.left = `calc(${(x / Math.max(1, run)) * 100}% - ${(x / Math.max(1, run)) * 6}px)`;
  let now = 1;
  sheets.forEach((s, i) => { const left = s.offsetLeft - x; if (left < innerWidth * .5) now = i + 1; s.style.setProperty("--in", clamp((innerWidth - left) / (innerWidth * .75)).toFixed(3)); });
  if (sheetNow.textContent !== String(now)) sheetNow.textContent = now;
}
/* A sheet reached with the keyboard scrolls the page to where it shows */
track.addEventListener("focusin", (e) => { const s = e.target.closest(".sheet"); if (!s || reduce) return; const run = track.scrollWidth - innerWidth; scrollTo({ top: slide.offsetTop + (slide.offsetHeight - innerHeight) * (.03 + .94 * clamp(s.offsetLeft / run)) }); });

function drawRest() {
  const y = scrollY, H = innerHeight, probe = part2.getBoundingClientRect();
  nav.classList.toggle("night", probe.top <= 40 && probe.bottom > 40);
  nav.classList.toggle("solid", y > intro.offsetHeight && !(probe.top <= 40 && probe.bottom > 40) && (reduce || !(slide.getBoundingClientRect().top <= 40 && slide.getBoundingClientRect().bottom > H)));
  if (visible(statement)) { const r = statement.getBoundingClientRect(), lit = Math.round(clamp((H * .85 - r.top) / (r.height + H * .35)) * words.length); words.forEach((w, i) => w.classList.toggle("lit", reduce || i < lit)); }
  const r = rail.parentElement.getBoundingClientRect(), t = reduce ? 1 : clamp((H * .85 - r.top) / (H * .6));
  rail.style.transform = `scaleX(${t})`; steps.forEach((s, i) => s.classList.toggle("lit", t >= i / steps.length + .02 || t === 1));
  if (!reduce && visible(finalBox)) finalBox.style.setProperty("--turn", `${mix(-34, 6, clamp((H - finalBox.getBoundingClientRect().top) / (H * 1.6)))}deg`);
}

/* One loop: it runs on every frame only while the first scene is on screen, otherwise only after a scroll */
let queued = false;
function frame(now) {
  queued = false; moving = false; step = Math.min(now - last, 50); last = now;
  glideOn();
  lean.x += (aim.x - lean.x) * .08; lean.y += (aim.y - lean.y) * .08;
  const first = visible(intro);
  if (first) drawIntro(now);
  if (!reduce) { if (visible(part2)) drawSay(); else trail.delete(part2); if (visible(slide)) drawSlide(); else trail.delete(slide); }
  if (!first) trail.delete(intro);
  drawRest();
  if (moving || (first && field && !reduce && !document.hidden)) wake();
}
function wake() { if (!queued) { queued = true; requestAnimationFrame(frame); } }
addEventListener("scroll", wake, { passive: true }); addEventListener("resize", wake); addEventListener("load", wake); document.addEventListener("visibilitychange", wake);
if (fine) addEventListener("pointermove", (e) => { aim.x = (e.clientX / innerWidth - .5) * 2; aim.y = -(e.clientY / innerHeight - .5) * 2; }, { passive: true });
wake();

/* Terminal types itself out, then loops */
const term = $(".term code");
if (term) {
  const lines = term.dataset.type.split("|");
  const caret = '<span class="caret"></span>';
  const esc = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;");
  let done = [];
  const render = (partial = "") => {
    term.innerHTML = done.join("\n") + (done.length ? "\n" : "") + esc(partial) + caret;
  };
  const run = async () => {
    const wait = (ms) => new Promise((r) => setTimeout(r, ms));
    for (;;) {
      done = [];
      for (const line of lines) {
        if (line.startsWith("$")) {
          for (let i = 1; i <= line.length; i++) {
            render(line.slice(0, i));
            await wait(reduce ? 0 : 45 + Math.random() * 50);
          }
          done.push(esc(line));
          await wait(320);
        } else {
          done.push(`<span class="out">${esc(line)}</span>`);
          render();
          await wait(520);
        }
      }
      render();
      await wait(3800);
    }
  };
  const termIO = new IntersectionObserver((entries) => {
    if (entries[0].isIntersecting) {
      termIO.disconnect();
      run();
    }
  });
  termIO.observe(term);
}

const PLAIN_NOTES = {
  "Macs are not supported.": "AerOS doesn't run on Macs.",
  "ARM processors are not supported. AerOS needs a 64-bit x86 CPU.": "This kind of laptop chip isn't supported. AerOS needs an AMD or Intel processor.",
  "AerOS needs UEFI firmware. Legacy BIOS PCs can't start it.": "Your PC is too old to start AerOS.",
  "The installer runs on Windows 10 or 11.": "You need Windows 10 or 11 to run the installer.",
  "Check in Windows: System Information, BIOS Mode should say UEFI.": "To check: search Windows for System Information. If BIOS Mode says UEFI, you're good.",
  "The desktop runs. Linux apps need AMD-V, so they're not available on Intel yet.": "AerOS works, but Linux apps need an AMD processor for now.",
  "AMD-V lets you run Linux apps. Turn on SVM in your firmware if it's off.": "You can run Linux apps too. If they don't start, a setting called SVM needs turning on in your PC's startup settings.",
  "Linux apps run best with 8 GB or more.": "Linux apps run better with 8 GB of memory or more.",
  "32 GB or more leaves room for apps and files.": "32 GB or more leaves room for your apps and files.",
  "Approve AerOS once on a blue screen at the first start. The installer shows you how.": "The first time, your PC asks if you trust AerOS. The installer gives you a number to type in.",
};
/* Compatibility checker */
const form = $(".check-form");
if (form) {
  const verdict = $(".verdict");
  const state = { cpu: "amd", fw: "uefi", win: "11", ram: 8, disk: 64 };
  const paths = {
    ok: '<path d="M6 12.5l4 4 8-9"/>',
    warn: '<path d="M12 7v6M12 16.5v.5"/>',
    no: '<path d="M7 7l10 10M17 7L7 17"/>',
  };

  const slider = (input) => {
    const pct = ((input.value - input.min) / (input.max - input.min)) * 100;
    input.style.setProperty("--fill", `${pct}%`);
  };

  function evaluate() {
    const blockers = [];
    const notes = [];
    if (state.cpu === "mac") blockers.push("Macs are not supported.");
    if (state.cpu === "arm") blockers.push("ARM processors are not supported. AerOS needs a 64-bit x86 CPU.");
    if (state.fw === "bios") blockers.push("AerOS needs UEFI firmware. Legacy BIOS PCs can't start it.");
    if (state.win === "none") blockers.push("The installer runs on Windows 10 or 11.");
    if (state.ram < 4) blockers.push(`${state.ram} GB of memory is below the 4 GB minimum.`);
    if (state.disk < 16) blockers.push(`${state.disk} GB free is below the 16 GB AerOS needs.`);

    if (state.fw === "unsure") notes.push("Check in Windows: System Information, BIOS Mode should say UEFI.");
    if (state.cpu === "intel") notes.push("The desktop runs. Linux apps need AMD-V, so they're not available on Intel yet.");
    if (state.cpu === "amd") notes.push("AMD-V lets you run Linux apps. Turn on SVM in your firmware if it's off.");
    if (state.ram >= 4 && state.ram < 8) notes.push("Linux apps run best with 8 GB or more.");
    if (state.disk >= 16 && state.disk < 32) notes.push("32 GB or more leaves room for apps and files.");
    notes.push("Approve AerOS once on a blue screen at the first start. The installer shows you how.");

    let kind = "ok";
    let titleText = "Ready to install";
    let list = notes;
    if (blockers.length) {
      kind = "no";
      titleText = "Not supported";
      list = blockers;
    } else if (state.fw === "unsure" || state.cpu === "intel" || state.ram < 8) {
      kind = "warn";
      titleText = state.fw === "unsure" ? "Probably works" : "Works, with limits";
    }

    const changed = !verdict.classList.contains(kind) || $(".verdict-title", verdict).textContent !== titleText;
    verdict.classList.remove("ok", "warn", "no", "pop");
    verdict.classList.add(kind);
    $(".verdict-mark svg", verdict).innerHTML = paths[kind];
    $(".verdict-title", verdict).textContent = titleText;
    const plainOn = document.documentElement.classList.contains("plain-on");
    $(".verdict-list", verdict).innerHTML = list.map((t) => `<li>${plainOn ? PLAIN_NOTES[t] || t : t}</li>`).join("");
    if (changed && !reduce) {
      void verdict.offsetWidth;
      verdict.classList.add("pop");
    }
  }

  $$(".seg", form).forEach((seg) =>
    seg.addEventListener("click", (e) => {
      const b = e.target.closest("button");
      if (!b) return;
      $$("button", seg).forEach((x) => x.classList.toggle("on", x === b));
      state[seg.dataset.key] = b.dataset.v;
      evaluate();
    })
  );
  $$("input[type=range]", form).forEach((input) => {
    const out = $(`[data-out="${input.dataset.key}"]`, form);
    const update = () => {
      state[input.dataset.key] = +input.value;
      out.textContent = `${input.value} GB`;
      slider(input);
      evaluate();
    };
    input.addEventListener("input", update);
    update();
  });
  evaluate();
  window.recheck = evaluate;
}

/* Hardware list: filter by status and search */
const grid = $(".compat-grid");
if (grid) {
  const items = $$(".compat-item", grid);
  items.forEach((it) => {
    const pill = $(".state", it);
    it.dataset.s = pill.classList.contains("yes") ? "yes" : pill.classList.contains("exp") ? "exp" : "no";
  });
  const empty = document.createElement("p");
  empty.className = "compat-empty";
  empty.textContent = "Nothing matches. Try another search.";
  let filter = "all";
  const search = $(".search");
  const apply = () => {
    const q = search.value.trim().toLowerCase();
    let shown = 0;
    items.forEach((it) => {
      const match = (filter === "all" || it.dataset.s === filter) && it.textContent.toLowerCase().includes(q);
      const was = !it.classList.contains("hide");
      it.classList.toggle("hide", !match);
      if (match) {
        shown++;
        if (!was && !reduce) {
          it.classList.remove("flash");
          void it.offsetWidth;
          it.classList.add("flash");
        }
      }
    });
    if (!shown) grid.append(empty);
    else empty.remove();
  };
  $$(".chip").forEach((chip) =>
    chip.addEventListener("click", () => {
      filter = chip.dataset.f;
      $$(".chip").forEach((c) => c.classList.toggle("on", c === chip));
      apply();
    })
  );
  search.addEventListener("input", apply);
}

/* Theme: toggle with a circular reveal from the button */
const themeMeta = $('meta[name="theme-color"]');
function applyTheme(t) {
  root.setAttribute("data-theme", t);
  themeMeta.setAttribute("content", t === "dark" ? "#141618" : "#a9adb0");
  $$(".theme").forEach((b) => b.setAttribute("aria-label", t === "dark" ? "Switch to light mode" : "Switch to dark mode"));
  if (field) { field.colors(); wake(); }
  try {
    localStorage.setItem("aeros-theme", t);
  } catch (e) {}
}
applyTheme(root.getAttribute("data-theme") || "light");
$$(".theme").forEach((btn) =>
  btn.addEventListener("click", () => {
    const next = root.getAttribute("data-theme") === "dark" ? "light" : "dark";
    if (!document.startViewTransition || reduce) return applyTheme(next);
    const r = btn.getBoundingClientRect();
    const x = r.left + r.width / 2;
    const y = r.top + r.height / 2;
    const end = Math.hypot(Math.max(x, innerWidth - x), Math.max(y, innerHeight - y));
    document.startViewTransition(() => applyTheme(next)).ready.then(() =>
      root.animate(
        { clipPath: [`circle(0px at ${x}px ${y}px)`, `circle(${end}px at ${x}px ${y}px)`] },
        { duration: 650, easing: "cubic-bezier(.2,.7,.1,1)", pseudoElement: "::view-transition-new(root)" }
      )
    );
  })
);

/* Footer wordmark letters rise in */
const mark = $(".wordmark");
if (mark) {
  $$("span", mark).forEach((s, i) => (s.style.transitionDelay = `${i * 70}ms`));
  new IntersectionObserver((entries, o) => {
    if (entries[0].isIntersecting) {
      mark.classList.add("in");
      o.disconnect();
    }
  }, { threshold: 0.3 }).observe(mark);
}

/* Plain English: swap technical wording for everyday language */
const plainButtons = $$(".plain");
const plainEls = $$("[data-plain]");
plainEls.forEach((el) => (el.dataset.nerd = el.innerHTML));
const toast = $(".toast");
let toastTimer = null;
function say(text) {
  toast.textContent = text;
  toast.classList.add("show");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toast.classList.remove("show"), 2200);
}
function setPlain(on, animate) {
  const swap = () => {
    plainEls.forEach((el) => {
      el.innerHTML = on ? el.dataset.plain : el.dataset.nerd;
      el.classList.remove("fresh");
      if (on && animate) {
        void el.offsetWidth;
        el.classList.add("fresh");
      }
    });
    root.classList.toggle("plain-on", on);
    plainButtons.forEach((b) => b.setAttribute("aria-pressed", String(on)));
    if (window.recheck) window.recheck();
    try {
      localStorage.setItem("aeros-plain", on ? "1" : "0");
    } catch (e) {}
  };
  if (!animate || reduce) return swap();
  root.classList.add("swapping");
  setTimeout(() => {
    swap();
    root.classList.remove("swapping");
  }, 180);
  say(on ? "Showing plain English" : "Showing technical details");
}
let startPlain = false;
try {
  startPlain = localStorage.getItem("aeros-plain") === "1";
} catch (e) {}
if (startPlain) setPlain(true, false);
plainButtons.forEach((b) =>
  b.addEventListener("click", () => setPlain(!root.classList.contains("plain-on"), true))
);

/* The AerOS cursor: follows the pointer exactly, inverts over anything clickable */
const pointer = $(".cursor");
if (pointer && fine && !reduce) {
  root.classList.add("cursor-ready");
  let lastX = 0, tilt = 0, x = -100, y = -100;
  const place = () => {
    pointer.style.transform = `translate(${x}px, ${y}px) rotate(${tilt}deg)`;
  };
  window.addEventListener("pointermove", (e) => {
    if (e.pointerType !== "mouse") return;
    x = e.clientX;
    y = e.clientY;
    tilt += (Math.max(-8, Math.min(8, (x - lastX) * 0.6)) - tilt) * 0.35;
    lastX = x;
    pointer.classList.add("on");
    const t = e.target instanceof Element ? e.target : null;
    pointer.classList.toggle("text", !!(t && t.closest('input[type="search"], input[type="text"], textarea')));
    pointer.classList.toggle("hover", !!(t && t.closest("a, button, summary, label, input[type=range]")));
    place();
  });
  const settle = () => {
    tilt *= 0.85;
    if (Math.abs(tilt) > 0.05) place();
    requestAnimationFrame(settle);
  };
  settle();
  document.documentElement.addEventListener("pointerleave", () => pointer.classList.remove("on"));
  window.addEventListener("pointerdown", () => pointer.classList.add("down"));
  window.addEventListener("pointerup", () => pointer.classList.remove("down"));
}

/* Type "aeros" anywhere: it rains leaves */
let typed = "";
function leafRain() {
  if (reduce) return say("🍃");
  for (let i = 0; i < 46; i++) {
    const leaf = document.createElement("span");
    leaf.className = "leaf-drop";
    const size = 22 + Math.random() * 38;
    leaf.style.left = `${Math.random() * 100}vw`;
    leaf.style.width = `${size}px`;
    leaf.style.height = `${size * 0.67}px`;
    leaf.style.opacity = (0.35 + Math.random() * 0.65).toFixed(2);
    leaf.style.setProperty("--dx", `${(Math.random() - 0.5) * 240}px`);
    leaf.style.setProperty("--spin", `${(Math.random() - 0.5) * 900}deg`);
    leaf.style.animationDuration = `${2.4 + Math.random() * 2.2}s`;
    leaf.style.animationDelay = `${Math.random() * 1.2}s`;
    leaf.innerHTML = '<svg><use href="#leaf"/></svg>';
    document.body.append(leaf);
    setTimeout(() => leaf.remove(), 6000);
  }
  say("Hello from AerOS");
}
window.addEventListener("keydown", (e) => {
  if (e.target instanceof Element && e.target.closest("input, textarea")) return;
  if (e.key.length !== 1) return;
  typed = (typed + e.key.toLowerCase()).slice(-5);
  if (typed === "aeros") {
    typed = "";
    leafRain();
  }
});
