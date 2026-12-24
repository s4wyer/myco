(() => {
  const editor = document.getElementById("editor");
  const editForm = document.getElementById("edit-form");
  const uploadStatus = document.getElementById("upload-status");
  const revertBtn = document.getElementById("revert-btn");
  const searchInput = document.getElementById("search-input");
  const newPageInput = document.getElementById("new-page-input");

  // Defer clearing a submitted draft until the saved view loads so a failed POST or 409 conflict keeps the draft.
  const pageEditUrl = document.body?.dataset?.editUrl;
  if (!editor && pageEditUrl) {
    try {
      const key = `myco:draft:${new URL(pageEditUrl, window.location.origin).pathname}`;
      const raw = window.localStorage.getItem(key);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (parsed && parsed.submitted) {
          window.localStorage.removeItem(key);
        }
      }
    } catch {}
  }

  if (!editor && !editForm) return;

  function setStatus(msg) {
    if (uploadStatus) uploadStatus.textContent = msg;
  }

  let canonicalContent = null;
  let draftKey = null;
  let draftSaveTimer = null;
  let pendingRevertUndo = null;
  let submitting = false;

  function clearStoredDraft() {
    if (!draftKey) return;
    try {
      window.localStorage.removeItem(draftKey);
    } catch {}
  }

  function persistDraftNow(submitted = false) {
    if (!editor || !draftKey || canonicalContent === null) return;
    if (editor.value === canonicalContent) {
      clearStoredDraft();
      return;
    }
    try {
      window.localStorage.setItem(
        draftKey,
        JSON.stringify({
          content: editor.value,
          baseVersion: editor.dataset.expectedVersion || "",
          submitted,
        }),
      );
    } catch {}
  }

  function scheduleDraftSave() {
    if (draftSaveTimer !== null) clearTimeout(draftSaveTimer);
    draftSaveTimer = setTimeout(() => {
      draftSaveTimer = null;
      persistDraftNow();
    }, 200);
  }

  function updateRevertButton() {
    if (!revertBtn || !editor || canonicalContent === null) return;
    revertBtn.hidden = false;
    revertBtn.disabled = editor.value === canonicalContent;
  }

  function replaceRangeUndoSafe(start, end, text, newSelStart, newSelEnd) {
    if (!editor) return;
    editor.focus();
    editor.setSelectionRange(start, end);
    let ok = false;
    try {
      ok = document.execCommand("insertText", false, text);
    } catch {}
    if (!ok) {
      editor.value =
        editor.value.slice(0, start) + text + editor.value.slice(end);
    }
    const s = Math.min(newSelStart ?? start + text.length, editor.value.length);
    const e = Math.min(newSelEnd ?? s, editor.value.length);
    editor.setSelectionRange(s, e);
    pendingRevertUndo = null;
    updateRevertButton();
    scheduleDraftSave();
  }

  function replaceEditorText(newText, selStart, selEnd) {
    if (!editor) return;
    editor.focus();
    try {
      editor.setSelectionRange(0, editor.value.length);
      document.execCommand("insertText", false, newText);
    } catch {}
    if (editor.value !== newText) {
      editor.value = newText;
    }
    const start = Math.min(selStart ?? newText.length, newText.length);
    const end = Math.min(selEnd ?? start, newText.length);
    editor.setSelectionRange(start, end);
  }

  function isInsideCodeFence(text, pos) {
    let inFence = false;
    let i = 0;
    while (i < pos) {
      const nl = text.indexOf("\n", i);
      const lineEnd = nl === -1 || nl > pos ? pos : nl;
      if (text.slice(i, lineEnd).startsWith("```")) {
        inFence = !inFence;
      }
      if (nl === -1 || nl >= pos) break;
      i = nl + 1;
    }
    return inFence;
  }

  function wrapOrToggleDelimiters(open, close) {
    if (!editor) return;
    const start = editor.selectionStart ?? 0;
    const end = editor.selectionEnd ?? start;
    const val = editor.value;
    const selected = val.slice(start, end);
    if (
      start >= open.length &&
      val.slice(start - open.length, start) === open &&
      val.slice(end, end + close.length) === close
    ) {
      replaceRangeUndoSafe(
        start - open.length,
        end + close.length,
        selected,
        start - open.length,
        end - open.length,
      );
      return;
    }
    replaceRangeUndoSafe(
      start,
      end,
      open + selected + close,
      start + open.length,
      end + open.length,
    );
  }

  function undoRevert() {
    if (!editor || !pendingRevertUndo || editor.value !== canonicalContent) {
      return false;
    }
    const snap = pendingRevertUndo;
    pendingRevertUndo = null;
    replaceEditorText(snap.value, snap.start, snap.end);
    persistDraftNow();
    updateRevertButton();
    setStatus("Revert undone");
    return true;
  }

  if (editor) {
    canonicalContent = editor.value;
    draftKey = `myco:draft:${window.location.pathname}`;

    if (editor.dataset.skipDraftRestore !== "1") {
      try {
        const raw = window.localStorage.getItem(draftKey);
        if (raw) {
          const parsed = JSON.parse(raw);
          if (parsed && typeof parsed.content === "string") {
            if (parsed.content !== canonicalContent) {
              editor.value = parsed.content;
              const serverVer = editor.dataset.expectedVersion || "";
              const changedOnDisk =
                parsed.baseVersion && serverVer && parsed.baseVersion !== serverVer;
              setStatus(
                changedOnDisk
                  ? "Draft restored (newer file on disk)"
                  : "Draft restored",
              );
            } else {
              clearStoredDraft();
            }
          }
        }
      } catch {}
    }

    updateRevertButton();

    const cursorKey = `myco:cursor:${window.location.pathname}`;
    if (editor.dataset.skipDraftRestore !== "1") {
      try {
        const rawCur = window.sessionStorage.getItem(cursorKey);
        if (rawCur) {
          const cur = JSON.parse(rawCur);
          if (cur && typeof cur.start === "number" && typeof cur.end === "number") {
            const maxLen = editor.value.length;
            const s = Math.max(0, Math.min(cur.start, maxLen));
            const e = Math.max(s, Math.min(cur.end, maxLen));
            editor.setSelectionRange(s, e);
            if (typeof cur.scrollTop === "number" && cur.scrollTop >= 0) {
              requestAnimationFrame(() => {
                editor.scrollTop = cur.scrollTop;
              });
            }
          }
        }
      } catch {}
    }

    const saveCursorState = () => {
      try {
        window.sessionStorage.setItem(
          cursorKey,
          JSON.stringify({
            start: editor.selectionStart ?? 0,
            end: editor.selectionEnd ?? 0,
            scrollTop: editor.scrollTop,
          }),
        );
      } catch {}
    };

    const WRAP_PAIRS = {
      "*": ["**", "**"],
      "/": ["//", "//"],
      "`": ["`", "`"],
      "[": ["[[", "]]"],
      "~": ["~~", "~~"],
      "+": ["++", "++"],
      "_": ["__", "__"],
    };

    editor.addEventListener("keydown", (e) => {
      if (e.isComposing) return;

      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey) {
        const k = e.key.toLowerCase();
        if (k === "b") {
          e.preventDefault();
          wrapOrToggleDelimiters("**", "**");
          return;
        }
        if (k === "i") {
          e.preventDefault();
          wrapOrToggleDelimiters("//", "//");
          return;
        }
      }

      if (e.ctrlKey || e.metaKey || e.altKey) return;

      const start = editor.selectionStart ?? 0;
      const end = editor.selectionEnd ?? start;

      if (start !== end && Object.prototype.hasOwnProperty.call(WRAP_PAIRS, e.key)) {
        const [open, close] = WRAP_PAIRS[e.key];
        e.preventDefault();
        wrapOrToggleDelimiters(open, close);
        return;
      }

      if (e.key === "Enter" && !e.shiftKey && start === end) {
        const val = editor.value;
        const lineStart = val.lastIndexOf("\n", start - 1) + 1;
        if (isInsideCodeFence(val, lineStart)) return;

        const nextNl = val.indexOf("\n", start);
        const lineEnd = nextNl === -1 ? val.length : nextNl;
        const beforeCursor = val.slice(lineStart, start);
        const afterCursor = val.slice(start, lineEnd);

        const m =
          beforeCursor.match(/^((?:>\s*)*)(\*+(?:[.xv])? )(.*)$/) ||
          beforeCursor.match(/^((?:>\s*)+)()(.*)$/);
        if (!m) return;

        const [, quotePrefix, bulletPrefix, restBefore] = m;
        e.preventDefault();

        if (restBefore.trim() === "" && afterCursor.trim() === "") {
          replaceRangeUndoSafe(lineStart, lineEnd, "", lineStart, lineStart);
          return;
        }

        // New todos after `*v ` start unchecked as `*x `.
        const nextBullet = bulletPrefix.replace(/v $/, "x ");
        const nextQuote =
          !bulletPrefix && quotePrefix && !/\s$/.test(quotePrefix)
            ? `${quotePrefix} `
            : quotePrefix;
        const prefix = `${nextQuote}${nextBullet}`;
        replaceRangeUndoSafe(start, start, `\n${prefix}`);
      }
    });

    editor.addEventListener("input", () => {
      pendingRevertUndo = null;
      updateRevertButton();
      scheduleDraftSave();
    });

    editor.addEventListener("myco:draft-flush", () => {
      pendingRevertUndo = null;
      updateRevertButton();
      if (draftSaveTimer !== null) {
        clearTimeout(draftSaveTimer);
        draftSaveTimer = null;
      }
      persistDraftNow();
    });

    window.addEventListener("beforeunload", () => {
      if (draftSaveTimer !== null) {
        clearTimeout(draftSaveTimer);
        draftSaveTimer = null;
      }
      persistDraftNow(submitting);
      saveCursorState();
    });

    window.addEventListener("pagehide", () => {
      persistDraftNow(submitting);
      saveCursorState();
    });

    if (editForm) {
      editForm.addEventListener("submit", () => {
        submitting = true;
        if (draftSaveTimer !== null) {
          clearTimeout(draftSaveTimer);
          draftSaveTimer = null;
        }
        persistDraftNow(true);
        saveCursorState();
      });
    }

    function performRevert() {
      if (editor.value === canonicalContent) return;
      pendingRevertUndo = {
        value: editor.value,
        start: editor.selectionStart ?? editor.value.length,
        end: editor.selectionEnd ?? editor.value.length,
      };
      replaceEditorText(canonicalContent, 0, 0);
      clearStoredDraft();
      updateRevertButton();
      setStatus("Reverted to saved file (Ctrl+Z to undo)");
    }

    if (revertBtn) {
      revertBtn.addEventListener("click", () => {
        if (editor.value === canonicalContent) return;
        if (window.confirm("Revert unsaved changes?")) {
          performRevert();
        }
      });
    }
  }

  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
      if (editForm) {
        e.preventDefault();
        editForm.requestSubmit ? editForm.requestSubmit() : editForm.submit();
      }
      return;
    }

    if (
      (e.ctrlKey || e.metaKey) &&
      !e.shiftKey &&
      !e.altKey &&
      e.key.toLowerCase() === "z" &&
      editor &&
      pendingRevertUndo &&
      document.activeElement !== searchInput &&
      document.activeElement !== newPageInput
    ) {
      if (undoRevert()) {
        e.preventDefault();
      }
    }
  });
})();
