// Minimal element builder. Text is always set through textContent, so
// strings from the network can never become markup.

type Child = Node | string | null | undefined | false;

interface Props {
  class?: string;
  text?: string;
  attrs?: Record<string, string>;
  on?: Partial<{ [K in keyof HTMLElementEventMap]: (e: HTMLElementEventMap[K]) => void }>;
}

export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Props = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  if (props.class) el.className = props.class;
  if (props.text !== undefined) el.textContent = props.text;
  for (const [name, value] of Object.entries(props.attrs ?? {})) el.setAttribute(name, value);
  for (const [name, fn] of Object.entries(props.on ?? {})) {
    el.addEventListener(name, fn as EventListener);
  }
  for (const child of children) {
    if (child === null || child === undefined || child === false) continue;
    el.append(typeof child === "string" ? document.createTextNode(child) : child);
  }
  return el;
}

const SVG_NS = "http://www.w3.org/2000/svg";

/** Stroke icons drawn on a 20px grid; paths are static, never user data. */
export function icon(paths: string[], label?: string): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 20 20");
  svg.setAttribute("class", "icon");
  if (label) {
    svg.setAttribute("role", "img");
    svg.setAttribute("aria-label", label);
  } else {
    svg.setAttribute("aria-hidden", "true");
  }
  for (const d of paths) {
    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("d", d);
    svg.append(path);
  }
  return svg;
}

export const icons = {
  search: ["M8.5 3.5a5 5 0 1 0 0 10a5 5 0 0 0 0-10z", "M12.2 12.2L16.5 16.5"],
  settings: [
    "M10 7a3 3 0 1 0 0 6a3 3 0 0 0 0-6z",
    "M10 2.5v2M10 15.5v2M17.5 10h-2M4.5 10h-2M15.3 4.7l-1.4 1.4M6.1 13.9l-1.4 1.4M15.3 15.3l-1.4-1.4M6.1 6.1L4.7 4.7",
  ],
  back: ["M12 4.5L6.5 10L12 15.5"],
  down: ["M5.5 8l4.5 4.5L14.5 8"],
  phone: ["M5.5 3.5h2.5l1.2 3.4l-1.7 1.2a9 9 0 0 0 4.4 4.4l1.2-1.7l3.4 1.2v2.5a1.5 1.5 0 0 1-1.6 1.5A13 13 0 0 1 4 5.1a1.5 1.5 0 0 1 1.5-1.6z"],
  chats: ["M3.5 5.5a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H9l-3.5 3v-3h0a2 2 0 0 1-2-2z"],
};

/** A stamped letter, drawn for places with nothing in them yet. */
export function letter(): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 148 104");
  svg.setAttribute("class", "letter");
  svg.setAttribute("aria-hidden", "true");
  const parts: [string, string][] = [
    ["letter__paper", "M10 6h128a6 6 0 0 1 6 6v80a6 6 0 0 1-6 6H10a6 6 0 0 1-6-6V12a6 6 0 0 1 6-6z"],
    ["letter__stamp", "M110 18h22v27h-22z"],
    ["", "M22 60h44M22 70h58M22 80h34"],
    ["", "M66 22c6-5 10 5 16 0s10 5 16 0M66 31c6-5 10 5 16 0s10 5 16 0M66 40c6-5 10 5 16 0s10 5 16 0"],
  ];
  for (const [cls, d] of parts) {
    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("d", d);
    if (cls) path.setAttribute("class", cls);
    svg.append(path);
  }
  return svg;
}
