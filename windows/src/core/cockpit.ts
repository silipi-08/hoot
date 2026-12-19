// Cockpit session list logic (pure, unit-tested without DOM or Tauri).
// Merges live hook sessions with recent Claude Code transcripts from disk.

import type { BotStateName } from "./layout";
import { N_ } from "../i18n/i18n";

export type CockpitFilter = "recent" | "waiting" | "working" | "done" | "all";
export type CockpitStatus = "waiting" | "working" | "done" | "error";
export type CockpitSourceKind = "claude" | "claude-desktop" | "antigravity" | "antigravity-cli" | "other";

export interface CockpitLiveSession {
  key: string;
  sessionId?: string | null;
  agentId: string;
  title: string;
  project: string;
  cwd?: string | null;
  color: string;
  status: CockpitStatus;
  lastLine: string;
  updatedAt: number; // ms
  isClaude: boolean;
  isDesktop: boolean;
  sourceKind?: CockpitSourceKind;
  live: boolean;
}

export interface CockpitDiskSession {
  id: string;
  bridgeSessionId?: string | null;
  title: string;
  project: string;
  cwd?: string | null;
  updated: number; // unix seconds
  source: "desktop" | "terminal" | "coucou" | "antigravity" | "antigravity-cli";
  lastLine?: string | null;
  needsReply: boolean;
}

export interface CockpitApprovalLike {
  requestId: string;
  sessionId: string;
  pillId: string;
  tool: string;
  command: string;
  hasQuestions?: boolean;
}

export interface CockpitItem {
  key: string;
  sessionId: string | null;
  bridgeSessionId: string | null;
  agentId: string;
  title: string;
  subtitle: string;
  project: string;
  cwd: string | null;
  badgeColor: string;
  status: CockpitStatus;
  updatedAt: number; // ms
  live: boolean;
  canResume: boolean;
  isDesktop: boolean;
  sourceKind: CockpitSourceKind;
  pendingRequestId: string | null;
  hasQuestions: boolean;
  sending: boolean;
}

export interface MergeInput {
  liveSessions: Iterable<CockpitLiveSession>;
  diskSessions: readonly CockpitDiskSession[];
  pendingApproval: CockpitApprovalLike | null;
  approvalQueue: readonly CockpitApprovalLike[];
  sendingIds: ReadonlySet<string>;
  nowMs: number;
  windowHours?: number;
}

const ONE_HOUR_MS = 3_600_000;

function statusRank(item: CockpitItem, activeRequestId: string | null): number {
  if (activeRequestId && item.pendingRequestId === activeRequestId) return 0;
  if (item.pendingRequestId) return 1;
  if (item.live && item.status === "working") return 2;
  if (item.live && item.status === "waiting") return 3;
  if (item.status === "waiting") return 4;
  if (item.live && item.status === "error") return 5;
  return 6;
}

function normalizeTitle(raw: string, project: string): string {
  const t = raw.trim();
  if (t) return t;
  return project.trim() || "Session";
}

export function mergeCockpitSessions(input: MergeInput): CockpitItem[] {
  const windowMs = (input.windowHours ?? 48) * ONE_HOUR_MS;
  const cutoff = input.nowMs - windowMs;
  const byKey = new Map<string, CockpitItem>();
  const bySessionId = new Map<string, string>();

  for (const s of input.liveSessions) {
    if (s.updatedAt < cutoff) continue;
    const sending = Boolean(s.sessionId && input.sendingIds.has(s.sessionId)) || input.sendingIds.has(s.key);
    const status: CockpitStatus = sending ? "working" : s.status;
    const sourceKind: CockpitSourceKind =
      s.sourceKind ??
      (s.isDesktop
        ? "claude-desktop"
        : s.isClaude
          ? "claude"
          : s.agentId === "agent_antigravity"
            ? "antigravity-cli"
            : "other");
    const item: CockpitItem = {
      key: s.key,
      sessionId: s.sessionId ?? null,
      bridgeSessionId: null,
      agentId: s.agentId,
      title: normalizeTitle(s.title, s.project),
      subtitle: s.lastLine || s.project,
      project: s.project,
      cwd: s.cwd ?? null,
      badgeColor: s.color,
      status,
      updatedAt: s.updatedAt,
      live: s.live,
      canResume: (sourceKind === "claude" || sourceKind === "claude-desktop" || sourceKind === "antigravity-cli") && Boolean(s.sessionId),
      isDesktop: s.isDesktop,
      sourceKind,
      pendingRequestId: null,
      hasQuestions: false,
      sending,
    };
    byKey.set(item.key, item);
    if (item.sessionId) bySessionId.set(item.sessionId, item.key);
  }

  for (const d of input.diskSessions) {
    const updatedAt = d.updated * 1000;
    if (updatedAt < cutoff) continue;
    const existingKey = bySessionId.get(d.id);
    const sending = input.sendingIds.has(d.id);
    const diskSourceKind: CockpitSourceKind =
      d.source === "desktop"
        ? "claude-desktop"
        : d.source === "antigravity"
          ? "antigravity"
          : d.source === "antigravity-cli"
            ? "antigravity-cli"
            : "claude";
    const diskCanResume = diskSourceKind !== "antigravity";
    if (existingKey) {
      const existing = byKey.get(existingKey)!;
      if (d.title && (existing.title === existing.project || existing.title === "Session" || existing.title === "Antigravity")) {
        existing.title = d.title;
      }
      if (!existing.subtitle && d.lastLine) existing.subtitle = d.lastLine;
      if (!existing.cwd && d.cwd) existing.cwd = d.cwd;
      if (!existing.project && d.project) existing.project = d.project;
      if (!existing.bridgeSessionId && d.bridgeSessionId) existing.bridgeSessionId = d.bridgeSessionId;
      if (d.source === "desktop") existing.isDesktop = true;
      existing.sourceKind = diskSourceKind;
      existing.canResume = diskCanResume;
      if (sending) {
        existing.sending = true;
        existing.status = "working";
      }
      continue;
    }

    const status: CockpitStatus = sending ? "working" : d.needsReply ? "waiting" : "done";
    const isAgy = d.source === "antigravity" || d.source === "antigravity-cli";
    const key = isAgy ? `agy:${d.id}` : `claude:${d.id}`;
    const item: CockpitItem = {
      key,
      sessionId: d.id,
      bridgeSessionId: d.bridgeSessionId ?? null,
      agentId: isAgy ? "agent_antigravity" : d.source === "desktop" ? "agent_claude-desktop" : "integration_claude",
      title: normalizeTitle(d.title, d.project),
      subtitle: d.lastLine?.trim() || d.project,
      project: d.project,
      cwd: d.cwd ?? null,
      badgeColor: isAgy ? "#E879F9" : d.source === "desktop" ? "#D97757" : "#3B9EFF",
      status,
      updatedAt,
      live: sending,
      canResume: diskCanResume,
      isDesktop: d.source === "desktop",
      sourceKind: diskSourceKind,
      pendingRequestId: null,
      hasQuestions: false,
      sending,
    };
    byKey.set(key, item);
    bySessionId.set(d.id, key);
  }

  const approvals: CockpitApprovalLike[] = [];
  if (input.pendingApproval) approvals.push(input.pendingApproval);
  for (const q of input.approvalQueue) approvals.push(q);

  for (const req of approvals) {
    const matchKey = (req.sessionId && bySessionId.get(req.sessionId)) || req.pillId;
    const existing = byKey.get(matchKey);
    if (existing) {
      existing.status = "waiting";
      existing.live = true;
      existing.pendingRequestId = req.requestId;
      existing.hasQuestions = Boolean(req.hasQuestions);
      if (req.command) existing.subtitle = req.command;
      continue;
    }
    const key = req.sessionId || req.pillId || req.requestId;
    byKey.set(key, {
      key,
      sessionId: req.sessionId || null,
      bridgeSessionId: null,
      agentId: req.pillId,
      title: req.tool || "Session",
      subtitle: req.command || req.tool,
      project: "",
      cwd: null,
      badgeColor: "#F5A524",
      status: "waiting",
      updatedAt: input.nowMs,
      live: true,
      canResume: false,
      isDesktop: req.pillId === "agent_claude-desktop",
      sourceKind: req.pillId === "agent_claude-desktop" ? "claude-desktop" : "other",
      pendingRequestId: req.requestId,
      hasQuestions: Boolean(req.hasQuestions),
      sending: false,
    });
  }

  const list = [...byKey.values()];
  const activeRequestId = input.pendingApproval?.requestId ?? null;
  list.sort((a, b) => {
    const r = statusRank(a, activeRequestId) - statusRank(b, activeRequestId);
    if (r !== 0) return r;
    return b.updatedAt - a.updatedAt;
  });
  return list;
}

export function isNowItem(item: CockpitItem, nowMs: number): boolean {
  if (item.pendingRequestId || item.live && (item.status === "working" || item.status === "waiting")) {
    return true;
  }
  if (item.status === "error") return true;
  return nowMs - item.updatedAt <= ONE_HOUR_MS;
}

export function cockpitCounts(items: readonly CockpitItem[], nowMs: number): Record<CockpitFilter, number> {
  let recent = 0;
  let waiting = 0;
  let working = 0;
  let done = 0;
  for (const item of items) {
    if (isNowItem(item, nowMs)) recent++;
    if (item.status === "waiting") waiting++;
    else if (item.status === "working") working++;
    else if (item.status === "done") done++;
  }
  return { recent, waiting, working, done, all: items.length };
}

export function filterCockpitItems(
  items: readonly CockpitItem[],
  filter: CockpitFilter,
  nowMs: number,
): CockpitItem[] {
  switch (filter) {
    case "recent":
      return items.filter((item) => isNowItem(item, nowMs));
    case "waiting":
      return items.filter((item) => item.status === "waiting");
    case "working":
      return items.filter((item) => item.status === "working");
    case "done":
      return items.filter((item) => item.status === "done");
    case "all":
      return [...items];
  }
}

export function defaultCockpitFilter(items: readonly CockpitItem[], nowMs: number): CockpitFilter {
  const c = cockpitCounts(items, nowMs);
  if (c.waiting > 0) return "waiting";
  if (c.recent > 0) return "recent";
  return "all";
}

const AGE_NOW = N_("<1m");
const AGE_MIN = N_("{n}m");
const AGE_HOUR = N_("{n}h");
const AGE_DAY = N_("{n}d");

export function formatAge(
  updatedAtMs: number,
  nowMs: number,
  tr: (key: string, vars?: Record<string, string | number>) => string,
): string {
  const diffMin = Math.max(0, Math.floor((nowMs - updatedAtMs) / 60_000));
  if (diffMin < 1) return tr(AGE_NOW);
  if (diffMin < 60) return tr(AGE_MIN, { n: diffMin });
  const diffH = Math.floor(diffMin / 60);
  if (diffH < 24) return tr(AGE_HOUR, { n: diffH });
  const diffD = Math.floor(diffH / 24);
  return tr(AGE_DAY, { n: diffD });
}

const ALLOW_WORDS = new Set(["evet", "yes", "y", "e", "ok", "onay", "onayla", "allow", "tamam"]);
const DENY_WORDS = new Set(["hayır", "hayir", "no", "n", "h", "red", "reddet", "deny", "iptal"]);

export function parseQuickApprovalText(raw: string): "allow" | "deny" | null {
  const norm = raw.trim().toLocaleLowerCase("tr");
  if (!norm) return null;
  if (ALLOW_WORDS.has(norm)) return "allow";
  if (DENY_WORDS.has(norm)) return "deny";
  return null;
}

export function statusPillSummary(
  items: readonly CockpitItem[],
  effectiveState: BotStateName,
): { tone: "working" | "waiting" | "done" | "error" | "idle"; key: string } {
  if (items.some((x) => x.status === "working")) return { tone: "working", key: N_("Working") };
  if (items.some((x) => x.pendingRequestId || (x.live && x.status === "waiting"))) {
    return { tone: "waiting", key: N_("Waiting") };
  }
  switch (effectiveState) {
    case "working":
    case "searching":
      return { tone: "working", key: N_("Working") };
    case "thinking":
      return { tone: "working", key: N_("Thinking") };
    case "approval":
    case "question":
      return { tone: "waiting", key: N_("Waiting") };
    case "error":
    case "ratelimit":
      return { tone: "error", key: N_("Error") };
    case "finished":
      return { tone: "done", key: N_("Finished") };
    default:
      if (items.some((x) => x.status === "waiting")) return { tone: "waiting", key: N_("Waiting") };
      if (items.length > 0) return { tone: "done", key: N_("Finished") };
      return { tone: "idle", key: N_("Idle") };
  }
}
