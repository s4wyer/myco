(() => {
  document.addEventListener("click", async (e) => {
    const btn = e.target instanceof Element ? e.target.closest(".copy-share-btn") : null;
    if (!btn) return;
    const sharePath = btn.getAttribute("data-share-path");
    if (!sharePath) return;
    const fullUrl = new URL(sharePath, window.location.origin).href;
    const prev = btn.textContent;
    try {
      await navigator.clipboard.writeText(fullUrl);
      btn.textContent = "Copied";
      setTimeout(() => {
        btn.textContent = prev;
      }, 1500);
    } catch {
      window.prompt("Share link:", fullUrl);
    }
  });
})();
