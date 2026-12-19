// Plan usage in the island: the Claude and Codex pills in the header and the
// card behind each. Same behaviour as ClaudePlanHeaderPill, ClaudePlanCardView
// and CodexPlanCardView on the Mac; the numbers and labels come from
// core/plan.ts.
//
// The pills sit in the header's right side, before the gear, on the overview
// only, Claude first. Clicking one puts its card in place of the overview's
// left card (clicking it again, or the other pill, closes or swaps it), and
// Mochi wears the plan's colour while it is open. It closes when the view, the
// mode or the focused pill changes.

import { Bridge } from "../core/bridge";
import {
  PLAN_AUTO_STALE_MS, PLAN_CLICK_STALE_MS, PLAN_TEXT, agySubtitle, claudeSubtitle, codexIsStale, codexResetsLabel,
  codexSubtitle, dominantPct, effectivePct, parseAgyPlan, parseClaudePlan, parseCodexPlan, pillLabel, planColor,
  planIsStale, resetLabel, type AgyPlanUsage, type CodexPlanUsage, type PlanUsage, type PlanWindow,
} from "../core/plan";
import { State } from "../core/state";
import { clear, dot, h, svg } from "./dom";
import { ICONS } from "./icons";
import { language, tl } from "../i18n/i18n";

export type PlanKind = "claude" | "codex" | "antigravity";

/** The Claude pill is in the header: overview, turned on, relay in. */
export function claudePillVisible(): boolean {
  const s = State.settings;
  return State.view === "overview" && s.showPlanInNotch && s.planRelayInstalled;
}

/** The compact island's Claude plan gauge: compact mode, turned on, relay in. */
export function claudeCompactPillVisible(): boolean {
  const s = State.settings;
  return State.mode === "compact" && s.showPlanInCompactIsland && s.planRelayInstalled;
}

/** The Antigravity pill is in the header: overview, turned on, relay in. */
export function agyPillVisible(): boolean {
  const s = State.settings;
  return State.view === "overview" && s.showAgyPlanInNotch && s.agyPlanRelayInstalled;
}

/** The compact island's Antigravity plan gauge: compact mode, turned on, relay in. */
export function agyCompactPillVisible(): boolean {
  const s = State.settings;
  return State.mode === "compact" && s.showAgyPlanInCompactIsland && s.agyPlanRelayInstalled;
}

/** The Codex pill is in the header: overview, turned on (nothing to install). */
export function codexPillVisible(): boolean {
  return State.view === "overview" && State.settings.showCodexPlanInNotch;
}

/** A plan card is open and its pill (header or compact) is enabled. */
export function planCardOpen(): boolean {
  if (!State.showingPlanDetail) return false;
  if (State.planDetailKind === "codex") return codexPillVisible();
  if (State.planDetailKind === "antigravity") {
    const s = State.settings;
    return State.view === "overview" && (s.showAgyPlanInNotch || s.showAgyPlanInCompactIsland) && s.agyPlanRelayInstalled;
  }
  const s = State.settings;
  return State.view === "overview" && (s.showPlanInNotch || s.showPlanInCompactIsland) && s.planRelayInstalled;
}

const claudeColor = (now = Date.now()) => planColor(dominantPct(State.planUsage, now));
const agyColor = (now = Date.now()) => planColor(dominantPct(State.agyPlanUsage, now));
const codexColor = (now = Date.now()) => planColor(dominantPct(State.codexPlanUsage, now));

/** The colour of the open card's plan, which Mochi wears while it is open. */
export function openPlanColor(): string {
  if (State.planDetailKind === "codex") return codexColor();
  if (State.planDetailKind === "antigravity") return agyColor();
  return claudeColor();
}

/** Closes the plan card (view, mode or focus changed). */
export function closePlanCard(): void {
  State.showingPlanDetail = false;
}

// ── Claude & Antigravity numbers ──────────────────────────────────────────────

const STORE_KEY = "coucou.claudePlanUsage";
const AGY_STORE_KEY = "coucou.agyPlanUsage";

function setStoredUsage<T extends PlanUsage>(
  current: T | null,
  next: T,
  storeKey: string,
  assign: (u: T) => void,
  extraSame = true,
): void {
  const same = extraSame && JSON.stringify([current?.fiveHour, current?.sevenDay]) === JSON.stringify([next.fiveHour, next.sevenDay]);
  const ageMoved = !current || next.updatedAt - current.updatedAt >= 60_000;
  assign(next);
  if (!same || ageMoved) {
    try {
      window.localStorage?.setItem(storeKey, JSON.stringify(next));
    } catch {
      // Storage off or full: the numbers just will not outlive this run.
    }
  }
  // The relay calls in with every CLI update: a hidden island is only
  // woken when the numbers actually moved.
  if (!same || State.mode === "expanded") State.notify();
}

/** New numbers from the status line; kept so they survive a restart, as on the Mac. */
export function setClaudePlanUsage(usage: PlanUsage): void {
  setStoredUsage(State.planUsage, usage, STORE_KEY, (u) => {
    State.planUsage = u;
  });
}

/** New numbers from Antigravity CLI's status line; kept so they survive a restart. */
export function setAgyPlanUsage(usage: AgyPlanUsage): void {
  const prev = State.agyPlanUsage;
  const sameBuckets = JSON.stringify([prev?.planTier, prev?.buckets]) === JSON.stringify([usage.planTier, usage.buckets]);
  setStoredUsage(prev, usage, AGY_STORE_KEY, (u) => {
    State.agyPlanUsage = u;
  }, sameBuckets);
}

/** The last numbers seen, if any were kept. */
export function storedClaudePlanUsage(): string | null {
  try {
    return window.localStorage?.getItem(STORE_KEY) ?? null;
  } catch {
    return null;
  }
}

/** The last Antigravity numbers seen, if any were kept. */
export function storedAgyPlanUsage(): string | null {
  try {
    return window.localStorage?.getItem(AGY_STORE_KEY) ?? null;
  } catch {
    return null;
  }
}

// ── Background & on-click refresh ─────────────────────────────────────────────

let claudeInFlight = false;
let claudeLastAttempt = 0;
let agyInFlight = false;
let agyLastAttempt = 0;
let codexInFlight = false;
let codexLastAttempt = 0;
let planPollerStarted = false;

/** Refreshes Claude plan limits from the live OAuth endpoint when stale. */
export function refreshClaudePlanUsage(maxAgeMs = PLAN_CLICK_STALE_MS): void {
  const now = Date.now();
  if (claudeInFlight || State.paused || !planIsStale(State.planUsage, maxAgeMs, now)) return;
  if (now - claudeLastAttempt < maxAgeMs) return;
  claudeInFlight = true;
  claudeLastAttempt = now;
  void Bridge.claudePlanUsage()
    .then((result) => {
      const usage = parseClaudePlan(result);
      if (usage) setClaudePlanUsage(usage);
    })
    .finally(() => {
      claudeInFlight = false;
    });
}

/** Refreshes Antigravity plan limits via background `agy` statusLine capture when stale. */
export function refreshAgyPlanUsage(maxAgeMs = PLAN_CLICK_STALE_MS): void {
  const now = Date.now();
  if (agyInFlight || State.paused || !planIsStale(State.agyPlanUsage, maxAgeMs, now)) return;
  if (now - agyLastAttempt < maxAgeMs) return;
  agyInFlight = true;
  agyLastAttempt = now;
  void Bridge.agyPlanUsage()
    .then((result) => {
      if (!result || typeof result !== "object") return;
      const raw = result as { quota?: unknown; plan_tier?: unknown };
      const usage = parseAgyPlan(raw.quota, raw.plan_tier ?? State.agyPlanUsage?.planTier);
      if (usage) {
        const now = Date.now();
        const existingWeekly = (State.agyPlanUsage?.buckets ?? []).filter(
          (b) => b.weekly && b.window.resetsAt > now && !usage.buckets?.some((nb) => nb.key === b.key),
        );
        if (existingWeekly.length > 0) {
          usage.buckets = [...(usage.buckets ?? []), ...existingWeekly];
          if (!usage.sevenDay) {
            usage.sevenDay = existingWeekly.reduce(
              (best, b) => (b.window.usedPct > best.window.usedPct ? b : best),
              existingWeekly[0],
            ).window;
          }
        }
        setAgyPlanUsage(usage);
      }
    })
    .finally(() => {
      agyInFlight = false;
    });
}

/**
 * Asks Codex again when the numbers are missing or stale, never while paused:
 * `codex app-server` talks to Codex's own service.
 */
export function refreshCodexPlanUsage(maxAgeMs?: number): void {
  const now = Date.now();
  const stale = maxAgeMs == null ? codexIsStale(State.codexPlanUsage, now) : planIsStale(State.codexPlanUsage, maxAgeMs, now);
  if (codexInFlight || State.paused || !stale) return;
  const cooldown = maxAgeMs ?? 60_000;
  if (now - codexLastAttempt < cooldown) return;
  codexInFlight = true;
  codexLastAttempt = now;
  void Bridge.codexPlanUsage()
    .then((result) => {
      const usage = parseCodexPlan(result);
      if (usage) {
        State.codexPlanUsage = usage;
        State.notify();
      }
    })
    .finally(() => {
      codexInFlight = false;
    });
}

/** Refreshes whichever plan meters are enabled in Settings when their data is stale. */
export function refreshAllPlanUsage(maxAgeMs = PLAN_AUTO_STALE_MS): void {
  if (State.paused) return;
  const s = State.settings;
  if ((s.showPlanInNotch || s.showPlanInCompactIsland) && s.planRelayInstalled) {
    refreshClaudePlanUsage(maxAgeMs);
  }
  if ((s.showAgyPlanInNotch || s.showAgyPlanInCompactIsland) && s.agyPlanRelayInstalled) {
    refreshAgyPlanUsage(maxAgeMs);
  }
  if (s.showCodexPlanInNotch) {
    refreshCodexPlanUsage(maxAgeMs);
  }
}

/** Keeps enabled plan meters updated at least every 5 min without terminal activity. */
export function startPlanUsagePoller(): void {
  if (planPollerStarted) return;
  planPollerStarted = true;
  window.setTimeout(() => refreshAllPlanUsage(PLAN_AUTO_STALE_MS), 4_000);
  window.setInterval(() => refreshAllPlanUsage(PLAN_AUTO_STALE_MS), 60_000);
}

// ── Pill ──────────────────────────────────────────────────────────────────────

export interface PlanPill {
  el: HTMLElement;
  sync(): void;
}

/** One pill: colour dot and label, lit while hovered or while its card is open. */
export function buildPlanPill(kindArg: PlanKind | boolean): PlanPill {
  const kind: PlanKind = typeof kindArg === "boolean" ? (kindArg ? "codex" : "claude") : kindArg;
  const label = h("span", { class: "plan-pill-label" });
  const dotEl = h("i", { class: "plan-pill-dot" });
  const isOpen = () => State.showingPlanDetail && State.planDetailKind === kind;
  const title =
    kind === "codex"
      ? tl("Codex plan usage")
      : kind === "antigravity"
        ? tl("Antigravity plan usage")
        : tl("Claude plan usage");
  const el = h("button", {
    class: "plan-pill",
    title,
    onclick: () => {
      const open = isOpen();
      State.planDetailKind = kind;
      State.showingPlanDetail = !open;
      if (kind === "codex") refreshCodexPlanUsage();
      else if (kind === "claude") refreshClaudePlanUsage();
      else if (kind === "antigravity") refreshAgyPlanUsage();
      State.notify();
    },
  }, dotEl, label);
  return {
    el,
    sync() {
      const color = kind === "codex" ? codexColor() : kind === "antigravity" ? agyColor() : claudeColor();
      el.style.setProperty("--plan", color);
      el.classList.toggle("active", isOpen());
      dotEl.style.background = color;
      label.textContent =
        kind === "codex"
          ? pillLabel("Codex", State.codexPlanUsage)
          : kind === "antigravity"
            ? pillLabel("Antigravity", State.agyPlanUsage)
            : pillLabel("Claude", State.planUsage);
    },
  };
}

// ── Card ──────────────────────────────────────────────────────────────────────

function gaugeRow(label: string, w: PlanWindow | undefined, weekly: boolean, now: number): HTMLElement {
  const row = h("div", { class: "plan-row" }, h("span", { class: "plan-label", text: label }));
  if (!w) {
    row.append(h("span", { class: "plan-none", text: PLAN_TEXT.none }));
    return row;
  }
  const pct = effectivePct(w, now);
  const fill = h("i", { class: "plan-fill" });
  fill.style.width = `${pct}%`;
  fill.style.background = planColor(pct);
  row.append(
    h("span", { class: "plan-bar" }, fill),
    h("span", { class: "plan-pct", text: `${Math.round(pct)}%` }),
    h("span", { class: "plan-reset-icon" }, svg(ICONS.arrowClockwise, 8, { stroke: 2.6 })),
    h("span", { class: "plan-reset", text: resetLabel(w, weekly, now) }),
  );
  return row;
}

function head(color: string, title: string, subtitle: string): HTMLElement {
  return h("div", { class: "plan-head" },
    dot(color, 7),
    h("span", { class: "plan-title", text: title }),
    h("span", { class: "plan-sub", text: subtitle }),
  );
}

export interface AgyCardRow {
  label: string;
  window: PlanWindow | undefined;
  weekly: boolean;
}

/** Normalized bucket family name (e.g. "Gemini", "3P") for an Antigravity quota key. */
function agyBucketFamily(key: string): string {
  const stripped = key.replace(/[-_](weekly|5h|5_?hour|7d|five|seven)$/i, "").trim();
  if (!stripped || /^(5h|5_?hour|five|weekly|week|7d|seven|default)$/i.test(stripped)) return "";
  if (/^3p$/i.test(stripped)) return "3P";
  if (/^gemini$/i.test(stripped)) return "Gemini";
  return stripped.charAt(0).toUpperCase() + stripped.slice(1);
}

/** Concise row label for an Antigravity quota bucket key, disambiguating repeated families. */
export function agyBucketLabel(key: string, weekly: boolean, sameFamilyCount = 1): string {
  const family = agyBucketFamily(key);
  if (!family) return weekly ? PLAN_TEXT.week : PLAN_TEXT.fiveHours;
  if (sameFamilyCount <= 1) return family;
  const suffix = weekly ? "7d" : "5h";
  if (family === "Gemini") return `Gem ${suffix}`;
  return `${family} ${suffix}`;
}

/** Selects up to 3 non-duplicate rows for the Antigravity plan card, prioritizing Gemini & active quotas. */
export function agyCardRows(u: AgyPlanUsage | null, now = Date.now()): AgyCardRow[] {
  const buckets = u?.buckets ?? [];
  const fiveCount = buckets.filter((b) => !b.weekly).length;
  const weekCount = buckets.filter((b) => b.weekly).length;
  if (buckets.length === 0) {
    return [
      { label: PLAN_TEXT.fiveHours, window: u?.fiveHour, weekly: false },
      { label: PLAN_TEXT.week, window: u?.sevenDay, weekly: true },
    ];
  }
  if (fiveCount <= 1 && weekCount <= 1) {
    const out: AgyCardRow[] = [];
    if (u?.fiveHour) out.push({ label: PLAN_TEXT.fiveHours, window: u.fiveHour, weekly: false });
    if (u?.sevenDay) out.push({ label: PLAN_TEXT.week, window: u.sevenDay, weekly: true });
    return out;
  }

  const isGemini = (b: { key: string }) => agyBucketFamily(b.key) === "Gemini";
  const picked = buckets.length <= 3
    ? [...buckets]
    : [...buckets]
        .sort((a, b) => {
          const aPri = (isGemini(a) ? 2 : 0) + (effectivePct(a.window, now) > 0 ? 1 : 0);
          const bPri = (isGemini(b) ? 2 : 0) + (effectivePct(b.window, now) > 0 ? 1 : 0);
          if (aPri !== bPri) return bPri - aPri;
          if (a.weekly !== b.weekly) return a.weekly ? 1 : -1;
          return a.key.localeCompare(b.key);
        })
        .slice(0, 3);

  picked.sort((a, b) => {
    const aGem = isGemini(a) ? 0 : 1;
    const bGem = isGemini(b) ? 0 : 1;
    if (aGem !== bGem) return aGem - bGem;
    if (a.weekly !== b.weekly) return a.weekly ? 1 : -1;
    return a.key.localeCompare(b.key);
  });

  const familyCounts = new Map<string, number>();
  for (const b of buckets) {
    const fam = agyBucketFamily(b.key);
    if (fam) familyCounts.set(fam, (familyCounts.get(fam) ?? 0) + 1);
  }
  return picked.map((b) => {
    const fam = agyBucketFamily(b.key);
    const label = agyBucketLabel(b.key, b.weekly, fam ? (familyCounts.get(fam) ?? 1) : 1);
    return { label, window: b.window, weekly: b.weekly };
  });
}

/** The card that stands in for the overview's left card while a pill is open. */
export class PlanCard {
  readonly el = h("div", { class: "plan-card" });
  private key = "";

  /** Re-renders when the numbers change, or every 30 s for the countdowns. */
  sync(now = Date.now()) {
    const kind = State.planDetailKind;
    const u =
      kind === "codex"
        ? State.codexPlanUsage
        : kind === "antigravity"
          ? State.agyPlanUsage
          : State.planUsage;
    const key = `${language()}|${kind}|${JSON.stringify(u)}|${Math.floor(now / 30_000)}`;
    if (key === this.key) return;
    this.key = key;
    clear(this.el);
    if (kind === "codex") this.drawCodex(State.codexPlanUsage, now);
    else if (kind === "antigravity") this.drawAgy(State.agyPlanUsage, now);
    else this.drawClaude(State.planUsage, now);
  }

  private drawClaude(u: PlanUsage | null, now: number) {
    this.el.append(
      head(claudeColor(now), PLAN_TEXT.claudeTitle, claudeSubtitle(u, now)),
      h("div", { class: "plan-rows" },
        gaugeRow(PLAN_TEXT.fiveHours, u?.fiveHour, false, now),
        gaugeRow(PLAN_TEXT.week, u?.sevenDay, true, now),
      ),
    );
  }

  private drawAgy(u: AgyPlanUsage | null, now: number) {
    const rows = h("div", { class: "plan-rows" });
    for (const r of agyCardRows(u, now)) {
      rows.append(gaugeRow(r.label, r.window, r.weekly, now));
    }
    this.el.append(head(agyColor(now), PLAN_TEXT.agyTitle, agySubtitle(u, now)), rows);
  }

  private drawCodex(u: CodexPlanUsage | null, now: number) {
    const rows = h("div", { class: "plan-rows" });
    // Codex plans without a 5-hour window show the week alone, as on the Mac.
    if (u?.fiveHour) rows.append(gaugeRow(PLAN_TEXT.fiveHours, u.fiveHour, false, now));
    rows.append(
      gaugeRow(PLAN_TEXT.week, u?.sevenDay, true, now),
      h("div", { class: "plan-row" },
        h("span", { class: "plan-label", text: PLAN_TEXT.resets }),
        h("span", { class: "plan-credits", text: codexResetsLabel(u) }),
      ),
    );
    this.el.append(head(codexColor(now), PLAN_TEXT.codexTitle, codexSubtitle(u, now)), rows);
  }
}
