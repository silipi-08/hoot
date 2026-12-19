// Cockpit view: vertical 48-hour session inbox + quick reply bar + status pill.
// Shown via the Cockpit tab right after Home in the island header.

import { h, svg, clear, dot } from "./dom";
import { ICONS } from "./icons";
import type { ViewActions, ViewHost } from "./views";
import { Bridge } from "../core/bridge";
import {
  cockpitCounts, defaultCockpitFilter, filterCockpitItems, formatAge, mergeCockpitSessions,
  parseQuickApprovalText, statusPillSummary,
  type CockpitApprovalLike, type CockpitDiskSession, type CockpitFilter, type CockpitItem,
} from "../core/cockpit";
import { Sound } from "../core/sound";
import { State } from "../core/state";
import { language, N_, t, tl } from "../i18n/i18n";

const REFRESH_TTL_MS = 15_000;

const FILTERS: { id: CockpitFilter; label: string; dotColor?: string }[] = [
  { id: "recent", label: N_("Now"), dotColor: "#EAB308" },
  { id: "waiting", label: N_("Waiting"), dotColor: "#E11D48" },
  { id: "working", label: N_("Working"), dotColor: "#3B82F6" },
  { id: "done", label: N_("Finished"), dotColor: "#22C55E" },
  { id: "all", label: N_("All") },
];

function firstMeaningfulLine(text: string): string {
  const line = text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l.length > 0 && !l.startsWith("```"));
  const cleaned = (line ?? text).replace(/\s+/g, " ").trim();
  return cleaned.length > 140 ? `${cleaned.slice(0, 139)}…` : cleaned;
}

export function buildCockpit(actions: ViewActions): ViewHost {
  const statusText = h("span", { class: "cockpit-status-text" });
  const statusPill = h("button", {
    class: "cockpit-status-pill",
    type: "button",
    onclick: () => {
      if (State.pendingApproval) {
        actions.setView(State.pendingApproval.questions ? "question" : "approval");
      } else {
        actions.blip();
        input.focus();
      }
    },
  }, h("span", { class: "cockpit-owl-slot" }), statusText);

  const chipDot = dot("#3B9EFF", 7);
  const chipLabel = h("span", { class: "cockpit-chip-text" });
  const targetChip = h("button", {
    class: "cockpit-target-chip",
    type: "button",
    title: tl("Clear target"),
    onclick: () => {
      State.cockpitSelectedKey = null;
      State.notify();
    },
  }, chipDot, h("span", { class: "cockpit-chip-arrow", text: "→" }), chipLabel);

  const input = h("input", {
    type: "text",
    class: "cockpit-input",
    placeholder: tl("Write your reply…"),
    spellcheck: "false",
  }) as HTMLInputElement;

  const replyWrap = h("div", { class: "cockpit-reply-wrap" }, targetChip, input);
  const sendBtn = h("button", {
    class: "cockpit-send-btn",
    type: "button",
    title: tl("Send reply"),
    onclick: () => void submit(),
  }, svg(ICONS.paperPlane, 16, { stroke: 1.8 }));

  const topBar = h("div", { class: "cockpit-top" }, statusPill, replyWrap, sendBtn);
  const divider = h("div", { class: "cockpit-divider" });
  const filterBar = h("div", { class: "cockpit-filters" });
  const listEl = h("div", { class: "cockpit-list" });
  const footer = h(
    "div",
    { class: "cockpit-footer" },
    h("span", { class: "cockpit-footer-note", text: tl("Last 48 hours · Esc to close") }),
    h(
      "button",
      {
        class: "cockpit-close-btn",
        type: "button",
        onclick: () => actions.collapse(),
      },
      svg(ICONS.xmark, 11),
      h("span", { text: tl("Close tab") }),
    ),
  );

  const body = h("div", { class: "cockpit" }, topBar, divider, filterBar, listEl, footer);
  const el = h("div", { class: "view cockpit-view" }, body);

  let diskSessions: CockpitDiskSession[] = [];
  let lastFetchMs = 0;
  let fetching = false;
  const sendingIds = new Set<string>();
  let rowErrors = new Map<string, string>();
  let lastRenderKey = "";
  let cachedItems: CockpitItem[] = [];

  async function refreshDisk(force = false) {
    if (fetching) return;
    const now = Date.now();
    if (!force && now - lastFetchMs < REFRESH_TTL_MS) return;
    fetching = true;
    try {
      const list = await Bridge.recentSessions(48);
      diskSessions = list;
      lastFetchMs = Date.now();
      State.notify();
    } finally {
      fetching = false;
    }
  }

  function currentItems(nowMs = Date.now()): CockpitItem[] {
    const toApproval = (a: NonNullable<typeof State.pendingApproval>): CockpitApprovalLike => ({
      requestId: a.requestId,
      sessionId: a.sessionId,
      pillId: a.pillId,
      tool: a.tool,
      command: a.command,
      hasQuestions: Boolean(a.questions?.length),
    });
    const merged = mergeCockpitSessions({
      liveSessions: State.liveSessions.values(),
      diskSessions,
      pendingApproval: State.pendingApproval ? toApproval(State.pendingApproval) : null,
      approvalQueue: State.approvalQueue.map(toApproval),
      sendingIds,
      nowMs,
      windowHours: 48,
    });
    for (const item of merged) {
      const err = rowErrors.get(item.key);
      if (err && !item.sending) {
        item.status = "error";
        item.subtitle = err;
      }
    }
    cachedItems = merged;
    return merged;
  }

  function selectedItem(items: readonly CockpitItem[]): CockpitItem | null {
    if (State.cockpitSelectedKey) {
      const hit = items.find((x) => x.key === State.cockpitSelectedKey);
      if (hit) return hit;
    }
    return items.find((x) => x.status === "waiting") ?? items[0] ?? null;
  }

  function jumpToItem(item: CockpitItem) {
    if (item.sourceKind !== "other") {
      void Bridge.openCockpitSession(item.sourceKind, item.sessionId, item.bridgeSessionId, item.cwd);
      return;
    }
    if (item.sessionId || item.cwd) {
      void Bridge.openSession(item.sessionId, item.cwd);
      return;
    }
    State.setFocus(item.agentId);
    actions.openTarget();
  }

  async function submit() {
    const items = cachedItems.length > 0 ? cachedItems : currentItems();
    const target = selectedItem(items);
    const text = input.value.trim();

    if (!target) {
      if (text) actions.setView("prompt");
      return;
    }

    if (target.pendingRequestId) {
      if (State.pendingApproval?.requestId === target.pendingRequestId) {
        if (State.pendingApproval.questions?.length === 1 && text) {
          input.value = "";
          actions.holdOpen(false);
          actions.answer({ [State.pendingApproval.questions[0].question]: text });
          return;
        }
        const decision = parseQuickApprovalText(text);
        if (decision) {
          input.value = "";
          actions.holdOpen(false);
          actions.decide(decision);
          return;
        }
      }
      actions.setView(target.hasQuestions ? "question" : "approval");
      return;
    }

    if (!text) return;

    if (!target.canResume || !target.sessionId) {
      jumpToItem(target);
      return;
    }

    const sid = target.sessionId;
    const key = target.key;
    const replySource = target.sourceKind === "antigravity-cli" ? "antigravity-cli" : undefined;
    input.value = "";
    rowErrors.delete(key);
    sendingIds.add(sid);
    Sound.play("send");
    State.recordLiveSession({
      key,
      sessionId: sid,
      agentId: target.agentId,
      title: target.title,
      project: target.project,
      cwd: target.cwd,
      color: target.badgeColor,
      status: "working",
      lastLine: text,
      isClaude: target.sourceKind === "claude" || target.sourceKind === "claude-desktop",
      isDesktop: target.isDesktop,
      sourceKind: target.sourceKind,
      live: true,
    });
    State.cockpitSelectedKey = key;
    State.notify();

    try {
      const reply = await Bridge.cockpitReply(sid, target.cwd, text, false, replySource);
      const summary = firstMeaningfulLine(reply);
      const asks = summary.endsWith("?");
      State.recordLiveSession({
        key,
        sessionId: sid,
        agentId: target.agentId,
        title: target.title,
        project: target.project,
        cwd: target.cwd,
        color: target.badgeColor,
        status: asks ? "waiting" : "done",
        lastLine: summary,
        isClaude: target.sourceKind === "claude" || target.sourceKind === "claude-desktop",
        isDesktop: target.isDesktop,
        sourceKind: target.sourceKind,
        live: asks,
      });
      Sound.play("finish");
      void refreshDisk(true);
    } catch (err) {
      const msg = String(err).replace(/^Error:\s*/, "");
      rowErrors.set(key, msg);
      State.recordLiveSession({
        key,
        sessionId: sid,
        agentId: target.agentId,
        title: target.title,
        project: target.project,
        cwd: target.cwd,
        color: target.badgeColor,
        status: "error",
        lastLine: msg,
        isClaude: target.sourceKind === "claude" || target.sourceKind === "claude-desktop",
        isDesktop: target.isDesktop,
        sourceKind: target.sourceKind,
        live: false,
      });
      Sound.play("error");
    } finally {
      sendingIds.delete(sid);
      if (!input.value.trim() && document.activeElement !== input) actions.holdOpen(false);
      State.notify();
    }
  }

  input.addEventListener("focus", () => {
    actions.keyboard(true);
    actions.holdOpen(true);
  });
  input.addEventListener("blur", () => {
    if (!input.value.trim()) actions.holdOpen(false);
    actions.keyboard(false);
  });
  input.addEventListener("input", () => {
    actions.holdOpen(document.activeElement === input || input.value.trim().length > 0);
  });
  input.addEventListener("keydown", (e) => {
    const ke = e as KeyboardEvent;
    if (ke.key === "Enter") {
      ke.preventDefault();
      void submit();
    } else if (ke.key === "Escape") {
      ke.preventDefault();
      input.blur();
      actions.holdOpen(false);
      actions.collapse();
    }
    ke.stopPropagation();
  });

  function badgeNode(item: CockpitItem): HTMLElement {
    const cls = `cockpit-badge ${item.status}`;
    if (item.status === "waiting") return h("span", { class: cls, text: "!" });
    if (item.status === "done") return h("span", { class: cls }, svg(ICONS.check, 11, { stroke: 2.6 }));
    if (item.status === "error") return h("span", { class: cls }, svg(ICONS.xmark, 10));
    return h("span", { class: cls }, h("i", { class: "cockpit-pulse" }));
  }

  function sync() {
    if (State.mode === "expanded" && State.view === "cockpit") {
      void refreshDisk(false);
    }
    const nowMs = Date.now();
    const items = currentItems(nowMs);
    const counts = cockpitCounts(items, nowMs);
    const activeFilter: CockpitFilter = State.cockpitFilter ?? defaultCockpitFilter(items, nowMs);
    const visible = filterCockpitItems(items, activeFilter, nowMs);
    const sel = selectedItem(items);
    if (sel && !State.cockpitSelectedKey) State.cockpitSelectedKey = sel.key;

    const pill = statusPillSummary(items, State.effectiveState);
    statusPill.dataset.tone = pill.tone;
    statusText.textContent = t(pill.key).toLocaleLowerCase(language());

    if (sel) {
      targetChip.style.display = "inline-flex";
      chipDot.style.background = sel.badgeColor;
      chipLabel.textContent = sel.title;
      targetChip.title = sel.project ? `${sel.project} — ${sel.title}` : sel.title;
    } else {
      targetChip.style.display = "none";
    }
    sendBtn.disabled = sel ? sendingIds.has(sel.sessionId ?? "") : false;

    const renderKey = [
      language(),
      activeFilter,
      sel?.key ?? "",
      JSON.stringify(counts),
      visible.map((x) => `${x.key}:${x.status}:${x.title}:${x.subtitle}:${Math.floor(x.updatedAt / 60_000)}:${x.sending}`).join("|"),
    ].join("~");
    if (renderKey === lastRenderKey) return;
    lastRenderKey = renderKey;

    clear(filterBar);
    for (const f of FILTERS) {
      const btn = h(
        "button",
        {
          type: "button",
          class: activeFilter === f.id ? "cockpit-filter on" : "cockpit-filter",
          onclick: () => {
            actions.blip();
            State.cockpitFilter = f.id;
            State.notify();
          },
        },
        f.dotColor ? dot(f.dotColor, 7) : null,
        h("span", { text: `${t(f.label)} ${counts[f.id]}` }),
      );
      filterBar.append(btn);
    }

    clear(listEl);
    if (visible.length === 0) {
      listEl.append(h("div", { class: "cockpit-empty", text: tl("No sessions in the last 48 hours.") }));
      return;
    }

    for (const item of visible) {
      const isSelected = sel?.key === item.key;
      const age = formatAge(item.updatedAt, nowMs, t);
      const subClass = item.status === "waiting" || item.status === "error" ? "cockpit-row-sub alert" : "cockpit-row-sub";
      const row = h(
        "div",
        {
          class: isSelected ? "cockpit-row selected" : "cockpit-row",
          onclick: () => {
            actions.blip();
            State.cockpitSelectedKey = item.key;
            State.notify();
            input.focus();
          },
          ondblclick: () => {
            if (item.pendingRequestId) {
              actions.setView(item.hasQuestions ? "question" : "approval");
            }
          },
        },
        badgeNode(item),
        h(
          "div",
          { class: "cockpit-row-main" },
          h(
            "div",
            { class: "cockpit-row-title" },
            h("span", { class: "cockpit-title-text", text: item.title }),
            h("i", {
              class: "cockpit-agent-dot",
              style: `background:${item.badgeColor}`,
              title: item.project || item.agentId,
            }),
          ),
          h(
            "div",
            { class: subClass },
            h("span", { class: "cockpit-age", text: `${age} · ` }),
            h("span", { class: "cockpit-sub-text", text: item.subtitle || item.project }),
          ),
        ),
        h(
          "button",
          {
            type: "button",
            class: "cockpit-jump-btn",
            title: tl("Open in terminal"),
            onclick: (e) => {
              e.stopPropagation();
              actions.blip();
              jumpToItem(item);
            },
          },
          svg(ICONS.arrowUpRight, 13),
        ),
      );
      listEl.append(row);
    }
  }

  return {
    el,
    sync,
    focus() {
      input.focus();
    },
  };
}
