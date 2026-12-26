import { WebsitesStore } from "./websites.store";
import { ContextSuggestComponent } from "./context.component";
import { SecurityComponent } from "./security.component";
import { Component, ElementRef, HostListener, OnDestroy, OnInit, computed, effect, inject, signal, viewChild } from "@angular/core";
import {
  CATEGORY_COLORS,
  Category,
  HeatCell,
  Layout,
  Ranked,
  Tab,
  WorkspaceEngineService,
  categoryOf,
  fmtClock,
  fmtDuration,
  fmtHour,
  fmtTime,
} from "./engine.service";
import type { Session } from "./engine.service";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { AppView, Recommendations } from "./insights.types";
import { AppGlyphComponent, AppIconComponent, BlueprintComponent } from "./ui.components";
import { PrivacyService, type Topic, type TopicsReport } from "./privacy.service";

interface PaletteItem {
  id: string;
  label: string;
  hint: string;
  icon: string;
  run: () => void;
}

@Component({
  selector: "app-root",
  imports: [ContextSuggestComponent, SecurityComponent, AppIconComponent, AppGlyphComponent, BlueprintComponent],
  templateUrl: "./app.component.html",
  styleUrl: "./app.component.css",
})
export class AppComponent implements OnInit, OnDestroy {
  engine = inject(WorkspaceEngineService);
  privacy = inject(PrivacyService);

  readonly fmtDuration = fmtDuration;
  readonly fmtClock = fmtClock;
  readonly fmtTime = fmtTime;
  readonly fmtHour = fmtHour;
  readonly days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
  readonly hours = Array.from({ length: 24 }, (_, h) => h);
  readonly categories = Object.keys(CATEGORY_COLORS) as Category[];
  readonly catColors = CATEGORY_COLORS;
  /** Sample-data previews are only offered while there is too little real history to learn from
   *  (the engine itself calls fewer than 20 sessions "learning"). While sample mode is on it stays true, so it can be switched off. */
  readonly sampleDataOffered = computed(() => this.engine.demo() || this.engine.sessions().length < 20);
  readonly layouts: { id: Layout; label: string }[] = [
    { id: "main-side", label: "Main + sidebar" },
    { id: "split", label: "Split 50/50" },
    { id: "tri", label: "Tri-pane" },
    { id: "full", label: "Full stage" },
  ];
  readonly simPresets = [
    { hour: 9, time: "09:00", label: "Morning" },
    { hour: 13, time: "13:00", label: "Midday" },
    { hour: 16, time: "16:00", label: "Late afternoon" },
    { hour: 20, time: "20:00", label: "Evening" },
  ];
  readonly hotDayOptions = [3, 7, 14, 30, 60];
  readonly suggestionAppOptions = [1, 2, 3, 4, 5, 6, 8];
  readonly boosts = [10, 15, 25, 40];

  /** True only inside the Tauri shell (false under plain `ng serve` in a browser). */
  readonly isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  isMaximized = signal(false);
  private unlistenResize?: () => void;
  private unlistenPalette?: UnlistenFn;

  hoverCell = signal<HeatCell | null>(null);
  settingsTab = signal<"general" | "privacy" | "security" | "data">("general");
  patternsTab = signal<"overview" | "routines" | "topics" | "accuracy">("overview");
  forensicsTab = signal<"integrity" | "unusual" | "timeline" | "audit">("integrity");
  web = new WebsitesStore();
  /** Refreshes the website list only while its page is open. */
  private pollWebsites = effect((onCleanup) => {
    if (this.engine.activeTab() !== "websites" || this.engine.demo()) return;
    const days = this.web.days();
    // outside the effect, so signals read while loading aren't tracked
    const first = setTimeout(() => void this.web.load(days));
    const timer = setInterval(() => void this.web.load(days), 15000);
    onCleanup(() => {
      clearTimeout(first);
      clearInterval(timer);
    });
  });
  openSite(url: string): void {
    void invoke("open_website", { url }).catch(() => this.web.failed.set(true));
  }
  activityTab = signal<"today" | "sessions" | "week">("today");
  sessionDay = signal("");
  private storedDays = signal<string[]>([]);
  private storedRows = signal<{ day: string; items: Session[] }>({ day: "", items: [] });
  private static dayKey(ms: number): string {
    const d = new Date(ms);
    const two = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
  }
  dayKeys = computed(() =>
    this.engine.demo()
      ? [...new Set(this.engine.sessions().map((s) => AppComponent.dayKey(s.start)))].sort().reverse()
      : this.storedDays(),
  );
  dayIndex = computed(() => Math.max(0, this.dayKeys().indexOf(this.sessionDay())));
  shownDay = computed(() => {
    const key = this.dayKeys()[this.dayIndex()];
    if (!key) return undefined;
    const items = this.engine.demo()
      ? this.engine.sessions().filter((s) => AppComponent.dayKey(s.start) === key).sort((a, b) => b.start - a.start)
      : this.storedRows().day === key ? this.storedRows().items : [];
    return { key, items };
  });
  dayName(key: string): string {
    if (key === AppComponent.dayKey(Date.now())) return "Today";
    return new Date(key + "T00:00").toLocaleDateString([], { weekday: "short", day: "numeric", month: "short", year: "numeric" });
  }
  stepDay(by: number): void {
    const key = this.dayKeys()[this.dayIndex() + by];
    if (key) this.sessionDay.set(key);
  }
  private loadDay = effect(() => {
    const open = this.engine.activeTab() === "activity" && this.activityTab() === "sessions";
    const wanted = this.sessionDay();
    this.engine.sessions(); // reload when new sessions arrive
    if (!open || this.engine.demo()) return;
    void this.fetchDay(wanted);
  });
  private async fetchDay(wanted: string): Promise<void> {
    try {
      const days = await this.engine.usageDays();
      this.storedDays.set(days);
      const day = days.includes(wanted) ? wanted : days[0];
      if (!day) return;
      const items = await this.engine.usageOnDay(day);
      if (wanted === this.sessionDay()) this.storedRows.set({ day, items });
    } catch {
      /* backend not updated yet, or not running in the desktop app */
    }
  }
  /** Same bar as the backend: 200 sessions over at least 7 days. */
  enoughData = computed(() => {
    const s = this.engine.sessions();
    return this.engine.demo() || (s.length >= 200 && new Set(s.map((x) => new Date(x.start).toDateString())).size >= 7);
  });
  newUrl = signal("");
  withoutUrl(urls: string[] = [], url: string): string[] {
    return urls.filter((u) => u !== url);
  }
  addUrl(wsId: string, urls: string[] = []): void {
    let url = this.newUrl().trim();
    if (!url) return;
    if (!/^https?:\/\//i.test(url)) url = "https://" + url;
    try {
      url = new URL(url).href;
    } catch {
      return;
    }
    if (!urls.includes(url)) this.engine.updateWorkspace(wsId, { urls: [...urls, url] });
    this.newUrl.set("");
  }
  workspacesTab = signal<"mine" | "suggested">("mine");
  suggestions = computed(() => (this.engine.insights()?.groups ?? []).filter((g) => !this.engine.isGroupConverted(g)));
  uuidInput = signal("");
  ruleStart = signal(9);
  ruleEnd = signal(11);
  ruleBoost = signal(25);
  ruleWs = signal("");
  paletteQuery = signal("");
  paletteIndex = signal(0);
  paletteInput = viewChild<ElementRef<HTMLInputElement>>("paletteInput");

  nav = computed<{ tab: Tab; label: string; icon: string; badge: number | null; group: string }[]>(() => [
    { tab: "predictions", label: "Live predictions", icon: "predictions", badge: this.engine.strongMatches() || null, group: "Automate" },
    { tab: "workspaces", label: "Workspaces", icon: "workspaces", badge: this.engine.workspaces().length || null, group: "Automate" },
    { tab: "rules", label: "Automation rules", icon: "rules", badge: this.engine.activeRules() || null, group: "Automate" },
    { tab: "activity", label: "Activity", icon: "activity", badge: null, group: "Your usage" },
    { tab: "websites", label: "Websites", icon: "websites", badge: null, group: "Your usage" },
    { tab: "patterns", label: "Behavior patterns", icon: "patterns", badge: null, group: "Your usage" },
    { tab: "forensics", label: "Forensics", icon: "forensics", badge: this.privacy.verify()?.ok === false ? 1 : null, group: "Security" },
  ]);
  tabTitle = computed(
    () =>
      ({
        predictions: "Live predictions",
        patterns: "Behavior patterns",
        workspaces: "Workspaces",
        rules: "Automation rules",
        activity: "Activity",
        websites: "Websites",
        forensics: "Forensics",
        settings: "Settings",
      })[this.engine.activeTab()],
  );

  clockLabel = computed(() => {
    const d = new Date(this.engine.minute() * 60000);
    return d.toLocaleDateString([], { weekday: "short" }) + " " + d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  });

  paletteItems = computed<PaletteItem[]>(() => {
    const e = this.engine;
    const items: PaletteItem[] = [
      ...this.nav().map((n) => ({ id: "go-" + n.tab, label: "Go to " + n.label, hint: "View", icon: n.icon, run: () => e.go(n.tab) })),
      { id: "go-settings", label: "Go to Settings", hint: "View", icon: "settings", run: () => e.go("settings") },
      { id: "pause", label: e.status().paused ? "Resume tracking" : "Pause tracking", hint: "Action", icon: e.status().paused ? "play" : "pause", run: () => e.togglePause() },
      { id: "reanalyse", label: "Re-analyse my habits", hint: "Action", icon: "patterns", run: () => e.reanalyse() },
      { id: "export", label: "Export data", hint: "Action", icon: "download", run: () => e.exportData() },
      { id: "verify", label: "Verify record integrity", hint: "Forensics", icon: "shield", run: () => { e.go("forensics"); this.privacy.runVerify(true); } },
      { id: "report", label: "Export forensic report", hint: "Forensics", icon: "file", run: () => this.privacy.exportReport() },
      { id: "demo", label: e.demo() ? "Switch to my real data" : "Preview with sample data", hint: "Action", icon: "workspaces", run: () => e.toggleDemo() },
      ...e.workspaces().map((w) => ({ id: "ws-" + w.id, label: "Launch " + w.name, hint: "Workspace", icon: "play", run: () => { e.go("predictions"); e.runWorkspace(w); } })),
    ];
    const q = this.paletteQuery().trim().toLowerCase();
    return q ? items.filter((i) => i.label.toLowerCase().includes(q)) : items;
  });

  // ---------- privacy, settings and forensics ----------
  consentStart = signal(true);
  newExcluded = signal("");
  newRoot = signal("");
  deleteOpen = signal(false);
  deleteText = signal("");
  timelineDay = signal(AppComponent.startOfDay(Date.now()));
  readonly tickHours = [0, 3, 6, 9, 12, 15, 18, 21, 24];
  readonly retentionOptions = [
    { days: 0, label: "Keep everything" },
    { days: 30, label: "30 days" },
    { days: 90, label: "90 days" },
    { days: 180, label: "180 days" },
    { days: 365, label: "1 year" },
  ];

  private static startOfDay(ms: number): number {
    const d = new Date(ms);
    d.setHours(0, 0, 0, 0);
    return d.getTime();
  }

  // ---------- idle label for the live panel ----------
  isIdle = computed(() => !this.engine.status().paused && (this.engine.status().idle_secs ?? 0) >= 60);
  focusLabel = computed(() => {
    const s = this.engine.status();
    if (s.paused) return "Paused";
    if (this.isIdle()) {
      const m = Math.floor((s.idle_secs ?? 0) / 60);
      return m >= 1 ? `Idle for ${m} min` : "Idle";
    }
    return s.current_app ?? "None";
  });

  // ---------- this week (Activity view) ----------
  private static overlap(s: { start: number; end: number }, from: number, to: number): number {
    const a = Math.max(s.start, from);
    const b = Math.min(s.end, to);
    return b > a ? (b - a) / 1000 : 0;
  }
  weekDays = computed(() => {
    const today = AppComponent.startOfDay(this.engine.minute() * 60000);
    const sessions = this.engine.sessions();
    return Array.from({ length: 7 }, (_, i) => {
      const start = today - (6 - i) * 86400000;
      let secs = 0;
      for (const s of sessions) secs += AppComponent.overlap(s, start, start + 86400000);
      return {
        start,
        secs,
        label: new Date(start).toLocaleDateString([], { weekday: "short" }),
        today: i === 6,
      };
    });
  });
  /** The weekly summary the template shows: from the backend, or from sessions in sample mode. */
  weekView = computed(() => {
    const w = this.privacy.week();
    if (!this.engine.demo() && w) {
      const apps = w.apps.map((a) => {
        let change = "";
        if (a.prev_secs === 0 && w.prev_total_secs > 0) change = "new";
        else if (a.prev_secs >= 600) {
          const pct = Math.round(((a.secs - a.prev_secs) / a.prev_secs) * 100);
          change = (pct > 0 ? "+" : "") + pct + "%";
        }
        return { name: a.name, secs: a.secs, change };
      });
      return {
        days: w.days.map((d, i) => ({ start: Date.parse(d.start), secs: d.secs, label: d.label, today: i === 6 })),
        max: Math.max(1, ...w.days.map((d) => d.secs)),
        total: w.total_secs,
        change: w.prev_total_secs >= 1800 ? Math.round(((w.total_secs - w.prev_total_secs) / w.prev_total_secs) * 100) : null,
        apps,
      };
    }
    return { days: this.weekDays(), max: this.weekMax(), total: this.weekTotal(), change: this.weekChange(), apps: this.weekApps() };
  });
  weekMax = computed(() => Math.max(1, ...this.weekDays().map((d) => d.secs)));
  weekTotal = computed(() => this.weekDays().reduce((a, d) => a + d.secs, 0));
  weekChange = computed(() => {
    const today = AppComponent.startOfDay(this.engine.minute() * 60000);
    const weekStart = today - 6 * 86400000;
    const prevStart = weekStart - 7 * 86400000;
    let prev = 0;
    for (const s of this.engine.sessions()) prev += AppComponent.overlap(s, prevStart, weekStart);
    if (prev < 1800) return null;
    return Math.round(((this.weekTotal() - prev) / prev) * 100);
  });
  weekApps = computed(() => {
    const today = AppComponent.startOfDay(this.engine.minute() * 60000);
    const weekStart = today - 6 * 86400000;
    const prevStart = weekStart - 7 * 86400000;
    const cur = new Map<string, number>();
    const prev = new Map<string, number>();
    for (const s of this.engine.sessions()) {
      const a = AppComponent.overlap(s, weekStart, today + 86400000);
      if (a > 0) cur.set(s.name, (cur.get(s.name) ?? 0) + a);
      const b = AppComponent.overlap(s, prevStart, weekStart);
      if (b > 0) prev.set(s.name, (prev.get(s.name) ?? 0) + b);
    }
    return [...cur.entries()]
      .sort((a, b) => b[1] - a[1])
      .slice(0, 6)
      .map(([name, secs]) => {
        const p = prev.get(name) ?? 0;
        let change = "";
        if (p === 0 && prev.size > 0) change = "new";
        else if (p >= 600) {
          const pct = Math.round(((secs - p) / p) * 100);
          change = (pct > 0 ? "+" : "") + pct + "%";
        }
        return { name, secs, change };
      });
  });

  async saveHeatmapImage(): Promise<void> {
    const rows = this.engine.heatRows();
    const cell = 30;
    const gap = 4;
    const left = 64;
    const top = 92;
    const w = left + 24 * (cell + gap) + 24;
    const h = top + 7 * (cell + gap) + 70;
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const g = canvas.getContext("2d");
    if (!g) return;
    const font = '"Segoe UI Variable Text", "Segoe UI", sans-serif';

    g.fillStyle = "#ffffff";
    g.fillRect(0, 0, w, h);
    g.fillStyle = "#1d1d1f";
    g.font = `600 22px ${font}`;
    g.fillText("Weekly rhythm", 24, 36);
    g.fillStyle = "#6e6e73";
    g.font = `13px ${font}`;
    g.fillText((this.engine.demo() ? "Sample data. " : "") + "Colour shows the dominant kind of app; brightness shows how much time.", 24, 58);

    for (let hr = 0; hr < 24; hr += 3) g.fillText(String(hr), left + hr * (cell + gap), top - 10);
    rows.forEach((row, d) => {
      const y = top + d * (cell + gap);
      g.fillStyle = "#6e6e73";
      g.fillText(this.days[d], 24, y + cell * 0.65);
      row.forEach((c, hr) => {
        const x = left + hr * (cell + gap);
        g.globalAlpha = 1;
        if (c.secs && c.category) {
          g.fillStyle = CATEGORY_COLORS[c.category];
          g.globalAlpha = 0.18 + 0.82 * c.intensity;
        } else {
          g.fillStyle = "#f0f0f2";
        }
        g.beginPath();
        if (typeof g.roundRect === "function") g.roundRect(x, y, cell, cell, 5);
        else g.rect(x, y, cell, cell);
        g.fill();
        g.globalAlpha = 1;
      });
    });

    let lx = 24;
    const ly = top + 7 * (cell + gap) + 30;
    g.font = `13px ${font}`;
    for (const cat of this.categories) {
      g.fillStyle = CATEGORY_COLORS[cat];
      g.fillRect(lx, ly - 10, 12, 12);
      g.fillStyle = "#1d1d1f";
      g.fillText(cat, lx + 18, ly);
      lx += 18 + g.measureText(cat).width + 24;
    }

    await this.savePng(canvas, "weekly-rhythm");
  }

  private async savePng(canvas: HTMLCanvasElement, name: string): Promise<void> {
    try {
      const blob = await new Promise<Blob | null>((res) => canvas.toBlob(res, "image/png"));
      if (!blob) throw new Error("could not create the image");
      const bytes = Array.from(new Uint8Array(await blob.arrayBuffer()));
      const path = await invoke<string>("save_png", { name, bytes });
      this.engine.notify("Image saved to " + path);
    } catch (e) {
      this.engine.notify("Couldn't save the image: " + e);
    }
  }

  async savePersonaImage(): Promise<void> {
    const p = this.engine.insights()?.persona;
    if (!p) return;
    const font = '"Segoe UI Variable Text", "Segoe UI", sans-serif';
    const W = 900;
    const pad = 36;
    const inner = W - pad * 2;

    // Measure first so the image is exactly as tall as its content.
    const probe = document.createElement("canvas").getContext("2d");
    if (!probe) return;
    const wrap = (text: string, px: number, weight: string): string[] => {
      probe.font = `${weight} ${px}px ${font}`;
      const lines: string[] = [];
      let line = "";
      for (const word of text.split(/\s+/)) {
        const next = line ? line + " " + word : word;
        if (probe.measureText(next).width > inner && line) {
          lines.push(line);
          line = word;
        } else line = next;
      }
      if (line) lines.push(line);
      return lines;
    };

    const summary = wrap(p.summary, 16, "400");
    const traits = p.traits.map((t) => ({ label: t.label, lines: wrap(t.detail, 15, "400") }));
    let h = pad + 34 + 26 + 34 + summary.length * 24 + 24 + 14 + 44;
    for (const t of traits) h += 24 + t.lines.length * 22 + 12;
    h += 56;

    const canvas = document.createElement("canvas");
    canvas.width = W;
    canvas.height = Math.ceil(h);
    const g = canvas.getContext("2d");
    if (!g) return;
    g.fillStyle = "#ffffff";
    g.fillRect(0, 0, W, canvas.height);

    let y = pad + 24;
    g.fillStyle = "#6e6e73";
    g.font = `600 13px ${font}`;
    g.fillText("YOUR PERSONA" + (this.engine.demo() ? "  (SAMPLE DATA)" : ""), pad, y);
    y += 34;
    g.fillStyle = "#1d1d1f";
    g.font = `700 28px ${font}`;
    g.fillText(p.title, pad, y);
    y += 26;
    g.fillStyle = "#6e6e73";
    g.font = `13px ${font}`;
    g.fillText(`${p.confidence} confidence, ${p.days_observed} ${p.days_observed === 1 ? "day" : "days"} of data`, pad, y);
    y += 34;
    g.fillStyle = "#3a3a3c";
    g.font = `16px ${font}`;
    for (const line of summary) {
      g.fillText(line, pad, y);
      y += 24;
    }
    y += 10;

    // share bar and legend
    let x = pad;
    for (const c of p.category_shares) {
      const w = Math.max(2, inner * c.share);
      g.fillStyle = this.catColor(c.category);
      g.fillRect(x, y, w, 12);
      x += w;
    }
    y += 34;
    let lx = pad;
    g.font = `13px ${font}`;
    for (const c of p.category_shares) {
      g.fillStyle = this.catColor(c.category);
      g.fillRect(lx, y - 10, 12, 12);
      g.fillStyle = "#1d1d1f";
      const label = `${c.category} ${this.pct(c.share)}%`;
      g.fillText(label, lx + 18, y);
      lx += 18 + g.measureText(label).width + 22;
    }
    y += 34;

    for (const t of traits) {
      g.fillStyle = "#1d1d1f";
      g.font = `600 15px ${font}`;
      g.fillText(t.label, pad, y);
      y += 22;
      g.fillStyle = "#6e6e73";
      g.font = `15px ${font}`;
      for (const line of t.lines) {
        g.fillText(line, pad, y);
        y += 22;
      }
      y += 12;
    }
    g.fillStyle = "#8e8e93";
    g.font = `12px ${font}`;
    g.fillText("Built only from your own usage, by time of day and kind of app. Generated by PersonaTrace.", pad, canvas.height - 24);

    await this.savePng(canvas, "persona");
  }

  /** Sample topics for the preview mode; real ones come from the title trail. */
  private static readonly DEMO_TOPICS: TopicsReport = {
    ready: true,
    message: "Sample topics, for preview only.",
    titles_seen: 0,
    topics: [
      { term: "machine learning", minutes: 412, recent_minutes: 188, app: "Google Chrome" },
      { term: "design systems", minutes: 266, recent_minutes: 120, app: "Figma" },
      { term: "angular signals", minutes: 198, recent_minutes: 150, app: "Visual Studio Code" },
      { term: "typography", minutes: 87, recent_minutes: 20, app: "Google Chrome" },
    ],
  };
  topicsView = computed<TopicsReport | null>(() =>
    this.engine.demo() ? AppComponent.DEMO_TOPICS : this.privacy.topics(),
  );
  fmtMinutes(m: number): string {
    return m >= 60 ? `${Math.floor(m / 60)} h ${String(m % 60).padStart(2, "0")} min` : `${m} min`;
  }
  topicWidth(minutes: number, all: Topic[]): number {
    const max = Math.max(1, ...all.map((t) => t.minutes));
    return Math.max(3, Math.round((minutes / max) * 100));
  }
  onSuggestionApps(e: Event): void {
    void this.privacy.setSuggestionApps(+(e.target as HTMLSelectElement).value);
  }
  onHotDays(e: Event): void {
    void this.privacy.setHotDays(+(e.target as HTMLSelectElement).value);
  }

  anomalyIds = computed(() => new Set((this.privacy.anomalies()?.anomalies ?? []).map((a) => a.id)));
  isToday = computed(() => this.timelineDay() >= AppComponent.startOfDay(this.engine.now()));
  timelineLabel = computed(() => {
    const d = new Date(this.timelineDay());
    const today = AppComponent.startOfDay(this.engine.now());
    if (this.timelineDay() === today) return "Today";
    if (this.timelineDay() === today - 86400000) return "Yesterday";
    return d.toLocaleDateString([], { weekday: "long", month: "short", day: "numeric" });
  });
  timeline = computed(() => {
    const start = this.timelineDay();
    const end = start + 86400000;
    const flagged = this.anomalyIds();
    return this.engine
      .sessions()
      .filter((s) => s.start < end && s.end > start)
      .sort((a, b) => a.start - b.start)
      .map((s) => {
        const from = Math.max(s.start, start);
        const to = Math.min(s.end, end);
        return {
          s,
          left: ((from - start) / 86400000) * 100,
          width: Math.max(0.3, ((to - from) / 86400000) * 100),
          color: CATEGORY_COLORS[categoryOf(s.name)],
          flagged: flagged.has(s.id),
        };
      });
  });
  healthWarnings = computed<string[]>(() => {
    const h = this.privacy.health();
    if (!h) return [];
    const out: string[] = [];
    if (h.errors_total > 0) out.push(`${h.errors_total} problem${h.errors_total === 1 ? "" : "s"} logged in errors.log`);
    if (h.queued_rows > 0) out.push(`${h.queued_rows} rows are waiting to be saved. Is the data file open in another program?`);
    if (!h.last_backup) out.push("No backup has been made yet");
    if (h.last_session_end && !this.engine.status().paused) {
      const minutes = (this.engine.now() - Date.parse(h.last_session_end)) / 60000;
      if (minutes > 30) out.push("No session has been recorded for over 30 minutes");
    }
    return out;
  });

  shiftDay(delta: number): void {
    const next = this.timelineDay() + delta * 86400000;
    if (next <= AppComponent.startOfDay(this.engine.now())) this.timelineDay.set(next);
  }
  fmtBytes(n: number): string {
    if (n < 1024) return `${n} B`;
    if (n < 1048576) return `${(n / 1024).toFixed(0)} KB`;
    return `${(n / 1048576).toFixed(1)} MB`;
  }
  fmtDate(iso: string | null): string {
    if (!iso) return "none yet";
    const d = new Date(iso);
    return isNaN(d.getTime()) ? iso : d.toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
  }
  ago(iso: string | null): string {
    if (!iso) return "none yet";
    const m = Math.round((this.engine.now() - Date.parse(iso)) / 60000);
    if (m < 1) return "just now";
    if (m < 60) return `${m} min ago`;
    if (m < 1440) return `${Math.round(m / 60)} h ago`;
    return `${Math.round(m / 1440)} days ago`;
  }
  onRetention(e: Event): void {
    const v = +(e.target as HTMLSelectElement).value;
    void this.privacy.setRetention(v > 0 ? v : null);
  }
  addExcluded(): void {
    const v = this.newExcluded().trim();
    if (!v) return;
    void this.privacy.addExcluded(v.toLowerCase().endsWith(".exe") ? v : v + ".exe");
    this.newExcluded.set("");
  }
  addRoot(): void {
    const v = this.newRoot().trim();
    if (!v) return;
    void this.privacy.addRoot(v);
    this.newRoot.set("");
  }
  acceptConsent(): void {
    void this.privacy.acceptConsent(this.consentStart());
  }
  async confirmDelete(): Promise<void> {
    if (this.deleteText().trim() !== "DELETE") return;
    if (await this.privacy.deleteAll()) this.cancelDelete();
  }
  cancelDelete(): void {
    this.deleteOpen.set(false);
    this.deleteText.set("");
  }

  ngOnInit(): void {
    this.privacy.init();
    this.engine.start();
    if (this.isTauri) {
      void this.watchMaximized();
      // Ctrl+Alt+P (registered in Rust) asks the window to open the quick actions.
      listen("open-palette", () => this.openPalette())
        .then((un) => (this.unlistenPalette = un))
        .catch(() => {});
    }
  }
  ngOnDestroy(): void {
    this.engine.stop();
    this.unlistenResize?.();
    this.unlistenPalette?.();
  }

  private async watchMaximized(): Promise<void> {
    const win = getCurrentWindow();
    this.isMaximized.set(await win.isMaximized());
    this.unlistenResize = await win.onResized(async () => {
      this.isMaximized.set(await win.isMaximized());
    });
  }
  minimizeWindow(): void {
    void getCurrentWindow().minimize();
  }
  toggleMaximize(): void {
    void getCurrentWindow().toggleMaximize();
  }
  closeWindow(): void {
    void getCurrentWindow().close();
  }

  @HostListener("window:keydown", ["$event"])
  onKey(e: KeyboardEvent): void {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      this.engine.commandPaletteOpen() ? this.closePalette() : this.openPalette();
    } else if (e.key === "Escape" && this.engine.commandPaletteOpen()) {
      this.closePalette();
    } else if ((e.ctrlKey || e.metaKey) && e.key === "Enter" && this.engine.activeTab() === "predictions") {
      if (this.engine.commandPaletteOpen() || this.privacy.needsConsent() || this.isLaunching()) return;
      const h = this.engine.hero();
      if (h) {
        e.preventDefault();
        this.engine.runWorkspace(h.ws);
      }
    }
  }

  openPalette(): void {
    this.paletteQuery.set("");
    this.paletteIndex.set(0);
    this.engine.commandPaletteOpen.set(true);
    setTimeout(() => this.paletteInput()?.nativeElement.focus());
  }
  closePalette(): void {
    this.engine.commandPaletteOpen.set(false);
  }
  onPaletteKey(e: KeyboardEvent): void {
    const n = this.paletteItems().length;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      this.paletteIndex.set(n ? (this.paletteIndex() + 1) % n : 0);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      this.paletteIndex.set(n ? (this.paletteIndex() - 1 + n) % n : 0);
    } else if (e.key === "Enter") {
      e.preventDefault();
      this.runPaletteItem(this.paletteItems()[this.paletteIndex()]);
    }
  }
  onPaletteInput(e: Event): void {
    this.paletteQuery.set(this.val(e));
    this.paletteIndex.set(0);
  }
  runPaletteItem(item?: PaletteItem): void {
    if (!item) return;
    this.closePalette();
    item.run();
  }

  val(e: Event): string {
    return (e.target as HTMLInputElement).value;
  }
  num(e: Event): number {
    return +(e.target as HTMLInputElement).value;
  }

  names(r: Ranked): string[] {
    return r.apps.map((a) => a.name);
  }
  explain(r: Ranked): string {
    const parts = r.reasons.map((x) => x.text.charAt(0).toLowerCase() + x.text.slice(1).replace(/\.+$/, ""));
    if (!parts.length) return "Ranked first from your recent history.";
    const list = parts.length > 1 ? parts.slice(0, -1).join(", ") + " and " + parts[parts.length - 1] : parts[0];
    return "Ranked first because " + list + ".";
  }
  pct(x: number): number {
    return Math.round(x * 100);
  }
  oneDecimal(x: number): string {
    return x.toFixed(1);
  }
  catColor(category: string): string {
    return CATEGORY_COLORS[category as Category] ?? CATEGORY_COLORS.Other;
  }
  joinNames(apps: AppView[]): string {
    return apps.map((a) => a.name).join(" + ");
  }
  contextNames(r: Recommendations): string {
    return r.context.map((a) => a.name).join(", ");
  }
  updatedLabel(iso: string | null): string {
    return iso ? new Date(iso).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" }) : "not yet";
  }
  barWidth(secs: number): number {
    return Math.max(2, Math.round((secs / this.engine.maxToday()) * 100));
  }
  cellLabel(c: HeatCell): string {
    return `${this.days[c.day]} ${fmtHour(c.hour)}: ${c.secs ? fmtDuration(c.secs) : "no activity"}`;
  }
  cellColor(c: HeatCell): string {
    return c.category ? CATEGORY_COLORS[c.category] : "transparent";
  }
  ringOffset(pct: number): number {
    return 213.6 * (1 - Math.min(100, Math.max(0, pct)) / 100);
  }
  isLaunching(): boolean {
    return this.engine.launch().state === "running";
  }

  async addRule(): Promise<void> {
    const ws = this.ruleWs() || this.engine.workspaces()[0]?.id;
    if (!ws) return;
    this.engine.addRule(ws, this.ruleStart(), this.ruleEnd(), this.ruleBoost());
  }
}
