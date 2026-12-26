import { Component, OnDestroy, OnInit, input, signal } from "@angular/core";
import { invoke } from "@tauri-apps/api/core";

interface SiteTotal {
  name: string;
  url: string | null;
  secs: number;
  visits: number;
  predicted: boolean;
  days: number;
  hours: number[];
}

@Component({
  selector: "app-websites",
  standalone: true,
  template: `
    <h1>Websites</h1>
    <p>Which sites you use, and when in the day you use them.</p>
    <select class="input" aria-label="Period" (change)="pick($event)">
      <option value="1">Today</option>
      <option value="7" selected>Last 7 days</option>
      <option value="30">Last 30 days</option>
    </select>
    @if (demo()) {
      <p>Websites are shown in the desktop app.</p>
    } @else if (failed()) {
      <p>Websites could not be loaded. Restart the app and try again.</p>
    } @else if (sites() === null) {
      <p>Loading…</p>
    } @else if (sites()!.length === 0) {
      <p>No browser activity recorded for this period.</p>
    } @else {
      <ul>
        @for (s of sites(); track s.name) {
          <li>
            <div class="row">
              <strong>{{ s.name }}</strong>
              @if (s.predicted) { <small>Suggested now</small> }
              <span class="total">{{ time(s.secs) }}</span>
              @if (s.url) { <button type="button" class="ghost sm" (click)="open(s.url)">Open</button> }
            </div>
            <p>Seen on {{ s.days }} {{ s.days === 1 ? "day" : "days" }}, {{ s.visits }} {{ s.visits === 1 ? "visit" : "visits" }}. Busiest around {{ peak(s) }}.</p>
            <div class="hours" role="img" [attr.aria-label]="s.name + ' by hour of day, busiest around ' + peak(s)">
              @for (h of s.hours; track $index) {
                <i [class.now]="$index === hourNow()" [style.height.%]="height(s, h)" [title]="clock($index) + ': ' + time(h)"></i>
              }
            </div>
            <div class="axis"><span>12 am</span><span>6 am</span><span>12 pm</span><span>6 pm</span><span>12 am</span></div>
          </li>
        }
      </ul>
    }
  `,
  styles: `
    :host { display: block; }
    h1 { margin: 0 0 4px; font-size: 1.7rem; }
    p { color: var(--ink2); margin: 6px 0 12px; }
    ul { list-style: none; margin: 16px 0 0; padding: 0; }
    li { padding: 18px 0; border-top: 1px solid rgba(var(--fg-rgb), 0.12); }
    .row { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
    small { color: var(--accent-ink); }
    .total { margin-left: auto; }
    .hours { display: flex; align-items: flex-end; gap: 2px; height: 48px; }
    .hours i { flex: 1; min-height: 2px; background: rgba(var(--accent-rgb), 0.6); }
    .hours i.now { background: var(--accent-ink); }
    .axis { display: flex; justify-content: space-between; color: var(--ink2); font-size: 0.8rem; }
  `,
})
export class WebsitesComponent implements OnInit, OnDestroy {
  demo = input(false);
  sites = signal<SiteTotal[] | null>(null);
  failed = signal(false);
  private days = 7;
  private timer?: ReturnType<typeof setInterval>;

  ngOnInit(): void {
    void this.load();
    this.timer = setInterval(() => void this.load(), 15000);
  }
  ngOnDestroy(): void {
    clearInterval(this.timer);
  }
  pick(e: Event): void {
    this.days = Number((e.target as HTMLSelectElement).value);
    this.sites.set(null);
    void this.load();
  }
  async load(): Promise<void> {
    if (this.demo() || document.hidden) return;
    const days = this.days;
    try {
      const sites = await invoke<SiteTotal[]>("website_usage", { days });
      if (days !== this.days) return;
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
  open(url: string): void {
    void invoke("open_website", { url }).catch(() => this.failed.set(true));
  }
}
