// privacy.service.ts
//
// Everything the consent screen, the Privacy section of Settings and the Forensics view
// need from the Rust side: settings, data health, integrity check, anomalies, audit log,
// report export and "delete my data". Kept apart from the engine service on purpose.

import { Injectable, computed, effect, inject, signal, untracked } from "@angular/core";
import { invoke } from "@tauri-apps/api/core";
import { WorkspaceEngineService } from "./engine.service";

export interface AppSettings {
  consent_at: string | null;
  retention_days: number | null;
  excluded_exes: string[];
  extra_launch_roots: string[];
  suggestions_enabled: boolean;
  suggestion_max_apps: number;
  hot_days: number;
}
export interface WarehouseStatus {
  partitions: number;
  archived_rows: number;
  archive_bytes: number;
  csv_equivalent_bytes: number;
  ratio: number;
  archived_until: string | null;
  hot_rows: number;
  hot_bytes: number;
  topic_weeks: number;
  ok: boolean;
  message: string;
}
export interface Topic {
  term: string;
  minutes: number;
  recent_minutes: number;
  app: string;
}
export interface TopicsReport {
  ready: boolean;
  message: string;
  titles_seen: number;
  topics: Topic[];
}
export interface DataHealth {
  collecting_since: string | null;
  last_session_end: string | null;
  sessions: number;
  titles: number;
  queued_rows: number;
  last_backup: string | null;
  backup_folder: string;
  errors_total: number;
  errors_recent: string[];
  data_bytes: number;
  retention_days: number | null;
  audit_entries: number;
}
export interface AuditEntry {
  at: string;
  action: string;
  detail: string;
  outcome: string;
}
export interface VerifyReport {
  ok: boolean;
  usage_rows: number;
  chain_rows: number;
  first_bad_row: number | null;
  message: string;
}
export interface AuditVerify {
  ok: boolean;
  entries: number;
  message: string;
}
export interface WeekSummary {
  days: { start: string; label: string; secs: number; pct: number }[];
  total_secs: number;
  prev_total_secs: number;
  change_pct: number | null;
  apps: { name: string; secs: number; prev_secs: number; change: string }[];
}
export interface Anomaly {
  id: string;
  app_name: string;
  started_at: string;
  duration_secs: number;
  score: number;
  reasons: string[];
}
export interface AnomalyReport {
  ready: boolean;
  message: string;
  sessions_analysed: number;
  anomalies: Anomaly[];
}
export interface SelfTest {
  ready: boolean;
  message: string;
  injected: number;
  found_in_top_k: number;
  recall_at_k: number;
  random_expectation: number;
}

@Injectable({ providedIn: "root" })
export class PrivacyService {
  private engine = inject(WorkspaceEngineService);

  settings = signal<AppSettings | null>(null);
  consentDismissed = signal(false);
  health = signal<DataHealth | null>(null);
  audit = signal<AuditEntry[]>([]);
  verify = signal<VerifyReport | null>(null);
  auditCheck = signal<AuditVerify | null>(null);
  week = signal<WeekSummary | null>(null);
  warehouse = signal<WarehouseStatus | null>(null);
  topics = signal<TopicsReport | null>(null);
  anomalies = signal<AnomalyReport | null>(null);
  selftest = signal<SelfTest | null>(null);
  /** Name of the action that is running, or "" when idle. */
  busy = signal("");

  /** True until the user has accepted the consent screen (never shown over sample data). */
  needsConsent = computed(() => {
    const s = this.settings();
    return !this.engine.demo() && s !== null && !s.consent_at && !this.consentDismissed();
  });

  constructor() {
    // The weekly summary is recalculated by the backend each minute while Activity is open.
    effect(() => {
      const tab = this.engine.activeTab();
      const demo = this.engine.demo();
      this.engine.minute();
      untracked(() => {
        if (!demo && tab === "activity") void this.loadWeek();
      });
    });

    // Load what each screen needs when it is opened.
    effect(() => {
      const tab = this.engine.activeTab();
      const demo = this.engine.demo();
      untracked(() => {
        if (demo) return;
        if (tab === "forensics") {
          void this.loadAudit();
          void this.runVerify(false);
          void this.loadWarehouse();
          void this.loadAuditCheck();
          void this.loadAnomalies();
          void this.loadHealth();
        } else if (tab === "settings") {
          void this.loadSettings();
          void this.loadHealth();
          void this.loadWarehouse();
        } else if (tab === "patterns") {
          void this.loadTopics();
        }
      });
    });
  }

  async loadWeek(): Promise<void> {
    try {
      this.week.set(await invoke<WeekSummary>("week_summary"));
    } catch {
      /* ignore: the interface falls back to the sessions it already has */
    }
  }

  init(): void {
    void this.loadSettings();
  }

  private fail(what: string, e: unknown): void {
    this.engine.notify(`${what}: ${e}`);
  }

  async loadSettings(): Promise<void> {
    try {
      this.settings.set(await invoke<AppSettings>("get_settings"));
    } catch {
      /* not running inside the app (plain browser): nothing to load */
    }
  }

  async acceptConsent(startAtSignIn: boolean): Promise<void> {
    try {
      this.settings.set(await invoke<AppSettings>("accept_consent", { startAtSignIn }));
      this.engine.autostart.set(startAtSignIn);
      await this.engine.refreshLight();
      this.engine.notify("Tracking started");
    } catch (e) {
      this.fail("Couldn't save your choice", e);
    }
  }
  dismissConsent(): void {
    this.consentDismissed.set(true);
    this.engine.notify("Tracking stays off until you accept. Open Settings or the tray menu when you're ready.");
  }
  reopenConsent(): void {
    this.consentDismissed.set(false);
  }

  /* ----- settings ----- */

  private async apply(command: string, args: Record<string, unknown>, what: string): Promise<void> {
    try {
      this.settings.set(await invoke<AppSettings>(command, args));
    } catch (e) {
      this.fail(what, e);
    }
  }
  setRetention(days: number | null): Promise<void> {
    return this.apply("set_retention", { days }, "Couldn't change retention").then(() => this.loadHealth());
  }
  setSuggestionApps(count: number): Promise<void> {
    return this.apply("set_suggestion_apps", { count }, "Couldn't change the setting");
  }
  setSuggestions(enabled: boolean): Promise<void> {
    return this.apply("set_suggestions", { enabled }, "Couldn't change suggestions");
  }
  addExcluded(name: string): Promise<void> {
    const list = [...(this.settings()?.excluded_exes ?? []), name];
    return this.apply("set_excluded", { list }, "Couldn't save the exclusion");
  }
  removeExcluded(name: string): Promise<void> {
    const list = (this.settings()?.excluded_exes ?? []).filter((x) => x !== name);
    return this.apply("set_excluded", { list }, "Couldn't save the exclusion");
  }
  addRoot(folder: string): Promise<void> {
    const list = [...(this.settings()?.extra_launch_roots ?? []), folder];
    return this.apply("set_launch_roots", { list }, "Couldn't save the folder");
  }
  removeRoot(folder: string): Promise<void> {
    const list = (this.settings()?.extra_launch_roots ?? []).filter((x) => x !== folder);
    return this.apply("set_launch_roots", { list }, "Couldn't save the folder");
  }

  /* ----- data health, audit, forensics ----- */

  async loadHealth(): Promise<void> {
    if (this.engine.demo()) return;
    try {
      this.health.set(await invoke<DataHealth>("data_health"));
    } catch {
      /* ignore */
    }
  }
  async loadAudit(): Promise<void> {
    try {
      this.audit.set(await invoke<AuditEntry[]>("get_audit", { limit: 100 }));
    } catch {
      /* ignore */
    }
  }
  async runVerify(record: boolean): Promise<void> {
    if (record) this.busy.set("verify");
    try {
      this.verify.set(await invoke<VerifyReport>("verify_integrity", { record }));
      if (record) {
        void this.loadAudit();
        void this.loadAuditCheck();
      }
    } catch (e) {
      this.fail("Couldn't check the records", e);
    } finally {
      if (record) this.busy.set("");
    }
  }
  async loadWarehouse(): Promise<void> {
    try {
      this.warehouse.set(await invoke<WarehouseStatus>("warehouse_status"));
    } catch {
      /* ignore */
    }
  }
  async loadTopics(): Promise<void> {
    try {
      this.topics.set(await invoke<TopicsReport>("get_topics"));
    } catch {
      /* ignore */
    }
  }
  async compactNow(): Promise<void> {
    if (this.engine.demo()) {
      this.engine.notify("Archiving works on your real records. Turn off sample data first.");
      return;
    }
    this.busy.set("compact");
    try {
      this.engine.notify(await invoke<string>("compact_now"));
      await Promise.all([this.loadWarehouse(), this.loadHealth(), this.loadAudit()]);
    } catch (e) {
      this.fail("Couldn't archive", e);
    } finally {
      this.busy.set("");
    }
  }
  setHotDays(days: number): Promise<void> {
    return this.apply("set_hot_days", { days }, "Couldn't change the setting");
  }
  async openResource(term: string, kind: "tutorials" | "papers" | "videos"): Promise<void> {
    if (this.engine.demo()) {
      this.engine.notify("These links search the web for the topic. Sample topics are only a preview.");
      return;
    }
    try {
      await invoke("open_resource_search", { term, kind });
    } catch (e) {
      this.fail("Couldn't open the search", e);
    }
  }

  async loadAuditCheck(): Promise<void> {
    try {
      this.auditCheck.set(await invoke<AuditVerify>("verify_audit"));
    } catch {
      /* ignore */
    }
  }
  async rebaseline(): Promise<void> {
    try {
      const n = await invoke<number>("rebaseline_integrity");
      this.engine.notify(`New baseline set over ${n} rows`);
      await this.runVerify(true);
    } catch (e) {
      this.fail("Couldn't reset the baseline", e);
    }
  }
  async loadAnomalies(): Promise<void> {
    this.busy.set(this.busy() || "anomalies");
    try {
      this.anomalies.set(await invoke<AnomalyReport>("get_anomalies"));
    } catch (e) {
      this.fail("Couldn't look for unusual sessions", e);
    } finally {
      if (this.busy() === "anomalies") this.busy.set("");
    }
  }
  async runSelftest(): Promise<void> {
    this.busy.set("selftest");
    try {
      this.selftest.set(await invoke<SelfTest>("anomaly_selftest"));
      void this.loadAudit();
    } catch (e) {
      this.fail("Self-test failed", e);
    } finally {
      this.busy.set("");
    }
  }
  async exportReport(): Promise<void> {
    if (this.engine.demo()) {
      this.engine.notify("Reports use your real records. Turn off sample data first.");
      return;
    }
    this.busy.set("report");
    try {
      this.engine.notify("Report saved to " + (await invoke<string>("export_report")));
      void this.loadAudit();
    } catch (e) {
      this.fail("Couldn't create the report", e);
    } finally {
      this.busy.set("");
    }
  }

  async deleteAll(): Promise<boolean> {
    this.busy.set("delete");
    try {
      this.engine.notify(await invoke<string>("delete_all_data"));
      this.anomalies.set(null);
      this.verify.set(null);
      this.selftest.set(null);
      await Promise.all([this.engine.refreshSessions(), this.engine.refreshLight(), this.loadHealth(), this.loadAudit()]);
      return true;
    } catch (e) {
      this.fail("Couldn't delete the data", e);
      return false;
    } finally {
      this.busy.set("");
    }
  }
}
