// Cockpit session list logic (src/core/cockpit.ts).
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  cockpitCounts,
  defaultCockpitFilter,
  filterCockpitItems,
  formatAge,
  mergeCockpitSessions,
  parseQuickApprovalText,
  statusPillSummary,
} from "../src/core/cockpit.ts";

const NOW = 1_700_000_000_000;
const MIN = 60_000;
const HOUR = 3_600_000;

function live(over = {}) {
  return {
    key: "s1",
    sessionId: "s1",
    agentId: "integration_claude",
    title: "Hoot",
    project: "HAFIZ",
    cwd: "D:\\ObsidianMEMORY\\HAFIZ",
    color: "#3B9EFF",
    status: "working",
    lastLine: "Running tests",
    updatedAt: NOW - 2 * MIN,
    isClaude: true,
    isDesktop: false,
    live: true,
    ...over,
  };
}

function disk(over = {}) {
  return {
    id: "d1",
    title: "Quil videoları",
    project: "quil",
    cwd: "D:\\proj\\quil",
    updated: Math.floor((NOW - 7 * HOUR) / 1000),
    source: "terminal",
    lastLine: "cover image delivered",
    needsReply: false,
    ...over,
  };
}

test("mergeCockpitSessions deduplicates live + disk by sessionId and drops >48h entries", () => {
  const merged = mergeCockpitSessions({
    liveSessions: [
      live({ key: "s1", sessionId: "s1", title: "HAFIZ", status: "working", updatedAt: NOW - 5 * MIN }),
      live({ key: "old-live", sessionId: "old-live", updatedAt: NOW - 50 * HOUR }),
    ],
    diskSessions: [
      disk({ id: "s1", title: "Hoot kokpit düzeni", lastLine: "Eski satır", needsReply: true }),
      disk({ id: "d2", title: "Eski disk", updated: Math.floor((NOW - 49 * HOUR) / 1000) }),
      disk({ id: "d3", title: "Diskte soru", needsReply: true, updated: Math.floor((NOW - 6 * HOUR) / 1000) }),
    ],
    pendingApproval: null,
    approvalQueue: [],
    sendingIds: new Set(),
    nowMs: NOW,
  });

  assert.equal(merged.length, 2);
  // Live working ranks before disk waiting
  assert.equal(merged[0].sessionId, "s1");
  assert.equal(merged[0].status, "working");
  assert.equal(merged[0].subtitle, "Running tests");
  // Live title was kept since it was non-empty and not equal to project ("HAFIZ")
  assert.equal(merged[1].sessionId, "d3");
  assert.equal(merged[1].status, "waiting");
});

test("mergeCockpitSessions upgrades generic project-named live session with disk title", () => {
  const merged = mergeCockpitSessions({
    liveSessions: [live({ key: "s1", sessionId: "s1", title: "HAFIZ", project: "HAFIZ" })],
    diskSessions: [disk({ id: "s1", title: "Özel başlık", source: "desktop" })],
    pendingApproval: null,
    approvalQueue: [],
    sendingIds: new Set(),
    nowMs: NOW,
  });
  assert.equal(merged[0].title, "Özel başlık");
  assert.equal(merged[0].isDesktop, true);
});

test("pendingApproval and approvalQueue promote matching sessions to waiting and rank first", () => {
  const merged = mergeCockpitSessions({
    liveSessions: [
      live({ key: "s1", sessionId: "s1", status: "working", updatedAt: NOW - MIN }),
      live({ key: "s2", sessionId: "s2", status: "done", updatedAt: NOW - 2 * MIN }),
    ],
    diskSessions: [],
    pendingApproval: { requestId: "r1", sessionId: "s2", pillId: "integration_claude", tool: "Bash", command: "Bash · rm -rf tmp", hasQuestions: true },
    approvalQueue: [{ requestId: "r2", sessionId: "s3", pillId: "agent_codex", tool: "Edit", command: "Edit · a.ts" }],
    sendingIds: new Set(),
    nowMs: NOW,
  });

  assert.equal(merged.length, 3);
  assert.equal(merged[0].pendingRequestId, "r1");
  assert.equal(merged[0].hasQuestions, true);
  assert.equal(merged[0].status, "waiting");
  assert.equal(merged[1].pendingRequestId, "r2");
  assert.equal(merged[2].sessionId, "s1");
});

test("sendingIds marks a session as working and live", () => {
  const merged = mergeCockpitSessions({
    liveSessions: [],
    diskSessions: [disk({ id: "d1", needsReply: true })],
    pendingApproval: null,
    approvalQueue: [],
    sendingIds: new Set(["d1"]),
    nowMs: NOW,
  });
  assert.equal(merged[0].status, "working");
  assert.equal(merged[0].sending, true);
  assert.equal(merged[0].live, true);
});

test("cockpitCounts, filterCockpitItems and defaultCockpitFilter categorize accurately", () => {
  const items = mergeCockpitSessions({
    liveSessions: [
      live({ key: "w1", sessionId: "w1", status: "working", updatedAt: NOW - 2 * MIN }),
      live({ key: "q1", sessionId: "q1", status: "waiting", updatedAt: NOW - 10 * MIN }),
      live({ key: "e1", sessionId: "e1", status: "error", live: false, updatedAt: NOW - 3 * HOUR }),
    ],
    diskSessions: [
      disk({ id: "d1", needsReply: false, updated: Math.floor((NOW - 10 * HOUR) / 1000) }),
    ],
    pendingApproval: null,
    approvalQueue: [],
    sendingIds: new Set(),
    nowMs: NOW,
  });

  const counts = cockpitCounts(items, NOW);
  assert.deepEqual(counts, { recent: 3, waiting: 1, working: 1, done: 1, all: 4 });
  assert.equal(filterCockpitItems(items, "waiting", NOW).length, 1);
  assert.equal(filterCockpitItems(items, "working", NOW).length, 1);
  assert.equal(filterCockpitItems(items, "done", NOW).length, 1);
  assert.equal(filterCockpitItems(items, "recent", NOW).length, 3);
  assert.equal(filterCockpitItems(items, "all", NOW).length, 4);
  assert.equal(defaultCockpitFilter(items, NOW), "waiting");
  assert.equal(defaultCockpitFilter(filterCockpitItems(items, "done", NOW), NOW), "all");
});

test("parseQuickApprovalText recognizes Turkish and English allow/deny responses", () => {
  for (const w of ["evet", "Evet", "yes", "y", "OK", "onay", "onayla", "allow", "tamam"]) {
    assert.equal(parseQuickApprovalText(w), "allow", w);
  }
  for (const w of ["hayır", "hayir", "no", "n", "red", "reddet", "deny", "iptal"]) {
    assert.equal(parseQuickApprovalText(w), "deny", w);
  }
  assert.equal(parseQuickApprovalText("başka bir şey yaz"), null);
  assert.equal(parseQuickApprovalText("   "), null);
});

test("formatAge formats minutes, hours and days", () => {
  const tr = (k, vars) =>
    k.replace(/\{(\w+)\}/g, (_, key) => String(vars?.[key] ?? ""));
  assert.equal(formatAge(NOW - 10_000, NOW, tr), "<1m");
  assert.equal(formatAge(NOW - 15 * MIN, NOW, tr), "15m");
  assert.equal(formatAge(NOW - 6 * HOUR, NOW, tr), "6h");
  assert.equal(formatAge(NOW - 30 * HOUR, NOW, tr), "1d");
});

test("statusPillSummary prioritizes working then live waiting then fallback state", () => {
  const workingList = mergeCockpitSessions({
    liveSessions: [live({ status: "working" }), live({ key: "q", sessionId: "q", status: "waiting" })],
    diskSessions: [],
    pendingApproval: null,
    approvalQueue: [],
    sendingIds: new Set(),
    nowMs: NOW,
  });
  assert.deepEqual(statusPillSummary(workingList, "idle"), { tone: "working", key: "Working" });
  assert.deepEqual(statusPillSummary([], "thinking"), { tone: "working", key: "Thinking" });
  assert.deepEqual(statusPillSummary([], "error"), { tone: "error", key: "Error" });
  assert.deepEqual(statusPillSummary([], "idle"), { tone: "idle", key: "Idle" });
});

test("mergeCockpitSessions supports Antigravity IDE and Antigravity CLI sessions", () => {
  const merged = mergeCockpitSessions({
    liveSessions: [],
    diskSessions: [
      disk({ id: "agy-ide-1", title: "Hoot düzeni", project: "Antigravity", cwd: null, source: "antigravity", needsReply: true, updated: Math.floor((NOW - 10 * MIN) / 1000) }),
      disk({ id: "agy-cli-1", title: "DAG fix", project: "Antigravity CLI", cwd: null, source: "antigravity-cli", needsReply: false, updated: Math.floor((NOW - 20 * MIN) / 1000) }),
    ],
    pendingApproval: null,
    approvalQueue: [],
    sendingIds: new Set(),
    nowMs: NOW,
  });

  assert.equal(merged.length, 2);
  assert.equal(merged[0].sessionId, "agy-ide-1");
  assert.equal(merged[0].sourceKind, "antigravity");
  assert.equal(merged[0].canResume, false);
  assert.equal(merged[0].badgeColor, "#E879F9");
  assert.equal(merged[0].status, "waiting");

  assert.equal(merged[1].sessionId, "agy-cli-1");
  assert.equal(merged[1].sourceKind, "antigravity-cli");
  assert.equal(merged[1].canResume, true);
  assert.equal(merged[1].badgeColor, "#E879F9");
  assert.equal(merged[1].status, "done");
});

test("mergeCockpitSessions propagates bridgeSessionId to disk and merged live items", () => {
  const merged = mergeCockpitSessions({
    liveSessions: [live({ key: "claude:s-live", sessionId: "s-live" })],
    diskSessions: [
      disk({ id: "s-live", source: "desktop", bridgeSessionId: "cse_live123", updated: Math.floor((NOW - 3 * MIN) / 1000) }),
      disk({ id: "s-disk", source: "desktop", bridgeSessionId: "cse_disk456", updated: Math.floor((NOW - 10 * MIN) / 1000) }),
    ],
    pendingApproval: null,
    approvalQueue: [],
    sendingIds: new Set(),
    nowMs: NOW,
  });

  assert.equal(merged.length, 2);
  assert.equal(merged[0].bridgeSessionId, "cse_live123");
  assert.equal(merged[1].bridgeSessionId, "cse_disk456");
});
