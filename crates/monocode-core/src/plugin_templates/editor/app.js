// {{name}}: the editor page. SOCode owns the file; the page gets
// `window.socode` and sends whole documents through a session, which keeps
// the version, debounces edits and saves on ⌘S.
(async () => {
  const text = document.getElementById("text");
  const status = document.getElementById("status");
  const session = await window.socode.document.session({
    decode: (content) => (content.kind === "text" ? content.text : ""),
    encode: (value) => ({ kind: "text", text: value }),
  });
  const show = (value) => {
    text.value = value;
    status.textContent = `${value.length} characters`;
  };
  show(session.value);
  text.readOnly = session.readOnly;
  // The file changed elsewhere (an agent, another editor).
  session.onReplace(show);
  text.addEventListener("input", () => {
    session.change(text.value);
    status.textContent = `${text.value.length} characters`;
  });
})();
