(() => {
  // Progressive fallback for server-rendered interwiki favicons:
  // icon.horse -> DuckDuckGo ip3 -> default local globe icon (CSS ::before).
  function handleFaviconError(img) {
    if (!(img instanceof HTMLImageElement) || !img.classList.contains("interwiki-favicon")) {
      return;
    }
    const fallback = img.dataset.fallbackSrc;
    if (fallback) {
      delete img.dataset.fallbackSrc;
      img.referrerPolicy = "no-referrer";
      img.src = fallback;
      return;
    }
    const link = img.closest("a.iw-has-favicon");
    img.remove();
    if (link) {
      link.classList.remove("iw-has-favicon");
    }
  }

  document.addEventListener(
    "error",
    (e) => {
      handleFaviconError(e.target);
    },
    true,
  );

  // Catch any favicons that already failed before this deferred script ran.
  for (const img of document.querySelectorAll("img.interwiki-favicon")) {
    if (img.complete && img.naturalWidth === 0) {
      handleFaviconError(img);
    }
  }
})();
