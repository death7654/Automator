import { Component, ElementRef, HostListener, OnDestroy, OnInit, computed, inject, signal, viewChild } from "@angular/core";
import {
  CATEGORY_COLORS,
  Category,
  HeatCell,
  Layout,
  Ranked,
  Tab,
  WorkspaceEngineService,
  fmtClock,
  fmtDuration,
  fmtHour,
  fmtTime,
} from "./engine.service";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { AppView, Recommendations } from "./insights.types";
import { AppGlyphComponent, AppIconComponent, BlueprintComponent } from "./ui.components";

interface PaletteItem {
  id: string;
  label: string;
  hint: string;
  icon: string;
  run: () => void;
}

@Component({
  selector: "app-root",
  imports: [AppIconComponent, AppGlyphComponent, BlueprintComponent],
  templateUrl: "./app.component.html",
  styleUrl: "./app.component.css",
})
export class AppComponent implements OnInit, OnDestroy {
  engine = inject(WorkspaceEngineService);

  readonly fmtDuration = fmtDuration;
  readonly fmtClock = fmtClock;
  readonly fmtTime = fmtTime;
  readonly fmtHour = fmtHour;
  readonly days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
  readonly hours = Array.from({ length: 24 }, (_, h) => h);
  readonly categories = Object.keys(CATEGORY_COLORS) as Category[];
  readonly catColors = CATEGORY_COLORS;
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
  readonly boosts = [10, 15, 25, 40];

  /** True only inside the Tauri shell (false under plain `ng serve` in a browser). */
  readonly isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  isMaximized = signal(false);
  private unlistenResize?: () => void;

  hoverCell = signal<HeatCell | null>(null);
  uuidInput = signal("");
  ruleStart = signal(9);
  ruleEnd = signal(11);
  ruleBoost = signal(25);
  ruleWs = signal("");
  paletteQuery = signal("");
  paletteIndex = signal(0);
  paletteInput = viewChild<ElementRef<HTMLInputElement>>("paletteInput");

  nav = computed<{ tab: Tab; label: string; icon: string; badge: number | null }[]>(() => [
    { tab: "predictions", label: "Live predictions", icon: "predictions", badge: this.engine.strongMatches() || null },
    { tab: "patterns", label: "Behavior patterns", icon: "patterns", badge: null },
    { tab: "workspaces", label: "Workspaces", icon: "workspaces", badge: this.engine.workspaces().length || null },
    { tab: "rules", label: "Automation rules", icon: "rules", badge: this.engine.activeRules() || null },
    { tab: "activity", label: "Activity", icon: "activity", badge: null },
  ]);
  tabTitle = computed(
    () =>
      ({
        predictions: "Live predictions",
        patterns: "Behavior patterns",
        workspaces: "Workspaces",
        rules: "Automation rules",
        activity: "Activity",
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
      { id: "demo", label: e.demo() ? "Switch to my real data" : "Preview with sample data", hint: "Action", icon: "workspaces", run: () => e.toggleDemo() },
      ...e.workspaces().map((w) => ({ id: "ws-" + w.id, label: "Launch " + w.name, hint: "Workspace", icon: "play", run: () => { e.go("predictions"); e.runWorkspace(w); } })),
    ];
    const q = this.paletteQuery().trim().toLowerCase();
    return q ? items.filter((i) => i.label.toLowerCase().includes(q)) : items;
  });

  ngOnInit(): void {
    this.engine.start();
    if (this.isTauri) void this.watchMaximized();
  }
  ngOnDestroy(): void {
    this.engine.stop();
    this.unlistenResize?.();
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
      const h = this.engine.hero();
      if (h) this.engine.runWorkspace(h.ws);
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
    return "Ranked first because " + r.reasons.map((x) => x.text.charAt(0).toLowerCase() + x.text.slice(1)).join(", ") + ".";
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
    return 213.6 * (1 - pct / 100);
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
