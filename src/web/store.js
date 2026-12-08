// kOpen Store web app. Every page is drawn from /api/books.

const app = document.getElementById("app");
const KEY = document.body.dataset.key;
const PER_PAGE = 24;
let books = [];
let shelves = [];

const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const cover = (id, w = 355, h = 530) => `/${KEY}/covers/${encodeURIComponent(id)}/${w}/${h}/false/image.jpg${byId(id)?.cover_v ? "?v=" + byId(id).cover_v : ""}`;
const byId = (id) => books.find((b) => b.id === id);
const enc = encodeURIComponent;
const size = (n) => (n > 1048576 ? (n / 1048576).toFixed(1) + " MB" : Math.max(1, Math.round(n / 1024)) + " KB");
const when = (s) => (s ? new Date(s * 1000).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" }) : "");
const pct = (b) => Math.round(b.percent);
const STATE = { unread: "Unread", reading: "Reading", finished: "Finished" };
const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;

function toast(text) {
  const t = document.getElementById("toast");
  t.textContent = text;
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.hidden = true), 2500);
}

const star = (on) => `<svg viewBox="0 0 24 24" fill="${on ? "currentColor" : "none"}" stroke="currentColor" stroke-width="1.6"><path d="m12 3 2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1-4.4-4.3 6.1-.9z"/></svg>`;

function stars(rating, big = false) {
  const label = rating ? `Rated ${rating} out of 5` : "Not rated";
  return `<span class="stars${big ? " big" : ""}" role="img" aria-label="${label}">${[1, 2, 3, 4, 5].map((n) => star(rating >= n)).join("")}</span>`;
}

const coverBox = (b, w = 300, h = 450) =>
  `<div class="cover"><span class="fallback">${esc(b.title)}</span><img src="${cover(b.id, w, h)}" alt="" loading="lazy"></div>`;

const stateLine = (b) => (b.status === "reading" ? `${pct(b)}% read` : STATE[b.status]);
const seriesLine = (b) => (b.series ? `Book ${esc(b.series.number)} · <a href="/store/series/${enc(b.series.id)}">${esc(b.series.name)}</a>` : "");
const authorLink = (b) => (b.author ? `<a href="/store/author/${enc(b.author)}">${esc(b.author)}</a>` : "Unknown author");

function card(b) {
  const foot = b.status === "reading" ? `<progress class="meter" max="100" value="${pct(b)}"></progress>` : `<span class="state">${STATE[b.status]}</span>`;
  return `<a class="card" href="/store/book/${enc(b.id)}">${coverBox(b)}<span class="title">${esc(b.title)}</span><span class="who">${esc(b.author)}</span>${foot}</a>`;
}

function shelf(title, list, more) {
  if (!list.length) return "";
  return `<section class="shelf"><div class="shelf-head"><h2>${esc(title)}</h2>${more ? `<a href="${more}">See all →</a>` : ""}</div><div class="row">${list.slice(0, 20).map(card).join("")}</div></section>`;
}

const sorters = {
  added: (a, b) => b.added - a.added,
  title: (a, b) => a.title.localeCompare(b.title),
  "title-desc": (a, b) => b.title.localeCompare(a.title),
  author: (a, b) => a.author.localeCompare(b.author) || a.title.localeCompare(b.title),
  rating: (a, b) => (b.rating || 0) - (a.rating || 0),
  progress: (a, b) => b.percent - a.percent,
  series: (a, b) => (a.series?.number ?? 0) - (b.series?.number ?? 0),
};

function matches(b, q) {
  const hay = `${b.title} ${b.author} ${b.series?.name ?? ""}`.toLowerCase();
  return q.toLowerCase().split(/\s+/).filter(Boolean).every((w) => hay.includes(w));
}

function strip(html) {
  return new DOMParser().parseFromString(html || "", "text/html").body.textContent;
}

function groups(key) {
  const map = new Map();
  for (const b of [...books].sort((x, y) => x.added - y.added)) {
    const k = key(b);
    if (k) (map.get(k) ?? map.set(k, []).get(k)).push(b);
  }
  return map;
}

function title(text) { document.title = text ? `${text} - kOpen Store` : "kOpen Store"; }

// home

function hero(b) {
  return `<section class="hero">
    <img class="hero-bg" src="${cover(b.id, 300, 450)}" alt="">
    <a href="/store/book/${enc(b.id)}">${coverBox(b)}</a>
    <div>
      <p class="eyebrow">Continue reading</p>
      <h1>${esc(b.title)}</h1>
      <p class="by">by ${authorLink(b)}${b.series ? ` · ${seriesLine(b)}` : ""}</p>
      <div class="hero-meter"><progress class="meter" max="100" value="${pct(b)}"></progress><span>${pct(b)}%</span></div>
      <div class="hero-actions">
        ${b.drm ? `<span class="badge">Kobo only</span>` : `<a class="btn primary" href="/read/${enc(b.id)}">Keep reading</a>`}
        <a class="btn" href="/store/book/${enc(b.id)}">Details</a>
      </div>
    </div>
  </section>`;
}

function home() {
  title("");
  if (!books.length) {
    app.innerHTML = `<section class="hero welcome"><div><p class="eyebrow">Welcome</p><h1>Your shelf is empty</h1><p>Add EPUB, CBZ or PDF files and they turn up here and on your Kobo after the next sync.</p><a class="btn primary" href="/store/add">Add your first book</a></div></section>`;
    return;
  }
  const reading = books.filter((b) => b.status === "reading").sort((a, b) => b.percent - a.percent);
  const recent = [...books].sort(sorters.added);
  const rated = books.filter((b) => b.rating).sort(sorters.rating);
  const series = [...groups((b) => b.series?.id).values()].filter((l) => l.length > 1).sort((a, b) => b.length - a.length).slice(0, 4);

  const top = reading[0] || recent[0];
  const heroHtml = reading.length ? hero(top) : `<section class="hero welcome"><div><p class="eyebrow">${plural(books.length, "book")} on your shelf</p><h1>What will you read next?</h1><p>Pick something below, or open it on your Kobo. Progress follows you either way.</p><a class="btn primary" href="/store/library?status=unread">Browse unread</a></div></section>`;

  app.innerHTML =
    heroHtml +
    shelf("Continue reading", reading.slice(1), "/store/library?status=reading") +
    shelf("Recently added", recent, "/store/library?sort=added") +
    because() +
    shelf("Your top rated", rated, "/store/library?sort=rating") +
    series.map((l) => shelf(l[0].series.name, l.sort(sorters.series), `/store/series/${enc(l[0].series.id)}`)).join("") +
    shelf("Not started", books.filter((b) => b.status === "unread"), "/store/library?status=unread") +
    shelf("Finished", books.filter((b) => b.status === "finished"), "/store/library?status=finished");
}

// lists

function list(heading, items, params, base, crumbs = "") {
  const status = params.get("status") || "";
  const format = params.get("format") || "";
  const view = params.get("view") || "grid";
  const sort = params.get("sort") || (base.includes("/series/") ? "series" : "added");
  const page = Math.max(1, parseInt(params.get("page") || "1", 10) || 1);

  let found = items.filter((b) => (!status || b.status === status) && (!format || b.format === format));
  found = [...found].sort(sorters[sort] || sorters.added);

  const total = found.length;
  const pages = Math.max(1, Math.ceil(total / PER_PAGE));
  const from = (Math.min(page, pages) - 1) * PER_PAGE;
  const shown = found.slice(from, from + PER_PAGE);

  const link = (changes) => {
    const p = new URLSearchParams(params);
    for (const [k, v] of Object.entries(changes)) v ? p.set(k, v) : p.delete(k);
    if (!("page" in changes)) p.delete("page");
    const s = p.toString();
    return base + (s ? "?" + s : "");
  };

  const count = (s) => items.filter((b) => !s || b.status === s).length;
  const chips = ["", "unread", "reading", "finished"]
    .map((s) => `<a class="chip${s === status ? " on" : ""}" href="${link({ status: s })}">${s ? STATE[s] : "All"} · ${count(s)}</a>`).join("");
  const formats = [...new Set(items.map((b) => b.format))];
  const formatSelect = formats.length > 1
    ? `<select aria-label="Format" data-format><option value="">All formats</option>${formats.map((f) => `<option${f === format ? " selected" : ""}>${esc(f)}</option>`).join("")}</select>` : "";
  const options = [
    ["added", "Date added"], ["title", "Title A-Z"], ["title-desc", "Title Z-A"], ["author", "Author"],
    ["rating", "Rating"], ["progress", "Progress"], ["series", "Series order"],
  ].map(([v, l]) => `<option value="${v}"${v === sort ? " selected" : ""}>${l}</option>`).join("");

  const body = view === "list"
    ? `<ul class="results">${shown.map((b) => `
      <li class="result">
        <a href="/store/book/${enc(b.id)}">${coverBox(b, 200, 300)}</a>
        <div>
          <h3><a href="/store/book/${enc(b.id)}">${esc(b.title)}</a></h3>
          <dl><dd>by ${authorLink(b)}</dd>${b.series ? `<dd>${seriesLine(b)}</dd>` : ""}</dl>
          ${stars(b.rating)}
          <p class="synopsis">${esc(strip(b.description))}</p>
        </div>
        <div class="side">
          <span class="state">${stateLine(b)}</span>
          ${b.drm ? `<span class="badge">Kobo only</span>` : `<a class="btn primary" href="/read/${enc(b.id)}">${b.status === "reading" ? "Continue" : "Read"}</a>`}
        </div>
      </li>`).join("")}</ul>`
    : `<ul class="grid">${shown.map((b) => `<li>${card(b)}</li>`).join("")}</ul>`;

  let pager = "";
  if (pages > 1) {
    const nums = [];
    for (let n = 1; n <= pages; n++) {
      if (n === 1 || n === pages || Math.abs(n - page) <= 2) nums.push(n === page ? `<span class="on">${n}</span>` : `<a href="${link({ page: String(n) })}">${n}</a>`);
      else if (nums[nums.length - 1] !== "<span>…</span>") nums.push("<span>…</span>");
    }
    const prev = page > 1 ? `<a href="${link({ page: String(page - 1) })}" aria-label="Previous page">‹</a>` : "";
    const next = page < pages ? `<a href="${link({ page: String(page + 1) })}" aria-label="Next page">›</a>` : "";
    pager = `<nav class="pages">${prev}${nums.join("")}${next}</nav>`;
  }

  app.innerHTML = `
    ${crumbs}
    <div class="page-head"><h1>${esc(heading)}</h1>
      <div class="view"><a class="${view === "grid" ? "on" : ""}" href="${link({ view: "" })}">Grid</a><a class="${view === "list" ? "on" : ""}" href="${link({ view: "list" })}">List</a></div>
    </div>
    <div class="filters">${chips}<span class="spacer"></span>${formatSelect}<select aria-label="Sort by" data-sort>${options}</select></div>
    <p class="count">${total ? `Showing ${from + 1} - ${from + shown.length} of ${total}` : "Nothing here yet."}</p>
    ${body}${pager}`;

  app.querySelector("[data-sort]").onchange = (e) => go(link({ sort: e.target.value }));
  const f = app.querySelector("[data-format]");
  if (f) f.onchange = (e) => go(link({ format: e.target.value }));
}

const back = (href, label) => `<div class="crumbs"><a href="${href}">${label}</a></div>`;

function library(params) { title("My Books"); list("My Books", books, params, "/store/library"); }

function search(params) {
  const q = params.get("q") || "";
  document.querySelector(".search input").value = q;
  title(q || "Search");
  list(q ? `“${q}”` : "All books", q ? books.filter((b) => matches(b, q)) : books, params, "/store/search");
  if (q.trim().length >= 3) insideBooks(q.trim());
}

function seriesIndex() {
  title("Series");
  const all = [...groups((b) => b.series?.id).values()].sort((a, b) => a[0].series.name.localeCompare(b[0].series.name));
  app.innerHTML = `<div class="page-head"><h1>Series</h1></div>
    ${all.length ? `<ul class="tiles">${all.map((l) => {
      const s = [...l].sort(sorters.series);
      const done = l.filter((b) => b.status === "finished").length;
      return `<li><a class="tile" href="/store/series/${enc(s[0].series.id)}"><div class="fan">${s.slice(0, 3).map((b) => coverBox(b, 120, 180)).join("")}</div><div><b>${esc(s[0].series.name)}</b><span>${plural(l.length, "book")} · ${done} finished</span></div></a></li>`;
    }).join("")}</ul>` : `<p class="empty">No series yet. Books with series info show up here.</p>`}`;
}

function authorsIndex() {
  title("Authors");
  const all = [...groups((b) => b.author).entries()].sort((a, b) => a[0].localeCompare(b[0]));
  app.innerHTML = `<div class="page-head"><h1>Authors</h1></div>
    <ul class="tiles">${all.map(([name, l]) => `<li><a class="tile" href="/store/author/${enc(name)}"><span class="avatar">${esc(name.trim()[0] || "?")}</span><div><b>${esc(name)}</b><span>${plural(l.length, "book")}</span></div></a></li>`).join("")}</ul>`;
}

function series(id, params) {
  const items = books.filter((b) => b.series?.id === id);
  if (!items.length) return missing();
  title(items[0].series.name);
  list(items[0].series.name, items, params, `/store/series/${enc(id)}`, back("/store/series", "← All series"));
}

function author(name, params) {
  const items = books.filter((b) => b.author === name);
  if (!items.length) return missing();
  title(name);
  list(name, items, params, `/store/author/${enc(name)}`, back("/store/authors", "← All authors"));
}

function missing() {
  title("Not found");
  app.innerHTML = `<div class="empty"><h1>Not found</h1><p><a href="/store">Back home</a></p></div>`;
}

// book

function book(id) {
  const b = byId(id);
  if (!b) return missing();
  title(b.title);

  const file = `${b.title.replace(/[^\w\- ]+/g, "").trim() || "book"}.${b.format === "KEPUB" ? "kepub.epub" : "epub"}`;
  const others = b.series ? books.filter((x) => x.series?.id === b.series.id && x.id !== b.id).sort(sorters.series) : [];
  const more = books.filter((x) => x.author === b.author && x.id !== b.id);
  const text = strip(b.description);

  app.innerHTML = `
    <div class="crumbs"><a href="/store/library">My Books</a>${b.series ? ` / <a href="/store/series/${enc(b.series.id)}">${esc(b.series.name)}</a>` : ""}</div>
    <div class="book">
      ${coverBox(b, 355, 530)}
      <div class="info">
        <h1>${esc(b.title)}</h1>
        ${stars(b.rating)}
        <p class="by">by ${authorLink(b)}</p>
        ${b.series ? `<p class="by">${seriesLine(b)}</p>` : ""}
        <div class="desc${text.length > 600 ? " short" : ""}">${text ? `<p>${esc(text)}</p>` : `<p class="muted">No synopsis.</p>`}</div>
        ${text.length > 600 ? `<button class="more" data-more>See more</button>` : ""}
      </div>
      <aside class="box">
        <span class="big">${stateLine(b)}</span>
        ${b.status === "reading" ? `<progress class="meter" max="100" value="${pct(b)}"></progress>` : ""}
        ${b.drm ? `<span class="badge">Kobo only</span><p class="muted">This book has DRM. It opens on your Kobo, not in the browser.</p>` : `<a class="btn primary block" href="/read/${enc(b.id)}">${b.status === "reading" ? "Continue reading" : "Read now"}</a>`}
        <a class="btn block" href="/${KEY}/download/${enc(b.id)}/${enc(b.format)}/${enc(file)}" download>Download ${esc(b.format)}</a>
        ${nextInSeries(b) ? `<a class="btn block" href="/store/book/${enc(nextInSeries(b).id)}">Next in series: ${esc(nextInSeries(b).title)}</a>` : ""}
        <p class="muted">Sync your Kobo to get it in My Books.</p>
      </aside>
    </div>

    <section class="about">
      <h2>About this book</h2>
      <div class="stats">
        <div><b>${size(b.size)}</b><span>File size</span></div>
        <div><b>${esc(b.format)}</b><span>Format</span></div>
        <div><b>${b.status === "reading" ? pct(b) + "%" : STATE[b.status]}</b><span>Progress</span></div>
        <div><b>${when(b.added)}</b><span>Added</span></div>
        ${b.minutes ? `<div><b>${hours(b.minutes)}</b><span>Time reading</span></div>` : ""}
        ${b.remaining && b.status === "reading" ? `<div><b>${hours(b.remaining)}</b><span>Left to read</span></div>` : ""}
        ${b.first ? `<div><b>${when(b.first)}</b><span>Started</span></div>` : ""}
        ${b.last && b.status !== "unread" ? `<div><b>${when(b.last)}</b><span>Last read</span></div>` : ""}
      </div>
      <details class="fold" open><summary>Book details</summary>
        <table class="facts">
          <tr><th>Title</th><td>${esc(b.title)}</td></tr>
          <tr><th>Author</th><td>${esc(b.author)}</td></tr>
          ${b.series ? `<tr><th>Series</th><td>${esc(b.series.name)}, book ${esc(b.series.number)}</td></tr>` : ""}
          <tr><th>File format</th><td>${esc(b.format)}${b.drm ? " (DRM)" : ""}</td></tr>
          <tr><th>File size</th><td>${size(b.size)}</td></tr>
        </table>
      </details>
      <details class="fold"><summary>How to read</summary><p class="muted">Read it here in the browser, or sync your Kobo. Progress is shared between both.</p></details>
    </section>

    ${shelf("In this series", others, b.series ? `/store/series/${enc(b.series.id)}` : "")}
    ${shelf(`More by ${b.author}`, more, `/store/author/${enc(b.author)}`)}
    ${shelf("You might also like", similar(b), "")}

    <section class="panel in-collections"><h2>Collections</h2><div data-collections></div></section>

    ${b.editable ? `<section class="panel"><h2>Edit this book</h2><div data-editbox></div></section>` : ""}

    <section class="review"><h2>Your rating and review</h2><div data-review></div></section>`;

  const btn = app.querySelector("[data-more]");
  if (btn) btn.onclick = () => { app.querySelector(".desc").classList.remove("short"); btn.remove(); };
  reviewBox(b);
  collectionBox(b);
  if (b.editable) editBox(b);
}

function reviewBox(b, editing = false) {
  const el = app.querySelector("[data-review]");
  const has = b.rating || b.review_title || b.review_body;

  if (has && !editing) {
    el.innerHTML = `<div class="mine">${stars(b.rating)}<h4>${esc(b.review_title)}</h4><p>${esc(b.review_body)}</p><button class="btn" data-edit>Edit</button></div>`;
    el.querySelector("[data-edit]").onclick = () => reviewBox(b, true);
    return;
  }

  let rating = b.rating || 0;
  el.innerHTML = `
    <form>
      <span class="stars big">${[1, 2, 3, 4, 5].map((n) => `<button type="button" data-n="${n}" aria-label="${n} stars"></button>`).join("")}</span>
      <input name="title" placeholder="Title" maxlength="200" value="${esc(b.review_title)}">
      <textarea name="body" placeholder="What did you think?" maxlength="5000">${esc(b.review_body)}</textarea>
      <div><button class="btn primary">Save</button>${has ? ` <button type="button" class="btn" data-cancel>Cancel</button>` : ""}</div>
    </form>`;

  const paint = () => el.querySelectorAll("[data-n]").forEach((s) => (s.innerHTML = star(+s.dataset.n <= rating)));
  el.querySelectorAll("[data-n]").forEach((s) => (s.onclick = () => { rating = +s.dataset.n === rating ? 0 : +s.dataset.n; paint(); }));
  paint();

  const cancel = el.querySelector("[data-cancel]");
  if (cancel) cancel.onclick = () => reviewBox(b);

  el.querySelector("form").onsubmit = async (e) => {
    e.preventDefault();
    const f = new FormData(e.target);
    const body = { rating: rating || null, title: f.get("title"), body: f.get("body") };
    const res = await fetch(`/api/books/${enc(b.id)}/review`, { method: "PUT", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    if (!res.ok) return toast("Could not save");
    Object.assign(b, { rating: body.rating, review_title: body.title.trim(), review_body: body.body.trim() });
    toast("Saved");
    book(b.id);
  };
}

// stats

function stats() {
  title("Reading stats");
  const n = (s) => books.filter((b) => b.status === s).length;
  const rated = books.filter((b) => b.rating);
  const avg = rated.length ? (rated.reduce((s, b) => s + b.rating, 0) / rated.length).toFixed(1) : "–";
  const bytes = books.reduce((s, b) => s + b.size, 0);
  const top = [...groups((b) => b.author).entries()].sort((a, b) => b[1].length - a[1].length).slice(0, 8);
  const max = top[0]?.[1].length || 1;
  const months = new Map();
  for (const b of [...books].sort((x, y) => x.added - y.added)) {
    const d = new Date(b.added * 1000);
    const k = d.toLocaleDateString(undefined, { year: "numeric", month: "short" });
    months.set(k, (months.get(k) || 0) + 1);
  }
  const recent = [...months.entries()].slice(-12);
  const mmax = Math.max(1, ...recent.map((m) => m[1]));
  const bar = (label, value, top) => `<div><span>${esc(label)}</span><progress class="meter" max="${top}" value="${value}"></progress><em>${value}</em></div>`;

  app.innerHTML = `
    <div class="page-head"><h1>Reading stats</h1></div>
    <div class="kpis">
      <div><b>${books.length}</b><span>Books</span></div>
      <div><b>${n("finished")}</b><span>Finished</span></div>
      <div><b>${n("reading")}</b><span>In progress</span></div>
      <div><b>${avg}</b><span>Average rating</span></div>
    </div>
    <div class="split">
      <section class="panel"><h2>Top authors</h2><div class="bars">${top.map(([a, l]) => bar(a, l.length, max)).join("")}</div></section>
      <section class="panel"><h2>Books added</h2><div class="bars">${recent.map(([m, c]) => bar(m, c, mmax)).join("")}</div></section>
    </div>
    <section class="panel"><h2>Library</h2><p class="muted">${plural(books.length, "book")}, ${size(bytes)} in total. ${n("unread")} not started yet.</p></section>`;
}

// account

const ago = (s) => (s ? new Date(s * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" }) : "");
const device = (agent) => {
  const os = /iPhone|iPad/.test(agent) ? "iOS" : /Android/.test(agent) ? "Android" : /Windows/.test(agent) ? "Windows" : /Mac OS/.test(agent) ? "macOS" : /Linux/.test(agent) ? "Linux" : "Unknown";
  const app = /Edg\//.test(agent) ? "Edge" : /Firefox\//.test(agent) ? "Firefox" : /Chrome\//.test(agent) ? "Chrome" : /Safari\//.test(agent) ? "Safari" : "Browser";
  return `${app} on ${os}`;
};

async function send(method, url, body) {
  const res = await fetch(url, { method, headers: body ? { "content-type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined });
  if (!res.ok) throw new Error((await res.text()) || `Error ${res.status}`);
  return res.status === 204 ? null : res.json();
}

function bind(sel, fn) {
  const el = app.querySelector(sel);
  if (el) el.onclick = (e) => { e.preventDefault(); fn(e); };
}

async function account() {
  title("Account");
  app.innerHTML = `<div class="page-head"><h1>Account</h1></div><p class="muted">Loading…</p>`;
  let me, list, notes;
  try { [me, list, notes] = await Promise.all([send("GET", "/api/me"), send("GET", "/api/me/sessions"), send("GET", "/api/me/notices")]); }
  catch { app.innerHTML = `<p class="muted">Could not load your account.</p>`; return; }
  const linked = new URL(location.href).searchParams.get("linked");
  if (linked) { toast(linked === "ok" ? "Login linked" : "That login belongs to another account"); history.replaceState(null, "", "/store/account"); }

  const providers = me.providers.map((p) => me.logins.includes(p.id)
    ? `<div class="line"><span>${esc(p.name)} <em class="muted">linked</em></span><button class="btn" data-unlink="${esc(p.id)}">Unlink</button></div>`
    : `<div class="line"><span>${esc(p.name)}</span><a class="btn" href="/auth/${enc(p.id)}/start?link=1">Link</a></div>`).join("");

  app.innerHTML = `
    <div class="page-head"><h1>Account</h1><p class="muted">Signed in as <b>${esc(me.username)}</b>${me.role === "admin" ? " · admin" : ""}</p></div>
    <p><a class="btn" href="/api/me/export" download>Download my data</a></p>
    ${notes.length ? `<section class="panel"><h2>Notices</h2>${notes.slice(0, 10).map((n) => `<div class="line${n.read ? "" : " unread"}"><span>${esc(n.text)}</span><em class="muted">${ago(n.t)}</em></div>`).join("")}</section>` : ""}
    <section class="panel">
      <h2>Kobo sync address</h2>
      <p class="muted">Set this as <code>api_endpoint</code> in your Kobo's config, or add it in WayPoint. Keep it private: it works like a password.</p>
      <div class="copy"><code data-sync>••••••••••••••••••••••••</code><button class="btn" data-reveal>Show</button><button class="btn" data-copy>Copy</button></div>
      <p><button class="btn" data-rotate>Make a new address</button></p>
    </section>
    <div class="split">
      <section class="panel"><h2>Profile</h2>
        <form data-profile><label class="field"><span>Display name</span><input name="display" value="${esc(me.display)}" maxlength="60"></label><label class="field"><span>Email${me.mail ? " (for password resets)" : ""}</span><input name="email" type="email" value="${esc(me.email ?? "")}" maxlength="254"></label><button class="btn">Save</button></form>
      </section>
      <section class="panel"><h2>Password</h2>
        <form data-password>
          <label class="field"><span>Current password</span><input type="password" name="current" autocomplete="current-password" required></label>
          <label class="field"><span>New password</span><input type="password" name="new" autocomplete="new-password" minlength="10" required></label>
          <button class="btn">Change password</button>
        </form>
      </section>
    </div>
    <section class="panel"><h2>Two-step sign-in</h2><div data-totp></div></section>
    ${providers ? `<section class="panel"><h2>Linked logins</h2><p class="muted">Sign in with these instead of your password.</p>${providers}</section>` : ""}
    <section class="panel"><h2>Sessions</h2><p class="muted">Browsers signed in to your account.</p>
      ${list.map((s) => `<div class="line"><span>${esc(device(s.agent))} · ${esc(s.ip)}<br><em class="muted">last seen ${ago(s.seen)}</em></span>${s.current ? `<em class="muted">this browser</em>` : `<button class="btn" data-end="${esc(s.id)}">Sign out</button>`}</div>`).join("")}
    </section>
    <div class="split">
      <section class="panel"><h2>Appearance</h2><p class="muted">Light or dark, saved in this browser.</p><button class="btn" data-theme-btn>${theme() === "dark" ? "Use light mode" : "Use dark mode"}</button></section>
      <section class="panel"><h2>Session</h2><p class="muted">Sign out of kOpen on this browser.</p><form method="post" action="/logout"><button class="btn">Sign out</button></form></section>
    </div>`;

  if (notes.some((n) => !n.read)) send("POST", "/api/me/notices/read").then(() => document.querySelector(".me").classList.remove("dot")).catch(() => {});
  let sync = me.sync;
  const code = app.querySelector("[data-sync]");
  bind("[data-reveal]", (e) => {
    const shown = e.target.textContent === "Hide";
    code.textContent = shown ? "••••••••••••••••••••••••" : sync;
    e.target.textContent = shown ? "Show" : "Hide";
  });
  bind("[data-copy]", () => navigator.clipboard?.writeText(sync).then(() => toast("Copied"), () => toast("Copy failed")));
  bind("[data-rotate]", async () => {
    const password = prompt("The old address stops working and your Kobo must be set to the new one.\n\nYour password:");
    if (!password) return;
    try { sync = (await send("POST", "/api/me/token", { password })).sync; code.textContent = sync; toast("New address made"); } catch (e) { toast(e.message); }
  });
  app.querySelector("[data-profile]").onsubmit = async (e) => {
    e.preventDefault();
    try { await send("PUT", "/api/me", { display: new FormData(e.target).get("display"), email: new FormData(e.target).get("email") }); toast("Saved"); } catch (e) { toast(e.message); }
  };
  app.querySelector("[data-password]").onsubmit = async (e) => {
    e.preventDefault();
    const f = new FormData(e.target);
    try { await send("POST", "/api/me/password", { current: f.get("current"), new: f.get("new") }); e.target.reset(); toast("Password changed. Other browsers were signed out."); } catch (e) { toast(e.message); }
  };
  app.querySelectorAll("[data-unlink]").forEach((b) => (b.onclick = async () => { await send("DELETE", `/api/me/logins/${enc(b.dataset.unlink)}`).catch(() => {}); account(); }));
  app.querySelectorAll("[data-end]").forEach((b) => (b.onclick = async () => { await send("DELETE", `/api/me/sessions/${enc(b.dataset.end)}`).catch(() => {}); account(); }));
  bind("[data-theme-btn]", () => { toggleTheme(); account(); });
  totpBox(me);
}

function totpBox(me) {
  const box = app.querySelector("[data-totp]");
  if (me.totp) {
    box.innerHTML = `<p class="muted">On. Sign-in asks for a code from your authenticator app. ${plural(me.recovery_left ?? 0, "recovery code")} left.</p><div class="hero-actions"><button class="btn" data-codes>New recovery codes</button><button class="btn" data-off>Turn off</button></div>`;
    box.querySelector("[data-codes]").onclick = async () => {
      const password = prompt("Your old recovery codes stop working.\n\nYour password:");
      if (!password) return;
      try { const r = await send("POST", "/api/me/recovery", { password }); me.recovery_left = r.recovery.length; showCodes(box, r.recovery, me); } catch (e) { toast(e.message); }
    };
    box.querySelector("[data-off]").onclick = async () => {
      const password = prompt("Your password:");
      if (!password) return;
      try { await send("POST", "/api/me/totp/off", { password }); me.totp = false; totpBox(me); toast("Two-step sign-in is off"); } catch (e) { toast(e.message); }
    };
    return;
  }
  box.innerHTML = `<p class="muted">Off. Add a code from an authenticator app (Aegis, 2FAS, Google Authenticator…) to each sign-in.</p><button class="btn" data-on>Set up</button>`;
  box.querySelector("[data-on]").onclick = async () => {
    let s;
    try { s = await send("POST", "/api/me/totp"); } catch (e) { return toast(e.message); }
    box.innerHTML = `
      <p class="muted">Scan this with your authenticator app, or type the key. Then enter the code it shows.</p>
      <img class="qr" src="data:image/svg+xml;base64,${btoa(s.qr)}" alt="QR code for your authenticator app" width="180" height="180">
      <div class="copy"><code>${esc(s.secret.match(/.{1,4}/g).join(" "))}</code><a class="btn" href="${esc(s.uri)}">Open in app</a></div>
      <form data-confirm><label class="field"><span>Code</span><input name="code" inputmode="numeric" autocomplete="one-time-code" required></label><button class="btn primary">Turn on</button></form>`;
    box.querySelector("[data-confirm]").onsubmit = async (e) => {
      e.preventDefault();
      try { const r = await send("PUT", "/api/me/totp", { code: new FormData(e.target).get("code") }); me.totp = true; me.recovery_left = r.recovery.length; showCodes(box, r.recovery, me); } catch (e) { toast(e.message); }
    };
  };
}

// admin

async function admin() {
  title("Admin");
  let users, invites, providers, settings, pending, audit;
  try { [users, invites, providers, settings, pending, audit] = await Promise.all([send("GET", "/api/admin/users"), send("GET", "/api/admin/invites"), send("GET", "/api/admin/providers"), send("GET", "/api/admin/settings"), send("GET", "/api/admin/pending"), send("GET", "/api/admin/audit")]); }
  catch { app.innerHTML = `<p class="muted">Admins only.</p>`; return; }

  app.innerHTML = `
    <div class="page-head"><h1>Admin</h1><p class="muted">People on this server. Books are shared; progress, ratings and collections are per person.</p><p><a class="btn" href="/api/admin/backup" download>Download backup</a> <em class="muted">Accounts, settings and reading data. Back up the books folder separately.</em></p></div>
    <section class="panel"><h2>Health</h2><div data-health><p class="muted">Checking…</p></div></section>
    <section class="panel"><h2>Users</h2>
      ${users.map((u) => `<div class="line"><span><b>${esc(u.username)}</b> <em class="muted">${u.role}${u.disabled ? " · disabled" : ""}${u.totp ? " · 2FA" : ""}</em><br><em class="muted">joined ${when(u.created)} · ${u.used_mb} MB used${u.quota_mb != null ? ` of ${u.quota_mb || "unlimited"}` : ""}</em></span>
        <span class="actions">
          <button class="btn" data-role="${esc(u.id)}" data-to="${u.role === "admin" ? "member" : "admin"}">${u.role === "admin" ? "Make member" : "Make admin"}</button>
          <button class="btn" data-toggle="${esc(u.id)}" data-to="${u.disabled ? "" : "1"}">${u.disabled ? "Enable" : "Disable"}</button>
          <button class="btn" data-quota="${esc(u.id)}" data-now="${u.quota_mb ?? ""}">Storage</button>
          <button class="btn" data-reset="${esc(u.id)}">Reset password</button>
          <button class="btn" data-del="${esc(u.id)}" data-name="${esc(u.username)}">Delete</button>
        </span></div>`).join("")}
    </section>
    <section class="panel"><h2>Adding books</h2><p class="muted">Who may upload to the shared library.</p>
      ${[["admins", "Admins only"], ["review", "Everyone, an admin approves each book"], ["everyone", "Everyone, straight to the library"]].map(([v, l]) => `<label class="radio"><input type="radio" name="uploads" value="${v}"${settings.uploads === v ? " checked" : ""}> ${l}</label>`).join("")}
      <label class="line">Storage per member (MB, 0 = no limit) <input type="number" min="0" name="quota" value="${settings.quota_mb}"></label>
      ${pending.length ? `<h2 class="sub">Waiting for review</h2>` + pending.map((p) => `<div class="line"><span><b>${esc(p.file)}</b><br><em class="muted">from ${esc(p.username)} · ${size(p.size)} · ${when(p.added)}</em></span><span class="actions"><button class="btn primary" data-approve="${esc(p.user)}/${enc(p.file)}">Add to library</button><button class="btn" data-reject="${esc(p.user)}/${enc(p.file)}">Turn down</button></span></div>`).join("") : ""}
    </section>
    <section class="panel"><h2>Invites</h2><p class="muted">Links work once and expire after 7 days.</p>
      ${invites.map((i) => `<div class="line"><span><code>${esc(i.url)}</code><br><em class="muted">${i.role} · expires ${when(i.expires)}</em></span><span class="actions"><button class="btn" data-copy-url="${esc(i.url)}">Copy</button><button class="btn" data-revoke="${esc(i.code)}">Revoke</button></span></div>`).join("")}
      <p><input name="invite-email" type="email" placeholder="Email it to (optional)" class="invite-email"> <button class="btn primary" data-invite="member">New invite</button> <button class="btn" data-invite="admin">New admin invite</button></p>
    </section>
    <section class="panel"><h2>Sign-in providers</h2>
      ${providers.length ? providers.map((p) => `<div class="line"><span>${esc(p.name)}<br><em class="muted">callback ${esc(p.callback)}</em></span><button class="btn" data-provider="${esc(p.id)}">${p.enabled ? "Turn off" : "Turn on"}</button></div>`).join("")
        : `<p class="muted">None set up. Add <code>OIDC_ISSUER</code>, <code>OIDC_CLIENT_ID</code>, <code>OIDC_CLIENT_SECRET</code> or <code>GITHUB_CLIENT_ID</code>, <code>GITHUB_CLIENT_SECRET</code> to the server's environment.</p>`}
    </section>
    <section class="panel"><h2>Activity</h2><p class="muted">Recent admin actions and failed sign-ins.</p>
      ${audit.length ? audit.slice(0, 30).map((a) => `<div class="line"><span><b>${esc(a.action)}</b> ${esc(a.detail)}<br><em class="muted">${esc(a.who)}</em></span><em class="muted">${ago(a.t)}</em></div>`).join("") : `<p class="muted">Nothing yet.</p>`}
    </section>`;
  send("GET", "/api/admin/health").then((h) => { const el = app.querySelector("[data-health]"); if (el) el.innerHTML = `<p>kOpen ${esc(h.version)} · up ${Math.floor(h.uptime / 3600)} h · ${h.books} books · ${h.users} people · library ${h.library_mb} MB · data ${h.data_mb} MB · mail ${h.mail ? "on" : "off"} · manga conversion ${h.kcc ? "on" : "off"}</p>`; }).catch(() => {});

  const act = async (fn) => { try { await fn(); admin(); } catch (e) { toast(e.message); } };
  app.querySelector("input[name=quota]").onchange = (e) => act(() => send("PUT", "/api/admin/settings", { quota_mb: Math.max(0, parseInt(e.target.value, 10) || 0) }));
  app.querySelectorAll("[data-quota]").forEach((b) => (b.onclick = () => {
    const v = prompt("Storage for this member in MB. 0 = no limit, empty = use the default.", b.dataset.now);
    if (v === null) return;
    act(() => send("PUT", `/api/admin/users/${enc(b.dataset.quota)}`, { quota_mb: v.trim() === "" ? -1 : Math.max(0, parseInt(v, 10) || 0) }));
  }));
  app.querySelectorAll("input[name=uploads]").forEach((r) => (r.onchange = () => act(() => send("PUT", "/api/admin/settings", { uploads: r.value }))));
  app.querySelectorAll("[data-approve]").forEach((b) => (b.onclick = () => act(() => send("POST", `/api/admin/pending/${b.dataset.approve}/approve`))));
  app.querySelectorAll("[data-reject]").forEach((b) => (b.onclick = () => { if (confirm("Turn this book down? The file is deleted.")) act(() => send("DELETE", `/api/admin/pending/${b.dataset.reject}`)); }));
  app.querySelectorAll("[data-role]").forEach((b) => (b.onclick = () => act(() => send("PUT", `/api/admin/users/${enc(b.dataset.role)}`, { role: b.dataset.to }))));
  app.querySelectorAll("[data-toggle]").forEach((b) => (b.onclick = () => act(() => send("PUT", `/api/admin/users/${enc(b.dataset.toggle)}`, { disabled: Boolean(b.dataset.to) }))));
  app.querySelectorAll("[data-reset]").forEach((b) => (b.onclick = () => {
    const password = prompt("New password (10+ characters). This also turns off their 2FA:");
    if (password) act(() => send("PUT", `/api/admin/users/${enc(b.dataset.reset)}`, { password }));
  }));
  app.querySelectorAll("[data-del]").forEach((b) => (b.onclick = () => {
    if (confirm(`Delete ${b.dataset.name}? Their progress, ratings and collections go too. Books stay.`)) act(() => send("DELETE", `/api/admin/users/${enc(b.dataset.del)}`));
  }));
  app.querySelectorAll("[data-invite]").forEach((b) => (b.onclick = () => act(async () => {
    const email = app.querySelector("[name=invite-email]").value.trim();
    const { url, mailed } = await send("POST", "/api/admin/invites", { role: b.dataset.invite, email: email || null });
    if (mailed) toast(`Invite sent to ${email}`);
    else navigator.clipboard?.writeText(url).then(() => toast(email ? "Mail is off. Link copied instead" : "Invite link copied"), () => {});
  })));
  app.querySelectorAll("[data-revoke]").forEach((b) => (b.onclick = () => act(() => send("DELETE", `/api/admin/invites/${enc(b.dataset.revoke)}`))));
  app.querySelectorAll("[data-copy-url]").forEach((b) => (b.onclick = () => navigator.clipboard?.writeText(b.dataset.copyUrl).then(() => toast("Copied"))));
  app.querySelectorAll("[data-provider]").forEach((b) => (b.onclick = () => act(() => {
    const flags = Object.fromEntries(providers.map((p) => [p.id, p.id === b.dataset.provider ? !p.enabled : p.enabled]));
    return send("PUT", "/api/admin/providers", flags);
  })));
}

// add books

async function add() {
  title("Add books");
  const shared = new URL(location.href).searchParams.get("status");
  if (shared) { toast(shared.split(",").every((s) => s === "ok" || s === "queued") ? "Book received" : "Some files were not added"); history.replaceState(null, "", "/store/add"); }
  const up = await send("GET", "/api/uploads").catch(() => ({ can_upload: false, pending: [] }));
  if (!up.can_upload) {
    app.innerHTML = `<div class="page-head"><h1>Add books</h1></div><p class="muted">Only admins add books on this server.</p>`;
    return;
  }
  const waiting = up.pending.length ? `<section class="panel"><h2>Waiting for review</h2>${up.pending.map((p) => `<div class="line"><span>${esc(p.file)}</span><em class="muted">${size(p.size)}</em></div>`).join("")}</section>` : "";
  app.innerHTML = `
    <div class="page-head"><h1>Add books</h1>${up.reviewed ? `<p class="muted">An admin checks each book before it joins the library.</p>` : ""}</div>
    <label class="dropzone" data-drop>
      <input type="file" accept=".epub,.kepub,.cbz,.pdf" multiple>
      <b>Drop books here</b>
      <span class="muted">or click to choose · EPUB, CBZ, PDF</span>
    </label>
    <ul class="uploads"></ul>${waiting}`;

  const zone = app.querySelector("[data-drop]");
  const input = zone.querySelector("input");
  const out = app.querySelector(".uploads");

  const send = async (files) => {
    for (const file of files) {
      const li = document.createElement("li");
      li.innerHTML = `<span>${esc(file.name)}</span><em>Uploading…</em>`;
      out.prepend(li);
      const body = new FormData();
      body.append("file", file);
      try {
        const res = await fetch("/upload", { method: "POST", body });
        const page = new DOMParser().parseFromString(await res.text(), "text/html");
        const notice = page.querySelector(".notice");
        const ok = Boolean(notice?.classList.contains("ok"));
        li.className = ok ? "ok" : "bad";
        li.querySelector("em").textContent = notice ? notice.textContent.trim() : res.ok ? "Done" : "Upload failed";
      } catch {
        li.className = "bad";
        li.querySelector("em").textContent = "Upload failed";
      }
    }
    load();
  };

  input.onchange = () => { send([...input.files]); input.value = ""; };
  ["dragenter", "dragover"].forEach((t) => zone.addEventListener(t, (e) => { e.preventDefault(); zone.classList.add("over"); }));
  ["dragleave", "drop"].forEach((t) => zone.addEventListener(t, () => zone.classList.remove("over")));
  zone.addEventListener("drop", (e) => { e.preventDefault(); if (e.dataTransfer?.files.length) send([...e.dataTransfer.files]); });
}

// theme

function theme() { return localStorage.getItem("kopen-theme") || (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"); }
function applyTheme() {
  document.documentElement.dataset.theme = theme();
  const b = document.querySelector("[data-toggle-theme]");
  if (b) b.textContent = theme() === "dark" ? "Light mode" : "Dark mode";
}
function toggleTheme() { localStorage.setItem("kopen-theme", theme() === "dark" ? "light" : "dark"); applyTheme(); }
applyTheme();
document.querySelector("[data-toggle-theme]").onclick = toggleTheme;

// router

const TABS = { collections: "collections", collection: "collections", library: "library", search: "library", book: "library", series: "series", author: "authors", authors: "authors", stats: "stats", wishlist: "wishlist", borrow: "borrow", account: "account", admin: "admin" };

function route() {
  const url = new URL(location.href);
  const parts = url.pathname.replace(/^\/store\/?/, "").split("/").filter(Boolean).map(decodeURIComponent);
  const p = url.searchParams;
  window.scrollTo(0, 0);
  document.querySelector(".me").open = false;
  const tab = TABS[parts[0]] ?? (parts.length ? "-" : "");
  document.querySelectorAll(".tabs a").forEach((a) => a.classList.toggle("on", a.dataset.tab === tab));

  if (!parts.length) return home();
  switch (parts[0]) {
    case "library": return library(p);
    case "search": return search(p);
    case "book": return parts[1] ? book(parts[1]) : missing();
    case "series": return parts[1] ? series(parts[1], p) : seriesIndex();
    case "author": return parts[1] ? author(parts[1], p) : missing();
    case "authors": return authorsIndex();
    case "collections": return collectionsIndex();
    case "collection": return parts[1] ? collection(parts[1], p) : missing();
    case "stats": return stats();
    case "wishlist": return wishlist();
    case "borrow": return borrowPage();
    case "account": return account();
    case "admin": return admin();
    case "add": return add();
  }
  missing();
}

function go(href) {
  history.pushState(null, "", href);
  route();
}

document.addEventListener("click", (e) => {
  const a = e.target.closest("a[href^='/store']");
  if (!a || e.ctrlKey || e.metaKey || e.shiftKey || e.button) return;
  e.preventDefault();
  hideSuggest();
  go(a.getAttribute("href"));
});
window.addEventListener("popstate", route);

// search box

const form = document.querySelector(".search");
const input = form.querySelector("input");
const box = form.querySelector(".suggest");
let pick = -1;

function hideSuggest() { box.hidden = true; pick = -1; }

input.addEventListener("input", () => {
  const q = input.value.trim();
  const hits = q.length < 2 ? [] : books.filter((b) => matches(b, q)).slice(0, 6);
  pick = -1;
  box.innerHTML = hits.map((b) => `<li><a href="/store/book/${enc(b.id)}"><img src="${cover(b.id, 68, 100)}" alt=""><span>${esc(b.title)}<small>${esc(b.author)}${b.series ? " · " + esc(b.series.name) : ""}</small></span></a></li>`).join("");
  box.hidden = !hits.length;
});

input.addEventListener("keydown", (e) => {
  const items = [...box.querySelectorAll("a")];
  if (box.hidden || !items.length) return;
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    pick = (pick + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
    items.forEach((a, i) => a.classList.toggle("on", i === pick));
  } else if (e.key === "Enter" && pick >= 0) {
    e.preventDefault();
    items[pick].click();
  } else if (e.key === "Escape") hideSuggest();
});

document.addEventListener("click", (e) => { if (!form.contains(e.target)) hideSuggest(); });

form.addEventListener("submit", (e) => {
  e.preventDefault();
  hideSuggest();
  const q = input.value.trim();
  go(q ? `/store/search?q=${enc(q)}` : "/store/library");
});

// start

function load(first) {
  return fetch("/api/books", { cache: "no-store" })
    .then((r) => {
      if (r.status === 401) { location.href = "/"; throw new Error("signed out"); }
      return r.json();
    })
    .then((data) => { books = data; return fetch("/api/collections", { cache: "no-store" }).then((r) => (r.ok ? r.json() : [])); })
    .then((data) => { shelves = data || []; if (first) route(); })
    .catch(() => { if (first) app.innerHTML = `<p class="empty">Could not load your library.</p>`; });
}
load(true);

// Covers that fail to load fall back to the title block.
document.addEventListener("error", (e) => {
  const img = e.target;
  if (img.tagName !== "IMG") return;
  if (img.closest(".cover")) img.remove();
  else img.hidden = true;
}, true);

// collections

async function api(method, url, body) {
  const res = await fetch(url, { method, headers: body ? { "content-type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined });
  if (!res.ok) throw new Error(res.status);
  return res.status === 204 ? null : res.json();
}

const shelfById = (id) => shelves.find((s) => s.id === id);
const inShelf = (s) => s.items.map(byId).filter(Boolean);

function collectionsIndex() {
  title("Collections");
  app.innerHTML = `
    <div class="page-head"><h1>Collections</h1></div>
    <form class="new-collection"><input name="name" placeholder="New collection name" maxlength="100" required><button class="btn primary">Create</button></form>
    ${shelves.length ? `<ul class="tiles">${shelves.map((s) => {
      const list = inShelf(s);
      return `<li><a class="tile" href="/store/collection/${enc(s.id)}"><div class="fan">${list.slice(0, 3).map((b) => coverBox(b, 120, 180)).join("") || `<div class="cover"></div>`}</div><div><b>${esc(s.name)}</b><span>${plural(list.length, "book")}</span></div></a></li>`;
    }).join("")}</ul>` : `<p class="empty">No collections yet. Make one here or on your Kobo, it syncs both ways.</p>`}`;

  app.querySelector(".new-collection").onsubmit = async (e) => {
    e.preventDefault();
    try {
      const s = await api("POST", "/api/collections", { name: new FormData(e.target).get("name") });
      shelves.push(s);
      go(`/store/collection/${enc(s.id)}`);
    } catch { toast("Could not create"); }
  };
}

function collection(id, params) {
  const s = shelfById(id);
  if (!s) return missing();
  title(s.name);
  list(s.name, inShelf(s), params, `/store/collection/${enc(id)}`, back("/store/collections", "← All collections"));
  app.querySelector(".page-head").insertAdjacentHTML("beforeend", `<div class="hero-actions"><button class="btn" data-rename>Rename</button><button class="btn" data-delete>Delete</button></div>`);
  app.querySelector("[data-rename]").onclick = async () => {
    const name = prompt("Collection name", s.name);
    if (!name?.trim()) return;
    try { await api("PUT", `/api/collections/${enc(id)}`, { name }); s.name = name.trim(); route(); } catch { toast("Could not rename"); }
  };
  app.querySelector("[data-delete]").onclick = async () => {
    if (!confirm(`Delete "${s.name}"? The books stay in your library.`)) return;
    try { await api("DELETE", `/api/collections/${enc(id)}`); shelves = shelves.filter((x) => x !== s); go("/store/collections"); } catch { toast("Could not delete"); }
  };
}

function collectionBox(b) {
  const el = app.querySelector("[data-collections]");
  if (!shelves.length) {
    el.innerHTML = `<p class="muted">No collections yet. <a href="/store/collections">Make one</a>.</p>`;
    return;
  }
  el.innerHTML = shelves.map((s) => `<button type="button" class="chip${s.items.includes(b.id) ? " on" : ""}" data-shelf="${esc(s.id)}">${esc(s.name)}</button>`).join(" ");
  el.querySelectorAll("[data-shelf]").forEach((btn) => (btn.onclick = async () => {
    const s = shelfById(btn.dataset.shelf);
    const items = s.items.includes(b.id) ? s.items.filter((i) => i !== b.id) : [...s.items, b.id];
    try { await api("PUT", `/api/collections/${enc(s.id)}`, { items }); s.items = items; collectionBox(b); } catch { toast("Could not update"); }
  }));
}

if (document.body.dataset.admin) document.querySelectorAll("[data-admin-only]").forEach((el) => (el.hidden = false));
send("GET", "/api/uploads").then((u) => { if (!u.can_upload) document.querySelector(".btn.add").hidden = true; }).catch(() => {});

function showCodes(box, codes, me) {
  box.innerHTML = `
    <p><b>Save these recovery codes.</b> Each one signs you in once if you lose your phone. They won't be shown again.</p>
    <ol class="codes">${codes.map((c) => `<li><code>${esc(c)}</code></li>`).join("")}</ol>
    <div class="hero-actions"><button class="btn" data-copy-codes>Copy</button><button class="btn primary" data-done>I saved them</button></div>`;
  box.querySelector("[data-copy-codes]").onclick = () => navigator.clipboard?.writeText(codes.join("\n")).then(() => toast("Copied"));
  box.querySelector("[data-done]").onclick = () => totpBox(me);
}
send("GET", "/api/me/notices").then((n) => { if (n.some((x) => !x.read)) document.querySelector(".me").classList.add("dot"); }).catch(() => {});

// edit a book

function editBox(b) {
  const el = app.querySelector("[data-editbox]");
  el.innerHTML = `
    <form class="edit">
      <label>Title <input name="title" value="${esc(b.title)}" required></label>
      <label>Author <input name="author" value="${esc(b.author)}" required></label>
      <label>Series <input name="series" value="${esc(b.series?.name ?? "")}"></label>
      <label>Number in series <input name="number" type="number" step="0.1" min="0" value="${esc(b.series?.number ?? "")}"></label>
      <label>Description <textarea name="description" rows="5">${esc(strip(b.description))}</textarea></label>
      <label class="radio"><input type="checkbox" name="private"${b.private ? " checked" : ""}> Only I can see this book</label>
      <div class="actions"><button class="btn primary">Save</button><button class="btn" type="button" data-lookup>Find on Open Library</button><button class="btn" type="button" data-delete>Remove from library</button></div>
    </form>
    <div data-found></div>`;
  const form = el.querySelector("form");
  form.onsubmit = async (e) => {
    e.preventDefault();
    const f = new FormData(form);
    const body = { title: f.get("title"), author: f.get("author"), series: f.get("series"), description: f.get("description"), private: f.get("private") === "on" };
    if (f.get("number") !== "") body.number = Number(f.get("number"));
    try { await send("PUT", `/api/books/${enc(b.id)}`, body); toast("Saved"); await load(); book(b.id); }
    catch (err) { toast(err.message || "Could not save"); }
  };
  el.querySelector("[data-delete]").onclick = async () => {
    if (!confirm(`Remove "${b.title}" from the library? It goes to the trash folder on the server.`)) return;
    try { await send("DELETE", `/api/books/${enc(b.id)}`); toast("Removed"); await load(); go("/store/library"); }
    catch (err) { toast(err.message || "Could not remove"); }
  };
  el.querySelector("[data-lookup]").onclick = async () => {
    const out = el.querySelector("[data-found]");
    out.innerHTML = `<p class="muted">Searching…</p>`;
    let list;
    const q = `${form.elements.title.value} ${form.elements.author.value}`;
    try { list = await send("GET", `/api/books/${enc(b.id)}/lookup?q=${enc(q)}`); }
    catch { out.innerHTML = `<p class="muted">Open Library did not answer.</p>`; return; }
    if (!list.length) { out.innerHTML = `<p class="muted">Nothing found.</p>`; return; }
    out.innerHTML = list.map((c, i) => `<div class="line found">${c.cover ? `<img src="${esc(c.cover.replace("-L.", "-S."))}" alt="">` : ""}<span><b>${esc(c.title)}</b><br><em class="muted">${esc(c.author ?? "")}${c.year ? " · " + esc(c.year) : ""}${c.series ? " · " + esc(c.series) : ""}</em></span><span class="actions"><button class="btn" data-use="${i}">Use details</button>${c.cover_id ? `<button class="btn" data-cover="${c.cover_id}">Use cover</button>` : ""}</span></div>`).join("");
    out.querySelectorAll("[data-use]").forEach((btn) => (btn.onclick = () => {
      const c = list[btn.dataset.use];
      form.elements.title.value = c.title || form.elements.title.value;
      form.elements.author.value = c.author || form.elements.author.value;
      if (c.series) form.elements.series.value = String(c.series).replace(/\s*[;#].*$/, "");
      toast("Filled in. Check and save.");
    }));
    out.querySelectorAll("[data-cover]").forEach((btn) => (btn.onclick = async () => {
      try { await send("POST", `/api/books/${enc(b.id)}/cover`, { cover_id: Number(btn.dataset.cover) }); toast("Cover changed"); await load(); book(b.id); }
      catch (err) { toast(err.message || "Could not get that cover"); }
    }));
  };
}

// wishlist

async function wishlist() {
  title("Wishlist");
  app.innerHTML = `<div class="page-head"><h1>Wishlist</h1><p class="muted">Books you'd like to read. Admins see every wish and can add the book to the library.</p></div>
    <section class="panel"><form class="wish-find"><input name="q" placeholder="Search Open Library by title or author" autocomplete="off"><button class="btn primary">Search</button></form><div data-found></div></section>
    <section class="panel"><h2>Wished for</h2><div data-wishes><p class="muted">Loading…</p></div></section>`;
  const wishes = app.querySelector("[data-wishes]");
  const ol = (id) => `https://covers.openlibrary.org/b/id/${id}-S.jpg`;
  const draw = async () => {
    let list;
    try { list = await send("GET", "/api/wishlist"); } catch { wishes.innerHTML = `<p class="muted">Could not load.</p>`; return; }
    if (!list.length) { wishes.innerHTML = `<p class="muted">Nothing yet. Search above to add a book.</p>`; return; }
    const admin = !document.querySelector("[data-admin-only]")?.hidden;
    wishes.innerHTML = list.map((w) => `<div class="line found">${w.cover_id ? `<img src="${ol(w.cover_id)}" alt="">` : ""}<span><b>${esc(w.title)}</b><br><em class="muted">${esc(w.author)}${w.username && !w.mine ? " · wished by " + esc(w.username) : ""} · ${when(w.added)}</em></span><span class="actions">${admin ? `<button class="btn" data-done="${esc(w.id)}">Added to library</button>` : ""}<button class="btn" data-drop="${esc(w.id)}">Remove</button></span></div>`).join("");
    wishes.querySelectorAll("[data-drop]").forEach((b) => (b.onclick = async () => { await send("DELETE", `/api/wishlist/${enc(b.dataset.drop)}`).catch(() => {}); draw(); }));
    wishes.querySelectorAll("[data-done]").forEach((b) => (b.onclick = async () => { await send("POST", `/api/wishlist/${enc(b.dataset.done)}/added`).catch(() => {}); toast("They'll get a notice"); draw(); }));
  };
  const form = app.querySelector(".wish-find");
  const found = app.querySelector("[data-found]");
  form.onsubmit = async (e) => {
    e.preventDefault();
    const q = form.elements.q.value.trim();
    if (q.length < 2) return;
    found.innerHTML = `<p class="muted">Searching…</p>`;
    let list;
    try { list = await send("GET", `/api/openlibrary?q=${enc(q)}`); } catch { found.innerHTML = `<p class="muted">Open Library did not answer.</p>`; return; }
    const have = (c) => books.some((b) => b.title.toLowerCase() === String(c.title).toLowerCase());
    found.innerHTML = list.length ? list.map((c, i) => `<div class="line found">${c.cover_id ? `<img src="${ol(c.cover_id)}" alt="">` : ""}<span><b>${esc(c.title)}</b><br><em class="muted">${esc(c.author ?? "")}${c.year ? " · " + esc(c.year) : ""}</em></span><span class="actions">${have(c) ? `<em class="muted">In the library</em>` : `<button class="btn" data-wish="${i}">Add to wishlist</button>`}</span></div>`).join("") : `<p class="muted">Nothing found.</p>`;
    found.querySelectorAll("[data-wish]").forEach((b) => (b.onclick = async () => {
      const c = list[b.dataset.wish];
      try { await send("POST", "/api/wishlist", { title: c.title, author: c.author ?? "", cover_id: c.cover_id ?? null }); toast("On your wishlist"); b.replaceWith(Object.assign(document.createElement("em"), { className: "muted", textContent: "Wished" })); draw(); }
      catch (err) { toast(err.message || "Could not add"); }
    }));
  };
  draw();
}

// openDrive: libraries, cards, loans, holds

const KINDS = { kopen: "On this server", overdrive: "OverDrive / Libby", opds: "OPDS catalog", archive: "Internet Archive", web: "Website" };

async function borrowPage() {
  title("openDrive");
  app.innerHTML = `<div class="page-head"><h1>openDrive</h1><p class="muted">Borrow from your libraries. Loans show up on your Kobo and go back on their own when due.</p></div>
    <div data-lend><p class="muted">Loading…</p></div>`;
  const box = app.querySelector("[data-lend]");
  const days = (t) => Math.max(0, Math.ceil((t - Date.now() / 1000) / 86400));
  const draw = async () => {
    let d;
    try { d = await send("GET", "/api/lending"); } catch { box.innerHTML = `<p class="muted">Could not load.</p>`; return; }
    const libs = Object.fromEntries(d.libraries.map((l) => [l.id, l]));
    const loans = d.loans.length ? d.loans.map((l) => `<div class="line"><span><a href="/store/book/${enc(l.book.id)}"><b>${esc(l.book.title)}</b></a><br><em class="muted">${esc(l.book.author)} · ${esc(l.library)} · due ${when(l.due)} (${days(l.due)} days)</em></span><span class="actions">${l.renewable ? `<button class="btn" data-renew="${esc(l.id)}">Renew</button>` : ""}<button class="btn" data-return="${esc(l.id)}">Return</button></span></div>`).join("") : `<p class="muted">No loans.</p>`;
    const holds = d.holds.length ? d.holds.map((h) => `<div class="line"><span><b>${esc(h.book.title)}</b><br><em class="muted">${esc(h.library)} · #${h.place} in line</em></span><span class="actions"><button class="btn" data-cancel="${esc(h.id)}">Cancel</button></span></div>`).join("") : `<p class="muted">No holds.</p>`;
    const cards = d.cards.length ? d.cards.map((c) => `<div class="line"><span><b>${esc(c.name)}</b>${c.label ? ` · ${esc(c.label)}` : ""}<br><em class="muted">${esc(KINDS[c.kind] ?? c.kind)}</em></span><span class="actions">${c.kind === "web" ? "" : `<button class="btn primary" data-browse="${esc(c.id)}">${c.kind === "overdrive" ? "Search" : "Browse"}</button>`}<a class="btn" href="${esc(c.url || "/store/borrow")}" target="_blank" rel="noopener">Library site</a><button class="btn" data-uncard="${esc(c.id)}">Remove</button></span></div>`).join("") : `<p class="muted">No cards yet. Add one below.</p>`;
    const options = d.libraries.map((l) => `<option value="${esc(l.id)}">${esc(l.name)}</option>`).join("");
    box.innerHTML = `<section class="panel"><h2>Loans</h2>${loans}</section>
      <section class="panel"><h2>Holds</h2>${holds}</section>
      <section class="panel"><h2>Library cards</h2>${cards}
        ${d.libraries.length ? `<form class="lend-form" data-card><select name="library">${options}</select><input name="label" placeholder="Name or last digits (no PIN)" maxlength="60"><button class="btn primary">Add card</button></form>` : `<p class="muted">No libraries set up yet${d.admin ? "" : ". Ask your admin"}.</p>`}
        <p class="muted small">Libraries elsewhere open on their own site. Their files come exactly as they issue them.</p></section>
      <div data-catalog></div>
      ${d.admin ? `<section class="panel"><h2>Libraries</h2>${d.libraries.map((l) => `<div class="line"><span><b>${esc(l.name)}</b><br><em class="muted">${esc(KINDS[l.kind])}${l.kind === "kopen" ? ` · ${l.loan_days} days · ${l.max_loans} loans · ${l.max_holds} holds` : ` · ${esc(l.url)}`}</em></span><span class="actions"><button class="btn" data-unlib="${esc(l.id)}">Remove</button></span></div>`).join("")}
        <form class="lend-stack" data-lib><div class="lend-form"><input name="name" placeholder="Library name" required maxlength="120"><select name="kind">${Object.entries(KINDS).map(([k, v]) => `<option value="${k}">${v}</option>`).join("")}</select></div>
        <div class="lend-form"><input name="url" placeholder="https://… (for libraries elsewhere)"><input name="loan_days" type="number" min="1" max="120" value="21" title="Loan days"><input name="max_loans" type="number" min="1" value="5" title="Loans per card"><input name="max_holds" type="number" min="0" value="5" title="Holds per card"><input name="overdrive_id" placeholder="OverDrive library id (optional)"></div>
        <button class="btn primary">Add library</button></form></section>
        <section class="panel"><h2>Lend a book</h2><form class="lend-form" data-copies><select name="book">${books.filter((b) => !b.drm).map((b) => `<option value="${esc(b.id)}">${esc(b.title)}</option>`).join("")}</select><select name="library">${d.libraries.filter((l) => l.kind === "kopen").map((l) => `<option value="${esc(l.id)}">${esc(l.name)}</option>`).join("")}</select><input name="copies" type="number" min="0" value="1" title="Copies (0 stops lending)"><button class="btn primary">Set copies</button></form><p class="muted small">Lent books leave everyone's shelf and come back as loans.</p><div data-staff></div></section>` : ""}`;
    const on = (sel, fn) => box.querySelectorAll(sel).forEach((b) => (b.onclick = async (e) => { e.preventDefault(); try { await fn(b); } catch (err) { toast(err.message || "Failed"); } draw(); }));
    on("[data-renew]", async (b) => { const r = await send("POST", `/api/lending/loans/${enc(b.dataset.renew)}/renew`); toast(`Due ${when(r.due)}`); });
    on("[data-return]", async (b) => { if (confirm("Return this book?")) { await send("POST", `/api/lending/loans/${enc(b.dataset.return)}/return`); toast("Returned"); } });
    on("[data-cancel]", (b) => send("DELETE", `/api/lending/holds/${enc(b.dataset.cancel)}`));
    on("[data-uncard]", (b) => send("DELETE", `/api/lending/cards/${enc(b.dataset.uncard)}`));
    on("[data-unlib]", async (b) => { if (confirm("Remove this library, its cards, loans and holds?")) await send("DELETE", `/api/lending/libraries/${enc(b.dataset.unlib)}`); });
    const submit = (sel, fn) => { const f = box.querySelector(sel); if (f) f.onsubmit = async (e) => { e.preventDefault(); try { await fn(f.elements); draw(); } catch (err) { toast(err.message || "Failed"); } }; };
    submit("[data-card]", (f) => send("POST", "/api/lending/cards", { library: f.library.value, label: f.label.value }));
    submit("[data-lib]", (f) => send("POST", "/api/lending/libraries", { name: f.name.value, kind: f.kind.value, url: f.url.value, loan_days: +f.loan_days.value, max_loans: +f.max_loans.value, max_holds: +f.max_holds.value, overdrive_id: f.overdrive_id.value }));
    submit("[data-copies]", async (f) => { await send("POST", "/api/lending/copies", { book: f.book.value, library: f.library.value, copies: +f.copies.value }); toast("Saved"); });
    box.querySelectorAll("[data-browse]").forEach((b) => (b.onclick = () => openCard(d.cards.find((c) => c.id === b.dataset.browse), draw)));
    if (d.admin) staffView(box.querySelector("[data-staff]"));
  };
  draw();
}

async function browse(card, redraw) {
  const shelf = app.querySelector("[data-catalog]");
  shelf.innerHTML = `<section class="panel"><h2>${esc(card.name)}</h2><p class="muted">Loading…</p></section>`;
  let list;
  try { list = await send("GET", `/api/lending/catalog?library=${enc(card.library)}`); } catch { shelf.innerHTML = ""; return; }
  shelf.innerHTML = `<section class="panel"><h2>${esc(card.name)}</h2>${list.length ? list.map((b) => `<div class="line"><span><b>${esc(b.title)}</b><br><em class="muted">${esc(b.author)} · ${b.available} of ${b.copies} free${b.waiting ? ` · ${b.waiting} waiting` : ""}</em></span><span class="actions"><button class="btn primary" data-get="${esc(b.id)}">${b.available && !b.waiting ? "Borrow" : "Place hold"}</button></span></div>`).join("") : `<p class="muted">Nothing to lend yet.</p>`}</section>`;
  shelf.querySelectorAll("[data-get]").forEach((b) => (b.onclick = async () => {
    try {
      const r = await send("POST", "/api/lending/borrow", { book: b.dataset.get, card: card.id });
      toast(r.status === "loan" ? `Borrowed. Due ${when(r.due)}. Sync your Kobo.` : `On hold, #${r.place} in line`);
      await redraw();
    } catch (err) { toast(err.message || "Failed"); }
  }));
  shelf.scrollIntoView({ behavior: "smooth" });
}

function openCard(card, redraw) {
  if (card.kind === "kopen") return browse(card, redraw);
  if (card.kind === "opds") return opds(card);
  if (card.kind === "overdrive") return odSearch(card);
  if (card.kind === "archive") return iaSearch(card);
}

async function opds(card, url, q) {
  const shelf = app.querySelector("[data-catalog]");
  shelf.innerHTML = `<section class="panel"><h2>${esc(card.name)}</h2><p class="muted">Loading…</p></section>`;
  let f;
  try { f = await send("GET", `/api/lending/opds?library=${enc(card.library)}${url ? `&url=${enc(url)}` : ""}${q ? `&q=${enc(q)}` : ""}`); }
  catch (err) { shelf.innerHTML = `<section class="panel"><h2>${esc(card.name)}</h2><p class="muted">${esc(err.message || "Could not load.")}</p></section>`; return; }
  const row = (e, i) => `<div class="line found">${e.cover ? `<img src="${esc(e.cover)}" alt="" loading="lazy" referrerpolicy="no-referrer">` : ""}<span><b>${esc(e.title)}</b>${e.author ? `<br><em class="muted">${esc(e.author)}</em>` : ""}</span><span class="actions">${e.nav ? `<button class="btn" data-nav="${i}">Open</button>` : ""}${e.open ? `<button class="btn primary" data-free="${i}">Add free</button>` : ""}${e.borrow && !e.open ? `<a class="btn" href="${esc(e.borrow)}" target="_blank" rel="noopener">Borrow at library</a>` : ""}</span></div>`;
  shelf.innerHTML = `<section class="panel"><h2>${esc(f.title)}</h2>${f.search ? `<form class="lend-form" data-q><input name="q" placeholder="Search this catalog"><button class="btn primary">Search</button></form>` : ""}
    ${f.entries.length ? f.entries.map(row).join("") : `<p class="muted">Nothing here.</p>`}
    ${f.next ? `<button class="btn" data-next>More</button>` : ""}</section>`;
  shelf.querySelectorAll("[data-nav]").forEach((b) => (b.onclick = () => opds(card, f.entries[b.dataset.nav].nav)));
  shelf.querySelector("[data-next]")?.addEventListener("click", () => opds(card, f.next));
  const form = shelf.querySelector("[data-q]");
  if (form) form.onsubmit = (e) => { e.preventDefault(); opds(card, f.url, form.elements.q.value); };
  shelf.querySelectorAll("[data-free]").forEach((b) => (b.onclick = async () => {
    const e = f.entries[b.dataset.free];
    b.disabled = true; b.textContent = "Adding…";
    try {
      const r = await send("POST", "/api/lending/opds/get", { library: card.library, url: e.open, title: e.title });
      const msg = { ok: "Added. Sync your Kobo.", converted: "Added. Sync your Kobo.", queued: "Sent for review", quota: "Not enough space left", forbidden: "You can't add books" }[r.status] ?? "Could not add";
      toast(msg); b.textContent = r.status === "ok" || r.status === "converted" ? "Added" : "Add free"; b.disabled = r.status === "ok";
    } catch (err) { toast(err.message || "Failed"); b.disabled = false; b.textContent = "Add free"; }
  }));
  shelf.scrollIntoView({ behavior: "smooth" });
}

function odSearch(card) {
  const shelf = app.querySelector("[data-catalog]");
  shelf.innerHTML = `<section class="panel"><h2>${esc(card.name)}</h2><form class="lend-form" data-q><input name="q" placeholder="Search this OverDrive library" required><button class="btn primary">Search</button></form><div data-od></div><p class="muted small">Loans from OverDrive libraries happen on their site, as they issue them.</p></section>`;
  const form = shelf.querySelector("[data-q]");
  const out = shelf.querySelector("[data-od]");
  form.onsubmit = async (e) => {
    e.preventDefault();
    let r;
    try { r = await send("GET", `/api/lending/overdrive?library=${enc(card.library)}&q=${enc(form.elements.q.value)}`); } catch (err) { toast(err.message || "Failed"); return; }
    if (!r.api) { window.open(r.link, "_blank", "noopener"); return; }
    out.innerHTML = r.items.length ? r.items.map((x) => `<div class="line found">${x.cover ? `<img src="${esc(x.cover)}" alt="" referrerpolicy="no-referrer">` : ""}<span><b>${esc(x.title)}</b><br><em class="muted">${esc(x.author)}</em></span><span class="actions"><a class="btn" href="${esc(x.link)}" target="_blank" rel="noopener">Borrow at library</a></span></div>`).join("") : `<p class="muted">Nothing found. <a href="${esc(r.link)}" target="_blank" rel="noopener">Search on their site</a></p>`;
  };
  shelf.scrollIntoView({ behavior: "smooth" });
}

function iaSearch(card) {
  const shelf = app.querySelector("[data-catalog]");
  shelf.innerHTML = `<section class="panel"><h2>${esc(card.name)}</h2><form class="lend-form" data-q><input name="q" placeholder="Search the Internet Archive" required><label class="muted small"><input type="checkbox" name="free" checked> Free downloads only</label><button class="btn primary">Search</button></form><div data-ia></div><p class="muted small">Public-domain books come straight to kOpen. Books the Archive only lends open on archive.org.</p></section>`;
  const form = shelf.querySelector("[data-q]");
  const out = shelf.querySelector("[data-ia]");
  form.onsubmit = async (e) => {
    e.preventDefault();
    out.innerHTML = `<p class="muted">Searching…</p>`;
    let r;
    try { r = await send("GET", `/api/lending/archive?library=${enc(card.library)}&q=${enc(form.elements.q.value)}`); } catch (err) { out.innerHTML = `<p class="muted">${esc(err.message || "Failed")}</p>`; return; }
    const items = form.elements.free.checked ? r.items.filter((x) => x.free) : r.items;
    out.innerHTML = items.length ? items.map((x) => `<div class="line found"><img src="${esc(x.cover)}" alt="" loading="lazy" referrerpolicy="no-referrer"><span><b>${esc(x.title)}</b><br><em class="muted">${esc(x.author)}${x.year ? " · " + esc(x.year) : ""}</em></span><span class="actions">${x.free ? `<button class="btn primary" data-ia-get="${esc(x.id)}">Add free</button>` : ""}<a class="btn" href="${esc(x.link)}" target="_blank" rel="noopener">${x.free ? "View" : "Borrow on archive.org"}</a></span></div>`).join("") : `<p class="muted">Nothing found.</p>`;
    out.querySelectorAll("[data-ia-get]").forEach((b) => (b.onclick = async () => {
      b.disabled = true; b.textContent = "Adding…";
      try {
        const res = await send("POST", "/api/lending/archive/get", { library: card.library, id: b.dataset.iaGet });
        const ok = res.status === "ok" || res.status === "converted";
        toast({ queued: "Sent for review", quota: "Not enough space left", forbidden: "You can't add books" }[res.status] ?? (ok ? "Added. Sync your Kobo." : "Could not add"));
        b.textContent = ok ? "Added" : "Add free"; b.disabled = ok;
      } catch (err) { toast(err.message || "Failed"); b.disabled = false; b.textContent = "Add free"; }
    }));
  };
  form.elements.q.focus();
}

async function staffView(el) {
  let s;
  try { s = await send("GET", "/api/lending/staff"); } catch { return; }
  const rows = (list, f) => list.length ? list.map(f).join("") : `<p class="muted">None.</p>`;
  el.innerHTML = `<h3>Stock</h3>${rows(s.stock, (x) => `<div class="line"><span><b>${esc(x.book.title)}</b><br><em class="muted">${esc(x.library)} · ${x.available} of ${x.copies} free</em></span></div>`)}
    <h3>Out now</h3>${rows(s.loans, (x) => `<div class="line"><span><b>${esc(x.book.title)}</b><br><em class="muted">${esc(x.user)} · ${esc(x.library)} · due ${when(x.due)}</em></span><span class="actions"><button class="btn" data-checkin="${esc(x.id)}">Check in</button></span></div>`)}
    <h3>Holds</h3>${rows(s.holds, (x) => `<div class="line"><span><b>${esc(x.book.title)}</b><br><em class="muted">${esc(x.user)} · ${esc(x.library)} · since ${when(x.placed)}</em></span></div>`)}`;
  el.querySelectorAll("[data-checkin]").forEach((b) => (b.onclick = async () => { await send("POST", `/api/lending/loans/${enc(b.dataset.checkin)}/return`).catch(() => {}); staffView(el); }));
}

// search inside books

async function insideBooks(q) {
  const box = document.createElement("section");
  box.className = "panel inside";
  box.innerHTML = `<h2>Inside books</h2><p class="muted">Searching the text…</p>`;
  app.append(box);
  let hits;
  try { hits = await send("GET", `/api/search/text?q=${enc(q)}`); } catch { box.remove(); return; }
  if (!box.isConnected) return;
  const shown = hits.filter((h) => byId(h.id));
  if (!shown.length) { box.innerHTML = `<h2>Inside books</h2><p class="muted">No book mentions “${esc(q)}”.</p>`; return; }
  box.innerHTML = `<h2>Inside books</h2>` + shown.map((h) => {
    const b = byId(h.id);
    return `<a class="line hit" href="/store/book/${enc(b.id)}"><img src="${cover(b.id, 68, 100)}" alt=""><span><b>${esc(b.title)}</b> <em class="muted">${esc(b.author)} · ${h.count} ${h.count === 1 ? "match" : "matches"}${h.count >= 999 ? "+" : ""}</em><br><span class="snip">${esc(h.before)}<mark>${esc(h.match)}</mark>${esc(h.after)}</span></span></a>`;
  }).join("");
}

// recommendations

const hours = (m) => (m >= 60 ? `${Math.floor(m / 60)} h ${m % 60 ? (m % 60) + " min" : ""}`.trim() : `${m} min`);

function nextInSeries(b) {
  if (!b.series) return null;
  return books
    .filter((x) => x.series?.id === b.series.id && x.series.number > b.series.number)
    .sort((x, y) => x.series.number - y.series.number)[0] || null;
}

const STOP = new Set("the and for with that this from into your have will they their what when where which while about after before there these those then than were been being book books novel story stories one two les des une dans pour avec sur par qui que est son ses aux du de la le et en un il elle".split(" "));

function words(b) {
  if (!words.cache) words.cache = new Map();
  if (!words.cache.has(b.id)) {
    const text = `${b.title} ${strip(b.description)}`.toLowerCase().normalize("NFD").replace(/[̀-ͯ]/g, "");
    words.cache.set(b.id, new Set(text.split(/[^a-z0-9]+/).filter((w) => w.length > 3 && !STOP.has(w))));
  }
  return words.cache.get(b.id);
}

// Books close to this one: same series, same author, shared collections and
// shared uncommon words in the description. Unread books first.
function similar(b, limit = 12) {
  const mine = words(b);
  const shelvesOf = (id) => shelves.filter((s) => s.items.includes(id)).map((s) => s.id);
  const myShelves = new Set(shelvesOf(b.id));
  const counts = new Map();
  for (const x of books) for (const w of words(x)) counts.set(w, (counts.get(w) || 0) + 1);
  return books
    .filter((x) => x.id !== b.id)
    .map((x) => {
      let score = 0;
      if (b.series && x.series?.id === b.series.id) score += 4;
      if (x.author === b.author) score += 3;
      score += shelvesOf(x.id).filter((s) => myShelves.has(s)).length * 2;
      for (const w of words(x)) if (mine.has(w)) score += 1 / Math.log2(1 + (counts.get(w) || 1));
      if (x.status === "finished") score *= 0.5;
      return [score, x];
    })
    .filter(([s]) => s >= 1)
    .sort((a, c) => c[0] - a[0])
    .slice(0, limit)
    .map(([, x]) => x);
}

function because() {
  words.cache = null;
  const liked = books
    .filter((b) => b.status === "finished" || (b.rating ?? 0) >= 4 || b.status === "reading")
    .sort((a, c) => (c.rating ?? 0) - (a.rating ?? 0) || c.last - a.last);
  for (const b of liked.slice(0, 5)) {
    const list = similar(b).filter((x) => x.status !== "finished");
    if (list.length >= 2) return shelf(`Because you read ${b.title}`, list, "");
  }
  return "";
}
