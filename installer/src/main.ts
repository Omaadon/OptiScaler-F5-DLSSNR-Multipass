// OptiScaler-F5 Setup UI. It only calls the commands of the Rust core; it decides nothing about files.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import "./style.css";
import logoUrl from "./assets/f5-logo.svg";

type UiError = { code: string; message: string; manifest_path?: string | null };
type Entry =
  | { kind: "add"; path: string; sha256: string; size: number; source: string }
  | { kind: "backup"; path: string; backup_path: string; crc32: string; sha256: string }
  | { kind: "ini_set"; path: string; section: string; key: string; value: string };
type Skipped = { path: string; reason: string };
type Existing = { path: string; choice: "replace" | "keep"; sha256: string; is_proxy: boolean };
type Plan = { existing: Existing[]; warnings: string[]; game_dir: string; exe: string; proxy_name: string; release: string; entries: Entry[]; not_installed: Skipped[]; left_out: Skipped[] };
type Install = { exe_path: string; game_dir: string; manifest_path: string; release: string; proxy_name: string; installed_at: string; preset?: string; state?: "complete" | "unfinished" | "half_updated" | "unreadable" | "gone" };
type FileCheck = { path: string; state: "unchanged" | "modified" | "missing" | "blocked" };
type Preview = { unfinished: boolean; game_running: boolean; foreign: string[]; manifest_path: string; release: string; files: FileCheck[]; backups: { path: string; backup_path: string; present: boolean }[]; needs_decision: string[] };
type Report = { deleted: string[]; restored: string[]; kept: string[]; already_gone: string[]; dirs_removed: string[]; notes: string[]; failed: string[] };
type Detected = { kind: "release" | "extract_first" | "no_release"; dir: string; version: string };
type Setting = [section: string, key: string, value: string];
type Preset = { id: string; name: string; when: string; avoid_proxy: string[]; proxy: string[]; settings: Setting[] };
type Addon = { id: string; name: string; when: string; presets: string[] };
type Presets = { presets: Preset[]; addons: Addon[]; keep: { id: string; name: string; keys: [string, string][] }[] };
type IniSetting = { section: string; key: string; value: string };
type ConfigSetting = { section: string; key: string; name: string; help: string; choices: [value: string, label: string][] };
type ConfigureInfo = { rules: { groups: { name: string; settings: ConfigSetting[] }[] }; proxy: string; values: IniSetting[] };
type SettingsRequest = { kind: "preset"; preset: string; addons: string[]; keep: string[] } | { kind: "configure"; values: IniSetting[]; proxy: string };
type SettingsPreview = { changes: { section: string; key: string; from: string | null; to: string | null }[]; proxy_from: string; proxy_to: string; proxy_replaces: boolean; proxy_restores: boolean; backs_up_ini: boolean; warnings: string[]; game_running: boolean; token: string };
type Channel = "latest" | "nightly";
type Nvfp4 = { game: number; zip: number; have: boolean; url: string };
type Pack = { id: string; kind: "kernels" | "weights" | "builtin"; name: string; about: string; size: number; unpacked: number; blocked: string | null; downloaded: boolean };
type Offer = { channel: Channel; name: string; date: string; size: number; sha256: string; url: string; file: string | null; packs: Pack[] };
type Runtime = { id: string; name: string; about: string; kind: "original" | "modified" | "test"; gpus: string[]; zip: string; zip_size: number; url: string; downloaded: boolean };
type RuntimeInfo = { items: Runtime[]; card: string | null; recommended: string | null };
type RuntimeNow = { present: boolean; ours: boolean; id: string | null; elsewhere: boolean };
type Progress = { done: number; total: number; tag: string; path: string };
type Line2 = { path: string; why: string };
type UpdateCheck = { installed: string; same: boolean; older: boolean | null };
type Recovered = { finished: boolean; release: string };
type UpdatePreview = { from: string; to: string; older: boolean | null; update: string[]; add: string[]; delete: string[]; restore: string[]; backup: Line2[]; missing: string[]; stays: Line2[]; existing: Existing[]; left_out: Skipped[]; warnings: string[]; notes: string[]; up_to_date: boolean; game_running: boolean; token: string };
type PackState = { id: string; blocked: string | null; downloaded: boolean };
type InGame = { id: string; name: string; kind: Pack["kind"]; other: boolean; missing: boolean };
type ExtrasInfo = { release: string; packs: InGame[]; older_game: boolean };

const view = document.getElementById("view")!;
const bottom = document.getElementById("bottom")!;

// ---------- small helpers ----------
function h(tag: string, attrs: Record<string, string> = {}, ...kids: (Node | string)[]): HTMLElement {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  for (const k of kids) e.append(k);
  return e;
}
function btn(text: string, cls: string, onclick: () => void): HTMLButtonElement {
  const b = h("button", { class: `btn ${cls}`.trim(), type: "button" }, text) as HTMLButtonElement;
  b.onclick = onclick;
  return b;
}
/** "1 file", "2 files"; pass the plural for irregular words. */
function n(count: number, word: string, plural = word + "s"): string {
  return `${count} ${count === 1 ? word : plural}`;
}
function asErr(e: unknown): UiError {
  if (e && typeof e === "object" && "code" in e && "message" in e) return e as UiError;
  return { code: "error", message: typeof e === "string" ? e : (e as Error)?.message ?? String(e) };
}

/** Run a job that reads or changes a game folder. Every control is locked until it ends, so no second one can start. */
async function working<T>(job: () => Promise<T>): Promise<T> {
  const locked = Array.from(document.querySelectorAll<HTMLButtonElement | HTMLSelectElement | HTMLInputElement>("button, select, input")).filter((e) => !e.disabled);
  for (const e of locked) e.disabled = true;
  try { return await job(); } finally { for (const e of locked) e.disabled = false; }
}

// Windows virtual-key codes the menu key can be set to, by name.
const KEY_NAMES: Record<number, string> = { 0x08: "Backspace", 0x09: "Tab", 0x13: "Pause", 0x14: "Caps Lock", 0x20: "Space", 0x21: "Page Up", 0x22: "Page Down", 0x23: "End", 0x24: "Home", 0x2d: "Insert", 0x2e: "Delete", 0x90: "Num Lock", 0x91: "Scroll Lock" };
function keyName(v: string): string {
  const t = v.trim();
  if (t === "" || t.toLowerCase() === "auto") return "Insert"; // the default menu key
  const num = Number(t);
  if (num < 0) return ""; // -1: no key
  if (!Number.isFinite(num)) return `key ${t}`;
  if (KEY_NAMES[num]) return KEY_NAMES[num];
  if (num >= 0x70 && num <= 0x87) return `F${num - 0x6f}`;
  if ((num >= 0x30 && num <= 0x39) || (num >= 0x41 && num <= 0x5a)) return String.fromCharCode(num);
  return `key ${t}`;
}

type Step = "release" | "game" | "review" | "install";
const STEPS: [Step, string, string][] = [["release", "01", "Release"], ["game", "02", "Game"], ["review", "03", "Review"], ["install", "04", "Install"]];
function tickIcon(): SVGElement {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", "0 0 12 12");
  s.setAttribute("aria-hidden", "true");
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("d", "M1.5 6.5 L4.5 9.5 L10.5 2.5");
  p.setAttribute("fill", "none");
  p.setAttribute("stroke", "currentColor");
  p.setAttribute("stroke-width", "1.8");
  s.append(p);
  return s;
}
/** `now` is the current step (or null), `doneUpTo` the number of steps finished. */
function stepStrip(doneUpTo: number, now: number | null): HTMLElement {
  const ol = h("ol", { class: "steps", "aria-label": "Steps" });
  STEPS.forEach(([, num, label], i) => {
    const cls = i < doneUpTo ? "done" : i === now ? "now" : "";
    const li = h("li", cls ? { class: cls } : {});
    if (cls === "done") li.append(tickIcon());
    li.append(`${num} ${label}`);
    if (cls === "done") li.append(h("span", { class: "sr" }, " (done)"));
    if (i === now) li.setAttribute("aria-current", "step");
    ol.append(li);
  });
  return ol;
}

function show(nodes: Node[], actions: Node[] = [], page: "setup" | "installed" | "" = "") {
  view.replaceChildren(...nodes);
  bottom.replaceChildren(...actions);
  view.scrollTop = 0;
  view.focus({ preventScroll: true });
  for (const [id, p] of [["nav-setup", "setup"], ["nav-installed", "installed"]]) {
    const b = document.getElementById(id)!;
    if (p === page) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  }
}

// ---------- status texts ----------
function bar(title: string, count?: number): HTMLElement {
  return h("h2", { class: "bar" }, title, h("span", { class: "grow" }), ...(count === undefined ? [] : [h("span", { class: "count" }, String(count))]));
}
function readText(text: string, dim = false): HTMLElement {
  return h("p", { class: dim ? "read dim" : "read" }, text);
}
function statusOk(text: string): HTMLElement {
  return h("div", { class: "status ok", role: "status" }, text);
}
function statusWarn(text: string): HTMLElement {
  return h("div", { class: "status warn" }, h("span", { class: "bang", "aria-label": "Warning" }, "!"), text);
}
function errorPanel(text: string, title = "Problem"): HTMLElement {
  return h("div", { class: "err", role: "alert" }, h("span", { class: "t" }, title), text);
}
function callout(tag: string, color: "orange" | "ok" | "accent" | "warn" | "error", text: string): HTMLElement {
  return h("div", { class: `callout c-${color}` }, h("span", { class: `tag t-${color}` }, tag), h("span", { class: "body" }, text));
}

// ---------- file lists in a screen panel ----------
type Line = { tag: string; color: string; text: string | Node[]; children?: Line[] };
const MAX_LINES = 12;

function lineEl(l: Line, child = false): HTMLElement {
  const txt = typeof l.text === "string" ? [l.text] : l.text;
  return h("div", { class: child ? "ln child" : "ln" }, h("span", { class: `tag t-${l.color}` }, l.tag), h("span", { class: "p" }, ...txt));
}
function flatCount(lines: Line[]): number {
  return lines.reduce((a, l) => a + (l.children ? l.children.length : 1), 0);
}
function panel(lines: Line[], emptyText = ""): HTMLElement {
  const box = h("div", { class: "panel" });
  const inner = h("div", { class: "lines" });
  box.append(inner);
  if (!lines.length) {
    inner.append(lineEl({ tag: "", color: "dim", text: emptyText }));
    return box;
  }
  const reveal = () => box.classList.add("more-open");
  for (const l of lines) {
    if (!l.children) {
      inner.append(lineEl(l));
      continue;
    }
    const kids = h("div", { hidden: "" }, ...l.children.map((c) => lineEl(c, true)));
    const d = h("button", { class: "disc", type: "button", "aria-expanded": "false" }, h("span", { class: `tag t-${l.color}` }, l.tag), h("span", { class: "p" }, ...(typeof l.text === "string" ? [l.text] : l.text)), h("span", { class: "chev", "aria-hidden": "true" }, "+")) as HTMLButtonElement;
    d.onclick = () => {
      const openNow = kids.hasAttribute("hidden");
      if (openNow) { kids.removeAttribute("hidden"); reveal(); } else kids.setAttribute("hidden", "");
      d.setAttribute("aria-expanded", String(openNow));
      d.querySelector(".chev")!.textContent = openNow ? "-" : "+";
    };
    inner.append(d, kids);
  }
  const shown = lines.length;
  if (shown > MAX_LINES) {
    box.classList.add("clipped");
    const more = btn(`Show all ${flatCount(lines)}`, "small", () => { reveal(); more.remove(); }) as HTMLButtonElement;
    box.append(h("div", { class: "moreRow" }, more));
  }
  return box;
}
/** Group long folders (5 or more files, at least two levels deep) into one expandable line. Paths in `extra` come from
 * an optional pack and are marked. */
function groupLines(paths: string[], tag: string, color: string, extra = new Set<string>()): Line[] {
  const mark = (p: string) => (extra.has(p) ? "   (Extras)" : "");
  const byDir = new Map<string, string[]>();
  for (const p of paths) {
    const i = p.lastIndexOf("/");
    const dir = i > 0 && p.slice(0, i).includes("/") ? p.slice(0, i + 1) : "";
    if (dir) byDir.set(dir, [...(byDir.get(dir) ?? []), p]);
  }
  const out: Line[] = [];
  const done = new Set<string>();
  for (const p of paths) {
    const i = p.lastIndexOf("/");
    const dir = i > 0 ? p.slice(0, i + 1) : "";
    const files = dir ? byDir.get(dir) : undefined;
    if (files && files.length >= 5) {
      if (done.has(dir)) continue;
      done.add(dir);
      const from = files.some((f) => extra.has(f)) ? "   (with Extras)" : "";
      out.push({ tag, color, text: `${dir}   ${n(files.length, "file")}${from}`, children: files.map((f) => ({ tag, color, text: f.slice(dir.length) + mark(f) })) });
    } else {
      out.push({ tag, color, text: p + mark(p) });
    }
  }
  return out;
}

// ---------- progress (events from the core) ----------
let onDownload: ((done: number) => void) | null = null;
void listen<{ done: number }>("download", (ev) => onDownload?.(ev.payload.done));
let onProgress: ((p: Progress) => void) | null = null;
void listen<Progress>("progress", (ev) => onProgress?.(ev.payload));

function progressScreen(title: string, step: number | null, total: number): { finish: () => void } {
  const fill = h("div", { class: "fill" });
  const num = h("span", { class: "num", "aria-hidden": "true" }, `0 / ${total}`);
  const track = h("div", { class: "track", role: "progressbar", "aria-label": title, "aria-valuemin": "0", "aria-valuemax": String(total), "aria-valuenow": "0" }, h("div", { class: "plates" }, fill));
  const live = h("ul", { class: "live", role: "log", "aria-live": "polite", "aria-label": "What is happening" });
  show(
    [...(step !== null ? [stepStrip(step, step)] : []), bar(title), h("div", { class: "reactor" }, track, num), live],
    [],
  );
  const tagColor: Record<string, string> = { COPY: "dim", UPDATE: "accent", ADD: "ok", BACKUP: "warn", INI: "accent", DELETE: "orange", RESTORE: "ok", KEEP: "accent", GONE: "dim", FAILED: "error" };
  onProgress = (p) => {
    const t = p.total || total;
    fill.style.width = `${Math.min(100, (p.done / t) * 100)}%`;
    num.textContent = `${p.done} / ${t}`;
    track.setAttribute("aria-valuenow", String(p.done));
    track.setAttribute("aria-valuemax", String(t));
    live.append(h("li", {}, h("span", { class: `tag t-${tagColor[p.tag] ?? "dim"}` }, p.tag), h("span", { class: "p" }, p.path)));
    live.scrollTop = live.scrollHeight;
  };
  return { finish: () => { onProgress = null; } };
}

// ---------- screen 1: pick the release zip and the game ----------
type Source = "folder" | Channel | "zip";
let source: Source | "" = ""; // "" until the setup has looked beside itself, or if there is no release there
let zipPath = ""; // the zip on this PC the player chose
const offers: Partial<Record<Channel, Offer>> = {}; // what GitHub has, asked only when the player picks a download
let detected: Detected | null = null;
let exePath = "";
let proxy = "dxgi.dll";
let defaultProxy = "dxgi.dll";
let proxyPicked = false; // the player chose the file name, so a preset only changes it if it cannot work
let proxies: string[] = [];
let presetRules: Presets | null = null;
let preset = "d3d12";
let addons: string[] = [];

async function loadPresets(): Promise<Presets> {
  presetRules ??= await invoke<Presets>("preset_rules");
  return presetRules;
}

/** A labelled tick box. */
function tick(text: string, checked: boolean, onchange: (on: boolean) => void, disabled = false): HTMLElement {
  const c = h("input", { type: "checkbox" }) as HTMLInputElement;
  c.checked = checked;
  c.disabled = disabled;
  c.onchange = () => onchange(c.checked);
  return h("label", { class: "tick" }, c, h("span", {}, text));
}

/** The preset list with its explanation and add-on ticks. `set` gets every change. */
function presetPicker(rules: Presets, id: string, picked: string[], set: (id: string, addons: string[]) => void): Node[] {
  const sel = h("select", { id: "preset", "aria-describedby": "preset-about" }, ...rules.presets.map((p) => h("option", { value: p.id }, p.name))) as HTMLSelectElement;
  sel.value = id;
  const about = h("p", { class: "read dim", id: "preset-about" });
  const extra = h("div");
  let on = [...picked];
  const draw = () => {
    about.textContent = rules.presets.find((p) => p.id === sel.value)!.when;
    extra.replaceChildren(...rules.addons.filter((a) => a.presets.includes(sel.value)).map((a) =>
      tick(`${a.name}. ${a.when}`, on.includes(a.id), (c) => { on = c ? [...on, a.id] : on.filter((x) => x !== a.id); set(sel.value, on); })));
  };
  sel.onchange = () => { on = []; draw(); set(sel.value, on); };
  draw();
  return [h("label", { class: "field-label", for: "preset" }, "Kind of game"), h("div", { class: "row" }, sel), about, extra];
}

async function pickFile(name: string, ext: string[]): Promise<string | null> {
  const r = await open({ multiple: false, directory: false, filters: [{ name, extensions: ext }] });
  return typeof r === "string" ? r : null;
}

/** The release zip for `prepare`: null = the folder the setup is in, "" = nothing to install yet. */
function releaseZip(): string | null {
  if (source === "folder") return null;
  if (source === "zip") return zipPath;
  return source ? offers[source]?.file ?? "" : "";
}

function mb(bytes: number): string {
  return `${(bytes / 1048576).toFixed(0)} MB`;
}

/** Switch to another source. A download source asks GitHub what it has; nothing is downloaded yet. `again`: ask even
 * if it was asked before. After a failure everything is as it was. */
async function chooseSource(s: Source, again = false) {
  if (s === "zip") {
    const p = await pickFile("Release zip", ["zip"]);
    if (!p) return screenStart();
    zipPath = p;
  } else if (s !== "folder" && (again || !offers[s])) {
    show([stepStrip(0, 0), bar("Looking"), readText("Asking GitHub for the newest release.")], [], "setup");
    const stop = btn("Cancel", "", () => { stop.disabled = true; void invoke("cancel_download"); });
    try {
      offers[s] = await working(() => {
        bottom.replaceChildren(stop);
        return invoke<Offer>("look_up_release", { channel: s });
      });
    } catch (e) {
      const err = asErr(e);
      return screenStart(err.code === "cancelled" ? "" : err.message);
    }
  }
  source = s;
  await screenStart();
}

/** Show a download with a Cancel button while `job` runs. Returns "" or what went wrong ("cancelled" for Cancel). */
async function downloading(name: string, size: number, job: () => Promise<void>, page: "setup" | "installed"): Promise<string> {
  const fill = h("div", { class: "fill" });
  const num = h("span", { class: "num", "aria-hidden": "true" }, `0 / ${mb(size)}`);
  const track = h("div", { class: "track", role: "progressbar", "aria-label": "Download", "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": "0" }, h("div", { class: "plates" }, fill));
  onDownload = (done) => {
    const pct = Math.min(100, (done / size) * 100);
    fill.style.width = `${pct}%`;
    num.textContent = `${mb(done)} / ${mb(size)}`;
    track.setAttribute("aria-valuenow", pct.toFixed(0));
  };
  const stop = btn("Cancel", "", () => { stop.disabled = true; void invoke("cancel_download"); });
  let error = "";
  try {
    await working(() => {
      show([bar("Downloading"), h("p", { class: "path" }, name), h("div", { class: "reactor" }, track, num), readText("Nothing in a game folder changes.", true)], [stop], page);
      return job();
    });
  } catch (e) {
    const err = asErr(e);
    error = err.code === "cancelled" ? "cancelled" : err.message;
  }
  onDownload = null;
  return error;
}

async function downloadRelease(o: Offer) {
  const error = await downloading(o.name, o.size, async () => { o.file = await invoke<string>("download_release", { channel: o.channel }); }, "setup");
  if (error && error !== "cancelled") { delete offers[o.channel]; source = detected?.kind === "release" ? "folder" : ""; }
  await screenStart(error === "cancelled" ? "" : error);
}

// ---------- optional packs (Extras) ----------
const extras = new Set<string>(); // ids of the ticked packs
let nvfp4: Nvfp4 | null = null; // what the ticked ones need of wilsjo2's files, for the chosen game

/** Whether wilsjo2's zip still has to be fetched. */
function nvfp4Missing(files: Nvfp4 | null = nvfp4): boolean {
  return !!files && files.game > 0 && !files.have;
}

/** "I have wilsjo2's zip..."; `back` shows the page it was asked on again, with what went wrong. */
async function importNvfp4(page: "setup" | "installed", back: (error: string) => Promise<void>) {
  const path = await pickFile("wilsjo2's zip or our copy of it", ["zip"]);
  if (!path) return;
  show([bar("Checking the file"), h("p", { class: "path" }, path), readText("Checking and copying about 1 GB. Nothing in a game folder changes.")], [], page);
  try {
    await working(() => invoke("import_nvfp4", { path }));
    await back("");
  } catch (e) {
    await back(asErr(e).message);
  }
}

/** The start screen again, at the Extras; what went wrong is said at its top. */
async function backToExtras(error = "") {
  await screenStart(error);
  if (!error) document.getElementById("extras")?.scrollIntoView();
}

/** The line about wilsjo2's files, once a ticked set needs them. */
function nvfp4Lines(files: Nvfp4 | null = nvfp4): Node[] {
  if (!files) return [];
  if (!files.game) return [statusOk("wilsjo2's nvfp4 files are in this game already.")];
  const download = files.have ? "already downloaded" : `${mb(files.zip)} download, once for all games`;
  return [
    readText(`Also needs nvfp4 files made by wilsjo2: ${mb(files.game)} in the game (${download}).`),
    ...(files.have ? [] : [readText(`From ${files.url}`, true)]),
  ];
}

function packLabel(p: Pack): string {
  const sizes = p.kind === "builtin" ? "Its files come with the release." : `${mb(p.size)} download, ${mb(p.unpacked)} unpacked.`;
  return `${p.name}. ${sizes} ${p.about}`;
}

/** The ticked packs of the release that would be installed. */
function tickedPacks(): Pack[] {
  const o = source === "latest" || source === "nightly" ? offers[source] : undefined;
  return o ? o.packs.filter((p) => extras.has(p.id) && !p.blocked) : [];
}

function extrasSection(): Node[] {
  if (source === "folder" || source === "zip") return [readText("Extras (more kernel sets, model weights) are offered with Latest and Nightly.", true)];
  const offer = source ? offers[source] : undefined;
  if (!offer?.packs.length) return [];
  const missing = tickedPacks().filter((p) => !p.downloaded);
  const total = missing.reduce((a, p) => a + p.size, 0) + (nvfp4Missing() ? nvfp4!.zip : 0);
  const title = bar("Extras");
  title.id = "extras";
  return [
    title,
    ...offer.packs.flatMap((p) => {
      const box = tick(packLabel(p), extras.has(p.id) && !p.blocked, (on) => {
        if (on) extras.add(p.id);
        else extras.delete(p.id);
        const top = view.scrollTop;
        void screenStart().then(() => { view.scrollTop = top; document.getElementById(`pack-${p.id}`)?.focus({ preventScroll: true }); });
      }, !!p.blocked);
      box.querySelector("input")!.id = `pack-${p.id}`;
      if (!p.blocked) return [box];
      const why = readText(p.blocked, true);
      why.id = `why-${p.id}`;
      why.classList.add("under-tick");
      box.querySelector("input")!.setAttribute("aria-describedby", why.id);
      return [box, why];
    }),
    ...nvfp4Lines(),
    ...(missing.length || nvfp4Missing()
      ? [
          h("div", { class: "row" },
            btn(`Download extras (${mb(total)})`, "primary", () => void downloadExtras(offer, missing)),
            ...(nvfp4Missing() ? [btn("I have wilsjo2's zip...", "", () => void importNvfp4("setup", backToExtras))] : [])),
          readText("Download them to go on, or untick them."),
        ]
      : tickedPacks().length ? [statusOk("Extras downloaded")] : []),
  ];
}

/** One after the other; Cancel or a failure stops at that one. */
async function downloadExtras(o: Offer, missing: Pack[], files = nvfp4, page: "setup" | "installed" = "setup", back: (error: string) => Promise<void> = backToExtras) {
  for (const [i, p] of missing.entries()) {
    const error = await downloading(`${p.name} (${i + 1} of ${missing.length})`, p.size, () => invoke<void>("download_pack", { channel: o.channel, id: p.id }), page);
    if (error) return back(error === "cancelled" ? "" : `${error} You can untick ${p.name} and go on without it.`);
    p.downloaded = true;
  }
  if (nvfp4Missing(files)) {
    const error = await downloading("wilsjo2's nvfp4 files", files!.zip, () => invoke<void>("download_nvfp4"), page);
    if (error) return back(error === "cancelled" ? "" : `${error} You can untick the sets that need these files and go on without them.`);
  }
  await back("");
}

// ---------- the Neural Rendering file (nvngx_dlssnr.dll) ----------
const KEEP_RUNTIME = "Keep the one the game has";
let runtimes: RuntimeInfo | null = null;
let runtimePick: string | null = null; // null = not chosen yet, "" = do not add one
let runtimeFound = false; // the chosen game has the file already
let runtimeFor = ""; // the game runtimeFound is about; "" = look again (something was installed or removed)

async function loadRuntimes(): Promise<RuntimeInfo> {
  runtimes ??= await invoke<RuntimeInfo>("runtime_info");
  return runtimes;
}

/** Whether the pick still has to be downloaded. */
function runtimeMissing(): boolean {
  return !!runtimePick && !runtimes?.items.find((r) => r.id === runtimePick)?.downloaded;
}

/** The version list with what the chosen one is. `none` is the label for not adding one. */
function runtimePicker(info: RuntimeInfo, id: string, none: string | null, set: (id: string) => void, download: (r: Runtime) => void): Node[] {
  const sel = h("select", { id: "runtime", "aria-describedby": "runtime-about" },
    ...(none === null ? [] : [h("option", { value: "" }, none)]),
    ...info.items.map((r) => h("option", { value: r.id }, `${r.name}   (${r.gpus.map((g, i) => (i ? g.replace("RTX ", "") : g)).join(" / ")})${r.id === info.recommended ? "   for your card" : ""}`))) as HTMLSelectElement;
  sel.value = id;
  sel.onchange = () => set(sel.value);
  const r = info.items.find((x) => x.id === id);
  const out: Node[] = [h("label", { class: "field-label", for: "runtime" }, "Version"), h("div", { class: "row" }, sel, ...(r && !r.downloaded ? [btn(`Download (${mb(r.zip_size)})`, "primary", () => download(r))] : []))];
  out.push(h("p", { class: "read dim", id: "runtime-about" }, r ? r.about + (r.kind === "original" ? "" : " It is modified, so Windows shows no valid NVIDIA signature.") : none === KEEP_RUNTIME ? "This game has nvngx_dlssnr.dll already. It stays as it is." : "Neural Rendering does not run without nvngx_dlssnr.dll. Everything else in OptiScaler-F5 does."));
  if (r && info.card && !r.gpus.includes(info.card)) out.push(statusWarn(`This version is not made for your ${info.card} card.`));
  if (r) out.push(r.downloaded ? statusOk("Downloaded") : readText(`From ${r.url}`, true));
  if (r && !r.downloaded) out.push(readText(none === null ? "Download it to go on." : `Download it to go on, or choose "${none}".`));
  return out;
}

async function downloadRuntime(r: Runtime, page: "setup" | "installed"): Promise<string> {
  const error = await downloading(`${r.name}: ${r.zip}`, r.zip_size, () => invoke<void>("download_runtime", { id: r.id }), page);
  if (!error) r.downloaded = true;
  return error === "cancelled" ? "" : error;
}

/** Change the Neural Rendering file of a game that is set up. */
async function screenRuntime(i: Install, back: () => void, error = "", id?: string) {
  let info: RuntimeInfo;
  let now: RuntimeNow;
  show([bar("Neural Rendering file"), h("p", { class: "path" }, i.exe_path), readText("Looking at the one the game has.")], [], "installed");
  try {
    info = await loadRuntimes();
    now = await working(() => invoke<RuntimeNow>("runtime_current", { manifestPath: i.manifest_path }));
  } catch (e) { settingsError("Neural Rendering file", i, e); return; }
  drawRuntime(i, back, info, now, id ?? info.recommended ?? info.items[0].id, error);
}

function drawRuntime(i: Install, back: () => void, info: RuntimeInfo, now: RuntimeNow, pick: string, error = "") {
  const again = (x: string, er = "") => drawRuntime(i, back, info, now, x, er);
  const r = info.items.find((x) => x.id === pick)!;
  const is = now.id ? info.items.find((x) => x.id === now.id)!.name : now.present ? "a version this setup does not know" : now.elsewhere ? "in another folder of the game" : "none";
  const go = btn("Use this version", "primary", async () => {
    try {
      await working(() => invoke("set_runtime", { manifestPath: i.manifest_path, id: r.id }));
      runtimeFor = "";
      show([h("div", { class: "big", role: "status" }, "Saved"), h("p", { class: "path" }, i.exe_path), readText(`The game uses ${r.name} the next time it starts.`)],
        [btn("Open log", "", () => void invoke("open_log")), btn("Installed games", "primary", () => void screenInstalled())], "installed");
    } catch (e) { runtimes = null; await screenRuntime(i, back, asErr(e).message, pick); }
  });
  go.disabled = !r.downloaded || now.id === r.id;
  show([
    ...(error ? [errorPanel(error)] : []),
    bar("Neural Rendering file"),
    h("p", { class: "path" }, i.exe_path),
    readText(`In the game now: ${is}.`),
    ...runtimePicker(info, pick, null, (x) => { again(x); document.getElementById("runtime")?.focus({ preventScroll: true }); }, async (x) => again(x.id, await downloadRuntime(x, "installed"))),
    ...(now.present && !now.ours && now.id !== pick ? [readText("The file that is there goes to the OptiScaler-F5 Backup folder, and Remove puts it back.", true)] : []),
  ], [btn("Back", "", back), go], "installed");
}

async function screenStart(error = "") {
  try { await drawStart(error); }
  catch (e) { show([bar("Set up a game"), errorPanel(asErr(e).message)], [btn("Try again", "primary", () => void screenStart())], "setup"); }
}

async function drawStart(error: string) {
  if (!proxies.length) {
    const info = await invoke<{ names: string[]; default: string }>("proxy_names");
    proxies = info.names;
    proxy = defaultProxy = info.default;
  }
  const rules = await loadPresets();
  if (!detected) detected = await invoke<Detected>("detect_release");
  const rt = await loadRuntimes();
  if (exePath && runtimeFor !== exePath) {
    show([stepStrip(1, 1), bar("Looking"), readText("Looking for nvngx_dlssnr.dll in the game folder.")], [], "setup");
    const exe = exePath;
    runtimeFound = await working(() => invoke<boolean>("runtime_found", { exePath: exe })).catch(() => false);
    runtimeFor = exe;
    runtimePick = null;
  }
  runtimePick ??= exePath ? (runtimeFound ? "" : rt.recommended ?? "") : null;
  const here = detected.kind === "release";
  if (!source && here) source = "folder";
  if (!source) return screenNoRelease(detected, error);
  const src = source;
  const offer = src === "latest" || src === "nightly" ? offers[src]! : null;
  nvfp4 = null;
  if (offer?.packs.length && exePath) {
    // what can be ticked and what is on this PC depends on the chosen game
    const status = await working(() => invoke<{ packs: { id: string; blocked: string | null; downloaded: boolean }[]; nvfp4: Nvfp4 | null }>("extras_status", { channel: offer.channel, exePath, ticked: [...extras] }));
    for (const p of offer.packs) Object.assign(p, status.packs.find((s) => s.id === p.id));
    nvfp4 = status.nvfp4;
  }
  const sources: [Source, string][] = [
    ...(here ? [["folder", "The release this setup came in"] as [Source, string]] : []),
    ["latest", "Latest release (download)"],
    ["nightly", "Nightly build (download)"],
    ["zip", "A release zip on this PC..."],
  ];
  const from = h("select", { id: "source" }, ...sources.map(([v, t]) => h("option", { value: v }, t))) as HTMLSelectElement;
  from.value = src;
  from.onchange = () => void chooseSource(from.value as Source);
  const exeBox = h("div", { class: exePath ? "path" : "path empty" }, exePath || "No game chosen");
  const next = btn("Show what will change", "primary", async () => {
    next.disabled = true;
    show([stepStrip(2, 2), bar("Checking"), readText("Opening the release and checking the game folder. This can take a few seconds.")], []);
    try {
      const channel = source === "latest" || source === "nightly" ? source : null;
      const plan = await working(() => invoke<Plan>("prepare", { zipPath: releaseZip(), exePath, proxy, preset, addons, runtime: runtimePick || null, channel, extras: tickedPacks().map((p) => p.id) }));
      screenPlan(plan);
    } catch (e) {
      const err = asErr(e);
      if (err.code === "already_installed" && err.manifest_path) screenAlreadyInstalled(err.manifest_path);
      else {
        runtimes = null; // a damaged download is gone from the list
        await screenStart(err.message);
      }
    }
  }) as HTMLButtonElement;
  next.disabled = !exePath || releaseZip() === "" || runtimeMissing() || tickedPacks().some((p) => !p.downloaded) || nvfp4Missing();
  const sel = h("select", { id: "proxy", "aria-label": "File name in the game folder" }) as HTMLSelectElement;
  for (const p of proxies) {
    const o = h("option", { value: p }, p) as HTMLOptionElement;
    if (p === proxy) o.selected = true;
    sel.append(o);
  }
  sel.onchange = () => { proxy = sel.value; proxyPicked = true; };
  const ready = releaseZip() !== "";
  const done = !ready ? 0 : exePath ? 2 : 1;
  show(
    [
      stepStrip(done, done < 2 ? done : null),
      ...(error ? [errorPanel(error)] : []),
      bar("01 Release"),
      h("label", { class: "field-label", for: "source" }, "Where the release comes from"),
      h("div", { class: "row" }, from),
      ...(src === "folder"
        ? [
            h("div", { class: "row" }, h("div", { class: "path" }, `Release: ${detected.version || "this folder"} (the folder this setup is in)`)),
            h("p", { class: "path dim" }, detected.dir),
          ]
        : src === "zip"
          ? [h("div", { class: "row" }, h("div", { class: "path" }, zipPath), btn("Choose file...", "", () => void chooseSource("zip")))]
          : [
              h("div", { class: "row" },
                h("div", { class: "path" }, `${offer!.name}   ${offer!.date}   ${mb(offer!.size)}`),
                ...(offer!.file ? [] : [btn("Download", "primary", () => void downloadRelease(offer!))]),
                btn("Check again", "", () => void chooseSource(offer!.channel, true))),
              offer!.file ? statusOk("Downloaded and checked") : readText(`From ${offer!.url}`, true),
              ...(src === "nightly" ? [readText("Built every night from the newest changes. It has had less testing than a release.", true)] : []),
            ]),
      bar("02 Game"),
      readText("The game's .exe file. OptiScaler-F5 goes into the folder this exe is in."),
      h("div", { class: "row" }, exeBox, btn("Choose game...", "", async () => {
        const p = await pickFile("Game program", ["exe"]);
        if (p) {
          exePath = p;
          await screenStart();
        }
      })),
      ...presetPicker(rules, preset, addons, (id, a) => {
        const p = rules.presets.find((x) => x.id === id)!;
        // the usual name for this kind of game; a name the player chose stays unless it cannot work
        if (id !== preset && (!proxyPicked || p.avoid_proxy.includes(proxy))) sel.value = proxy = p.proxy[0] ?? defaultProxy;
        preset = id;
        addons = a;
      }),
      h("label", { class: "field-label", for: "proxy" }, "File name in the game folder"),
      h("div", { class: "row" }, sel),
      readText("The game loads OptiScaler-F5 under this name. dxgi.dll is right for most DirectX games, winmm.dll for Vulkan and dxvk.", true),
      ...(exePath
        ? [
            bar("Neural Rendering file"),
            ...runtimePicker(rt, runtimePick ?? "", runtimeFound ? KEEP_RUNTIME : "Do not add it", (x) => { runtimePick = x; const top = view.scrollTop; void screenStart().then(() => { view.scrollTop = top; document.getElementById("runtime")?.focus({ preventScroll: true }); }); },
              async (x) => screenStart(await downloadRuntime(x, "setup"))),
            ...extrasSection(),
          ]
        : []),
    ],
    [next],
    "setup",
  );
}

/** No release beside the setup (it was downloaded alone, or started from inside the zip): pick one. */
function screenNoRelease(d: Detected, error = "") {
  const first = d.kind === "extract_first";
  show(
    [
      stepStrip(0, 0),
      ...(error ? [errorPanel(error)] : []),
      bar("01 Release"),
      readText("Choose the OptiScaler-F5 release to install. The setup can download it for you."),
      readText(first
        ? "Started from inside a release zip? Windows copies only the setup out of it. To use that release, extract the whole zip and run the setup from the extracted folder."
        : "Have an extracted release already? Put the setup in that folder (the one with OptiScaler.dll) and press Check again.", true),
      h("p", { class: "path" }, "Ran from: " + d.dir),
    ],
    [
      btn("Check again", "", () => { detected = null; void screenStart(); }),
      btn("Choose a release zip...", "", () => void chooseSource("zip")),
      btn("Get the nightly build", "", () => void chooseSource("nightly")),
      btn("Get the latest release", "primary", () => void chooseSource("latest")),
    ],
    "setup",
  );
}

function screenAlreadyInstalled(manifestPath: string) {
  show(
    [
      bar("Already set up"),
      readText("This game folder already has an OptiScaler-F5 install, or one that was left unfinished. To change its settings, open Installed games. To install another release, remove it first."),
    ],
    [
      btn("Back", "", () => void screenStart()),
      btn("Installed games", "", () => void screenInstalled()),
      btn("Remove it...", "danger", () => void screenRemove({ exe_path: exePath, game_dir: "", manifest_path: manifestPath, release: "", proxy_name: "", installed_at: "" })),
    ],
    "setup",
  );
}

// ---------- screen 2: the change list ----------
function screenPlan(plan: Plan) {
  const adds = plan.entries.filter((e) => e.kind === "add") as Extract<Entry, { kind: "add" }>[];
  const backups = plan.entries.filter((e) => e.kind === "backup") as Extract<Entry, { kind: "backup" }>[];
  const inis = plan.entries.filter((e) => e.kind === "ini_set") as Extract<Entry, { kind: "ini_set" }>[];
  const addLines = groupLines(adds.map((a) => a.path), "ADD", "ok", new Set(adds.filter((a) => a.source.startsWith("pack:") || a.source.startsWith("nvfp4:")).map((a) => a.path)));
  // the proxy line says where the program file comes from
  const proxyLine = addLines.find((l) => l.text === plan.proxy_name);
  if (proxyLine) proxyLine.text = `${plan.proxy_name}   (the OptiScaler-F5 program, from OptiScaler.dll)`;
  const sure = h("input", { type: "checkbox", id: "sure" }) as HTMLInputElement;
  const keepProxy = plan.existing.some((e) => e.is_proxy && e.choice === "keep");
  const choose = async (next: Record<string, "replace" | "keep">) => {
    const top = view.scrollTop;
    const label = (document.activeElement?.getAttribute("aria-label") ?? document.activeElement?.textContent) || "";
    try {
      const p = await working(() => invoke<Plan>("replan", { choices: next }));
      screenPlan(p);
      view.scrollTop = top;
      // keyboard users stay on the control they used
      Array.from(view.querySelectorAll<HTMLElement>("select, button")).find((e) => (e.getAttribute("aria-label") ?? e.textContent) === label)?.focus({ preventScroll: true });
    } catch (e) {
      show([stepStrip(2, 2), errorPanel(asErr(e).message)], [btn("Back", "primary", () => screenPlan(plan))], "setup");
    }
  };
  const current = () => Object.fromEntries(plan.existing.map((e) => [e.path, e.choice])) as Record<string, "replace" | "keep">;
  const nodes: Node[] = [
    stepStrip(2, 2),
    h("p", { class: "path" }, "Game folder: " + plan.game_dir),
    statusOk(`Ready: ${n(plan.entries.length, "step")}, nothing changed yet`),
    ...plan.warnings.map(statusWarn),
    bar("Will add", adds.length),
    panel(addLines),
  ];
  if (plan.existing.length) {
    const stamp = backups.length ? backups[0].backup_path.split("/")[1] ?? "" : "";
    const all = (c: "replace" | "keep") => () => void choose(Object.fromEntries(plan.existing.map((e) => [e.path, c])));
    nodes.push(
      bar("Existing files", plan.existing.length),
      readText(backups.length
        ? `${n(backups.length, "existing file")} will be moved to OptiScaler-F5 Backup\\${stamp}, not deleted. Removing OptiScaler-F5 later puts ${backups.length === 1 ? "it" : "them"} back. A file you keep stays exactly as it is.`
        : "Nothing will be replaced: every existing file stays exactly as it is."),
      h("div", { class: "row" }, btn("Replace all", "small", all("replace")), btn("Keep all", "small", all("keep"))),
    );
    for (const e of plan.existing) {
      const sel = h("select", { "aria-label": `What to do with the existing ${e.path}` },
        h("option", { value: "replace" }, "Replace (original kept in the backup folder)"),
        h("option", { value: "keep" }, "Keep the existing file (ours is not installed)")) as HTMLSelectElement;
      sel.value = e.choice;
      sel.onchange = () => void choose({ ...current(), [e.path]: sel.value as "replace" | "keep" });
      nodes.push(h("div", { class: "choice" }, h("div", { class: "path" }, e.path), sel));
      if (e.is_proxy && e.choice === "keep")
        nodes.push(
          statusWarn(`OptiScaler-F5 will not load: the game keeps loading the existing ${e.path}.`),
          h("label", { class: "field-label", for: "sure" }, sure, " I understand, set it up anyway."),
        );
    }
  }
  const wanted = presetRules?.presets.find((p) => p.id === preset);
  const iniKept = plan.existing.some((e) => e.path === "OptiScaler.ini" && e.choice === "keep");
  const presetLost = !!wanted && wanted.settings.length + addons.length > 0 && iniKept;
  nodes.push(
    bar("Settings in OptiScaler.ini", inis.length),
    ...(presetLost ? [statusWarn(`Your existing OptiScaler.ini is kept, so the settings for "${wanted.name}" are not applied. Choose Replace for it above to use them.`)] : []),
    panel(inis.map((i) => ({ tag: "INI", color: "accent", text: `[${i.section}] ${i.key} = ${i.value}` })), iniKept ? "Your existing settings are used." : "No settings are changed. OptiScaler-F5 starts with its normal defaults."),
  );
  if (plan.left_out.length)
    nodes.push(
      bar("Left out", plan.left_out.length),
      readText(`${n(plan.left_out.length, "file")} would go below a junction or link in the game folder. Files are never written through a link.`),
      panel(plan.left_out.map((s) => ({ tag: "LEFT OUT", color: "dim", text: `${s.path}: ${s.reason}` }))),
    );
  if (plan.not_installed.length)
    nodes.push(
      h("details", {}, h("summary", {}, `${n(plan.not_installed.length, "file")} in the release are not installed (documentation, old setup scripts, this setup program)`),
        panel(plan.not_installed.map((s) => ({ tag: "SKIPPED", color: "dim", text: `${s.path}: ${s.reason}` })))),
    );
  const go = btn("Set up this game", "primary", async () => {
    go.disabled = true;
    const withExtras = tickedPacks().length > 0;
    const prog = progressScreen("Installing", 3, plan.entries.length);
    try {
      const m = await working(() => invoke<{ entries: unknown[]; game_dir: string }>("apply_prepared"));
      prog.finish();
      // the key in the ini that is really there (it may be the player's own)
      let key = "";
      try {
        const info = await invoke<ConfigureInfo>("configure_info", { manifestPath: `${m.game_dir}\\OptiScaler-F5.install.json` });
        key = keyName(info.values.find((v) => v.key === "ShortcutKey")!.value);
      } catch { /* the install is fine, only the hint is left out */ }
      if (keepProxy) key = "";
      const game: Install = { exe_path: exePath, game_dir: m.game_dir, manifest_path: `${m.game_dir}\\OptiScaler-F5.install.json`, release: plan.release, proxy_name: plan.proxy_name, installed_at: "" };
      screenDone("Installed", [h("span", {}, `${n(m.entries.length, "step")} done in ${m.game_dir}`)], key, "", withExtras ? game : null);
    } catch (e) {
      prog.finish();
      const err = asErr(e);
      screenDone("", [], "", err.code === "rolled_back" ? `Nothing was left changed. ${err.message}` : err.message);
    }
  }) as HTMLButtonElement;
  go.disabled = keepProxy;
  sure.onchange = () => (go.disabled = !sure.checked);
  show(nodes, [btn("Back", "", async () => { await invoke("cancel_prepared"); await screenStart(); }), go], "setup");
}

// ---------- screen 3: result ----------
/** `choose`: the game just got extras, so what it uses of them can be picked. */
function screenDone(title: string, lines: Node[], key = "", err = "", choose: Install | null = null) {
  const nodes: Node[] = [stepStrip(err ? 3 : 4, err ? 3 : null)];
  if (err) {
    nodes.push(h("div", { class: "big bad", role: "alert" }, "Not installed"), errorPanel(err, "It did not work"));
  } else {
    nodes.push(h("img", { class: "logo-big", src: logoUrl, alt: "", width: "72", height: "72" }), h("div", { class: "big", role: "status" }, title), ...lines.map((l) => h("p", { class: "path" }, l)));
    if (key) nodes.push(h("p", { class: "read" }, "Start the game and press ", h("kbd", {}, key), " to open the OptiScaler-F5 menu."));
    nodes.push(readText("To undo everything later, open Installed games and press Remove.", true));
  }
  show(nodes, [
    btn("Open log", "", () => void invoke("open_log")),
    ...(choose ? [chooseUse(choose)] : []),
    btn("Installed games", "", () => void screenInstalled()),
    btn("Set up another game", "primary", () => { exePath = ""; runtimeFor = ""; runtimePick = null; preset = "d3d12"; addons = []; extras.clear(); proxy = defaultProxy; proxyPicked = false; void screenStart(); }),
  ], "setup");
}

function chooseUse(i: Install): HTMLButtonElement {
  return btn("Choose what the game uses...", "", () => void screenConfigure(i));
}

// ---------- screen 4: installed games ----------
const STATES = { complete: ["ok", "Complete"], half_updated: ["warn", "Change stopped half-way"], unfinished: ["warn", "Unfinished"], unreadable: ["error", "Unreadable"], gone: ["dim", "Folder is gone"] };
async function screenInstalled() {
  for (const k of Object.keys(recovered)) delete recovered[k];
  let list: Install[] = [];
  let error = "";
  try { list = await invoke<Install[]>("list_installs"); } catch (e) { error = asErr(e).message; }
  const rows = list.map((i) =>
    h("tr", {},
      h("td", { class: "path" }, i.exe_path),
      h("td", {}, h("span", { class: `tag t-${STATES[i.state ?? "complete"][0]}` }, STATES[i.state ?? "complete"][1])),
      h("td", { class: "path" }, `${i.release} as ${i.proxy_name}`),
      h("td", {}, h("div", { class: "acts" },
        ...(i.state === "complete" || i.state === "half_updated" ? [btn("Update...", "small", () => void screenUpdate(i)), btn("Extras...", "small", () => void openExtras(i))] : []),
        ...(i.state !== "complete" ? [] : [
          btn("Configure...", "small", () => void screenConfigure(i)),
          btn("Reset to preset...", "small", () => void screenPreset(i)),
        ]),
        i.state === "gone"
          ? btn("Forget this game", "small", async () => {
              try { await invoke("forget_install", { manifestPath: i.manifest_path }); await screenInstalled(); } catch (e) { settingsError("Forget this game", i, e); }
            })
          : btn("Remove...", "danger small", () => void screenRemove(i)))),
    ),
  );
  show(
    [
      bar("Installed games", list.length),
      ...(error ? [errorPanel(error)] : []),
      list.length
        ? h("div", { class: "panel" }, h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Game"), h("th", {}, "State"), h("th", {}, "Release"), h("th", {}))), h("tbody", {}, ...rows)))
        : readText("No game has been set up with this app yet."),
      ...(list.some((i) => i.state === "unfinished") ? [readText("Unfinished: a setup, change or removal was interrupted. Remove puts that game folder back as it was.", true)] : []),
      ...(list.some((i) => i.state === "half_updated") ? [readText("Change stopped half-way: press Update or Extras to put the game right and try again, or Remove to take OptiScaler-F5 out. Do not start the game before that.", true)] : []),
      ...(list.some((i) => i.state === "unreadable") ? [readText("Unreadable: the install record in the game folder is damaged or cannot be opened. Remove shows the reason.", true)] : []),
      ...(list.some((i) => i.state === "gone") ? [readText("Folder is gone: the game was deleted or moved, or its drive is not connected. Forget only takes it off this list.", true)] : []),
    ],
    [],
    "installed",
  );
}

// ---------- screen 5: reset to preset, configure ----------
function settingsError(title: string, i: Install, e: unknown) {
  show([bar(title), h("p", { class: "path" }, i.exe_path), errorPanel(asErr(e).message)], [btn("Back", "", () => void screenInstalled())], "installed");
}

async function screenPreset(i: Install, start = { id: i.preset ?? "", addons: [] as string[], keep: null as string[] | null }) {
  let rules: Presets;
  try { rules = await loadPresets(); } catch (e) { settingsError("Reset to preset", i, e); return; }
  let { id, addons: picked } = start;
  if (!rules.presets.some((p) => p.id === id)) id = rules.presets[0].id;
  let keep = start.keep ?? rules.keep.map((k) => k.id);
  show(
    [
      bar("Reset to preset"),
      h("p", { class: "path" }, i.exe_path),
      readText("Puts OptiScaler.ini back to the release's own settings, plus the ones this kind of game needs. Everything else you changed goes back to its default, except what you keep below."),
      ...presetPicker(rules, id, picked, (n, a) => { id = n; picked = a; }),
      bar("Keep my own"),
      ...rules.keep.map((k) => tick(k.name, keep.includes(k.id), (on) => { keep = on ? [...keep, k.id] : keep.filter((x) => x !== k.id); })),
    ],
    [
      btn("Cancel", "", () => void screenInstalled()),
      btn("Show what will change", "primary", () => void screenSettingsPreview(i, "Reset to preset", "Reset", { kind: "preset", preset: id, addons: picked, keep }, () => void screenPreset(i, { id, addons: picked, keep }))),
    ],
    "installed",
  );
}

async function screenConfigure(i: Install, edited?: { values: IniSetting[]; proxy: string }) {
  let info: ConfigureInfo;
  try {
    info = await invoke<ConfigureInfo>("configure_info", { manifestPath: i.manifest_path });
    if (!proxies.length) proxies = (await invoke<{ names: string[] }>("proxy_names")).names;
  } catch (e) { settingsError("Configure", i, e); return; }
  const start = edited ?? info;
  const values = start.values.map((v) => ({ ...v }));
  let name = start.proxy;
  const field = (label: string, help: string, options: [string, string][], value: string, set: (v: string) => void): HTMLElement => {
    const about = `about-${nodes.length}`;
    const sel = h("select", { "aria-label": label, ...(help ? { "aria-describedby": about } : {}) }, ...options.map(([v, t]) => h("option", { value: v }, t))) as HTMLSelectElement;
    sel.value = value;
    sel.onchange = () => set(sel.value);
    return h("div", { class: "setting" }, h("div", { class: "what" }, h("div", {}, label), ...(help ? [h("div", { class: "help", id: about }, help)] : [])), sel);
  };
  const nodes: Node[] = [];
  nodes.push(
    bar("Configure"),
    h("p", { class: "path" }, i.exe_path),
    readText("Settings worth choosing before the game starts. Everything else is in the menu inside the game."),
    bar("Neural Rendering file"),
    h("div", { class: "row" }, readText("nvngx_dlssnr.dll: add it or switch to another version."), btn("Choose version...", "", () => void screenRuntime(i, () => void screenConfigure(i, { values, proxy: name })))),
    bar("Loading"),
    field("File name in the game folder", "The game loads OptiScaler-F5 under this name.", proxies.map((p) => [p, p]), name, (v) => (name = v)),
  );
  for (const g of info.rules.groups) {
    nodes.push(bar(g.name));
    for (const s of g.settings) {
      const same = (x: IniSetting) => x.section === s.section && x.key === s.key;
      const v = values.find(same)!;
      const now = info.values.find(same)!.value;
      // a value this page does not list (or a missing line) is shown and stays unless changed
      // (the menu in the game writes 0x7b where the list has 0x7B, so case does not count)
      const known = s.choices.map(([c, t]): [string, string] => [c.toLowerCase() === now.toLowerCase() ? now : c, t]);
      const own = s.key === "ShortcutKey" ? keyName(now) : now;
      const options = known.some((c) => c[0] === now) ? known : [[now, now === "" ? "Not set" : `${own || "No key"} (your own value)`] as [string, string], ...known];
      nodes.push(field(s.name, s.help, options, v.value, (x) => (v.value = x)));
    }
  }
  show(nodes, [
    btn("Cancel", "", () => void screenInstalled()),
    btn("Show what will change", "primary", () => void screenSettingsPreview(i, "Configure", "Save", { kind: "configure", values: values.filter((v) => v.value !== ""), proxy: name }, () => void screenConfigure(i, { values, proxy: name }))),
  ], "installed");
}

async function screenSettingsPreview(i: Install, title: string, action: string, request: SettingsRequest, back: () => void) {
  let p: SettingsPreview;
  try { p = await working(() => invoke<SettingsPreview>("settings_preview", { manifestPath: i.manifest_path, request })); }
  catch (e) { show([bar(title), h("p", { class: "path" }, i.exe_path), errorPanel(asErr(e).message)], [btn("Back", "", back)], "installed"); return; }
  const renamed = p.proxy_from !== p.proxy_to;
  const nothing = !p.changes.length && !renamed;
  const nodes: Node[] = [bar(title), h("p", { class: "path" }, i.exe_path)];
  if (p.game_running) nodes.push(errorPanel("The game is running. Close it first: the menu in the game would write its own settings over these.", "Game running"));
  nodes.push(...p.warnings.map(statusWarn));
  nodes.push(statusOk(nothing ? "Nothing to change: the game is already set up this way." : "Nothing changed yet"));
  if (renamed) {
    nodes.push(bar("File name"), callout("Renames", "orange", `${p.proxy_from} becomes ${p.proxy_to}.`));
    if (p.proxy_replaces) nodes.push(callout("Moves", "warn", `The ${p.proxy_to} that is there now belongs to something else. It goes to the OptiScaler-F5 Backup folder, and Remove puts it back.`));
    if (p.proxy_restores) nodes.push(callout("Puts back", "ok", `The ${p.proxy_from} the game had before OptiScaler-F5 returns.`));
  }
  if (p.changes.length) {
    const val = (v: string | null) => (v === null ? "not set" : v === "" ? "empty" : v);
    nodes.push(
      bar("Settings in OptiScaler.ini", p.changes.length),
      panel(p.changes.map((c) => ({ tag: c.to === null ? "REMOVE" : "SET", color: c.to === null ? "orange" : "accent", text: `[${c.section}] ${c.key}: ${val(c.from)} -> ${val(c.to)}` }))),
    );
  }
  if (p.backs_up_ini) nodes.push(readText("Your current OptiScaler.ini goes to the OptiScaler-F5 Backup folder first.", true));
  const go = btn(action, "primary", async () => {
    go.disabled = true;
    try {
      const r = await working(() => invoke<SettingsPreview>("settings_commit", { manifestPath: i.manifest_path, request, token: p.token }));
      const notes = r.warnings.filter((w) => !p.warnings.includes(w));
      show(
        [h("div", { class: "big", role: "status" }, "Saved"), h("p", { class: "path" }, i.exe_path), ...notes.map(statusWarn), readText("The new settings are used the next time the game starts.")],
        [btn("Open log", "", () => void invoke("open_log")), btn("Installed games", "primary", () => void screenInstalled())],
        "installed",
      );
    } catch (e) { settingsError(title, i, e); }
  }) as HTMLButtonElement;
  go.disabled = p.game_running || nothing;
  show(nodes, [btn("Back", "", back), go], "installed");
}

async function screenRemove(i: Install) {
  let prev: Preview;
  try {
    // a half-done update is put right first, so the list below is about one version
    await working(() => invoke<boolean>("recover_update", { manifestPath: i.manifest_path }));
    prev = await working(() => invoke<Preview>("remove_check", { manifestPath: i.manifest_path }));
  }
  catch (e) { show([bar("Remove"), errorPanel(asErr(e).message)], [btn("Back", "", () => void screenInstalled())], "installed"); return; }
  const decisions: Record<string, "keep" | "delete"> = {};
  const unchanged = prev.files.filter((f) => f.state === "unchanged").length;
  const putBack = prev.backups.filter((b) => b.present).length;
  const changed = prev.files.filter((f) => f.state === "modified" && f.path !== "OptiScaler.ini");
  const nodes: Node[] = [bar("Remove OptiScaler-F5"), h("p", { class: "path" }, i.exe_path)];
  if (prev.game_running) nodes.push(errorPanel("The game is running. Close it first; Remove will not work while it runs.", "Game running"));
  if (prev.unfinished) nodes.push(statusWarn("The last setup, change or removal of this game did not finish. Remove puts the folder back as it was."));
  nodes.push(callout("Deletes", "orange", `${n(unchanged, "file")} OptiScaler-F5 added.`));
  if (putBack) nodes.push(callout("Puts back", "ok", `${n(putBack, "renamed file")} return${putBack === 1 ? "s" : ""} under the old name${putBack === 1 ? "" : "s"}.`));
  const iniChanged = prev.files.some((f) => f.path === "OptiScaler.ini" && f.state === "modified");
  if (iniChanged) nodes.push(callout("Keeps", "accent", "Your OptiScaler.ini has your own settings. It is saved as OptiScaler.ini.f5kept, and the ini you had before comes back (if you had one)."));
  const gone = prev.backups.filter((b) => !b.present);
  if (gone.length) nodes.push(callout("Problem", "error", `${n(gone.length, "backup")} gone, so ${gone.length === 1 ? "this file" : "these files"} cannot be put back: ${gone.map((b) => b.backup_path).join(", ")}`));
  const blocked = prev.files.filter((f) => f.state === "blocked");
  if (blocked.length) nodes.push(callout("Stays", "warn", "Behind a junction or link, left alone: " + blocked.map((f) => f.path).join(", ")));
  if (prev.foreign.length) {
    nodes.push(callout("Stays", "warn", `${n(prev.foreign.length, "other file")} in OptiScaler-F5's folders (logs, settings the game saved) stay, and so ${prev.foreign.length === 1 ? "does" : "do"} the folders that hold them.`));
    nodes.push(panel(prev.foreign.map((f) => ({ tag: "STAYS", color: "warn", text: f }))));
  }
  if (changed.length) {
    nodes.push(bar("Changed since install", changed.length), readText("These files were changed after OptiScaler-F5 put them there. Choose for each one. Keep saves your version (as <name>.f5kept if an older file has to come back); Delete anyway removes it."));
    for (const f of changed) {
      decisions[f.path] = "keep";
      const sel = h("select", { "aria-label": `What to do with ${f.path}` }, h("option", { value: "keep" }, "Keep this file"), h("option", { value: "delete" }, "Delete anyway")) as HTMLSelectElement;
      sel.onchange = () => (decisions[f.path] = sel.value as "keep" | "delete");
      nodes.push(h("div", { class: "choice" }, h("div", { class: "path" }, f.path), sel));
    }
  }
  const go = btn("Remove", "danger", async () => {
    go.disabled = true;
    runtimeFor = "";
    const total = prev.files.length + prev.backups.length;
    const prog = progressScreen("Removing", null, total);
    try {
      const r = await working(() => invoke<Report>("remove_install", { manifestPath: i.manifest_path, decisions }));
      prog.finish();
      screenRemoved(r);
    } catch (e) {
      prog.finish();
      show([bar("Remove"), errorPanel(asErr(e).message)], [btn("Back", "", () => void screenInstalled())], "installed");
    }
  }) as HTMLButtonElement;
  go.disabled = prev.game_running;
  show(nodes, [btn("Cancel", "", () => void screenInstalled()), go], "installed");
}

function screenRemoved(r: Report) {
  const bad = r.failed.length > 0;
  const nodes: Node[] = [
    h("div", { class: bad ? "big bad" : "big", role: "status" }, bad ? "Removed with problems" : "Removed"),
    callout("Deleted", "orange", n(r.deleted.length, "file") + "."),
    callout("Put back", "ok", n(r.restored.length, "file") + "."),
  ];
  if (r.kept.length) nodes.push(callout("Kept", "accent", n(r.kept.length, "changed file") + " kept."));
  for (const note of r.notes) nodes.push(callout(bad ? "Problem" : "Note", bad ? "error" : "warn", note));
  show(nodes, [btn("Open log", "", () => void invoke("open_log")), btn("Installed games", "primary", () => void screenInstalled())], "installed");
}

// ---------- screen 6: update an installed game ----------
function updateError(i: Install, e: unknown, retry: () => void, title = "Update") {
  show([bar(title), h("p", { class: "path" }, i.exe_path), errorPanel(asErr(e).message)], [btn("Back", "", () => void screenInstalled()), btn("Try again", "primary", retry)], "installed");
}

/** What was done about a stopped change, by install record; said on the update and extras screens. */
const recovered: Record<string, string> = {};

/** A change that had stopped half-way is put right first of all, and without the network. */
async function putRight(i: Install) {
  const r = await working(() => invoke<Recovered | null>("recover_update", { manifestPath: i.manifest_path }));
  if (!r) return;
  i.release = r.release;
  i.state = "complete";
  recovered[i.manifest_path] = r.finished
    ? "The change that had stopped half-way is finished now."
    : "The change that had stopped half-way was undone: the game is as it was before it.";
}

/** Choose where the new release comes from, look it up, download it. */
async function screenUpdate(i: Install, channel: Channel = "latest", error = "") {
  try {
    await putRight(i);
  } catch (e) {
    updateError(i, e, () => void screenUpdate(i, channel, error));
    return;
  }
  const sel = h("select", { id: "update-from" }, h("option", { value: "latest" }, "Latest release"), h("option", { value: "nightly" }, "Nightly build")) as HTMLSelectElement;
  sel.value = channel;
  sel.onchange = () => void screenUpdate(i, sel.value as Channel);
  const head: Node[] = [
    ...(error ? [errorPanel(error)] : []),
    bar("Update"),
    h("p", { class: "path" }, i.exe_path),
    ...(recovered[i.manifest_path] ? [statusOk(recovered[i.manifest_path])] : []),
    readText(`In the game now: ${i.release}, set up ${i.installed_at.slice(0, 10)}. Your OptiScaler.ini, the file name ${i.proxy_name}, the Neural Rendering file and your own files stay as they are.`),
    h("label", { class: "field-label", for: "update-from" }, "Update to"),
    h("div", { class: "row" }, sel),
    ...(channel === "nightly" ? [readText("Built every night from the newest changes. It has had less testing than a release.", true)] : []),
  ];
  const back = btn("Back", "", () => void screenInstalled());
  let offer = offers[channel];
  let check: UpdateCheck;
  try {
    if (!offer) {
      show([...head, readText("Asking GitHub for the newest release.")], [], "installed");
      const stop = btn("Cancel", "", () => { stop.disabled = true; void invoke("cancel_download"); });
      offer = await working(() => {
        bottom.replaceChildren(stop);
        return invoke<Offer>("look_up_release", { channel });
      });
      offers[channel] = offer;
    }
    check = await invoke<UpdateCheck>("update_check", { manifestPath: i.manifest_path, channel });
  } catch (e) {
    const err = asErr(e);
    delete offers[channel];
    show([...head, ...(err.code === "cancelled" ? [] : [errorPanel(err.message)])], [back, btn("Check again", "primary", () => void screenUpdate(i, channel))], "installed");
    return;
  }
  const o = offer;
  // the same release, and not on this PC: nothing to compare the game's files with, and nothing to fetch
  const upToDate = check.same && !o.file;
  const download = async () => {
    const failed = await downloading(o.name, o.size, async () => { o.file = await invoke<string>("download_release", { channel }); }, "installed");
    await screenUpdate(i, channel, failed === "cancelled" ? "" : failed);
  };
  // the same release can still be fetched, to put back files that are missing
  const next = upToDate
    ? btn(`Download and check the files (${mb(o.size)})`, "", () => void download())
    : !o.file
    ? btn(`Download (${mb(o.size)})`, "primary", () => void download())
    : btn("Show what will change", "primary", () => void screenUpdatePlan(i, channel));
  show(
    [
      ...head,
      h("div", { class: "row" }, h("div", { class: "path" }, `${o.name}   ${o.date}   ${mb(o.size)}`), btn("Check again", "", () => { delete offers[channel]; void screenUpdate(i, channel); })),
      ...(upToDate
        ? [statusOk("Up to date: the game has this release already.")]
        : [
            ...(check.older ? [statusWarn(`This is older than the one in the game (${check.installed}).`)] : []),
            ...(check.older === null && !check.same ? [readText(`The setup cannot tell from the names whether this is newer or older than ${check.installed}.`, true)] : []),
            o.file ? statusOk("Downloaded and checked") : readText(`From ${o.url}`, true),
          ]),
    ],
    [back, next],
    "installed",
  );
}

async function screenUpdatePlan(i: Install, channel: Channel) {
  show([bar("Checking"), h("p", { class: "path" }, i.exe_path), readText("Opening the release and checking the game folder. This can take a few seconds.")], [], "installed");
  try {
    const p = await working(() => invoke<UpdatePreview>("prepare_update", { manifestPath: i.manifest_path, channel }));
    drawUpdatePlan(i, updateList(i, channel, p), p);
  } catch (e) {
    updateError(i, e, () => void screenUpdatePlan(i, channel));
  }
}

/** The words and ways of one change list: an update, or extras. */
type ChangeList = {
  title: string;
  lead: string;
  apply: string;
  applying: string;
  done: string;
  said: (p: UpdatePreview) => string; // on the done page, "" for nothing
  empty: string; // the change list has no file
  brings: string; // why there may be a file of someone else where one of ours would go
  back: () => Promise<void>;
  again: () => void;
  more: Node[]; // buttons of the done page
};

function updateList(i: Install, channel: Channel, p: UpdatePreview): ChangeList {
  const same = p.from.toLowerCase() === p.to.toLowerCase();
  return {
    title: "Update",
    lead: same ? `The game's files, compared with ${p.to}.` : `${p.from} to ${p.to}`,
    apply: "Update this game",
    applying: "Updating",
    done: "Updated",
    said: () => `The game has ${p.to} now.`,
    empty: "No file changes. Only the install record moves to the new release.",
    brings: "The new release brings a file where one is already.",
    back: () => screenUpdate(i, channel),
    again: () => void screenUpdatePlan(i, channel),
    more: [],
  };
}

function drawUpdatePlan(i: Install, c: ChangeList, p: UpdatePreview) {
  const back = btn("Back", "", async () => { await invoke("cancel_prepared"); await c.back(); });
  const choose = async (next: Record<string, "replace" | "keep">) => {
    const top = view.scrollTop;
    const label = document.activeElement?.getAttribute("aria-label") ?? "";
    try {
      const q = await working(() => invoke<UpdatePreview>("replan_update", { choices: next }));
      drawUpdatePlan(i, c, q);
      view.scrollTop = top;
      Array.from(view.querySelectorAll<HTMLElement>("select")).find((e) => e.getAttribute("aria-label") === label)?.focus({ preventScroll: true });
    } catch (e) {
      updateError(i, e, c.again, c.title);
    }
  };
  const nodes: Node[] = [bar(c.title), h("p", { class: "path" }, i.exe_path), readText(c.lead)];
  if (p.game_running) nodes.push(errorPanel("The game is running. Close it, then press Check again.", "Game running"));
  if (p.older) nodes.push(statusWarn("This goes back to an older release."));
  nodes.push(...p.warnings.map(statusWarn));
  nodes.push(statusOk(p.up_to_date ? "Up to date: nothing would change." : "Nothing changed yet"));
  const added = p.add.filter((f) => !p.missing.includes(f));
  const lines: Line[] = [
    ...groupLines(p.update, "UPDATE", "accent"),
    ...groupLines(added, "ADD", "ok"),
    ...p.missing.map((f) => ({ tag: "ADD", color: "ok", text: `${f}   (was missing)` })),
    ...groupLines(p.delete, "DELETE", "orange"),
    ...p.restore.map((f) => ({ tag: "RESTORE", color: "ok", text: `${f}   (the game's own file comes back)` })),
    ...p.backup.map((b) => ({ tag: "BACKUP", color: "warn", text: `${b.path}   (${b.why})` })),
  ];
  if (!p.up_to_date) nodes.push(bar("Changes"), panel(lines, c.empty));
  nodes.push(...p.notes.map((t) => readText(t)));
  if (p.stays.length) nodes.push(bar("Stays as it is", p.stays.length), panel(p.stays.map((s) => ({ tag: "STAYS", color: "warn", text: `${s.path}   (${s.why})` }))));
  if (p.existing.length) {
    const current = () => Object.fromEntries(p.existing.map((e) => [e.path, e.choice])) as Record<string, "replace" | "keep">;
    nodes.push(bar("Files that are not ours", p.existing.length), readText(`${c.brings} Replace moves yours to the backup folder. Keep leaves it, and ours is not installed.`));
    for (const e of p.existing) {
      const sel = h("select", { "aria-label": `What to do with the existing ${e.path}` },
        h("option", { value: "replace" }, "Replace (original kept in the backup folder)"),
        h("option", { value: "keep" }, "Keep the existing file (ours is not installed)")) as HTMLSelectElement;
      sel.value = e.choice;
      sel.onchange = () => void choose({ ...current(), [e.path]: sel.value as "replace" | "keep" });
      nodes.push(h("div", { class: "choice" }, h("div", { class: "path" }, e.path), sel));
    }
  }
  if (p.left_out.length)
    nodes.push(bar("Left out", p.left_out.length), panel(p.left_out.map((s) => ({ tag: "LEFT OUT", color: "dim", text: `${s.path}: ${s.reason}` }))));
  const go = btn(c.apply, "primary", async () => {
    go.disabled = true;
    const total = p.update.length + p.add.length + p.delete.length;
    const prog = progressScreen(c.applying, null, total);
    try {
      const note = await working(() => invoke<string | null>("apply_update", { token: p.token }));
      prog.finish();
      runtimeFor = "";
      show(
        [h("div", { class: "big", role: "status" }, c.done), h("p", { class: "path" }, i.exe_path), ...(c.said(p) ? [readText(c.said(p))] : []), ...(note ? [statusWarn(note)] : [])],
        [btn("Open log", "", () => void invoke("open_log")), ...c.more, btn("Installed games", "primary", () => void screenInstalled())],
        "installed",
      );
    } catch (e) {
      prog.finish();
      const err = asErr(e);
      const said = err.code === "rolled_back" ? `The old version is back; nothing was left changed. ${err.message}` : err.message;
      updateError(i, { code: err.code, message: said }, c.again, c.title);
    }
  }) as HTMLButtonElement;
  go.disabled = p.game_running || p.up_to_date;
  const actions: Node[] = [back];
  if (p.game_running) {
    actions.push(btn("Check again", "", c.again));
    nodes.push(readText(`${c.apply} is off while the game runs.`, true));
  }
  show(nodes, [...actions, go], "installed");
}

// ---------- screen 7: extras of an installed game ----------
/** What was ticked on the Extras page: newly in, out, and replaced with the page's version. */
type Picks = { channel: Channel; add: Set<string>; remove: Set<string>; replace: Set<string> };

function openExtras(i: Install) {
  const channel: Channel = /nightly/i.test(i.release) ? "nightly" : "latest";
  return screenExtras(i, { channel, add: new Set(), remove: new Set(), replace: new Set() });
}

/** Draw the Extras page again after a tick, where it was. */
async function redrawExtras(i: Install, picks: Picks, focus: string) {
  const top = view.scrollTop;
  await screenExtras(i, picks);
  view.scrollTop = top;
  document.getElementById(focus)?.focus({ preventScroll: true });
}

async function screenExtras(i: Install, picks: Picks, error = "") {
  try {
    await putRight(i);
  } catch (e) {
    updateError(i, e, () => void screenExtras(i, picks, error), "Extras");
    return;
  }
  const channel = picks.channel;
  const sel = h("select", { id: "extras-from" }, h("option", { value: "latest" }, "Latest release"), h("option", { value: "nightly" }, "Nightly build")) as HTMLSelectElement;
  sel.value = channel;
  // what was to come is of the other list; what is to go stays ticked off
  sel.onchange = () => void redrawExtras(i, { channel: sel.value as Channel, add: new Set(), remove: picks.remove, replace: new Set() }, "extras-from");
  const head: Node[] = [
    bar("Extras"),
    h("p", { class: "path" }, i.exe_path),
    ...(recovered[i.manifest_path] ? [statusOk(recovered[i.manifest_path])] : []),
    readText("A tick means the pack is in the game. Tick one to add it, untick one to take it out."),
    h("label", { class: "field-label", for: "extras-from" }, "Extras from"),
    h("div", { class: "row" }, sel),
    ...(channel === "nightly" ? [readText("Built every night from the newest changes. It has had less testing than a release.", true)] : []),
  ];
  const back = btn("Back", "", () => void screenInstalled());
  const again = () => { delete offers[channel]; void screenExtras(i, picks); };
  let offer = offers[channel];
  let failed = "";
  if (!offer) {
    show([...head, readText("Asking GitHub for the newest release.")], [], "installed");
    const stop = btn("Cancel", "", () => { stop.disabled = true; void invoke("cancel_download"); });
    try {
      offer = await working(() => {
        bottom.replaceChildren(stop);
        return invoke<Offer>("look_up_release", { channel });
      });
      offers[channel] = offer;
    } catch (e) {
      const err = asErr(e);
      failed = err.code === "cancelled" ? "The list of extras was not fetched." : err.message;
    }
  }
  let info: ExtrasInfo;
  let files: Nvfp4 | null = null;
  try {
    info = await working(() => invoke<ExtrasInfo>("extras_info", { manifestPath: i.manifest_path, channel: offer ? channel : null }));
    // what was ticked for a list that is gone cannot be downloaded
    if (!offer) { picks.add.clear(); picks.replace.clear(); }
    if (offer?.packs.length) {
      const ticked = [...picks.add, ...picks.replace];
      const status = await working(() => invoke<{ packs: PackState[]; nvfp4: Nvfp4 | null }>("extras_status", { channel, exePath: i.exe_path, ticked }));
      for (const p of offer.packs) Object.assign(p, status.packs.find((s) => s.id === p.id));
      files = status.nvfp4;
    }
  } catch (e) {
    updateError(i, e, again, "Extras");
    return;
  }
  const listed = offer?.packs ?? [];
  const inGame = new Map(info.packs.map((p) => [p.id, p]));
  const coming: Pack[] = [];
  const rows: Node[] = [];
  const note = (box: HTMLElement, id: string, text: string): Node => {
    const line = readText(text, true);
    line.id = `why-${id}`;
    line.classList.add("under-tick");
    box.querySelector("input")!.setAttribute("aria-describedby", line.id);
    return line;
  };
  const row = (label: string, id: string, checked: boolean, off: boolean, set: (on: boolean) => void, focus = `pack-${id}`): HTMLElement => {
    const box = tick(label, checked, (on) => { set(on); void redrawExtras(i, picks, focus); }, off);
    box.querySelector("input")!.id = focus;
    return box;
  };
  const flip = (set: Set<string>, id: string, on: boolean) => { if (on) set.add(id); else set.delete(id); };
  for (const p of listed) {
    const has = inGame.get(p.id);
    const checked = has ? !picks.remove.has(p.id) : picks.add.has(p.id) && !p.blocked;
    const box = row(packLabel(p), p.id, checked, !has && !!p.blocked, (on) => {
      if (has) { flip(picks.remove, p.id, !on); picks.replace.delete(p.id); }
      else flip(picks.add, p.id, on);
    });
    rows.push(box);
    const why = [has ? "In the game." : "", has?.missing ? "Some of its files are missing." : "", p.blocked ?? ""].filter((t) => t).join(" ");
    if (why) rows.push(note(box, p.id, why));
    if ((has?.other || has?.missing) && checked && !p.blocked) {
      const size = p.size ? ` (${mb(p.size)})` : ""; // a release's own set has no zip
      const newer = row(has.other ? `Replace it with the one on this page${size}.` : `Put its missing files back${size}.`, p.id, picks.replace.has(p.id), false, (on) => flip(picks.replace, p.id, on), `replace-${p.id}`);
      newer.classList.add("under-tick");
      rows.push(newer);
    }
    if (!p.blocked && (has ? checked && picks.replace.has(p.id) : checked)) coming.push(p);
  }
  for (const p of info.packs.filter((p) => !listed.some((l) => l.id === p.id))) {
    const box = row(p.name, p.id, !picks.remove.has(p.id), false, (on) => flip(picks.remove, p.id, !on));
    const state = offer ? "In the game. Not on this page." : "In the game.";
    rows.push(box, note(box, p.id, p.missing ? `${state} Some of its files are missing.` : state));
  }
  const none = offer && !listed.length
    ? [readText(channel === "latest" ? "This release has no extras. The nightly build has them." : "This build has no extras.")]
    : [];
  const older = info.older_game && listed.length
    ? [
        statusWarn(`These extras are made for ${offer!.name}. The game has ${info.release}. Update the game first if a set does not work.`),
        h("div", { class: "row" }, btn("Update...", "small", () => void screenUpdate(i, channel))),
      ]
    : [];
  const needsFiles = coming.length > 0 ? files : null;
  const missing = coming.filter((p) => !p.downloaded);
  const total = missing.reduce((a, p) => a + p.size, 0) + (nvfp4Missing(needsFiles) ? needsFiles!.zip : 0);
  const returnHere = async (e: string) => screenExtras(i, picks, e);
  const actions: Node[] = [back];
  if (missing.length || nvfp4Missing(needsFiles)) {
    if (nvfp4Missing(needsFiles)) actions.push(btn("I have wilsjo2's zip...", "", () => void importNvfp4("installed", returnHere)));
    actions.push(btn(`Download extras (${mb(total)})`, "primary", () => void downloadExtras(offer!, missing, needsFiles, "installed", returnHere)));
  } else {
    const next = btn("Show what will change", "primary", () => void screenExtrasPlan(i, picks));
    next.disabled = !coming.length && !picks.remove.size;
    actions.push(next);
  }
  show(
    [
      ...(error ? [errorPanel(error)] : []),
      ...head,
      ...(failed ? [errorPanel(failed), h("div", { class: "row" }, btn("Check again", "", again)), readText("What is in the game can still be taken out.", true)] : []),
      ...older,
      ...none,
      ...(rows.length ? rows : none.length || failed ? [] : [readText("No extras.")]),
      ...nvfp4Lines(needsFiles),
    ],
    actions,
    "installed",
  );
}

async function screenExtrasPlan(i: Install, picks: Picks) {
  show([bar("Checking"), h("p", { class: "path" }, i.exe_path), readText("Unpacking the extras and checking the game folder. This can take a few seconds.")], [], "installed");
  const channel = offers[picks.channel] ? picks.channel : null;
  // a ticked pack this card cannot use is not asked for
  const usable = [...picks.add, ...picks.replace].filter((id) => offers[picks.channel]?.packs.some((p) => p.id === id && !p.blocked));
  try {
    const p = await working(() => invoke<UpdatePreview>("prepare_extras", { manifestPath: i.manifest_path, channel, add: usable, remove: [...picks.remove] }));
    drawUpdatePlan(i, {
      title: "Extras",
      lead: `The game's extras. The release in the game (${p.to}) stays.`,
      apply: "Change this game",
      applying: "Changing",
      done: "Extras changed",
      said: (q) => (q.add.length || q.update.length ? "The files are in the game. Choose what it uses in Configure or in the in-game menu." : ""),
      empty: "No file changes. Only the setup's record changes.",
      brings: "An extra brings a file where one is already.",
      back: () => screenExtras(i, picks),
      again: () => void screenExtrasPlan(i, picks),
      more: [chooseUse(i)],
    }, p);
  } catch (e) {
    updateError(i, e, () => void screenExtrasPlan(i, picks), "Extras");
  }
}

document.getElementById("nav-setup")!.onclick = () => void screenStart();
document.getElementById("nav-installed")!.onclick = () => void screenInstalled();
document.getElementById("nav-log")!.onclick = () => void invoke("open_log");
void (async () => {
  if (await invoke<boolean>("first_window").catch(() => true)) return screenStart();
  for (const id of ["nav-setup", "nav-installed"]) (document.getElementById(id) as HTMLButtonElement).disabled = true;
  show([bar("Already open"), readText("OptiScaler-F5 Setup is already open in another window. Use that one, or close both and start it again.")]);
})();
