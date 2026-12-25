// Movement that CSS alone can't express: exits, things that change place, and
// controls whose element is rebuilt while they move. Everything animates
// transform, translate or opacity only. The curves live in tokens.css.

const still = window.matchMedia("(prefers-reduced-motion: reduce)");

/** Under reduced motion things fade, briefly, and never travel. */
export const reduced = (): boolean => still.matches;

type Curve = "spring" | "pop";

let curves: Record<Curve, KeyframeAnimationOptions> | null = null;

function timing(curve: Curve): KeyframeAnimationOptions {
  if (!curves) {
    const css = getComputedStyle(document.documentElement);
    // A minifier may write 480ms as .48s.
    const ms = (name: string): number => {
      const v = css.getPropertyValue(name).trim();
      return parseFloat(v) * (v.endsWith("ms") ? 1 : 1000);
    };
    curves = {
      spring: { duration: ms("--t-spring"), easing: css.getPropertyValue("--spring").trim() },
      pop: { duration: ms("--t-pop"), easing: css.getPropertyValue("--spring-pop").trim() },
    };
  }
  return curves[curve];
}

/** Fade an element in from an offset or a smaller size. */
export function enter(el: HTMLElement, from: { x?: number; y?: number; scale?: number } = {}, curve: Curve = "spring"): void {
  if (reduced()) {
    el.animate({ opacity: [0, 1] }, { duration: 120 });
    return;
  }
  const { x = 0, y = 0, scale = 1 } = from;
  el.animate({ opacity: [0, 1] }, { duration: 200, easing: "ease-out" });
  if (x || y || scale !== 1) el.animate({ transform: [`translate(${x}px, ${y}px) scale(${scale})`, "none"] }, timing(curve));
}

/** Play an element out, then remove it. The caller has already given up its
 * focus and events: closing never waits for the animation. */
export function leave(el: HTMLElement, to: string): void {
  const duration = reduced() ? 100 : 150;
  el.inert = true;
  el.animate(reduced() ? { opacity: 0 } : { opacity: 0, transform: to }, { duration, easing: "ease-in", fill: "forwards" });
  // A timer, not `finished`: a hidden window stops the animation clock.
  window.setTimeout(() => el.remove(), duration);
}

/** The transform that lays `el` over `target`, for zooming between the two. */
export function over(el: HTMLElement, target: HTMLElement): string {
  const a = el.getBoundingClientRect();
  const b = target.getBoundingClientRect();
  const x = b.left + b.width / 2 - (a.left + a.width / 2);
  const y = b.top + b.height / 2 - (a.top + a.height / 2);
  return `translate(${x}px, ${y}px) scale(${b.width / a.width})`;
}

/** Grow `el` out of `source`. */
export function zoomFrom(el: HTMLElement, source: HTMLElement): void {
  if (reduced()) return enter(el);
  el.animate({ opacity: [0, 1] }, { duration: 150, easing: "ease-out" });
  el.animate({ transform: [over(el, source), "none"] }, timing("spring"));
}

// ---- Lists that change order ---------------------------------------------------

/** Run `change`, then slide children that moved from where they were. */
export function reorder(list: HTMLElement, scroller: HTMLElement, change: () => void): void {
  if (reduced() || !list.isConnected || document.hidden) return change();
  const before = new Map<Element, number>();
  for (const el of list.children) before.set(el, el.getBoundingClientRect().top);
  change();
  // Measured above with any slide still running, so a new one carries on
  // from there; below, only resting places count.
  for (const a of list.getAnimations({ subtree: true })) if (a.id === "reorder") a.cancel();
  const view = scroller.getBoundingClientRect();
  const seen = (top: number, height: number): boolean => top + height > view.top && top < view.bottom;
  const moves: { el: HTMLElement; by: number; height: number }[] = [];
  for (const el of list.children) {
    const was = before.get(el);
    const now = el.getBoundingClientRect();
    if (was === undefined || Math.abs(was - now.top) < 1 || (!seen(was, now.height) && !seen(now.top, now.height))) continue;
    // From far off-screen, start just outside the edge.
    moves.push({ el: el as HTMLElement, by: Math.max(view.top - now.height, Math.min(view.bottom, was)) - now.top, height: now.height });
  }
  for (const { el, by, height } of moves) {
    const a = el.animate({ transform: [`translateY(${by}px)`, "none"] }, { ...timing("spring"), id: "reorder" });
    // The one that jumps past others flies above them.
    if (Math.abs(by) < height * 1.5) continue;
    el.classList.add("is-flying");
    a.onfinish = a.oncancel = () => el.classList.remove("is-flying");
  }
}

// ---- The message log ---------------------------------------------------------------

/** Slides what a scroller shows after its scroll position jumped, so the log
 * glides while scrollTop is already right. One offset is shared by all. */
export class Glide {
  private running: Animation[] = [];
  private by = 0;

  constructor(private readonly list: HTMLElement) {}

  get active(): boolean {
    return this.running.some((a) => a.playState === "running");
  }

  /** End the slide; returns how far off its place the content still was. */
  stop(): number {
    const first = this.running.find((a) => a.playState === "running");
    const left = first ? this.by * (1 - (first.effect?.getComputedTiming().progress ?? 1)) : 0;
    for (const a of this.running) a.cancel();
    this.running = [];
    this.by = 0;
    return left;
  }

  start(by: number): void {
    this.stop();
    if (reduced() || document.hidden || Math.abs(by) < 1) return;
    this.by = by;
    this.adopt();
  }

  /** Bring elements put in since the start into the same slide. */
  adopt(): void {
    if (!this.by || (this.running.length > 0 && !this.active)) return;
    const first = this.running[0];
    const known = new Set(this.running.map((a) => (a.effect as KeyframeEffect).target));
    const view = this.list.getBoundingClientRect();
    const inView = [...this.list.children].filter((el) => {
      if (known.has(el)) return false;
      const r = el.getBoundingClientRect();
      return r.bottom + Math.max(0, this.by) > view.top && r.top + Math.min(0, this.by) < view.bottom;
    });
    for (const el of inView) {
      const a = el.animate({ translate: [`0 ${this.by}px`, "0 0"] }, timing("spring"));
      if (first?.startTime != null) a.startTime = first.startTime;
      this.running.push(a);
    }
  }
}

// ---- Controls in views that are rebuilt ------------------------------------------------

const thumb = (button: Element): { left: number; width: number } => {
  const r = button.getBoundingClientRect();
  const m = new DOMMatrix(getComputedStyle(button, "::before").transform);
  return { left: r.left + m.e, width: r.width * m.a };
};

/** Views are rebuilt on every change, which would snap a switch or a segment
 * to its new place. Call before the rebuild; call the result after it. */
export function carryControls(root: HTMLElement): () => void {
  if (reduced()) return () => undefined;
  const switches = new Map<string, { el: Element; knob: string; ground: string }>();
  for (const el of root.querySelectorAll<HTMLElement>(".switch[data-focus-key]")) {
    switches.set(el.dataset.focusKey!, { el, knob: getComputedStyle(el, "::after").transform, ground: getComputedStyle(el).backgroundColor });
  }
  const segments = new Map<string, { left: number; width: number }>();
  for (const group of root.querySelectorAll(".segmented")) {
    const on = group.querySelector('[aria-checked="true"]');
    if (on) segments.set(group.getAttribute("aria-labelledby") ?? "", thumb(on));
  }
  return () => {
    for (const el of root.querySelectorAll<HTMLElement>(".switch[data-focus-key]")) {
      const was = switches.get(el.dataset.focusKey!);
      if (!was || was.el === el) continue;
      const knob = getComputedStyle(el, "::after").transform;
      if (knob === was.knob) continue;
      el.animate({ transform: [was.knob, knob] }, { ...timing("pop"), pseudoElement: "::after" });
      el.animate({ backgroundColor: [was.ground, getComputedStyle(el).backgroundColor] }, { duration: 200, easing: "ease-out" });
    }
    for (const group of root.querySelectorAll(".segmented")) {
      const was = segments.get(group.getAttribute("aria-labelledby") ?? "");
      const on = group.querySelector('[aria-checked="true"]');
      if (!was || !on) continue;
      const now = thumb(on);
      if (Math.abs(was.left - now.left) < 1) continue;
      on.animate(
        { transform: [`translateX(${was.left - now.left}px) scaleX(${was.width / now.width})`, "none"] },
        { ...timing("spring"), pseudoElement: "::before" },
      );
    }
  };
}
