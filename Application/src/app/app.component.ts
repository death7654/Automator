import { Component, OnDestroy, OnInit, computed, signal } from "@angular/core";
import { invoke } from "@tauri-apps/api/core";

interface Status {
  paused: boolean;
  current_app: string | null;
  current_started_at: string | null;
}

interface AppTotal {
  app_id: string;
  application_name: string;
  executable_name: string;
  total_secs: number;
  sessions: number;
}

interface UsageView {
  id: string;
  application_name: string;
  window_title: string | null;
  started_at: string;
  ended_at: string;
  duration_secs: number;
}

@Component({
  selector: "app-root",
  templateUrl: "./app.component.html",
  styleUrl: "./app.component.css",
})
export class AppComponent implements OnInit, OnDestroy {
  status = signal<Status>({ paused: false, current_app: null, current_started_at: null });
  today = signal<AppTotal[]>([]);
  recent = signal<UsageView[]>([]);
  error = signal("");
  now = signal(Date.now());
  autostart = signal(false);
  launching = signal<string | null>(null);
  uuidInput = signal("");

  totalToday = computed(() => this.today().reduce((sum, a) => sum + a.total_secs, 0));
  topToday = computed(() => this.today().slice(0, 8));
  maxSecs = computed(() => Math.max(1, ...this.today().map((a) => a.total_secs)));

  elapsed = computed(() => {
    const started = this.status().current_started_at;
    if (!started) return 0;
    return Math.max(0, Math.floor((this.now() - Date.parse(started)) / 1000));
  });

  private pollTimer?: ReturnType<typeof setInterval>;
  private clockTimer?: ReturnType<typeof setInterval>;

  ngOnInit(): void {
    this.refresh();
    invoke<boolean>("get_autostart").then((v) => this.autostart.set(v)).catch(() => {});
    this.pollTimer = setInterval(() => this.refresh(), 3000);
    this.clockTimer = setInterval(() => this.now.set(Date.now()), 1000);
  }

  ngOnDestroy(): void {
    clearInterval(this.pollTimer);
    clearInterval(this.clockTimer);
  }

  async refresh(): Promise<void> {
    try {
      const [status, today, recent] = await Promise.all([
        invoke<Status>("status"),
        invoke<AppTotal[]>("today_summary"),
        invoke<UsageView[]>("recent_usage", { limit: 30 }),
      ]);
      this.status.set(status);
      this.today.set(today);
      this.recent.set(recent);
      this.error.set("");
    } catch (e) {
      this.error.set(
        "Can't reach the collector. Run the app with `npm run tauri dev` instead of opening it in a browser.",
      );
    }
  }

  async togglePause(): Promise<void> {
    await invoke("set_paused", { paused: !this.status().paused });
    await this.refresh();
  }

  async toggleAutostart(): Promise<void> {
    const next = !this.autostart();
    try {
      await invoke("set_autostart", { enabled: next });
      this.autostart.set(next);
    } catch (e) {
      this.error.set("Couldn't change the start-up setting: " + e);
    }
  }

  async launchApp(appId: string): Promise<void> {
    this.launching.set(appId);
    try {
      await invoke("launch_app", { appId });
      this.error.set("");
    } catch (e) {
      this.error.set("Couldn't launch app: " + e);
    } finally {
      setTimeout(() => this.launching.set(null), 1000);
    }
  }

  onUuidInput(event: Event): void {
    this.uuidInput.set((event.target as HTMLInputElement).value);
  }

  async launchByUuid(): Promise<void> {
    const id = this.uuidInput().trim();
    if (!id) return;
    await this.launchApp(id);
  }

  barWidth(secs: number): number {
    return Math.max(2, Math.round((secs / this.maxSecs()) * 100));
  }

  fmtDuration(secs: number): string {
    const h = Math.floor(secs / 3600);
    const m = Math.floor((secs % 3600) / 60);
    const s = secs % 60;
    if (h > 0) return `${h}h ${String(m).padStart(2, "0")}m`;
    if (m > 0) return `${m}m ${String(s).padStart(2, "0")}s`;
    return `${s}s`;
  }

  fmtClock(secs: number): string {
    const h = Math.floor(secs / 3600);
    const m = Math.floor((secs % 3600) / 60);
    const s = secs % 60;
    const mm = String(m).padStart(2, "0");
    const ss = String(s).padStart(2, "0");
    return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
  }

  fmtTime(iso: string): string {
    return new Date(iso).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  }
}