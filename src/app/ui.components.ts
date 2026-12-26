import { Component, computed, inject, input } from "@angular/core";
import { WorkspaceEngineService } from "./engine.service";

const ICONS: Record<string, string> = {
  predictions: "M13 2 4 14h7l-1 8 9-12h-7z",
  patterns: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
  workspaces: "M12 3 3 8l9 5 9-5zM3 13l9 5 9-5",
  rules: "M6 3v12M18 9a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM18 9c0 6-12 3-12 6",
  websites: "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18",
  activity: "M3 12h4l3-8 4 16 3-8h4",
  settings: "M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M14 4v4M8 10v4M16 16v4",
  search: "M11 19a8 8 0 1 1 0-16 8 8 0 0 1 0 16zM21 21l-4.3-4.3",
  play: "M7 4v16l13-8z",
  pause: "M8 5v14M16 5v14",
  check: "M5 12.5l4.5 4.5L19 7",
  plus: "M12 5v14M5 12h14",
  clock: "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM12 7v5l3 2",
  moon: "M20 14.5A8 8 0 1 1 9.5 4 6.5 6.5 0 0 0 20 14.5z",
  trash: "M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3",
  open: "M7 17 17 7M8 7h9v9",
  close: "M6 6l12 12M18 6 6 18",
  download: "M12 4v11M7 11l5 5 5-5M5 20h14",
  app: "M3 5h18v14H3zM3 9h18",
  link: "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1",
  bolt: "M13 2 4 14h7l-1 8 9-12h-7z",
  forensics: "M12 3 4 6v6c0 4.5 3.2 7.6 8 9 4.8-1.4 8-4.5 8-9V6zM9 12l2.2 2.2L15.5 10",
  shield: "M12 3 4 6v6c0 4.5 3.2 7.6 8 9 4.8-1.4 8-4.5 8-9V6zM9 12l2.2 2.2L15.5 10",
  alert: "M12 4 3 20h18zM12 10v4M12 17v.5",
  file: "M7 3h7l5 5v13H7zM14 3v5h5",
  refresh: "M4 12a8 8 0 0 1 14-5.3M20 4v5h-5M20 12a8 8 0 0 1-14 5.3M4 20v-5h5",
};

@Component({
  selector: "app-icon",
  template: `<svg viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path [attr.d]="path()" /></svg>`,
  styles: [":host{display:inline-flex;line-height:0}"],
})
export class AppIconComponent {
  name = input.required<string>();
  size = input(16);
  path = computed(() => ICONS[this.name()] ?? "");
}

const BRANDS: [string, string, string][] = [
  ["code", "#2a9df4", "#0b5a9b"],
  ["terminal", "#3b3b44", "#1b1b20"],
  ["powershell", "#2f6bd6", "#16357a"],
  ["chrome", "#f2994a", "#c7382b"],
  ["edge", "#2fc3a6", "#1d6fb8"],
  ["firefox", "#ff9f43", "#d6401f"],
  ["figma", "#a259ff", "#5b2bd1"],
  ["slack", "#7a2a82", "#3a0f40"],
  ["notion", "#3a3a40", "#15151a"],
  ["spotify", "#25d366", "#0f8a3c"],
  ["zoom", "#3b9bff", "#1560d4"],
  ["obsidian", "#9d6cf5", "#5a2fc0"],
  ["teams", "#6f74dd", "#3c40a8"],
  ["outlook", "#2b8be0", "#0a4f9e"],
  ["discord", "#6d7bff", "#3b46c9"],
  ["explorer", "#f7c548", "#c98a12"],
  ["notepad", "#4cb4f7", "#1d76c4"],
];

@Component({
  selector: "app-glyph",
  template: `@if (icon(); as src) {
      <span class="t" [style.width.px]="size()" [style.height.px]="size()" [style.border-radius.px]="size() * 0.24">
        <img [src]="src" alt="" draggable="false" [style.width.%]="inset()" [style.height.%]="inset()" />
      </span>
    } @else {
      <span class="g" [style.width.px]="size()" [style.height.px]="size()" [style.background]="bg()" [style.border-radius.px]="size() * 0.24" [style.font-size.px]="size() * 0.5">{{ initial() }}</span>
    }`,
  styles: [
    ":host{display:inline-flex;line-height:0;flex:none}",
    ".g{display:inline-grid;place-items:center;flex:none;color:#fff;font-weight:600;letter-spacing:0;text-shadow:0 1px 1px rgba(0,0,0,.18);box-shadow:inset 0 0.5px 0 rgba(255,255,255,.4),inset 0 -8px 12px -8px rgba(0,0,0,.25),0 0.5px 1.5px rgba(0,0,0,.28)}",
    ".t{display:inline-grid;place-items:center;flex:none;overflow:hidden;background:var(--raised,#fff);box-shadow:0 0 0 0.5px rgba(0,0,0,.16),0 1px 2px rgba(0,0,0,.14),inset 0 0.5px 0 rgba(255,255,255,.6)}",
    ".t img{object-fit:contain;pointer-events:none;user-select:none}",
  ],
})
export class AppGlyphComponent {
  private engine = inject(WorkspaceEngineService);
  name = input.required<string>();
  size = input(24);
  icon = computed(() => this.engine.iconByName().get(this.name()));
  /** Real icons sit inside the tile with a little breathing room; tiny ones get less. */
  inset = computed(() => (this.size() < 22 ? 90 : 78));
  initial = computed(() => (this.name().trim()[0] ?? "?").toUpperCase());
  bg = computed(() => {
    const n = this.name().toLowerCase();
    const hit = BRANDS.find((b) => n.includes(b[0]));
    if (hit) return `linear-gradient(145deg, ${hit[1]}, ${hit[2]})`;
    let h = 0;
    for (const c of n) h = (h * 31 + c.charCodeAt(0)) % 360;
    return `linear-gradient(145deg, hsl(${h} 22% 58%), hsl(${h} 24% 40%))`;
  });
}

interface Pane {
  x: number;
  y: number;
  w: number;
  h: number;
}

@Component({
  selector: "app-blueprint",
  imports: [AppGlyphComponent],
  template: `<div class="bp" role="img" [attr.aria-label]="'Window layout: ' + layout()">
    @for (p of panes(); track $index) {
      <div class="slot" [style.left.%]="p.x" [style.top.%]="p.y" [style.width.%]="p.w" [style.height.%]="p.h">
        <div class="pane"><app-glyph [name]="names()[$index] ?? '?'" [size]="compact() ? 14 : 22" /></div>
      </div>
    }
  </div>`,
  styles: [
    ".bp{position:relative;aspect-ratio:16/10;width:100%;border-radius:12px;background:var(--well,#f2f2f4);box-shadow:inset 0 0 0 0.5px var(--line,rgba(0,0,0,.08));overflow:hidden;padding:4px}",
    ".slot{position:absolute;padding:3px;box-sizing:border-box}",
    ".pane{width:100%;height:100%;display:grid;place-items:center;border-radius:7px;background:var(--panel,#fff);box-shadow:0 0 0 0.5px var(--line,rgba(0,0,0,.08)),0 1px 3px rgba(0,0,0,.08)}",
  ],
})
export class BlueprintComponent {
  layout = input<string>("main-side");
  names = input<string[]>([]);
  compact = input(false);
  /** Up to eight panes. Each layout shares the screen between however many apps there are. */
  panes = computed<Pane[]>(() => {
    const n = Math.max(1, Math.min(this.names().length, 8));
    const layout = this.layout();
    if (n === 1 || layout === "full") return [{ x: 0, y: 0, w: 100, h: 100 }];

    /** `count` panes stacked in a column that starts at x and is w wide. */
    const column = (x: number, w: number, count: number): Pane[] =>
      Array.from({ length: count }, (_, i) => ({ x, y: (100 / count) * i, w, h: 100 / count }));
    /** Spreads `total` panes over `cols` columns, giving the extra ones to the right-hand columns. */
    const grid = (x0: number, width: number, cols: number, total: number): Pane[] => {
      const base = Math.floor(total / cols);
      const extra = total % cols;
      const out: Pane[] = [];
      for (let c = 0; c < cols; c++) {
        out.push(...column(x0 + (width / cols) * c, width / cols, base + (c >= cols - extra ? 1 : 0)));
      }
      return out;
    };

    if (layout === "split") return grid(0, 100, n <= 2 ? n : Math.ceil(Math.sqrt(n)), n);
    if (layout === "tri") {
      // one large pane on the left, everything else in a grid on the right
      const rest = n - 1;
      return [{ x: 0, y: 0, w: 50, h: 100 }, ...grid(50, 50, rest <= 3 ? 1 : 2, rest)];
    }
    // main + sidebar: one main pane and a stack down the right
    return [{ x: 0, y: 0, w: 65, h: 100 }, ...column(65, 35, n - 1)];
  });
}
