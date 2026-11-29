// Progressive enhancement: status buttons update their own row in place.
// Without this script the same forms post normally and the page reloads.
document.addEventListener("submit", async (event) => {
  const form = event.target;
  const selector = form.dataset && form.dataset.swap;
  if (!selector) return;
  const target = document.querySelector(selector);
  if (!target) return;
  event.preventDefault();

  const body = new URLSearchParams(new FormData(form, event.submitter));
  target.classList.add("busy");
  try {
    // Not form.action: the buttons are named "action", which shadows it.
    const response = await fetch(form.getAttribute("action"), {
      method: "POST",
      body,
      headers: { "X-Requested-With": "fetch" },
    });
    const html = await response.text();
    if (response.headers.get("content-type")?.startsWith("text/html")) {
      target.outerHTML = html;
      document.querySelector(selector)?.querySelector("button[aria-pressed='true']")?.focus();
      return;
    }
    throw new Error(`HTTP ${response.status}`);
  } catch (err) {
    target.classList.remove("busy");
    let note = target.querySelector(".row-error");
    if (!note) {
      note = document.createElement("p");
      note.className = "row-error";
      note.setAttribute("role", "alert");
      target.querySelector(".info")?.appendChild(note);
    }
    note.textContent = `Couldn't save that (${err.message}). Check your connection and try again.`;
  }
});
