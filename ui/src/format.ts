const nf = new Intl.NumberFormat();
export const num = (n: number) => nf.format(n);
export const count = (n: number, one: string, many = `${one}s`) => `${num(n)} ${n === 1 ? one : many}`;
export const files = (n: number) => count(n, "file");

/** Decimal units, as Finder and drive makers use. A number never wraps away from its unit. */
export function bytes(n: number): string {
  if (n < 1000) return count(n, "byte");
  let u = -1;
  do {
    n /= 1000;
    u++;
  } while (n >= 999.5 && u < 4);
  return `${n < 10 ? n.toFixed(1).replace(/\.0$/, "") : Math.round(n)}\u00a0${["KB", "MB", "GB", "TB", "PB"][u]}`;
}

const rel = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
const DAY = 86_400_000;
export const date = (t: number) => new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
export const time = (t: number) => new Date(t).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
export const dateTime = (t: number) => `${date(t)}, ${time(t)}`;
const midnight = (t: number) => new Date(t).setHours(0, 0, 0, 0);

export function ago(t: number, now = Date.now()): string {
  const s = Math.max(0, (now - t) / 1000);
  if (s < 60) return "just now";
  if (s < 3600) return rel.format(-Math.floor(s / 60), "minute");
  const days = Math.round((midnight(now) - midnight(t)) / DAY);
  if (days === 0) return rel.format(-Math.floor(s / 3600), "hour");
  if (days < 45) return rel.format(-days, "day");
  return `on ${date(t)}`;
}
export function day(t: number, now = Date.now()): string {
  const d = Math.round((midnight(now) - midnight(t)) / DAY);
  if (d < 2) return d === 0 ? "Today" : "Yesterday";
  return new Date(t).toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long", year: "numeric" });
}

/** Deliberately vague: a precise countdown would claim more than the estimate knows. */
export function timeLeft(s: number): string {
  if (s < 50) return "less than a minute left";
  const m = Math.round(s / 60);
  if (m < 60) return `about ${count(m, "minute")} left`;
  const h = Math.round(m / 60);
  return h < 36 ? `about ${count(h, "hour")} left` : `about ${count(Math.round(h / 24), "day")} left`;
}

export function split(path: string): [dir: string, name: string] {
  const i = path.lastIndexOf("/");
  return i < 0 ? ["", path] : [path.slice(0, i), path.slice(i + 1)];
}
export const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
export const list = (v: string[]) => new Intl.ListFormat(undefined, { type: "conjunction" }).format(v);
