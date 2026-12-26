import { Injectable, computed, effect, signal, untracked } from "@angular/core";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { DEMO_INSIGHTS } from "./demo-insights";
import type { GroupView, Insights, Recommendations, RecommendationView, RuleView } from "./insights.types";

export type Tab = "predictions" | "patterns" | "workspaces" | "rules" | "activity" | "websites" | "forensics" | "settings";
export type Layout = "main-side" | "split" | "tri" | "full";
export type Category = "Engineering" | "Design" | "Comms" | "Personal" | "Web" | "Other";

export interface Status {
  /** Seconds since the last keyboard or mouse input (absent in sample mode). */
  idle_secs?: number;
  paused: boolean;
  current_app: string | null;
  current_started_at: string | null;
}
export interface AppTotal {
  app_id: string;
  application_name: string;
  executable_name: string;
  total_secs: number;
  sessions: number;
  /** Set by the backend; absent for sample data */
  bar_pct?: number;
}
interface UsageRaw {
  id: string;
  app_id?: string;
  application_name: string;
  window_title: string | null;
  started_at: string;
  ended_at: string;
  duration_secs: number;
}
interface AppInfoRaw {
  app_id: string;
  application_name: string;
  executable_name: string;
}
export interface AppRef {
  app_id: string;
  name: string;
  exe: string;
}
export interface Session {
  id: string;
  app_id: string;
  name: string;
  title: string | null;
  start: number;
  end: number;
  dur: number;
}
export interface Workspace {
  id: string;
  name: string;
  appIds: string[];
  urls?: string[];
  layout: Layout;
  threshold: number;
}
export interface Rule {
  id: string;
  name: string;
  enabled: boolean;
  startHour: number;
  endHour: number;
  workspaceId: string;
  boost: number;
  tested: number;
}
/** A routine: the apps you usually open one after another, in order (two or more). */
export interface Habit {
  key: string;
  apps: { id: string; name: string }[];
  /** How often the weakest step of the chain was seen. */
  count: number;
  /** How many times the first app was used. */
  total: number;
  /** Share of the time the weakest step followed (the whole chain is only as strong as this). */
  pct: number;
}
export interface Reason {
  icon: string;
  text: string;
}
export interface Ranked {
  ws: Workspace;
  confidence: number;
  reasons: Reason[];
  apps: AppRef[];
}
export interface LaunchStep {
  /** Name of the app this step opens, so the interface can show its icon. */
  app?: string;
  label: string;
  status: "pending" | "running" | "done" | "error";
}
export interface LaunchRun {
  state: "idle" | "running" | "done";
  wsName: string;
  steps: LaunchStep[];
  progress: number;
}
export interface HeatCell {
  day: number;
  hour: number;
  secs: number;
  days: number;
  intensity: number;
  category: Category | null;
  topApps: [string, number][];
}
export interface SessionGroup {
  label: string;
  items: Session[];
}

/* ---------- helpers ---------- */

interface Analysis {
  hourly: Record<string, number[]>;
  habits: Habit[];
  today: AppTotal[];
  week: {
    days: { start: number; label: string; secs: number; pct: number; today: boolean }[];
    total: number;
    change: number | null;
    apps: { name: string; secs: number; change: string }[];
  };
  heat: Omit<HeatCell, "category">[][];
}
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const CATEGORY_COLORS: Record<Category, string> = {
  Engineering: "#5f7896",
  Design: "#9a82a6",
  Comms: "#c4a26a",
  Personal: "#7f9e88",
  Web: "#6fa2ad",
  Other: "#a1a1a6",
};

const CATEGORY_RULES: [Category, string[]][] = [
  ["Engineering", ["code", "studio", "terminal", "powershell", "cmd", "ghostty", "git", "idea", "pycharm", "rider", "docker", "postman", "sublime", "vim", "devenv", "wsl", "bash"]],
  ["Design", ["figma", "photoshop", "illustrator", "sketch", "blender", "canva", "affinity", "premiere", "davinci"]],
  ["Comms", ["slack", "teams", "zoom", "outlook", "discord", "whatsapp", "telegram", "mail", "skype", "thunderbird"]],
  ["Personal", ["spotify", "music", "obsidian", "kindle", "vlc", "netflix", "steam", "onenote", "notion"]],
  ["Web", ["chrome", "edge", "firefox", "brave", "opera", "browser"]],
];

export function categoryOf(name: string): Category {
  const n = name.toLowerCase();
  for (const [cat, keys] of CATEGORY_RULES) if (keys.some((k) => n.includes(k))) return cat;
  return "Other";
}

export function fmtDuration(secs: number): string {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = Math.floor(secs % 60);
  if (h > 0) return `${h}h ${String(m).padStart(2, "0")}m`;
  if (m > 0) return `${m}m ${String(s).padStart(2, "0")}s`;
  return `${s}s`;
}
export function fmtClock(secs: number): string {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = Math.floor(secs % 60);
  const mm = String(m).padStart(2, "0");
  const ss = String(s).padStart(2, "0");
  return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
}
export function fmtTime(ms: number): string {
  return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}
export function fmtHour(h: number): string {
  return `${String(h).padStart(2, "0")}:00`;
}

function load<T>(key: string, fallback: T): T {
  try {
    const s = localStorage.getItem(key);
    return s ? (JSON.parse(s) as T) : fallback;
  } catch {
    return fallback;
  }
}
function save(key: string, value: unknown): void {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    /* storage unavailable: settings last for this session only */
  }
}
const uid = () => Math.random().toString(36).slice(2, 9);
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** 0 to 1: how typical `hour` is for an app, given its seconds of use per hour. Same maths as recommender.rs. */
function hourAffinity(v: number[] | undefined, hour: number): number {
  if (!v) return 0;
  const smooth = (h: number) => v[h] + 0.5 * (v[(h + 23) % 24] + v[(h + 1) % 24]);
  const peak = Math.max(...v.map((_, h) => smooth(h)));
  return peak > 0 ? Math.min(1, smooth(hour % 24) / peak) : 0;
}

/* ---------- sample data (clearly labelled in the UI) ---------- */

const DEMO_APPS: AppRef[] = [
  { app_id: "demo-code", name: "Visual Studio Code", exe: "Code.exe" },
  { app_id: "demo-term", name: "Windows Terminal", exe: "WindowsTerminal.exe" },
  { app_id: "demo-chrome", name: "Google Chrome", exe: "chrome.exe" },
  { app_id: "demo-figma", name: "Figma", exe: "Figma.exe" },
  { app_id: "demo-slack", name: "Slack", exe: "slack.exe" },
  { app_id: "demo-zoom", name: "Zoom", exe: "Zoom.exe" },
  { app_id: "demo-spotify", name: "Spotify", exe: "Spotify.exe" },
  { app_id: "demo-obsidian", name: "Obsidian", exe: "Obsidian.exe" },
];
const DEMO_TITLES: Record<string, string> = {
  "demo-code": "workspace-engine.service.ts - core-api",
  "demo-term": "npm run tauri dev",
  "demo-chrome": "Angular signals guide - Google Chrome",
  "demo-figma": "Design system v3 - Figma",
  "demo-slack": "#eng-platform - Slack",
  "demo-zoom": "Weekly design sync",
  "demo-spotify": "Focus Flow",
  "demo-obsidian": "Reading notes - Obsidian",
};
const DEMO_BLOCKS = [
  { from: 9, to: 12, weekdayOnly: true, minutes: [18, 45], cycle: ["demo-code", "demo-term", "demo-chrome", "demo-code"] },
  { from: 13.5, to: 15.25, weekdayOnly: true, minutes: [6, 20], cycle: ["demo-slack", "demo-figma", "demo-zoom", "demo-figma"] },
  { from: 16, to: 17, weekdayOnly: true, minutes: [3, 10], cycle: ["demo-slack", "demo-chrome", "demo-slack"] },
  { from: 20.5, to: 22, weekdayOnly: false, minutes: [8, 25], cycle: ["demo-obsidian", "demo-spotify", "demo-chrome"] },
];

function genDemo(nowMs: number): Session[] {
  let seed = 42;
  const rand = () => (seed = (seed * 1664525 + 1013904223) % 4294967296) / 4294967296;
  const out: Session[] = [];
  let n = 0;
  for (let back = 20; back >= 0; back--) {
    const day = new Date(nowMs);
    day.setHours(0, 0, 0, 0);
    day.setDate(day.getDate() - back);
    const weekend = day.getDay() === 0 || day.getDay() === 6;
    for (const b of DEMO_BLOCKS) {
      if ((b.weekdayOnly && weekend) || rand() < 0.12) continue;
      let t = day.getTime() + b.from * 3600000 + Math.floor(rand() * 10) * 60000;
      const end = Math.min(day.getTime() + b.to * 3600000, nowMs - 60000);
      let i = 0;
      while (t < end) {
        const id = b.cycle[i++ % b.cycle.length];
        const app = DEMO_APPS.find((a) => a.app_id === id)!;
        const mins = b.minutes[0] + rand() * (b.minutes[1] - b.minutes[0]);
        const dur = Math.min(Math.round(mins * 60), Math.floor((end - t) / 1000));
        if (dur < 30) break;
        out.push({ id: "demo-" + n++, app_id: id, name: app.name, title: DEMO_TITLES[id], start: t, end: t + dur * 1000, dur });
        t += dur * 1000 + Math.floor(5000 + rand() * 55000);
      }
    }
  }
  return out;
}

const DEMO_WORKSPACES: Workspace[] = [
  { id: "dw1", name: "Deep engineering flow", appIds: ["demo-code", "demo-term", "demo-chrome"], layout: "main-side", threshold: 80 },
  { id: "dw2", name: "Design sync", appIds: ["demo-figma", "demo-slack", "demo-zoom"], layout: "tri", threshold: 75 },
  { id: "dw3", name: "Wind down and reading", appIds: ["demo-obsidian", "demo-spotify"], layout: "split", threshold: 70 },
];

/* ---------- the store ---------- */

@Injectable({ providedIn: "root" })
export class WorkspaceEngineService {
  /** Real application icons (data URLs) from the backend, by app id. Empty in sample mode. */
  appIcons = signal<Record<string, string>>({});
  /** The same icons looked up by app name, which is what the glyph component has. */
  iconByName = computed(() => {
    const icons = this.appIcons();
    const map = new Map<string, string>();
    if (this.demo()) return map;
    for (const a of this.apps()) {
      const url = icons[a.app_id];
      if (url) map.set(a.name, url);
    }
    return map;
  });
  async loadIcons(): Promise<void> {
    if (this.demo()) return;
    try {
      this.appIcons.set(await invoke<Record<string, string>>("get_app_icons"));
    } catch {
      /* not running inside the app: letter icons are used */
    }
  }

  activeTab = signal<Tab>("predictions");
  commandPaletteOpen = signal(false);
  simHour = signal<number | null>(null);
  demo = signal(false);
  toast = signal("");
  now = signal(Date.now());
  offline = signal(false);
  autostart = signal(false);
  exporting = signal(false);
  selectedWsId = signal<string | null>(null);
  snoozed = signal<Record<string, number>>({});
  launch = signal<LaunchRun>({ state: "idle", wsName: "", steps: [], progress: 0 });
  analysing = signal(false);

  private realStatus = signal<Status>({ paused: false, current_app: null, current_started_at: null });
  private realToday = signal<AppTotal[]>([]);
  private realApps = signal<AppRef[]>([]);
  private realSessions = signal<Session[]>([]);
  private demoSessions = signal<Session[]>([]);
  private demoPaused = signal(false);
  private demoStart = 0;
  private realWorkspaces = signal<Workspace[]>(load<Workspace[]>("pt.workspaces", []));
  private demoWorkspaces = signal<Workspace[]>([]);
  private realInsights = signal<Insights | null>(null);
  private realRecs = signal<Recommendations | null>(null);
  private realRules = signal<Rule[]>(load<Rule[]>("pt.rules", []));
  private demoRules = signal<Rule[]>([]);

  private listAppsFailed = false;
  private timers: ReturnType<typeof setInterval>[] = [];
  private toastTimer?: ReturnType<typeof setTimeout>;

  constructor() {
    effect(() => save("pt.workspaces", this.realWorkspaces()));
    effect(() => save("pt.rules", this.realRules()));
    // Re-ask the recommender when the time-of-day preview changes.
    effect(() => {
      this.simHour();
      untracked(() => void this.refreshRecs());
    });
  }

  /* ----- derived: data sources ----- */

  status = computed<Status>(() =>
    this.demo()
      ? {
          paused: this.demoPaused(),
          current_app: this.demoPaused() ? null : "Visual Studio Code",
          current_started_at: this.demoPaused() ? null : new Date(this.demoStart).toISOString(),
        }
      : this.realStatus(),
  );
  sessions = computed(() => (this.demo() ? this.demoSessions() : this.realSessions()));
  workspaces = computed(() => (this.demo() ? this.demoWorkspaces() : this.realWorkspaces()));
  rules = computed(() => (this.demo() ? this.demoRules() : this.realRules()));

  /** Mined app combinations, persona and evaluation from the backend (fixed sample data in demo mode). */
  insights = computed<Insights | null>(() => (this.demo() ? DEMO_INSIGHTS : this.realInsights()));
  /** Apps worth opening next. In demo mode a small mirror of recommender.rs runs on the sample data. */
  recs = computed<Recommendations | null>(() => (this.demo() ? this.demoRecs() : this.realRecs()));

  apps = computed<AppRef[]>(() => {
    const map = new Map<string, AppRef>();
    for (const a of this.demo() ? DEMO_APPS : this.realApps()) map.set(a.app_id, a);
    for (const s of this.sessions()) if (!map.has(s.app_id)) map.set(s.app_id, { app_id: s.app_id, name: s.name, exe: "" });
    return [...map.values()];
  });
  nameById = computed(() => new Map(this.apps().map((a) => [a.app_id, a.name])));
  idByName = computed(() => new Map(this.apps().map((a) => [a.name, a.app_id])));

  today = computed<AppTotal[]>(() => (this.demo() ? this.analysis().today : this.realToday()));
  totalToday = computed(() => this.today().reduce((sum, a) => sum + a.total_secs, 0));

  elapsed = computed(() => {
    const started = this.status().current_started_at;
    return started ? Math.max(0, Math.floor((this.now() - Date.parse(started)) / 1000)) : 0;
  });

  sessionsNewestFirst = computed(() => [...this.sessions()].sort((a, b) => b.start - a.start).slice(0, 60));
  sessionGroups = computed<SessionGroup[]>(() => {
    const groups: SessionGroup[] = [];
    for (const s of this.sessionsNewestFirst()) {
      const label = this.dayLabel(s.start);
      const last = groups[groups.length - 1];
      if (last && last.label === label) last.items.push(s);
      else groups.push({ label, items: [s] });
    }
    return groups;
  });

  /* ----- derived: behaviour ----- */

  minute = computed(() => Math.floor(this.now() / 60000));
  ctxHour = computed(() => this.simHour() ?? new Date(this.minute() * 60000).getHours());
  curId = computed(() => {
    const n = this.status().current_app;
    return n ? (this.idByName().get(n) ?? "name:" + n) : null;
  });

  /** Calculated by the backend (intelligence/analysis.rs). */
  readonly analysis = signal<Analysis>({ hourly: {}, habits: [], heat: [], today: [], week: { days: [], total: 0, change: null, apps: [] } });
  private loadAnalysis = effect(() => {
    const sessions = this.sessions(); // run again when sessions change
    const sample = this.demo()
      ? sessions.map((s) => ({ app_id: s.app_id, name: s.name, start: Math.round(s.start), end: Math.round(s.end) }))
      : null;
    void invoke<Analysis>("usage_analysis", { sample })
      .then((a) => this.analysis.set(a))
      .catch(() => {});
  });
  private appHourly = computed(() => new Map(Object.entries(this.analysis().hourly)));
  habits = computed<Habit[]>(() => this.analysis().habits);
  heatRows = computed<HeatCell[][]>(() =>
    this.analysis().heat.map((row) => row.map((c) => ({ ...c, category: c.topApps.length ? categoryOf(c.topApps[0][0]) : null }))),
  );

  /** Scores and reasons come from the backend; here they are only joined to what is shown. */
  private ranks = signal<{ id: string; confidence: number; reasons: Reason[] }[]>([]);
  private rankRequest = 0;
  private loadRanks = effect(() => {
    this.analysis(); // rank again after each new analysis
    const current = this.curId();
    const args = {
      workspaces: this.workspaces(),
      rules: this.rules(),
      current,
      currentName: current ? (this.nameById().get(current) ?? null) : null,
      hour: this.ctxHour(),
      hourLabel: fmtHour(this.ctxHour()),
    };
    const request = ++this.rankRequest;
    void invoke<{ id: string; confidence: number; reasons: Reason[] }[]>("rank_workspaces", args)
      .then((r) => request === this.rankRequest && this.ranks.set(r))
      .catch(() => {});
  });
  private rankedAll = computed<Ranked[]>(() => {
    const names = this.nameById();
    const appMap = new Map(this.apps().map((a) => [a.app_id, a]));
    const byId = new Map(this.workspaces().map((w) => [w.id, w]));
    return this.ranks().flatMap(({ id, confidence, reasons }) => {
      const ws = byId.get(id);
      if (!ws) return [];
      const apps = ws.appIds.map((a) => appMap.get(a) ?? { app_id: a, name: names.get(a) ?? "Unknown app", exe: "" });
      return [{ ws, confidence, reasons, apps }];
    });
  });

  visibleRanked = computed(() => {
    const nowMs = this.minute() * 60000;
    const snoozed = this.snoozed();
    return this.rankedAll().filter((r) => (snoozed[r.ws.id] ?? 0) <= nowMs);
  });
  hero = computed(() => this.visibleRanked()[0] ?? null);
  secondary = computed(() => this.visibleRanked().slice(1, 4));
  eligible = computed(() => {
    const h = this.hero();
    return !!h && h.confidence >= h.ws.threshold;
  });
  strongMatches = computed(() => this.visibleRanked().filter((r) => r.confidence >= 70).length);
  activeRules = computed(() => this.rules().filter((r) => r.enabled).length);
  selectedWs = computed(() => this.workspaces().find((w) => w.id === this.selectedWsId()) ?? this.workspaces()[0] ?? null);

  /** Keep in step with recommender.rs and insights.rs (scoring and reason texts). Used for sample data only. */
  private demoRecs = computed<Recommendations>(() => {
    const ins = DEMO_INSIGHTS;
    const hour = this.ctxHour();
    const sessions = this.demoSessions();
    const nowMs = this.minute() * 60000;
    const context = new Set<string>();
    for (const s of sessions) if (s.end >= nowMs - 30 * 60000) context.add(s.app_id);
    if (!this.demoPaused()) context.add("demo-code");

    const hourly = this.appHourly();
    const counts = new Map<string, number>();
    for (const s of sessions) counts.set(s.app_id, (counts.get(s.app_id) ?? 0) + 1);
    const maxCount = Math.max(1, ...counts.values());
    const view = (a: AppRef) => ({ app_id: a.app_id, name: a.name, category: categoryOf(a.name) });
    const w = ins.weights;

    const items: RecommendationView[] = DEMO_APPS.filter((a) => !context.has(a.app_id))
      .map((a) => {
        let rule: RuleView | null = null;
        for (const r of ins.rules) {
          if (!r.antecedent.every((x) => context.has(x.app_id)) || !r.consequent.some((x) => x.app_id === a.app_id)) continue;
          if (!rule || r.confidence > rule.confidence || (r.confidence === rule.confidence && r.lift > rule.lift)) rule = r;
        }
        const time = hourAffinity(hourly.get(a.app_id), hour);
        const pop = (counts.get(a.app_id) ?? 0) / maxCount;
        const score = w.rules * (rule?.confidence ?? 0) + w.time * time + w.popularity * pop;
        const reasons: string[] = [];
        if (rule) {
          const with_ = rule.antecedent.map((x) => x.name).join(" + ");
          reasons.push(`Opened in ${Math.round(rule.confidence * 100)}% of the work sessions that include ${with_} (${rule.lift.toFixed(1)}x more often than chance)`);
        }
        if (time >= 0.5) reasons.push(`Usually active around ${fmtHour(hour)}`);
        if (!reasons.length) reasons.push(pop >= 0.5 ? "One of your most-used apps" : "Matches your overall habits");
        return { app: view(a), score, reasons };
      })
      .filter((x) => x.score > 0)
      .sort((a, b) => b.score - a.score || a.app.app_id.localeCompare(b.app.app_id))
      .slice(0, 5);

    const byId = new Map(DEMO_APPS.map((a) => [a.app_id, a]));
    return { ready: true, hour, context: [...context].flatMap((id) => (byId.has(id) ? [view(byId.get(id)!)] : [])), items };
  });

  /* ----- lifecycle and polling ----- */

  /** False while the window is hidden to the tray or minimised. Polling and animation pause then. */
  visible = signal(true);
  private unlistenVisible?: UnlistenFn;
  private stopped = false;
  private onDocVisibility = () => this.setVisible(!document.hidden);

  start(): void {
    this.stopped = false;
    this.refreshAll();
    invoke<boolean>("get_autostart").then((v) => this.autostart.set(v)).catch(() => {});
    this.startTimers();

    // Rust emits "window-visible" when the window is hidden to / restored from the tray.
    listen<boolean>("window-visible", (e) => this.setVisible(e.payload))
      .then((un) => (this.stopped ? un() : (this.unlistenVisible = un)))
      .catch(() => {});
    document.addEventListener("visibilitychange", this.onDocVisibility);
    // Autostart launches hidden (--hidden), so ask for the real state once.
    invoke<boolean>("window_visible").then((v) => this.setVisible(v)).catch(() => {});
  }
  stop(): void {
    this.stopped = true;
    this.stopTimers();
    this.unlistenVisible?.();
    this.unlistenVisible = undefined;
    document.removeEventListener("visibilitychange", this.onDocVisibility);
  }

  private setVisible(v: boolean): void {
    if (v === this.visible()) return;
    this.visible.set(v);
    document.documentElement.classList.toggle("paused", !v);
    if (v) {
      this.now.set(Date.now());
      this.refreshAll();
      this.startTimers();
    } else {
      this.stopTimers();
    }
  }

  private refreshAll(): void {
    void this.loadIcons();
    this.refreshLight();
    this.refreshSessions();
    this.refreshInsights();
    this.refreshRecs();
  }
  private startTimers(): void {
    if (this.timers.length) return;
    this.timers.push(setInterval(() => this.now.set(Date.now()), 1000));
    this.timers.push(setInterval(() => this.refreshLight(), 3000));
    this.timers.push(setInterval(() => this.refreshSessions(), 30000));
    this.timers.push(setInterval(() => this.refreshInsights(), 30000));
    this.timers.push(setInterval(() => this.refreshRecs(), 4000));
    this.timers.push(setInterval(() => this.loadIcons(), 60000));
  }
  private stopTimers(): void {
    this.timers.forEach(clearInterval);
    this.timers = [];
  }

  async refreshLight(): Promise<void> {
    if (this.demo()) return;
    try {
      const [status, today] = await Promise.all([invoke<Status>("status"), invoke<AppTotal[]>("today_summary")]);
      let apps: AppRef[] = [];
      if (!this.listAppsFailed) {
        try {
          const raw = await invoke<AppInfoRaw[]>("list_apps");
          apps = raw.map((a) => ({ app_id: a.app_id, name: a.application_name, exe: a.executable_name }));
        } catch {
          this.listAppsFailed = true;
        }
      }
      if (!apps.length) apps = today.map((t) => ({ app_id: t.app_id, name: t.application_name, exe: t.executable_name }));
      this.realStatus.set(status);
      this.realToday.set(today);
      this.realApps.set(apps);
      this.offline.set(false);
    } catch {
      this.offline.set(true);
    }
  }

  private toSessions(raw: UsageRaw[]) {
    const idByName = new Map(this.realApps().map((a) => [a.name, a.app_id]));
    return raw.map((r) => ({
      id: r.id,
      app_id: r.app_id ?? idByName.get(r.application_name) ?? "name:" + r.application_name,
      name: r.application_name,
      title: r.window_title,
      start: Date.parse(r.started_at),
      end: Date.parse(r.ended_at),
      dur: r.duration_secs,
    }));
  }

  usageDays(): Promise<string[]> {
    return invoke<string[]>("usage_days");
  }

  async usageOnDay(day: string) {
    return this.toSessions(await invoke<UsageRaw[]>("usage_on_day", { day }));
  }

  async refreshSessions(): Promise<void> {
    if (this.demo()) return;
    try {
      const raw = await invoke<UsageRaw[]>("recent_usage", { limit: 5000 });
      this.realSessions.set(this.toSessions(raw));
    } catch {
      this.offline.set(true);
    }
  }

  /** Latest analysis from the backend. An older backend without it just leaves the panels empty. */
  async refreshInsights(): Promise<void> {
    if (this.demo()) return;
    try {
      this.realInsights.set(await invoke<Insights>("get_insights"));
    } catch {
      /* backend without insights support: the dashboard shows its "not available" state */
    }
  }

  async refreshRecs(): Promise<void> {
    if (this.demo()) return;
    try {
      this.realRecs.set(await invoke<Recommendations>("recommend_apps", { hour: this.simHour() }));
    } catch {
      /* same as above */
    }
  }

  /** Asks the backend to analyse again now, then waits (up to ~20 s) for a newer result. */
  async reanalyse(): Promise<void> {
    if (this.demo()) {
      this.notify("Sample data is fixed, so there is nothing to re-analyse.");
      return;
    }
    if (this.analysing()) return;
    this.analysing.set(true);
    try {
      const before = this.realInsights()?.computed_at ?? null;
      await invoke("refresh_insights");
      for (let i = 0; i < 28; i++) {
        await sleep(700);
        await this.refreshInsights();
        const now = this.realInsights()?.computed_at ?? null;
        if (now && now !== before) break;
      }
      await this.refreshRecs();
      this.notify("Analysis updated");
    } catch (e) {
      this.notify("Couldn't re-analyse: " + e);
    } finally {
      this.analysing.set(false);
    }
  }

  /* ----- actions ----- */

  notify(message: string): void {
    this.toast.set(message);
    clearTimeout(this.toastTimer);
    this.toastTimer = setTimeout(() => this.toast.set(""), 4000);
  }

  go(tab: Tab): void {
    this.activeTab.set(tab);
    this.commandPaletteOpen.set(false);
  }

  async togglePause(): Promise<void> {
    if (this.demo()) {
      this.demoPaused.update((p) => !p);
      return;
    }
    try {
      await invoke("set_paused", { paused: !this.status().paused });
      await this.refreshLight();
    } catch (e) {
      this.notify("Couldn't change tracking: " + e);
    }
  }

  async toggleAutostart(): Promise<void> {
    const next = !this.autostart();
    try {
      await invoke("set_autostart", { enabled: next });
      this.autostart.set(next);
    } catch (e) {
      this.notify("Couldn't change the start-up setting: " + e);
    }
  }

  async exportData(): Promise<void> {
    if (this.demo()) {
      this.notify("Export is turned off while sample data is showing.");
      return;
    }
    this.exporting.set(true);
    try {
      this.notify("Exported to " + (await invoke<string>("export_data")));
    } catch (e) {
      this.notify("Export failed: " + e);
    } finally {
      this.exporting.set(false);
    }
  }

  toggleDemo(): void {
    const on = !this.demo();
    if (on) {
      this.demoStart = Date.now() - 12 * 60000;
      this.demoSessions.set(genDemo(Date.now()));
      this.demoWorkspaces.set(structuredClone(DEMO_WORKSPACES));
      this.demoRules.set([
        { id: "dr1", name: "Morning engineering", enabled: true, startHour: 8, endHour: 11, workspaceId: "dw1", boost: 15, tested: 0 },
      ]);
      this.demoPaused.set(false);
    }
    this.selectedWsId.set(null);
    this.demo.set(on);
  }

  async launchApp(appId: string, name?: string): Promise<void> {
    if (this.demo()) {
      this.notify(`Sample mode: would open ${name ?? "the app"}`);
      return;
    }
    if (appId.startsWith("name:")) {
      this.notify("This app has no saved ID yet, so it can't be opened.");
      return;
    }
    try {
      await invoke("launch_app", { appId });
      this.notify(name ? `Opening ${name}` : "Launch requested");
    } catch (e) {
      this.notify("Couldn't open the app: " + e);
    }
  }

  async launchById(raw: string): Promise<void> {
    const id = raw.trim();
    if (!UUID_RE.test(id)) {
      this.notify("That isn't a valid app ID.");
      return;
    }
    await this.launchApp(id);
  }

  async runWorkspace(ws: Workspace): Promise<void> {
    if (this.launch().state === "running" || !(ws.appIds.length || ws.urls?.length)) return;
    const names = this.nameById();
    const steps: LaunchStep[] = ws.appIds.map((id) => ({ app: names.get(id), label: `Opening ${names.get(id) ?? "app"}`, status: "pending" }));
    const set = (progress: number) => this.launch.set({ state: "running", wsName: ws.name, steps: steps.map((s) => ({ ...s })), progress });
    set(0);
    for (let i = 0; i < ws.appIds.length; i++) {
      steps[i].status = "running";
      set(Math.round((i / steps.length) * 100));
      try {
        if (!this.demo()) {
          if (ws.appIds[i].startsWith("name:")) throw new Error("no saved ID");
          await invoke("launch_app", { appId: ws.appIds[i] });
        }
        steps[i].status = "done";
      } catch {
        steps[i].status = "error";
        steps[i].label += " (couldn't open)";
      }
      set(Math.round(((i + 1) / steps.length) * 100));
      await sleep(550);
    }
    for (const url of ws.urls ?? []) {
      let status: LaunchStep["status"] = "done";
      try {
        if (!this.demo()) await invoke("open_website", { url });
      } catch {
        status = "error";
      }
      steps.push({ app: undefined, label: (status === "done" ? "Opened " : "Couldn't open ") + url, status });
      set(100);
    }
    this.launch.set({ state: "done", wsName: ws.name, steps: steps.map((s) => ({ ...s })), progress: 100 });
  }
  resetLaunch(): void {
    this.launch.set({ state: "idle", wsName: "", steps: [], progress: 0 });
  }

  snooze(id: string): void {
    this.snoozed.update((m) => ({ ...m, [id]: Date.now() + 3600000 }));
    this.notify("Snoozed for an hour");
  }

  /* ----- workspaces ----- */

  private mutateWs(fn: (list: Workspace[]) => Workspace[]): void {
    (this.demo() ? this.demoWorkspaces : this.realWorkspaces).update(fn);
  }
  addWorkspace(partial?: Partial<Workspace>): string {
    const ws: Workspace = { id: uid(), name: "New workspace", appIds: [], layout: "main-side", threshold: 80, ...partial };
    this.mutateWs((l) => [...l, ws]);
    this.selectedWsId.set(ws.id);
    return ws.id;
  }
  updateWorkspace(id: string, patch: Partial<Workspace>): void {
    this.mutateWs((l) => l.map((w) => (w.id === id ? { ...w, ...patch } : w)));
  }
  removeWorkspace(id: string): void {
    this.mutateWs((l) => l.filter((w) => w.id !== id));
    this.selectedWsId.set(null);
  }
  toggleApp(wsId: string, appId: string): void {
    const ws = this.workspaces().find((w) => w.id === wsId);
    if (!ws) return;
    const has = ws.appIds.includes(appId);
    this.updateWorkspace(wsId, { appIds: has ? ws.appIds.filter((i) => i !== appId) : [...ws.appIds, appId] });
  }

  isConverted(h: Habit): boolean {
    return this.workspaces().some((w) => h.apps.every((a) => w.appIds.includes(a.id)));
  }
  convertHabit(h: Habit): void {
    if (this.isConverted(h)) return;
    const names = h.apps.map((a) => a.name);
    const name = names.length > 3 ? `${names.slice(0, 3).join(" + ")} +${names.length - 3}` : names.join(" + ");
    const layout: Layout = names.length === 2 ? "split" : names.length === 3 ? "tri" : "main-side";
    this.addWorkspace({ name, appIds: h.apps.map((a) => a.id), layout });
    this.notify("Added to Workspaces");
  }

  isGroupConverted(g: GroupView): boolean {
    return this.workspaces().some((w) => g.apps.every((a) => w.appIds.includes(a.app_id)));
  }
  convertGroup(g: GroupView): void {
    if (this.isGroupConverted(g)) return;
    const names = g.apps.map((a) => a.name);
    const name = names.length > 3 ? `${names.slice(0, 3).join(" + ")} +${names.length - 3}` : names.join(" + ");
    const layout: Layout = g.apps.length === 2 ? "split" : g.apps.length === 3 ? "tri" : "main-side";
    this.addWorkspace({ name, appIds: g.apps.map((a) => a.app_id), layout });
    this.notify("Added to Workspaces");
  }

  /* ----- rules ----- */

  private mutateRules(fn: (list: Rule[]) => Rule[]): void {
    (this.demo() ? this.demoRules : this.realRules).update(fn);
  }
  addRule(wsId: string, startHour: number, endHour: number, boost: number): void {
    const ws = this.workspaces().find((w) => w.id === wsId);
    if (!ws) return;
    const name = `${ws.name}, ${fmtHour(startHour)} to ${fmtHour(endHour)}`;
    this.mutateRules((l) => [...l, { id: uid(), name, enabled: true, startHour, endHour, workspaceId: wsId, boost, tested: 0 }]);
  }
  toggleRule(id: string): void {
    this.mutateRules((l) => l.map((r) => (r.id === id ? { ...r, enabled: !r.enabled } : r)));
  }
  removeRule(id: string): void {
    this.mutateRules((l) => l.filter((r) => r.id !== id));
  }
  testRule(r: Rule): void {
    const hour = this.ctxHour();
    this.mutateRules((l) => l.map((x) => (x.id === r.id ? { ...x, tested: x.tested + 1 } : x)));
    void invoke<boolean>("rule_matches", { hour, startHour: r.startHour, endHour: r.endHour }).then((hit) =>
      this.notify(hit ? `Matches ${fmtHour(hour)}: adds ${r.boost}%` : `Doesn't match ${fmtHour(hour)}, so no change`),
    );
  }

  private dayLabel(ms: number): string {
    const d = new Date(ms);
    const y = new Date();
    y.setDate(y.getDate() - 1);
    if (d.toDateString() === new Date().toDateString()) return "Today";
    if (d.toDateString() === y.toDateString()) return "Yesterday";
    return d.toLocaleDateString([], { weekday: "long", month: "short", day: "numeric" });
  }
}
