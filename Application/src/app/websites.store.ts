import { computed, signal } from "@angular/core";
import { invoke } from "@tauri-apps/api/core";

export interface SiteTotal {
  name: string;
  url: string | null;
  secs: number;
  visits: number;
  suggested_in: string[];
  days: number;
  hours: number[];
}

export class WebsitesStore {
  sites = signal<SiteTotal[] | null>(null);
  failed = signal(false);
  days = signal(7);
  total = computed(() => (this.sites() ?? []).reduce((sum, s) => sum + s.secs, 0));

  setDays(days: number): void {
    this.days.set(days);
    this.sites.set(null);
  }
  async load(days: number): Promise<void> {
    if (document.hidden) return;
    try {
      const sites = await invoke<SiteTotal[]>("website_usage", { days });
      if (days !== this.days()) return;
      this.sites.set(sites);
      this.failed.set(false);
    } catch {
      this.failed.set(true);
    }
  }
  height(s: SiteTotal, secs: number): number {
    return (secs / Math.max(1, ...s.hours)) * 100;
  }
  peak(s: SiteTotal): string {
    return this.clock(s.hours.indexOf(Math.max(...s.hours)));
  }
  clock(h: number): string {
    return `${h % 12 || 12} ${h < 12 ? "am" : "pm"}`;
  }
  hourNow(): number {
    return new Date().getHours();
  }
  time(secs: number): string {
    const m = Math.floor(secs / 60);
    if (m < 1) return "under 1 min";
    return m < 60 ? `${m} min` : `${Math.floor(m / 60)}h ${m % 60}m`;
  }
}
