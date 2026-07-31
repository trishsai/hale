import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { call } from "../api";
import { bytes, files, num, split } from "../format";
import { attempt, fileView, message, openFile, overview, revision, toast } from "../store";
import type { FileRow, Overview } from "../types";
import { Button, Empty, Icon, IconButton, Mark } from "../ui";
import { buckets, fileLabel, issueOrder, issues } from "../words";
import { Detail } from "./detail";

const ROW = 46;
const PAGE = 100;

export function Files({ o }: { o: Overview }) {
  const view = fileView.value;
  const [query, setQuery] = useState(view.query);
  const [picked, setPicked] = useState<Set<number>>(new Set());
  const set = (v: Partial<typeof view>) => {
    fileView.value = { ...fileView.value, ...v };
    openFile.value = null;
    setPicked(new Set());
  };
  // Follow a search set from elsewhere, without undoing what is being typed here.
  const sent = useRef(view.query);
  useEffect(() => {
    if (view.query === sent.current) return;
    sent.current = view.query;
    setQuery(view.query);
  }, [view.query]);
  useEffect(() => {
    if (query === fileView.value.query) return;
    const t = setTimeout(() => { sent.current = query; set({ query }); }, 140);
    return () => clearTimeout(t);
  }, [query]);

  const scope = view.source === null ? o.sources : o.sources.filter((s) => s.id === view.source);
  const sum = (f: (s: (typeof scope)[number]) => number) => scope.reduce((n, s) => n + f(s), 0);
  const b = (k: keyof typeof buckets) => sum((s) => s.buckets[k]);
  const opt = (value: string, text: string, n: number) => <option key={value} value={value}>{text} ({num(n)})</option>;
  const open = openFile.value;
  return (
    <div class="files" data-open={open !== null || picked.size > 1}>
      <h1 class="sr">Files</h1>
      <div class="files-list">
        <header class="toolbar" data-tauri-drag-region>
          <label class="search">
            <Icon name="search" size={16} />
            <span class="sr">Search files by name or folder</span>
            <input id="search" type="search" value={query} placeholder="Search by name or folder" autocomplete="off" spellcheck={false} onInput={(e) => setQuery(e.currentTarget.value)}
              onKeyDown={(e) => { if (e.key === "ArrowDown") { e.preventDefault(); document.getElementById("file-list")?.focus(); } }} />
          </label>
          <label class="select">
            <span class="sr">Folder</span>
            <select value={view.source ?? ""} onChange={(e) => set({ source: e.currentTarget.value ? Number(e.currentTarget.value) : null })}>
              <option value="">All folders</option>
              {o.sources.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}
            </select>
          </label>
          <label class="select">
            <span class="sr">Show</span>
            <select value={view.filter} onChange={(e) => set({ filter: e.currentTarget.value })}>
              {opt("all", "All files", sum((s) => s.files))}
              {opt("attention", "Needs attention", issueOrder.reduce((n, k) => n + sum((s) => s.issues[k] ?? 0), 0))}
              <optgroup label="Protection">
                {opt("unprotected", "Not verified on another drive", b("none") + b("outdated") + b("unverified") + b("same_drive"))}
                {(["none", "outdated", "unverified", "same_drive", "one", "many"] as const).map((k) => opt(k, buckets[k].text, b(k)))}
                {opt("protected", "Verified on any other drive", b("one") + b("many"))}
                {opt("tested", "Restore tested", sum((s) => s.tested))}
                {opt("stale", "Not checked recently", sum((s) => s.stale))}
              </optgroup>
              <optgroup label="Problems">
                {issueOrder.filter((k) => sum((s) => s.issues[k] ?? 0) > 0 || view.filter === `issue:${k}`).map((k) => opt(`issue:${k}`, issues[k].text, sum((s) => s.issues[k] ?? 0)))}
              </optgroup>
              <optgroup label="Other">{opt("extras", "Found only in copies", sum((s) => s.extras))}</optgroup>
            </select>
          </label>
        </header>
        <List picked={picked} setPicked={setPicked} many={scope.length > 1} />
      </div>
      {picked.size > 1 ? <Several ids={[...picked]} clear={() => setPicked(new Set())} /> : open !== null && <Detail id={open} key={open} />}
    </div>
  );
}

function List({ picked, setPicked, many }: { picked: Set<number>; setPicked: (s: Set<number>) => void; many: boolean }) {
  const view = fileView.value;
  const rev = revision.value;
  const box = useRef<HTMLDivElement>(null);
  const [top, setTop] = useState(0);
  const [height, setHeight] = useState(600);
  const [total, setTotal] = useState<number | null>(null);
  const [pages, setPages] = useState<Map<number, FileRow[]>>(new Map());
  const [at, setAt] = useState(-1);
  const anchor = useRef(-1);
  // A key pressed before the rows arrive is kept, not dropped.
  const wanted = useRef<number | null>(null);
  const asked = useRef(new Map<string, true>());
  const key = `${view.source}|${view.filter}|${view.query}`;
  const now = useRef(key);
  now.current = key;

  const load = async (page: number) => {
    const id = `${key}|${rev}|${page}`;
    if (asked.current.has(id)) return;
    asked.current.set(id, true);
    try {
      const r = await call<{ total: number; rows: FileRow[] }>("files", { source: view.source, filter: view.filter, query: view.query, limit: PAGE, offset: page * PAGE });
      if (now.current !== key) return;
      setTotal(r.total);
      setPages((p) => new Map(p).set(page, r.rows));
    } catch (e) {
      toast(message(e), "bad");
    }
  };
  useLayoutEffect(() => {
    // A different list starts at the top; the same list with newer data stays where it is.
    asked.current.clear();
    setPages(new Map());
    setTotal(null);
    setAt(-1);
    wanted.current = null;
    box.current?.scrollTo(0, 0);
  }, [key]);
  useLayoutEffect(() => {
    const r = new ResizeObserver(() => setHeight(box.current?.clientHeight ?? 600));
    r.observe(box.current!);
    return () => r.disconnect();
  }, []);
  const first = Math.max(0, Math.floor(top / ROW) - 6);
  const last = Math.min((total ?? PAGE) - 1, Math.ceil((top + height) / ROW) + 6);
  useEffect(() => {
    for (let p = Math.floor(first / PAGE); p <= Math.max(0, Math.floor(last / PAGE)); p++) void load(p);
  }, [key, rev, first, last]);

  const row = (i: number) => pages.get(Math.floor(i / PAGE))?.[i % PAGE];
  const move = (i: number, extend = false) => {
    if (total === null) wanted.current = Math.max(0, i);
    if (!total) return;
    i = Math.max(0, Math.min(total - 1, i));
    const r = row(i);
    wanted.current = r ? null : i;
    setAt(i);
    const el = box.current!;
    if (i * ROW < el.scrollTop) el.scrollTop = i * ROW;
    else if ((i + 1) * ROW > el.scrollTop + el.clientHeight) el.scrollTop = (i + 1) * ROW - el.clientHeight;
    if (!r) return;
    if (extend && anchor.current >= 0) {
      const s = new Set<number>();
      for (let n = Math.min(anchor.current, i); n <= Math.max(anchor.current, i); n++) if (row(n)) s.add(row(n)!.id);
      setPicked(s);
    } else {
      anchor.current = i;
      setPicked(new Set([r.id]));
    }
    openFile.value = r.id;
  };
  useEffect(() => {
    if (wanted.current !== null && total !== null) move(wanted.current);
  }, [total, pages]);
  const everything = async () => {
    const s = new Set<number>();
    for (let offset = 0; offset < (total ?? 0); offset += 500) {
      const r = await attempt<{ rows: FileRow[] }>("files", { source: view.source, filter: view.filter, query: view.query, limit: 500, offset });
      if (!r) return;
      r.rows.forEach((f) => s.add(f.id));
    }
    setPicked(s);
  };
  const keys = (e: KeyboardEvent) => {
    const page = Math.max(1, Math.floor(height / ROW) - 1);
    const from = wanted.current ?? at;
    const to = { ArrowDown: from + 1, ArrowUp: from - 1, PageDown: from + page, PageUp: from - page, Home: 0, End: (total ?? 1) - 1 }[e.key];
    if (to !== undefined) {
      e.preventDefault();
      move(to, e.shiftKey);
    } else if ((e.metaKey || e.ctrlKey) && e.key === "a") {
      e.preventDefault();
      void everything();
    } else if (e.key === "Escape" && openFile.value !== null) {
      openFile.value = null;
      setPicked(new Set());
    }
  };
  const click = (e: MouseEvent, i: number, r: FileRow) => {
    if (e.shiftKey) return move(i, true);
    if (e.metaKey || e.ctrlKey) {
      const s = new Set(picked);
      if (!s.delete(r.id)) s.add(r.id);
      setPicked(s);
      setAt(i);
      openFile.value = s.size === 1 ? [...s][0] : null;
      return;
    }
    move(i);
  };
  const names = new Map(overview.value?.sources.map((s) => [s.id, s.name]));
  const rows = [];
  for (let i = first; i <= last; i++) {
    const r = row(i);
    if (!r) {
      if (total !== null && i < total) rows.push(<div key={`w${i}`} class="row waiting" style={{ transform: `translateY(${i * ROW}px)` }} aria-hidden="true"><span /></div>);
      continue;
    }
    const [dir, name] = split(r.path);
    const l = fileLabel(r);
    rows.push(
      <div key={r.id} id={`f${r.id}`} role="option" aria-selected={picked.has(r.id) || openFile.value === r.id} aria-setsize={total ?? -1} aria-posinset={i + 1} class="row" data-at={i === at} style={{ transform: `translateY(${i * ROW}px)` }} onClick={(e) => click(e, i, r)}>
        <Mark kind={l.mark} tone={l.tone} />
        <span class="row-name"><span title={r.path}>{name}</span><span class="dim">{[many ? names.get(r.source) : null, dir].filter(Boolean).join("/") || "Top level"}</span></span>
        <span class={`row-status text-${l.tone}`}>{l.text}</span>
        <span class="row-size">{bytes(r.size)}</span>
      </div>,
    );
  }
  return (
    <>
      <div ref={box} id="file-list" class="list" role="listbox" aria-label="Files" aria-multiselectable="true" tabIndex={0} aria-activedescendant={at >= 0 && row(at) ? `f${row(at)!.id}` : undefined}
        onScroll={(e) => setTop(e.currentTarget.scrollTop)} onKeyDown={keys} onFocus={() => { if (at < 0 && total && openFile.value === null) setAt(0); }}>
        <div style={{ height: (total ?? 0) * ROW }}>{rows}</div>
        {total === 0 && (
          <Empty title={view.query ? "No file matches that search" : view.filter === "attention" || view.filter.startsWith("issue:") ? "Nothing here needs attention" : "No files here"}
            action={(view.query || view.filter !== "all") && <Button onClick={() => { fileView.value = { ...view, filter: "all", query: "" }; }}>Show all files</Button>}>
            {view.query ? "Try part of the name, or fewer words." : view.filter === "all" ? "Files appear after the first check." : undefined}
          </Empty>
        )}
      </div>
      <p class="list-foot" role="status">{total === null ? "" : files(total)}{picked.size > 1 && `, ${num(picked.size)} selected`}</p>
    </>
  );
}

function Several({ ids, clear }: { ids: number[]; clear: () => void }) {
  const f = fileView.value.filter;
  const missing = f === "issue:original_missing";
  const accept = ["issue:undetermined", "issue:original_unexplained", "issue:original_older", "issue:original_emptied", "issue:copy_diverged"].includes(f);
  const act = async (cmd: string, said: string) => {
    if ((await attempt(cmd, { files: ids })) === undefined) return;
    toast(said);
    clear();
    openFile.value = null;
  };
  return (
    <aside class="detail" aria-label="Selected files">
      <header><div><h2>{num(ids.length)} files selected</h2></div><IconButton icon="close" label="Clear selection" onClick={clear} /></header>
      {missing && (
        <>
          <p>If you deleted these on purpose, say so and Hale stops asking. Copies and backups stay where they are.</p>
          <div class="actions"><Button onClick={() => act("retire", `${files(ids.length)} marked as deleted on purpose.`)}>I deleted these on purpose</Button></div>
        </>
      )}
      {accept && (
        <>
          <p>If you have looked at these and the originals are right as they are now, accept them. Copies stay untouched until you update them.</p>
          <div class="actions"><Button onClick={() => act("accept", `Accepted ${files(ids.length)} as they are now.`)}>Accept the originals as they are</Button></div>
        </>
      )}
      {!missing && !accept && <p>Choose one file to see its copies. To decide about several at once, first filter the list to one kind of problem, such as missing originals.</p>}
    </aside>
  );
}
