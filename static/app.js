// Progressive enhancement: status buttons update their own row in place.
// Without this script the same forms post normally and the page reloads.
document.addEventListener("submit", async (event) => {
  const form = event.target;
  const selector = form.dataset && form.dataset.swap;
  if (!selector) return;
  const target = document.querySelector(selector);
  if (!target) return;
  event.preventDefault();
  // One change per row at a time: a second click would be a second write.
  if (target.classList.contains("busy")) return;

  const body = new URLSearchParams(new FormData(form, event.submitter));
  const buttons = target.querySelectorAll("button");
  target.classList.add("busy");
  buttons.forEach((b) => (b.disabled = true));
  try {
    // Not form.action: the buttons are named "action", which shadows it.
    const response = await fetch(form.getAttribute("action"), {
      method: "POST",
      body,
      headers: { "X-Requested-With": "fetch" },
    });
    const text = await response.text();
    const type = response.headers.get("content-type") || "";
    // Only a successful reply is a row; errors come back as plain text.
    if (response.ok && type.startsWith("text/html")) {
      target.outerHTML = text;
      document.querySelector(selector)?.querySelector("button[aria-pressed='true']")?.focus();
      return;
    }
    showError(target, type.startsWith("text/plain") && text ? text : `Couldn't save that (HTTP ${response.status}).`);
  } catch (err) {
    showError(target, `Couldn't save that (${err.message}). Check your connection and try again.`);
  }
  target.classList.remove("busy");
  buttons.forEach((b) => (b.disabled = false));
});

function showError(row, message) {
  let note = row.querySelector(".row-error");
  if (!note) {
    note = document.createElement("p");
    note.className = "row-error";
    note.setAttribute("role", "alert");
    row.querySelector(".info")?.appendChild(note);
  }
  note.textContent = message;
}
