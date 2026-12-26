import { Component, Input, OnInit, signal } from "@angular/core";
import { invoke } from "@tauri-apps/api/core";

interface Status { locked: boolean; encrypted: boolean; password_mode: boolean; transfer: boolean }

interface Cleanup { items: string[]; bytes: number; failed: string[] }

function seenRisks(): boolean {
  try { return localStorage.getItem("pt.risksSeen") === "1"; } catch { return false; }
}

@Component({
  selector: "app-security",
  standalone: true,
  styleUrl: "./app.component.css",
  template: `
    @if (lockOnly) {
      @if (status()?.locked) {
        <div style="position:fixed;inset:48px 0 0 0;z-index:1000;display:grid;place-content:center;gap:12px;background:#111;color:#fff">
          <p>PersonaTrace is locked</p>
          <input #pw class="input" type="password" placeholder="Password" (keydown.enter)="unlock(pw.value)" />
          <button type="button" class="cta" (click)="unlock(pw.value)">Unlock</button>
          <p role="alert">{{ message() }}</p>
        </div>
      }
    } @else {
      @if (showRisks()) {
        <div role="dialog" aria-modal="true" aria-labelledby="risk-title" style="position:fixed;inset:48px 0 0 0;z-index:900;display:grid;place-items:center;background:rgba(0,0,0,.65);padding:16px">
          <div style="max-width:560px;max-height:100%;overflow:auto;background:#1c1c1f;color:#f2f2f2;border-radius:12px;padding:24px">
            <h2 id="risk-title">Before you rely on encryption</h2>
            <ul>
              <li><b>You can lose your data for good.</b> A forgotten password has no reset.</li>
              <li><b>A device key stops working</b> after a CPU change or Windows reinstall, and may after other major repairs or moving to a new PC or account.</li>
              <li><b>Don't delete or edit keystore.json.</b> Without it, encrypted files can't be opened.</li>
              <li><b>It isn't total protection.</b> With a device key, programs running as you can still open the data. Settings, logs and reports stay readable.</li>
              <li><b>Readable exports are not protected.</b> Delete them when you no longer need them.</li>
            </ul>
            <h3>Changing your CPU or reinstalling Windows?</h3>
            @if (status()?.password_mode) {
              <p>Your password key doesn't depend on the hardware, so you don't need to decrypt. Keep the data folder, including keystore.json, and remember the password.</p>
            } @else if (status()?.transfer) {
              <p><b>Your data is decrypted and ready.</b> Make the change, open PersonaTrace, then press Encrypt. Until then anyone with access can read it.</p>
            } @else {
              <ol>
                <li>Press "Decrypt for upgrade" now, while this PC still works.</li>
                <li>Shut down and make the change. If reinstalling Windows, copy C:\Automater_Database to another drive first and restore it afterwards.</li>
                <li>Open PersonaTrace and press Encrypt.</li>
              </ol>
              <button type="button" class="ghost sm" (click)="prepare()">Decrypt for upgrade</button>
            }
            <p role="status">{{ message() }}</p>
            <button type="button" class="cta sm" (click)="closeRisks()">I understand</button>
          </div>
        </div>
      }
      @if (status()?.transfer) {
        <p role="alert"><b>Hardware change mode: your data is not encrypted.</b> Press Encrypt when the upgrade is done.</p>
      }
      <div class="setting">
        <div><p class="setting-name">Risks and hardware upgrades</p></div>
        <button type="button" class="ghost sm" (click)="showRisks.set(true)">Read before upgrading</button>
      </div>
      <div class="setting">
        <div><p class="setting-name">Encrypt stored data</p>
          <p class="dim small">{{ status()?.encrypted ? "On" : "Off: anyone who can open the files can read them" }}</p></div>
        <button type="button" class="ghost sm" (click)="toggle()">{{ status()?.encrypted ? "Decrypt" : "Encrypt" }}</button>
      </div>
      <div class="setting stack-col">
        <div><p class="setting-name">Key: {{ status()?.password_mode ? "your password" : "this device and Windows account" }}</p>
          <p class="dim small">A forgotten password cannot be recovered. A device key is lost if Windows is reinstalled or the CPU is replaced, so keep a readable export.</p></div>
        <div class="inline">
          <input #np class="input" type="password" placeholder="New password (8+ characters)" />
          <input #again class="input" type="password" placeholder="Repeat it" />
          <button type="button" class="ghost sm" (click)="setPassword(np.value, again.value); np.value = again.value = ''">Use password</button>
          @if (status()?.password_mode) { <button type="button" class="ghost sm" (click)="useDevice()">Use device key</button> }
        </div>
      </div>
      <div class="setting">
        <p class="setting-name">Export data</p>
        <div class="inline">
          <button type="button" class="ghost sm" (click)="exportData(true)">Encrypted</button>
          <button type="button" class="ghost sm" (click)="exportData(false)">Readable (decrypted)</button>
        </div>
      </div>
      <div class="setting stack-col">
        <div><p class="setting-name">Apps that are not tracked</p>
          <p class="dim small">Windows lock screen, sign-in, Start and search are always excluded.</p></div>
        <div class="tags">
          @for (x of untracked(); track x) {
            <span class="tag">{{ x }}<button type="button" [attr.aria-label]="'Remove ' + x" (click)="remove(x)">×</button></span>
          }
        </div>
        <div class="inline">
          <input #ex class="input mono" placeholder="for example notepad.exe" />
          <button type="button" class="ghost sm" (click)="add(ex.value); ex.value = ''">Exclude</button>
        </div>
      </div>
      <div class="setting stack-col">
        <div><p class="setting-name">Clean up the database folder</p>
          <p class="dim small">Removes temporary files, the error log and all backups except the newest. Your records, settings and key stay.</p></div>
        <label class="dim small"><input #all type="checkbox" (change)="preview.set(null)" /> Also delete exports, reports and saved images</label>
        <div class="inline">
          <button type="button" class="ghost sm" (click)="clean(all.checked, false)">Show what will be removed</button>
          @if (preview()?.items?.length) {
            <button type="button" class="cta sm" (click)="clean(all.checked, true)">Delete {{ preview()?.items?.length }} items</button>
          }
        </div>
        @for (item of preview()?.items; track item) { <span class="dim small">{{ item }}</span> }
      </div>
      <p class="dim small" role="status">{{ message() }}</p>
    }
  `,
})
export class SecurityComponent implements OnInit {
  @Input() lockOnly = false;
  status = signal<Status | null>(null);
  untracked = signal<string[]>([]);
  message = signal("");
  preview = signal<Cleanup | null>(null);
  showRisks = signal(!seenRisks());

  ngOnInit(): void { void this.run(async () => {}); }

  private async run(action: () => Promise<unknown>): Promise<void> {
    this.message.set("");
    try {
      await action();
    } catch (e) {
      this.message.set(String(e));
    }
    try {
      this.status.set(await invoke<Status>("security_status"));
      this.untracked.set((await invoke<{ untracked_exes: string[] }>("get_settings")).untracked_exes);
    } catch { /* not running inside the desktop app */ }
  }
  clean(includeExports: boolean, apply: boolean) {
    return this.run(async () => {
      const r = await invoke<Cleanup>("clean_database", { includeExports, apply });
      const size = (r.bytes / 1048576).toFixed(1) + " MB";
      this.preview.set(apply ? null : r);
      this.message.set(
        apply ? `Removed ${r.items.length} items (${size})` + (r.failed.length ? `. In use, not removed: ${r.failed.join(", ")}` : "")
          : r.items.length ? `${size} can be freed` : "Nothing to clean up");
    });
  }
  closeRisks() {
    this.showRisks.set(false);
    try { localStorage.setItem("pt.risksSeen", "1"); } catch { /* shown again next time */ }
  }
  prepare() {
    return this.run(async () => {
      await invoke("prepare_hardware_change");
      this.message.set("Decrypted. You can shut down and upgrade now.");
    });
  }
  unlock(password: string) {
    return this.run(async () => { await invoke("unlock", { password }); location.reload(); });
  }
  toggle() {
    const on = !this.status()?.encrypted;
    if (on) this.showRisks.set(true);
    return this.run(() => invoke("set_encryption", { on }));
  }
  setPassword(a: string, b: string) {
    return this.run(async () => {
      this.showRisks.set(true);
      if (a !== b) throw "The passwords do not match";
      await invoke("set_key_password", { password: a });
      this.message.set("Password set");
    });
  }
  useDevice() { return this.run(() => invoke("set_key_password", { password: null })); }
  exportData(encrypted: boolean) {
    return this.run(async () => this.message.set("Exported to " + (await invoke<string>("export_data", { encrypted }))));
  }
  add(name: string) {
    return this.run(() => invoke("set_untracked", { list: [...this.untracked(), name] }));
  }
  remove(name: string) {
    return this.run(() => invoke("set_untracked", { list: this.untracked().filter((x) => x !== name) }));
  }
}
