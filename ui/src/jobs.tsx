import { useState } from "preact/hooks";
import { bytes, count, num, timeLeft } from "./format";
import { attempt, live, overview } from "./store";
import type { Job, Live } from "./types";
import { IconButton } from "./ui";
import { phases } from "./words";

const doing = { check: "Checking", backup: "Backing up to", drill: "Testing restore from", restore: "Restoring from", recover: "Recovering a backup" };
export const jobTitle = (j: Job) => (j.kind === "recover" ? doing.recover : `${j.kind === "check" && j.full ? "Reading all of" : doing[j.kind]} ${j.place_name ?? "a folder"}`);

export function progressOf(l: Live): { part: number | null; text: string } {
  if (l.phase === "listing") return { part: null, text: l.listed ? `Listing files, ${num(l.listed)} so far` : "Listing files" };
  const word = phases[l.phase] ?? "Working";
  if (l.bytes_total > 0) return { part: Math.min(1, l.bytes_done / l.bytes_total), text: `${word} ${num(l.files_done)} of ${count(l.files_total, "file")}, ${bytes(l.bytes_done)} of ${bytes(l.bytes_total)}` };
  if (l.files_total > 0) return { part: Math.min(1, l.files_done / l.files_total), text: `${word} ${num(l.files_done)} of ${count(l.files_total, "file")}` };
  return { part: null, text: word };
}

function waitingFor(j: Job): string {
  if (j.state === "paused") return "Paused";
  if (j.reason === "battery") return "Waits until this computer is plugged in";
  if (j.reason === "drive") return j.message ?? "Waits for its drive";
  return "Next in line";
}

function Row({ j, l }: { j: Job; l: Live | null }) {
  const running = j.state === "running";
  const p = running && l?.id === j.id ? progressOf(l) : null;
  return (
    <div class="job">
      <div class="job-head">
        <strong title={jobTitle(j)}>{jobTitle(j)}</strong>
        {running ? (
          <IconButton icon="pause" label={`Pause: ${jobTitle(j)}`} onClick={() => attempt("pause", { job: j.id })} />
        ) : (
          j.state !== "queued" && j.reason !== "battery" && <IconButton icon="play" label={`Continue: ${jobTitle(j)}`} onClick={() => attempt("resume", { job: j.id })} />
        )}
        <IconButton icon="close" label={`Stop: ${jobTitle(j)}`} onClick={() => attempt("cancel", { job: j.id })} />
      </div>
      {running ? (
        <>
          <div class="progress" data-unknown={p?.part == null} role="progressbar" aria-label={jobTitle(j)} aria-valuenow={p?.part == null ? undefined : Math.round(p.part * 100)} aria-valuetext={p?.text}>
            <span style={p?.part == null ? undefined : { transform: `scaleX(${p.part})` }} />
          </div>
          <p>{p?.text ?? "Starting"}</p>
          {!!l?.rate && p && <p class="dim">{bytes(l.rate)}/s{l.seconds_left != null && `, ${timeLeft(l.seconds_left)}`}</p>}
        </>
      ) : (
        <p>{waitingFor(j)}</p>
      )}
      {j.state === "waiting" && j.reason === "battery" && (
        <button type="button" class="link" onClick={() => attempt("resume", { job: j.id, on_battery: true })}>Run on battery anyway</button>
      )}
    </div>
  );
}

export function JobStrip() {
  const [all, setAll] = useState(false);
  const jobs = overview.value?.jobs ?? [];
  if (!jobs.length) return null;
  const rest = jobs.length - 1;
  return (
    <section class="jobs" aria-label="Activity">
      <div class="jobs-list">{(all ? jobs : jobs.slice(0, 1)).map((j) => <Row key={j.id} j={j} l={live.value} />)}</div>
      {rest > 0 && <button type="button" class="link jobs-more" aria-expanded={all} onClick={() => setAll(!all)}>{all ? "Show less" : `${rest} more in line`}</button>}
    </section>
  );
}
