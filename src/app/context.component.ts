import { Component, Input, OnInit, signal } from "@angular/core";
import { invoke } from "@tauri-apps/api/core";

interface Report {
  items: { name: string; reason: string }[];
  tests: number;
  scores: { name: string; percent: number }[];
}

@Component({
  selector: "app-context-suggest",
  standalone: true,
  styleUrl: "./app.component.css",
  template: `
    @if (accuracyOnly) {
      <div class="setting stack-col">
        <div><p class="setting-name">Prediction accuracy</p>
          <p class="dim small">How often the next app was in the top 3, tested on your newest history ({{ report()?.tests ?? 0 }} app switches).</p></div>
        @if (report()?.scores?.length) {
          <dl class="health">
            @for (s of report()?.scores; track s.name) {
              <div><dt>{{ s.name }}</dt><dd>{{ s.percent.toFixed(0) }}%</dd></div>
            }
          </dl>
        } @else { <p class="dim small">{{ message() || (busy() ? "Calculating…" : "Not enough history to test yet.") }}</p> }
        <div><button type="button" class="ghost sm" [disabled]="busy()" (click)="load()">{{ busy() ? "Working…" : "Recalculate" }}</button></div>
      </div>
    } @else {
    <section class="panel" aria-labelledby="ctx-title" style="display:block;margin-top:24px">
      <div class="panel-head">
        <h2 id="ctx-title">Suggested for this day, time and date</h2>
        <button type="button" class="ghost sm" [disabled]="busy()" (click)="load()">{{ busy() ? "Working…" : "Refresh" }}</button>
      </div>
      <p class="dim small">What usually comes next (a Markov chain), combined with time of day, weekday and part of the month.</p>
      @for (i of report()?.items; track $index) {
        <div class="setting">
          <div><p class="setting-name">{{ i.name }}</p><p class="dim small">{{ i.reason }}</p></div>
        </div>
      } @empty { <p class="dim">{{ message() || "Not enough history yet." }}</p> }
    </section>
    }
  `,
})
export class ContextSuggestComponent implements OnInit {
  @Input() accuracyOnly = false;
  report = signal<Report | null>(null);
  busy = signal(false);
  message = signal("");

  ngOnInit(): void { void this.load(); }

  async load(): Promise<void> {
    this.busy.set(true);
    try {
      this.report.set(await invoke<Report>("context_suggest"));
      this.message.set("");
    } catch (e) {
      this.message.set("Couldn't load results: " + e);
    } finally {
      this.busy.set(false);
    }
  }
}
