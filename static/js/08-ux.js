(() => {
  const sidebar = document.querySelector(".sidebar");
  if (sidebar) {
    const SCROLL_KEY = "myco:sidebar:scroll";
    const FOLDERS_KEY = "myco:sidebar:folders";

    let savedFolders = {};
    try {
      const raw = window.sessionStorage.getItem(FOLDERS_KEY);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === "object") savedFolders = parsed;
      }
    } catch {}

    const folderMap = new Map();
    function syncSidebarFolders() {
      folderMap.clear();
      for (const details of sidebar.querySelectorAll("details.tree-folder")) {
        const link = details.querySelector(":scope > summary > a[href]");
        if (!link) continue;
        const key = link.getAttribute("href");
        if (!key) continue;
        folderMap.set(details, key);
        // Keep server-opened ancestor folders of the active page open; otherwise restore user toggle.
        if (!details.open && savedFolders[key] === true) {
          details.open = true;
        } else if (details.open && savedFolders[key] === false && !details.querySelector(".tree-link.current")) {
          details.open = false;
        }
      }
    }
    syncSidebarFolders();

    document.addEventListener("myco:navigate", syncSidebarFolders);

    sidebar.addEventListener(
      "toggle",
      (e) => {
        const details = e.target;
        if (!(details instanceof HTMLDetailsElement)) return;
        const key = folderMap.get(details);
        if (!key) return;
        savedFolders[key] = details.open;
        try {
          window.sessionStorage.setItem(FOLDERS_KEY, JSON.stringify(savedFolders));
        } catch {}
      },
      true,
    );

    try {
      const savedScroll = Number(window.sessionStorage.getItem(SCROLL_KEY));
      if (Number.isFinite(savedScroll) && savedScroll > 0) {
        sidebar.scrollTop = savedScroll;
      }
    } catch {}

    const currentLink = sidebar.querySelector(".tree-link.current");
    if (currentLink) {
      const sbRect = sidebar.getBoundingClientRect();
      const linkRect = currentLink.getBoundingClientRect();
      if (sbRect.height > 0 && (linkRect.top < sbRect.top || linkRect.bottom > sbRect.bottom)) {
        currentLink.scrollIntoView({ block: "nearest" });
      }
    }

    const saveScroll = () => {
      try {
        window.sessionStorage.setItem(SCROLL_KEY, String(sidebar.scrollTop));
      } catch {}
    };
    let scrollTimer = null;
    sidebar.addEventListener(
      "scroll",
      () => {
        if (scrollTimer !== null) clearTimeout(scrollTimer);
        scrollTimer = setTimeout(saveScroll, 100);
      },
      { passive: true },
    );
    window.addEventListener("pagehide", saveScroll);
  }

  function initCodeblocks(root) {
    for (const pre of root.querySelectorAll(".prose pre.codeblock")) {
      for (const old of pre.querySelectorAll(".codeblock-copy")) old.remove();
      const code = pre.querySelector("code");
      if (!code) continue;
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "codeblock-copy";
      btn.setAttribute("aria-label", "Copy code");
      btn.textContent = "copy";

      let resetTimer = null;
      btn.addEventListener("click", async () => {
        const text = code.textContent || "";
        try {
          await navigator.clipboard.writeText(text);
          btn.textContent = "copied";
          btn.classList.add("is-copied");
          if (resetTimer !== null) clearTimeout(resetTimer);
          resetTimer = setTimeout(() => {
            btn.textContent = "copy";
            btn.classList.remove("is-copied");
            resetTimer = null;
          }, 1500);
        } catch {}
      });

      pre.appendChild(btn);
    }
  }

  initCodeblocks(document);
  document.addEventListener("myco:navigate", (e) => {
    initCodeblocks(e.detail?.main || document);
  });
})();
