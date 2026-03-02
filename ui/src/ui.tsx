import type { ComponentChildren, JSX } from "preact";
import { createPortal } from "preact/compat";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "preact/hooks";
import type { Label, MarkKind, Tone } from "./words";

// ---- icons: one set, 20 px grid, 1.6 px strokes ----

const paths = {
  overview: "M3 5.5h14v4H3zM3 12.5h14v2.5H3z",
  files: "M5.5 2.8h6l3.5 3.5v10.9h-9.5zM11.3 3v3.5h3.5",
  drills: "M4 10a6 6 0 1 0 1.9-4.4L3.8 7.5M3.8 3.8v3.7h3.7M10 7v3.3l2.2 1.4",
  history: "M3.5 5h13M3.5 10h13M3.5 15h8",
  settings: "M3 6.5h8.5M15.5 6.5H17M3 13.5h1.5M8.5 13.5H17M13.5 4.5a2 2 0 1 1 0 4 2 2 0 0 1 0-4zM6.5 11.5a2 2 0 1 1 0 4 2 2 0 0 1 0-4z",
  folder: "M2.8 5.3h4.7l1.7 2h8v8.4H2.8z",
  plus: "M10 4.5v11M4.5 10h11",
  search: "M9 3.8a5.2 5.2 0 1 1 0 10.4A5.2 5.2 0 0 1 9 3.8zM12.9 12.9l3.6 3.6",
  chevron: "M7.5 5l5 5-5 5",
  close: "M5.5 5.5l9 9M14.5 5.5l-9 9",
  pause: "M7 5v10M13 5v10",
  play: "M7 4.8l8 5.2-8 5.2z",
  more: "M4.8 10h.01M10 10h.01M15.2 10h.01",
  check: "M4.5 10.5l3.5 3.5 7.5-8",
};
export type IconName = keyof typeof paths;
export const Icon = ({ name, size = 18 }: { name: IconName; size?: number }) => (
  <svg class={`icon icon-${name}`} width={size} height={size} viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width={name === "more" ? 2.6 : 1.6} stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d={paths[name]} />
  </svg>
);

/**
 * The evidence marks. The slab from the logo is a copy: outlined when it is only listed, filled
 * when it was read and matched, filled with a check when it was actually restored. Shape carries
 * the meaning, so it survives without colour.
 */
export function Mark({ kind, tone, size = 18 }: { kind: MarkKind; tone?: Tone; size?: number }) {
  const slab = "M3 4.5h8.5a5.5 5.5 0 0 1 0 11H3z";
  const id = useId();
  return (
    <svg class={`mark tone-${tone ?? { empty: "quiet", listed: "quiet", verified: "good", tested: "good", caution: "caution", problem: "bad" }[kind]}`} width={size} height={size} viewBox="0 0 20 20" aria-hidden="true">
      {kind === "empty" && <path d={slab} fill="none" stroke="currentColor" stroke-width="1.6" stroke-dasharray="2.6 2.2" />}
      {kind === "listed" && <path d={slab} fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round" />}
      {kind === "verified" && <path d={slab} fill="currentColor" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round" />}
      {kind === "tested" && (
        <>
          <mask id={id}>
            <rect width="20" height="20" fill="#fff" />
            <path d="M6.3 10.2l2.3 2.3 4.4-4.7" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" />
          </mask>
          <path mask={`url(#${id})`} d={slab} fill="currentColor" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round" />
        </>
      )}
      {kind === "caution" && (
        <>
          <path d="M10 3.3l7.3 12.9H2.7z" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round" />
          <path d="M10 8.2v3.6M10 13.9v.01" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" />
        </>
      )}
      {kind === "problem" && (
        <>
          <path d="M6.9 2.5h6.2l4.4 4.4v6.2l-4.4 4.4H6.9l-4.4-4.4V6.9z" fill="currentColor" />
          <path d="M10 6v4.7M10 13.8v.01" stroke="var(--on-bad)" stroke-width="2" stroke-linecap="round" />
        </>
      )}
    </svg>
  );
}
export const Status = ({ label }: { label: Label }) => (
  <span class="status">
    <Mark kind={label.mark} tone={label.tone} />
    <span>{label.text}</span>
  </span>
);

export const Logo = ({ size = 24 }: { size?: number }) => {
  const id = useId();
  return (
    <svg class="logo" width={size} height={size} viewBox="8 5 48 54" aria-hidden="true">
      <mask id={id}>
        <rect width="64" height="64" fill="#fff" />
        <path d="M22 46.6l5.6 5.4L38.5 41" fill="none" stroke="#000" stroke-width="5" stroke-linecap="round" stroke-linejoin="round" />
      </mask>
      <path fill="currentColor" fill-rule="evenodd" d="M10 6h29a12.2 12.2 0 0 1 0 24.4H10zM20 15.2v6h18a3 3 0 0 0 0-6z" />
      <path fill="currentColor" mask={`url(#${id})`} d="M10 34.6h33a11.7 11.7 0 0 1 0 23.4H10z" />
    </svg>
  );
};

// ---- controls ----

type ButtonProps = JSX.IntrinsicElements["button"] & { look?: "primary" | "plain" | "quiet" | "danger"; icon?: IconName };
export const Button = ({ look = "plain", icon, children, class: c, ...p }: ButtonProps) => (
  <button type="button" {...p} class={`btn btn-${look} ${c ?? ""}`}>
    {icon && <Icon name={icon} size={16} />}
    {children}
  </button>
);
export const IconButton = ({ icon, label, ...p }: { icon: IconName; label: string } & JSX.IntrinsicElements["button"]) => (
  <button type="button" title={label} aria-label={label} {...p} class={`icon-btn ${p.class ?? ""}`}>
    <Icon name={icon} />
  </button>
);

/** Content that opens in place. Closed content is inert, so Tab never lands inside it. */
export function Reveal({ open, children, id }: { open: boolean; children: ComponentChildren; id?: string }) {
  const [mounted, setMounted] = useState(open);
  const [shown, setShown] = useState(open);
  useLayoutEffect(() => {
    if (open) {
      setMounted(true);
      const f = requestAnimationFrame(() => setShown(true));
      return () => cancelAnimationFrame(f);
    }
    setShown(false);
    const t = setTimeout(() => setMounted(false), 260);
    return () => clearTimeout(t);
  }, [open]);
  return (
    <div id={id} class="reveal" data-open={shown} inert={!open}>
      <div class="reveal-in">{(open || mounted) && children}</div>
    </div>
  );
}

export function Fold({ title, children, start = false }: { title: string; children: ComponentChildren; start?: boolean }) {
  const [open, setOpen] = useState(start);
  const id = useId();
  return (
    <div class="fold">
      <button type="button" class="fold-head" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
        <span class="twist" data-open={open}><Icon name="chevron" size={14} /></span>
        {title}
      </button>
      <Reveal open={open} id={id}>{children}</Reveal>
    </div>
  );
}

export interface MenuItem { label: string; run: () => void; danger?: boolean; disabled?: boolean }
export function Menu({ label, items }: { label: string; items: (MenuItem | null)[] }) {
  const [at, setAt] = useState<{ x: number; y: number; up: boolean } | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const rows = items.filter((i): i is MenuItem => !!i);
  const close = (focus = true) => {
    setAt(null);
    if (focus) button.current?.focus();
  };
  useEffect(() => {
    if (!at) return;
    menu.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
    const away = (e: Event) => {
      if (!menu.current?.contains(e.target as Node) && !button.current?.contains(e.target as Node)) close(false);
    };
    const scrolled = (e: Event) => { if (!menu.current?.contains(e.target as Node)) close(false); };
    document.addEventListener("pointerdown", away);
    document.addEventListener("scroll", scrolled, true);
    window.addEventListener("resize", scrolled);
    return () => {
      document.removeEventListener("pointerdown", away);
      document.removeEventListener("scroll", scrolled, true);
      window.removeEventListener("resize", scrolled);
    };
  }, [at]);
  const key = (e: KeyboardEvent) => {
    const b = [...(menu.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? [])];
    const i = b.indexOf(document.activeElement as HTMLButtonElement);
    const to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: b.length - 1 }[e.key];
    if (to !== undefined) {
      e.preventDefault();
      b[(to + b.length) % b.length]?.focus();
    } else if (e.key === "Escape") {
      e.stopPropagation();
      close();
    } else if (e.key === "Tab") close(false);
  };
  return (
    <>
      <button ref={button} type="button" class="icon-btn" aria-label={label} title={label} aria-haspopup="menu" aria-expanded={!!at}
        onClick={() => {
          if (at) return close();
          const r = button.current!.getBoundingClientRect();
          const up = r.bottom + rows.length * 32 + 24 > innerHeight;
          setAt({ x: innerWidth - r.right, y: up ? innerHeight - r.top + 4 : r.bottom + 4, up });
        }}>
        <Icon name="more" />
      </button>
      {/* At the end of the page: inside the scrolling area, "fixed" would scroll along with it. */}
      {at && createPortal(
        <div ref={menu} role="menu" aria-label={label} class="menu" data-up={at.up} style={{ right: at.x, [at.up ? "bottom" : "top"]: at.y }} onKeyDown={key}>
          {rows.map((i) => (
            <button key={i.label} type="button" role="menuitem" tabIndex={-1} class={i.danger ? "danger" : ""} disabled={i.disabled} onClick={() => { close(); i.run(); }}>
              {i.label}
            </button>
          ))}
        </div>, document.body)}
    </>
  );
}

export function Dialog({ title, children, footer, onClose, wide }: { title: string; children: ComponentChildren; footer?: ComponentChildren; onClose: () => void; wide?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null);
  const id = useId();
  useEffect(() => {
    const d = ref.current!;
    const back = document.activeElement as HTMLElement | null;
    d.showModal();
    return () => {
      d.close();
      back?.focus?.();
    };
  }, []);
  return (
    <dialog ref={ref} class={`dialog ${wide ? "wide" : ""}`} aria-labelledby={id}
      onCancel={(e) => { e.preventDefault(); onClose(); }}
      onPointerDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div class="dialog-in">
        <header>
          <h2 id={id}>{title}</h2>
          <IconButton icon="close" label="Close" onClick={onClose} />
        </header>
        <div class="dialog-body">{children}</div>
        {footer && <footer>{footer}</footer>}
      </div>
    </dialog>
  );
}

export function Empty({ title, children, action }: { title: string; children?: ComponentChildren; action?: ComponentChildren }) {
  return (
    <div class="empty">
      <Mark kind="empty" size={36} />
      <h2>{title}</h2>
      {children && <p>{children}</p>}
      {action}
    </div>
  );
}

/** Middle-truncates a path so its end, the part people recognise, stays visible. */
export const Path = ({ path }: { path: string }) => {
  const cut = path.length > 24 ? path.length - 16 : path.length;
  return (
    <span class="path" title={path}>
      <span class="sr">{path}</span>
      <span aria-hidden="true">{path.slice(0, cut)}</span>
      <span aria-hidden="true">{path.slice(cut)}</span>
    </span>
  );
};
export const Hash = ({ value }: { value: string | null }) => (value ? <code class="hash">{value.match(/.{1,8}/g)!.join(" ")}</code> : <span class="dim">Not recorded</span>);
