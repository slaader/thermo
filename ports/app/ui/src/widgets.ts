// Small DOM builders shared by the three pages: segmented controls, buttons, caption buttons.

import { api } from "./bridge";

export function el<K extends keyof HTMLElementTagNameMap>(tag: K, props: Partial<HTMLElementTagNameMap[K]> & { className?: string } = {}, ...children: (Node | string)[]): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  Object.assign(node, props);
  for (const c of children) node.append(c);
  return node;
}

export function svg(paths: string, viewBox = "0 0 16 16"): SVGSVGElement {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", viewBox);
  s.innerHTML = paths;
  return s;
}

export const icons = {
  gear: '<circle cx="8" cy="8" r="2.2"/><path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4"/>',
  open: '<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="M2 6h12"/>',
  host: '<rect x="2" y="2.5" width="12" height="8.5" rx="1.2"/><path d="M6 13.5h4M8 11v2.5"/>',
  users: '<circle cx="6" cy="5.5" r="2.3"/><path d="M1.8 13.5c.5-2.4 2.2-3.6 4.2-3.6s3.7 1.2 4.2 3.6"/><circle cx="11.3" cy="6" r="1.8"/><path d="M11 9.9c1.6.1 2.8 1.1 3.2 3"/>',
  tray: '<rect x="2" y="9" width="12" height="4.5" rx="1"/><path d="M5 11.2h1M8 11.2h1M11 11.2h1M8 2v5M5.8 4.8 8 7l2.2-2.2"/>',
  update: '<circle cx="8" cy="8" r="6.2"/><path d="M8 4.6v6M5.4 8.2 8 10.8l2.6-2.6"/>',
};

export function segmented<T>(options: [string, T][], current: T, onPick: (value: T) => void): HTMLDivElement & { set(value: T): void } {
  const box = el("div", { className: "segmented" }) as HTMLDivElement & { set(value: T): void };
  const buttons = options.map(([label, value]) => {
    const b = el("button", { textContent: label, type: "button" });
    b.addEventListener("click", () => { box.set(value); onPick(value); });
    box.append(b);
    return [b, value] as const;
  });
  box.set = (value: T) => buttons.forEach(([b, v]) => b.classList.toggle("on", v === value));
  box.set(current);
  return box;
}

/** Windows caption buttons (minimize, maximize/restore, close) for the custom title bar. */
export function captionButtons(options: { maximize: boolean }): HTMLDivElement {
  const box = el("div", { className: "caption" });
  const min = el("button", { type: "button", title: "Minimize" }, svg('<path d="M0 5.5h10"/>', "0 0 10 10"));
  min.addEventListener("click", () => api.minimize());
  box.append(min);
  if (options.maximize) {
    const max = el("button", { type: "button", title: "Maximize" }, svg('<rect x="0.5" y="0.5" width="9" height="9"/>', "0 0 10 10"));
    max.addEventListener("click", () => api.toggleMaximize());
    const refresh = async () => {
      const on = await api.isMaximized();
      max.replaceChildren(svg(on ? '<rect x="0.5" y="2.5" width="7" height="7"/><path d="M2.5 2.5v-2h7v7h-2"/>' : '<rect x="0.5" y="0.5" width="9" height="9"/>', "0 0 10 10"));
    };
    api.onResized(() => void refresh());
    box.append(max);
  }
  const close = el("button", { type: "button", className: "close", title: "Close" }, svg('<path d="M0.5 0.5l9 9M9.5 0.5l-9 9"/>', "0 0 10 10"));
  close.addEventListener("click", () => api.close());
  box.append(close);
  return box;
}

/** Tauri drag region on an element and every non-interactive descendant. */
export function dragRegion(node: HTMLElement): void {
  node.setAttribute("data-tauri-drag-region", "");
  for (const child of node.querySelectorAll<HTMLElement>(".spacer, .label, .title")) child.setAttribute("data-tauri-drag-region", "");
}
