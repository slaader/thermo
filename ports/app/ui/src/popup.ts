// Generic popups for the main window: a context menu, a modal question and an information panel.
// They show what they are given (texts come from Rust, already in the app's language).

import type { Dialog, MenuItem } from "./bridge";
import { el } from "./widgets";

let current: HTMLElement | undefined;

export function closePopup(): void {
  current?.remove();
  current = undefined;
}
addEventListener("blur", () => { if (current?.classList.contains("ctxmenu")) closePopup(); });
addEventListener("resize", () => { if (current?.classList.contains("ctxmenu")) closePopup(); });
addEventListener("mousedown", (e) => {
  if (current?.classList.contains("ctxmenu") && !current.contains(e.target as Node)) closePopup();
}, true);
addEventListener("keydown", (e) => { if (e.key === "Escape" && current) { e.stopPropagation(); closePopup(); } }, true);

/** Keeps a box inside the window. */
function place(box: HTMLElement, x: number, y: number): void {
  document.body.append(box);
  const w = box.offsetWidth, h = box.offsetHeight;
  box.style.left = `${Math.max(4, Math.min(x, innerWidth - w - 4))}px`;
  box.style.top = `${Math.max(4, Math.min(y, innerHeight - h - 4))}px`;
}

/** Copies text to the clipboard (with a fallback for a WebView that refuses the async API). */
export async function copyText(text: string): Promise<void> {
  try { await navigator.clipboard.writeText(text); return; } catch { /* fallback below */ }
  const area = el("textarea", { value: text });
  Object.assign(area.style, { position: "fixed", left: "-10000px" });
  document.body.append(area);
  area.select();
  document.execCommand("copy");
  area.remove();
}

/** A context menu at (x, y); `pick` gets the chosen item. */
export function showMenu(x: number, y: number, title: string, items: MenuItem[], pick: (item: MenuItem & { id: string }) => void): void {
  closePopup();
  const box = el("div", { className: "ctxmenu" }, el("div", { className: "head", textContent: title }));
  for (const item of items) {
    if ("sep" in item) { box.append(el("div", { className: "sep" })); continue; }
    if ("note" in item) { box.append(el("div", { className: "note", textContent: item.note })); continue; }
    if ("sub" in item) {
      const row = el("div", { className: "item sub", textContent: item.label });
      const list = el("div", { className: "submenu" });
      for (const s of item.sub) {
        const b = el("button", { type: "button", className: "item", textContent: s.label });
        b.addEventListener("click", () => { closePopup(); void copyText(s.copy); });
        list.append(b);
      }
      row.append(list);
      box.append(row);
      continue;
    }
    const b = el("button", { type: "button", className: "item", textContent: item.label, disabled: !item.enabled });
    b.addEventListener("click", () => { closePopup(); pick(item); });
    box.append(b);
  }
  current = box;
  place(box, x, y);
}

/** A modal question; resolves with the chosen button's id ("cancel" or undefined = nothing). */
export function ask(dialog: Dialog): Promise<string | undefined> {
  closePopup();
  return new Promise((resolve) => {
    const shade = el("div", { className: "shade" });
    const box = el("div", { className: "dialog" }, el("h3", { textContent: dialog.title }), el("p", { textContent: dialog.text }));
    const row = el("div", { className: "buttons" });
    const finish = (id?: string) => { shade.remove(); current = undefined; resolve(id); };
    dialog.buttons.forEach((b, i) => {
      const button = el("button", { type: "button", className: "btn" + (i === 0 ? " primary" : "") + (b.danger ? " danger" : ""), textContent: b.label });
      button.addEventListener("click", () => finish(b.id === "cancel" ? undefined : b.id));
      row.append(button);
    });
    box.append(row);
    shade.append(box);
    shade.addEventListener("keydown", (e) => { if (e.key === "Escape") finish(); });
    document.body.append(shade);
    current = shade;
    (row.querySelector("button") as HTMLButtonElement | null)?.focus();
  });
}

/** An information panel: label/value lines and extra buttons. */
export function showPanel(title: string, lines: [string, string][], buttons: { label: string; run: () => void }[]): void {
  closePopup();
  const shade = el("div", { className: "shade" });
  const grid = el("div", { className: "grid" });
  for (const [k, v] of lines) grid.append(el("span", { className: "k", textContent: k }), el("span", { className: "v", textContent: v }));
  const row = el("div", { className: "buttons" });
  for (const b of buttons) {
    const button = el("button", { type: "button", className: "btn", textContent: b.label });
    button.addEventListener("click", b.run);
    row.append(button);
  }
  const close = el("button", { type: "button", className: "btn primary", textContent: "OK" });
  close.addEventListener("click", () => closePopup());
  row.append(close);
  shade.append(el("div", { className: "dialog panel" }, el("h3", { textContent: title }), grid, row));
  shade.addEventListener("mousedown", (e) => { if (e.target === shade) closePopup(); });
  document.body.append(shade);
  current = shade;
  close.focus();
}
