// The same file the desktop uses, so there is one drawing to change.
import url from "../../../data/icons/hicolor/scalable/apps/io.github.courier.Courier.svg";
import { h } from "./dom";

/** Courier's icon. The name stands beside it, so it is decoration. */
export function appIcon(className: string): HTMLImageElement {
  return h("img", { class: className, attrs: { src: url, alt: "", draggable: "false" } });
}
