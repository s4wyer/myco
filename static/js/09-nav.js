(() => {
  const header = document.querySelector(".site-header");
  const getMain = () => document.querySelector("main.main");
  if (!header || !getMain()) return;
  if (document.getElementById("editor") || document.getElementById("edit-form")) return;

  const MAX_CACHE = 40;
  const FRESH_MS = 60_000;
  const IDLE_DELAY_MS = 250;
  const MAX_ARTICLE_PREFETCH = 6;
  const HOVER_DELAY_MS = 60;

  const EXCLUDED_PREFIXES = [
    "/_/static/",
    "/_/login",
    "/_/logout",
    "/_/edit",
    "/_/raw",
    "/_/random",
    "/_/share/",
    "/_/upload",
    "/_/move/",
    "/_/delete",
    "/_/toggle-todo",
    "/_/inbox",
    "/_/new",
  ];
  const BINARY_EXT_RE =
    /\.(?:png|jpe?g|gif|webp|avif|svg|ico|pdf|mp4|webm|mov|mp3|ogg|wav|flac|m4a|zip|tar|gz|bz2|xz|7z|dmg|exe|bin|woff2?)$/i;

  const cache = new Map(); // key -> { html, finalUrl, fetchedAt }
  const inflight = new Map(); // key -> Promise<entry | null>
  const parser = new DOMParser();

  let navSeq = 0;
  let idleTimer = null;
  let hoverTimer = null;

  if ("scrollRestoration" in history) {
    history.scrollRestoration = "manual";
  }

  function cacheKey(url) {
    return url.pathname + url.search;
  }

  function isExcludedPath(pathname) {
    if (BINARY_EXT_RE.test(pathname)) return true;
    for (const prefix of EXCLUDED_PREFIXES) {
      if (pathname === prefix || pathname.startsWith(prefix)) {
        if (prefix.endsWith("/") || pathname === prefix || pathname.startsWith(`${prefix}/`)) {
          return true;
        }
      }
    }
    return false;
  }

  function parseEligibleLink(anchor, { allowToday = true } = {}) {
    if (!(anchor instanceof HTMLAnchorElement)) return null;
    if (!anchor.hasAttribute("href")) return null;
    if (anchor.hasAttribute("download")) return null;
    if (anchor.target && anchor.target !== "_self") return null;
    if (anchor.closest(".attachment-list")) return null;

    let url;
    try {
      url = new URL(anchor.href, window.location.origin);
    } catch {
      return null;
    }
    if (url.origin !== window.location.origin) return null;
    if (url.protocol !== "http:" && url.protocol !== "https:") return null;
    if (!allowToday && url.pathname === "/_/today") return null;
    if (isExcludedPath(url.pathname)) return null;
    return url;
  }

  function cacheGet(key) {
    const entry = cache.get(key);
    if (!entry) return null;
    cache.delete(key);
    cache.set(key, entry);
    return entry;
  }

  function cacheSet(key, entry) {
    cache.delete(key);
    cache.set(key, entry);
    while (cache.size > MAX_CACHE) {
      const oldest = cache.keys().next().value;
      cache.delete(oldest);
    }
  }

  async function fetchPage(url, { force = false } = {}) {
    const key = cacheKey(url);
    if (!force) {
      const hit = cacheGet(key);
      if (hit) return hit;
      const pending = inflight.get(key);
      if (pending) return pending;
    }

    const req = (async () => {
      try {
        const res = await fetch(url.href, {
          credentials: "same-origin",
          headers: { "X-Requested-With": "myco-nav" },
        });
        if (!res.ok) return null;

        const ct = (res.headers.get("content-type") || "").toLowerCase();
        if (!ct.includes("text/html")) return null;

        const finalUrl = new URL(res.url, window.location.origin);
        if (finalUrl.origin !== window.location.origin || isExcludedPath(finalUrl.pathname)) {
          return null;
        }

        const html = await res.text();
        const entry = {
          html,
          finalUrl: finalUrl.pathname + finalUrl.search,
          fetchedAt: Date.now(),
        };
        cacheSet(key, entry);
        const finalKey = finalUrl.pathname + finalUrl.search;
        if (finalKey !== key) {
          cacheSet(finalKey, entry);
        }
        return entry;
      } catch {
        return null;
      } finally {
        inflight.delete(key);
      }
    })();

    inflight.set(key, req);
    return req;
  }

  function syncSidebar(doc) {
    const curSidebar = document.querySelector(".sidebar");
    const newSidebar = doc.querySelector(".sidebar");
    if (!curSidebar || !newSidebar) return;

    const curForm = curSidebar.querySelector(".new-page-form");
    const newForm = newSidebar.querySelector(".new-page-form");
    if (curForm && newForm) {
      const curParent = curForm.querySelector('input[name="parent"]');
      const newParent = newForm.querySelector('input[name="parent"]');
      if (newParent) {
        if (curParent) {
          curParent.value = newParent.value;
        } else {
          curForm.insertBefore(newParent.cloneNode(true), curForm.firstChild);
        }
      } else if (curParent) {
        curParent.remove();
      }

      const curInput = document.getElementById("new-page-input");
      const newInput = newForm.querySelector("#new-page-input");
      if (curInput && newInput) {
        curInput.placeholder = newInput.placeholder;
        const label = newInput.getAttribute("aria-label");
        if (label !== null) curInput.setAttribute("aria-label", label);
      }
    }

    const curTree = curSidebar.querySelector(".tree-nav");
    const newTree = newSidebar.querySelector(".tree-nav");
    if (curTree && newTree) {
      curTree.innerHTML = newTree.innerHTML;
    }
  }

  function applyEntry(entry, { hash = "", scrollY = null, isRefresh = false } = {}) {
    const doc = parser.parseFromString(entry.html, "text/html");
    const newMain = doc.querySelector("main.main");
    const curMain = getMain();
    if (!newMain || !curMain || !doc.querySelector(".site-header")) {
      return false;
    }

    if (isRefresh) {
      if (curMain.innerHTML === newMain.innerHTML) return true;
      if (curMain.querySelector("details[open]")) return true;
      if (document.activeElement && curMain.contains(document.activeElement)) return true;
    }

    document.title = doc.title;

    const nextEdit = doc.body?.dataset?.editUrl;
    if (nextEdit) {
      document.body.dataset.editUrl = nextEdit;
    } else {
      delete document.body.dataset.editUrl;
    }

    curMain.replaceWith(newMain);

    if (!isRefresh) {
      const searchInput = document.getElementById("search-input");
      const nextSearch = doc.getElementById("search-input");
      if (searchInput && nextSearch && document.activeElement !== searchInput) {
        searchInput.value = nextSearch.value;
      }
    }

    syncSidebar(doc);

    const curRenderTime = document.querySelector(".site-render-time");
    const newRenderTime = doc.querySelector(".site-render-time");
    if (curRenderTime && newRenderTime) {
      curRenderTime.textContent = newRenderTime.textContent;
    }

    if (!isRefresh) {
      if (scrollY !== null) {
        window.scrollTo(0, scrollY);
      } else if (hash) {
        let target = null;
        try {
          target = document.getElementById(decodeURIComponent(hash.slice(1)));
        } catch {}
        if (target) {
          target.scrollIntoView();
        } else {
          window.scrollTo(0, 0);
        }
      } else {
        window.scrollTo(0, 0);
      }
    }

    document.dispatchEvent(new CustomEvent("myco:navigate", { detail: { main: newMain } }));
    return true;
  }

  function shouldSaveData() {
    const conn = navigator.connection;
    if (!conn) return false;
    if (conn.saveData) return true;
    return conn.effectiveType === "2g" || conn.effectiveType === "slow-2g";
  }

  function isInViewport(el) {
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && r.bottom > 0 && r.top < window.innerHeight;
  }

  function scheduleIdlePrefetch() {
    if (idleTimer !== null) clearTimeout(idleTimer);
    if (shouldSaveData()) return;

    const seq = navSeq;
    idleTimer = setTimeout(async () => {
      idleTimer = null;
      if (seq !== navSeq) return;

      const targets = [];
      const seen = new Set([cacheKey(window.location)]);

      const addUrl = (url) => {
        if (!url) return false;
        const key = cacheKey(url);
        if (seen.has(key) || cache.has(key) || inflight.has(key)) return false;
        seen.add(key);
        targets.push(url);
        return true;
      };

      for (const a of document.querySelectorAll(".site-header a[href]")) {
        addUrl(parseEligibleLink(a, { allowToday: false }));
      }

      let articleCount = 0;
      const main = getMain();
      if (main) {
        for (const a of main.querySelectorAll(".prose a[href]")) {
          if (articleCount >= MAX_ARTICLE_PREFETCH) break;
          if (!isInViewport(a)) continue;
          const url = parseEligibleLink(a, { allowToday: false });
          if (url && addUrl(url)) articleCount += 1;
        }
      }

      for (const url of targets) {
        if (seq !== navSeq) return;
        await fetchPage(url);
      }
    }, IDLE_DELAY_MS);
  }

  async function navigate(url, { push = true, scrollY = null } = {}) {
    const seq = ++navSeq;
    if (idleTimer !== null) {
      clearTimeout(idleTimer);
      idleTimer = null;
    }

    const key = cacheKey(url);
    const cached = cacheGet(key);

    if (cached) {
      if (push) {
        history.replaceState({ ...(history.state || {}), scrollY: window.scrollY }, "");
        history.pushState({ scrollY: 0 }, "", cached.finalUrl + url.hash);
      }
      if (!applyEntry(cached, { hash: url.hash, scrollY })) {
        window.location.href = url.href;
        return;
      }
      scheduleIdlePrefetch();

      if (Date.now() - cached.fetchedAt > FRESH_MS) {
        const fresh = await fetchPage(url, { force: true });
        if (fresh && seq === navSeq) {
          applyEntry(fresh, { isRefresh: true });
        }
      }
      return;
    }

    const entry = await fetchPage(url);
    if (seq !== navSeq) return;
    if (!entry) {
      window.location.href = url.href;
      return;
    }

    if (push) {
      history.replaceState({ ...(history.state || {}), scrollY: window.scrollY }, "");
      history.pushState({ scrollY: 0 }, "", entry.finalUrl + url.hash);
    }
    if (!applyEntry(entry, { hash: url.hash, scrollY })) {
      window.location.href = url.href;
      return;
    }
    scheduleIdlePrefetch();
  }

  // Seed cache with current document so immediate Back navigation is 0ms.
  const initialKey = cacheKey(window.location);
  cacheSet(initialKey, {
    html: document.documentElement.outerHTML,
    finalUrl: initialKey,
    fetchedAt: Date.now(),
  });

  // 1. Intent prefetch on pointerdown (touch + mouse), hover (desktop), and keyboard focus.
  document.addEventListener(
    "pointerdown",
    (e) => {
      if (e.button !== 0 || !e.isPrimary) return;
      const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
      const url = parseEligibleLink(a);
      if (url && cacheKey(url) !== cacheKey(window.location)) {
        fetchPage(url);
      }
    },
    { passive: true },
  );

  if (window.matchMedia("(hover: hover) and (pointer: fine)").matches) {
    document.addEventListener("mouseover", (e) => {
      const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
      const url = parseEligibleLink(a);
      if (!url || cacheKey(url) === cacheKey(window.location)) return;
      if (hoverTimer !== null) clearTimeout(hoverTimer);
      hoverTimer = setTimeout(() => {
        hoverTimer = null;
        fetchPage(url);
      }, HOVER_DELAY_MS);
    });

    document.addEventListener("mouseout", (e) => {
      if (hoverTimer !== null && e.target instanceof Element && e.target.closest("a[href]")) {
        clearTimeout(hoverTimer);
        hoverTimer = null;
      }
    });
  }

  document.addEventListener("focusin", (e) => {
    const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
    const url = parseEligibleLink(a);
    if (url && cacheKey(url) !== cacheKey(window.location)) {
      fetchPage(url);
    }
  });

  // Intercept eligible link clicks for instant in-place swap.
  document.addEventListener("click", (e) => {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) {
      return;
    }
    const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
    const url = parseEligibleLink(a);
    if (!url) return;

    if (cacheKey(url) === cacheKey(window.location)) {
      if (url.hash) return;
      e.preventDefault();
      window.scrollTo(0, 0);
      const seq = ++navSeq;
      fetchPage(url, { force: true }).then((fresh) => {
        if (fresh && seq === navSeq) {
          applyEntry(fresh, { scrollY: 0 });
        }
      });
      return;
    }

    e.preventDefault();
    navigate(url, { push: true });
  });

  window.addEventListener("popstate", (e) => {
    const url = new URL(window.location.href);
    if (isExcludedPath(url.pathname)) {
      window.location.reload();
      return;
    }
    const scrollY = typeof e.state?.scrollY === "number" ? e.state.scrollY : 0;
    navigate(url, { push: false, scrollY });
  });

  // Invalidate cached page on in-place mutations (todo toggles) or form submits.
  document.addEventListener("myco:mutate", (e) => {
    const raw = e.detail?.url || window.location.href;
    try {
      const u = new URL(raw, window.location.origin);
      cache.delete(cacheKey(u));
    } catch {
      cache.clear();
    }
  });

  document.addEventListener("submit", (e) => {
    const form = e.target;
    if (form instanceof HTMLFormElement && !form.classList.contains("todo-toggle-form")) {
      cache.clear();
    }
  });

  scheduleIdlePrefetch();
})();
