// The desktop's accent colour, turned into the values tokens.css derives from.

const channel = (v: number): number => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);

/** Contrast of white text on an sRGB colour (channels 0 to 1). */
const whiteOn = ([r, g, b]: number[]): number =>
  1.05 / (0.2126 * channel(r!) + 0.7152 * channel(g!) + 0.0722 * channel(b!) + 0.05);

/** Set the accent, and the fill dark enough for white labels to read on it. */
export function applyAccent(hex: string): void {
  if (!/^#[0-9a-f]{6}$/i.test(hex)) return;
  const rgb = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
  let keep = 1;
  while (keep > 0.3 && whiteOn(rgb.map((v) => v * keep)) < 4.6) keep -= 0.02;
  const fill = rgb.map((v) => Math.round(v * keep * 255)).join(" ");
  const style = document.documentElement.style;
  style.setProperty("--accent", hex);
  style.setProperty("--accent-fill", `rgb(${fill})`);
}

export function applyTheme(dark: boolean, highContrast: boolean): void {
  const root = document.documentElement;
  root.dataset.theme = dark ? "dark" : "light";
  root.toggleAttribute("data-high-contrast", highContrast);
}
