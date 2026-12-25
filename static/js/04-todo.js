(() => {
  document.addEventListener("submit", async (e) => {
    const form = e.target;
    if (!(form instanceof HTMLFormElement) || !form.classList.contains("todo-toggle-form")) {
      return;
    }
    e.preventDefault();
    const btn = form.querySelector(".todo-checkbox");
    const li = form.closest("li");
    if (!btn || !li) return;
    btn.disabled = true;
    try {
      const body = new URLSearchParams(new FormData(form));
      const res = await fetch(form.action, {
        method: "POST",
        headers: {
          "Content-Type": "application/x-www-form-urlencoded",
          "X-Requested-With": "fetch",
        },
        body,
      });
      if (res.ok) {
        const nowDone = btn.getAttribute("aria-checked") !== "true";
        btn.setAttribute("aria-checked", nowDone ? "true" : "false");
        li.classList.toggle("item_todo-done", nowDone);
        document.dispatchEvent(
          new CustomEvent("myco:mutate", { detail: { url: window.location.href } }),
        );
      } else {
        form.submit();
      }
    } catch {
      form.submit();
    } finally {
      btn.disabled = false;
    }
  });
})();
