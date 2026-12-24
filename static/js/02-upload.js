(() => {
  const editor = document.getElementById("editor");
  const attachInput = document.getElementById("attach-file");
  const uploadStatus = document.getElementById("upload-status");

  if (!editor) return;

  function setStatus(msg) {
    if (uploadStatus) uploadStatus.textContent = msg;
  }

  function insertAtCursor(textarea, text) {
    const start = textarea.selectionStart ?? textarea.value.length;
    const end = textarea.selectionEnd ?? textarea.value.length;
    textarea.focus();
    textarea.setSelectionRange(start, end);
    let inserted = false;
    try {
      inserted = document.execCommand("insertText", false, text);
    } catch {}
    if (!inserted) {
      const before = textarea.value.slice(0, start);
      const after = textarea.value.slice(end);
      textarea.value = before + text + after;
      const pos = start + text.length;
      textarea.setSelectionRange(pos, pos);
    }
    textarea.dispatchEvent(new CustomEvent("myco:draft-flush"));
  }

  async function uploadFile(file, uploadUrl, explicitFilename) {
    if (!uploadUrl) return null;
    setStatus(explicitFilename ? `Uploading ${explicitFilename}…` : "Uploading…");
    try {
      const headers = {
        "Content-Type": file.type || "application/octet-stream",
      };
      if (explicitFilename) {
        headers["X-Filename"] = encodeURIComponent(explicitFilename);
      }
      const res = await fetch(uploadUrl, {
        method: "POST",
        headers,
        body: file,
      });
      if (!res.ok) {
        const errText = await res.text();
        setStatus(`Upload failed: ${errText || res.status}`);
        return null;
      }
      const savedName = (await res.text()).trim();
      const kind = res.headers.get("X-Attachment-Kind");
      const start = editor.selectionStart ?? editor.value.length;
      const atLineStart = start === 0 || editor.value[start - 1] === "\n";
      let snippet;
      if (kind === "image" || kind === "media") {
        snippet = `${atLineStart ? "" : "\n"}img {\n  ${savedName}\n}\n`;
      } else {
        snippet = atLineStart ? `=> ${savedName}\n` : `[[${savedName}]]`;
      }
      insertAtCursor(editor, snippet);
      setStatus(`Attached ${savedName}`);
      return savedName;
    } catch (err) {
      setStatus(`Upload error: ${err.message}`);
      return null;
    }
  }

  async function uploadFilesSequentially(files, uploadUrl) {
    const list = Array.from(files || []);
    if (list.length === 0 || !uploadUrl) return;
    let uploaded = 0;
    let lastName = null;
    for (const file of list) {
      const saved = await uploadFile(file, uploadUrl, file.name || null);
      if (saved) {
        uploaded += 1;
        lastName = saved;
      }
    }
    if (uploaded > 1) {
      setStatus(`Attached ${uploaded} files`);
    } else if (uploaded === 1 && lastName) {
      setStatus(`Attached ${lastName}`);
    }
  }

  editor.addEventListener("paste", (e) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    for (const item of items) {
      if (item.kind === "file" && item.type.startsWith("image/")) {
        const file = item.getAsFile();
        if (file) {
          e.preventDefault();
          uploadFile(file, editor.dataset.uploadUrl, null);
          return;
        }
      }
    }
  });

  let dragDepth = 0;
  editor.addEventListener("dragenter", (e) => {
    if (!e.dataTransfer?.types?.includes("Files")) return;
    e.preventDefault();
    dragDepth += 1;
    editor.classList.add("is-dragover");
  });

  editor.addEventListener("dragover", (e) => {
    if (!e.dataTransfer?.types?.includes("Files")) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
  });

  editor.addEventListener("dragleave", () => {
    if (dragDepth > 0) dragDepth -= 1;
    if (dragDepth === 0) editor.classList.remove("is-dragover");
  });

  editor.addEventListener("drop", (e) => {
    dragDepth = 0;
    editor.classList.remove("is-dragover");
    const files = e.dataTransfer?.files;
    if (!files || files.length === 0) return;
    e.preventDefault();
    uploadFilesSequentially(files, editor.dataset.uploadUrl);
  });

  if (attachInput) {
    attachInput.addEventListener("change", () => {
      const files = attachInput.files;
      if (!files || files.length === 0) return;
      uploadFilesSequentially(files, attachInput.dataset.uploadUrl);
      attachInput.value = "";
    });
  }
})();
