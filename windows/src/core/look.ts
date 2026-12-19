// Local change: the island's look. Its background is black or the Windows
// accent colour, at an opacity of 0, 33, 66 or 100 %, optionally on acrylic
// (src-tauri/src/island_look.rs). On a light background the text and icons
// drawn straight on it turn dark, so they stay readable whatever the colour.

export const ISLAND_OPACITIES = [0, 33, 66, 100] as const;
export type IslandTheme = "classic" | "cartoon";
export type CartoonTone = "light" | "dark";
export const CARTOON_DARK_LUMA = 0.45;

export interface IslandLookPrefs {
  islandBackground?: string;
  islandOpacity?: number;
  islandAcrylic?: boolean;
  islandTheme?: string;
}

export interface IslandLook {
  theme: IslandTheme;
  /** In cartoon mode: ivory day ("light") or anthracite night ("dark") when Windows accent is bright. */
  cartoonTone: CartoonTone | null;
  /** CSS background of the island. */
  background: string;
  /** Text and icons on it should be dark. */
  light: boolean;
  acrylic: boolean;
  /** The colour acrylic is tinted with. */
  tint: string;
  /**
   * With the accent colour: the cards inside the island in dark shades of it
   * (CSS variables of style.css), so they belong with the island and stand
   * apart from it, white text still readable. Null keeps the stock greys.
   */
  surfaces: Record<"--card" | "--card-flat" | "--tab-on", string> | null;
}

export function islandTheme(prefs: Pick<IslandLookPrefs, "islandTheme">): IslandTheme {
  return prefs.islandTheme === "cartoon" ? "cartoon" : "classic";
}

/** `rgb` darkened to `keep` of its brightness (0…1). */
function shade(rgb: [number, number, number], keep: number): string {
  const [r, g, b] = rgb.map((c) => Math.round(c * keep));
  return `rgb(${r}, ${g}, ${b})`;
}

/** "#RRGGBB" → [r, g, b], or null. */
export function parseHex(hex: string | null | undefined): [number, number, number] | null {
  const m = /^#([0-9a-f]{6})$/i.exec(hex ?? "");
  if (!m) return null;
  const v = parseInt(m[1], 16);
  return [(v >> 16) & 255, (v >> 8) & 255, v & 255];
}

/** WCAG relative luminance, 0 (black) to 1 (white). */
export function luminance([r, g, b]: [number, number, number]): number {
  const lin = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

/** The opacity in percent, snapped to one of the four steps (100 when unset). */
export function islandOpacity(prefs: IslandLookPrefs): number {
  const v = typeof prefs.islandOpacity === "number" && Number.isFinite(prefs.islandOpacity) ? prefs.islandOpacity : 100;
  return ISLAND_OPACITIES.reduce((best, step) => (Math.abs(step - v) < Math.abs(best - v) ? step : best), 100);
}

/**
 * The island's look from the preferences and the current accent colour.
 * Dark text only when the colour is light and covers enough of the island for
 * the text to sit on it (from 66 %); below that what shows is mostly the desktop.
 */
export function islandLook(prefs: IslandLookPrefs, accent: string | null): IslandLook {
  const accentRgb = parseHex(accent);
  if (islandTheme(prefs) === "cartoon") {
    const dark = accentRgb != null && luminance(accentRgb) >= CARTOON_DARK_LUMA;
    const background = dark ? "#23252D" : "#FFFDF2";
    return {
      theme: "cartoon",
      cartoonTone: dark ? "dark" : "light",
      background,
      light: !dark,
      acrylic: false,
      tint: background,
      surfaces: null,
    };
  }
  const useAccent = prefs.islandBackground === "accent";
  const rgb = (useAccent ? accentRgb : null) ?? [0, 0, 0];
  const alpha = islandOpacity(prefs) / 100;
  const tint = `#${rgb.map((c) => c.toString(16).padStart(2, "0")).join("")}`;
  return {
    theme: "classic",
    cartoonTone: null,
    background: `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${alpha})`,
    light: alpha >= 0.66 && luminance(rgb) > 0.4,
    acrylic: prefs.islandAcrylic === true,
    tint,
    // Even white comes out a dark grey at these shades.
    surfaces: useAccent && accentRgb
      ? { "--card": shade(accentRgb, 0.2), "--card-flat": shade(accentRgb, 0.14), "--tab-on": shade(accentRgb, 0.32) }
      : null,
  };
}
