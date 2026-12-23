/** The shades used from the operator's one colour. The server has the same
 * sums (`crates/core/src/brand.rs`); both are tested against one file. */
export interface Palette {
  /** Buttons. */
  primary: string;
  on_primary: string;
  /** Links, active items and focus rings. */
  link: string;
  /** The sign-in panel, and tinted parts of the dashboard. */
  tint: string;
}

type Rgb = [number, number, number];

const rgb = (hex: string): Rgb => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)) as Rgb;

/** `a` with the share `t` of `b` mixed in. */
function mix(a: string, b: string, t: number): string {
  const [x, y] = [rgb(a), rgb(b)];
  return "#" + x.map((v, i) => Math.round(v + (y[i]! - v) * t).toString(16).padStart(2, "0")).join("");
}

function light(hex: string): number {
  const [r, g, b] = rgb(hex).map((v) => (v / 255 <= 0.03928 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4)) as Rgb;
  return 0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05;
}

/** WCAG contrast between two `#rrggbb` colours. */
export function contrast(a: string, b: string): number {
  const [x, y] = [light(a), light(b)];
  return Math.max(x, y) / Math.min(x, y);
}

/** `color` moved towards `to` in 5% steps until it reads on every ground. */
function until(color: string, to: string, grounds: string[], least: number): string {
  for (let i = 0; i <= 20; i++) {
    const c = mix(color, to, i / 20);
    if (grounds.every((g) => contrast(c, g) >= least)) return c;
  }
  return to;
}

function textOn(ground: string): string {
  const better = contrast(ground, "#ffffff") >= contrast(ground, "#1b1500") ? "#ffffff" : "#1b1500";
  return contrast(ground, better) >= 4.5 ? better : "#000000";
}

/** Expects a checked `#rrggbb`. */
export function palette(color: string, dark: boolean): Palette {
  const [page, text] = dark ? ["#171815", "#f4f1e9"] : ["#fcfaf6", "#24241e"];
  color = color.toLowerCase();
  const primary = dark ? until(color, "#ffffff", [page!], 3) : color;
  const tint = dark ? mix(page!, color, 0.16) : mix("#ffffff", color, 0.12);
  return { primary, on_primary: textOn(primary), link: until(color, text!, [page!, tint], 4.5), tint };
}
