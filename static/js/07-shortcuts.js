(() => {
  const searchInput = document.getElementById("search-input");
  const newPageInput = document.getElementById("new-page-input");
  const shortcutsDialog = document.getElementById("shortcuts-dialog");
  const shortcutsClose = document.getElementById("shortcuts-close");

  if (shortcutsDialog) {
    if (shortcutsClose) {
      shortcutsClose.addEventListener("click", () => shortcutsDialog.close());
    }
    shortcutsDialog.addEventListener("click", (e) => {
      if (e.target === shortcutsDialog) shortcutsDialog.close();
    });
  }

  function isTypingTarget(el) {
    if (!el) return false;
    const tag = el.tagName;
    return (
      tag === "INPUT" ||
      tag === "TEXTAREA" ||
      tag === "SELECT" ||
      el.isContentEditable
    );
  }

  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      const active = document.activeElement;
      if (active === searchInput || active === newPageInput) {
        active.blur();
      }
      return;
    }

    if (e.ctrlKey || e.metaKey || e.altKey || isTypingTarget(document.activeElement)) {
      return;
    }

    if (e.key === "?" || (e.shiftKey && (e.key === "/" || e.code === "Slash"))) {
      if (shortcutsDialog) {
        e.preventDefault();
        if (shortcutsDialog.open) {
          shortcutsDialog.close();
        } else if (typeof shortcutsDialog.showModal === "function") {
          shortcutsDialog.showModal();
        } else {
          shortcutsDialog.setAttribute("open", "");
        }
      }
    } else if (!e.shiftKey && e.key === "e") {
      const editUrl = document.body.dataset.editUrl;
      if (editUrl) {
        e.preventDefault();
        window.location.href = editUrl;
      }
    } else if (!e.shiftKey && e.key === "/") {
      if (searchInput) {
        e.preventDefault();
        searchInput.focus();
        searchInput.select();
      }
    } else if (!e.shiftKey && e.key === "n") {
      if (newPageInput) {
        e.preventDefault();
        newPageInput.focus();
        newPageInput.select();
      }
    } else if (!e.shiftKey && e.key === "t") {
      e.preventDefault();
      window.location.href = "/_/today";
    }
  });
})();
