// Shapes returned by crates/backproof-core/src/api.rs.
export type Ms = number;
export type Bucket = "none" | "outdated" | "unverified" | "same_drive" | "one" | "many";
export type Issue =
  | "original_missing" | "original_unreadable" | "original_cloud_only" | "original_changing"
  | "original_unexplained" | "original_older" | "original_emptied"
  | "copy_damaged" | "copy_unreadable" | "copy_diverged" | "copy_missing" | "undetermined";
export type Verdict =
  | "match" | "unverified" | "outdated" | "damaged" | "diverged" | "undetermined"
  | "set_aside" | "missing" | "unreadable" | "changing";
export type Role = "source" | "mirror" | "managed";
export type Level = "info" | "good" | "caution" | "problem";

export interface Place {
  id: number; role: Role; name: string; path: string; volume: string; drive: number; drive_known: boolean;
  connected: boolean; last_check: Ms | null; last_full: Ms | null; last_backup: Ms | null; last_drill: Ms | null;
  problem: string | null; verdicts: Partial<Record<Verdict, number>> | null;
}
export interface Source extends Place {
  files: number; bytes: number; buckets: Record<Bucket, number>; issues: Partial<Record<Issue, number>>;
  stale: number; unread: number; tested: number; extras: number; copies: Place[];
}
export interface WhatIf {
  affected: number; recoverable: number; uncertain: number; unverified: number; older: number; lost: number;
  untouched: number; recoverable_bytes: number; at_risk_bytes: number;
}
export interface Drive {
  id: number; name: string; kind: "internal" | "external" | "network" | "unknown"; known: boolean; connected: boolean;
  last_seen: Ms; volumes: { label: string; connected: boolean; total: number; free: number }[]; places: number[]; what_if: WhatIf;
}
export type JobKind = "check" | "backup" | "drill" | "restore" | "recover";
export interface Job {
  id: number; kind: JobKind; place: number | null; place_name: string | null; role: Role | null; full: boolean;
  state: "queued" | "running" | "waiting" | "paused" | "done" | "failed" | "cancelled";
  reason: string | null; message: string | null; phase: string | null;
  files_done: number; files_total: number; bytes_done: number; bytes_total: number;
  created: Ms; finished: Ms | null; scheduled: boolean; result: { folder?: string; restored?: number; files?: string[] } | null;
}
export interface Live {
  id: number; phase: string; path: string; listed: number; files_done: number; files_total: number;
  bytes_done: number; bytes_total: number; rate: number; seconds_left: number | null;
}
export interface Drill {
  id: number; place: number; place_name: string; role: Role; volume: string; started: Ms; finished: Ms | null; state: string;
  passed: number; failed: number; inconclusive: number; bytes: number; eligible: number; too_large: number; cleaned: boolean; ever_tested: number;
}
export interface DrillFile {
  file: number; path: string; size: number; why: string; expected: string | null; actual: string | null;
  result: "passed" | "failed" | "inconclusive"; note: string | null; at: Ms | null;
}
export interface Overview {
  files: number; bytes: number; buckets: Partial<Record<Bucket, number>>; issues: Partial<Record<Issue, number>>;
  stale: number; tested: number; unread: number; sources: Source[]; drives: Drive[];
  last_drill: Drill | null; last_backup: Ms | null; key_needs_saving: boolean; jobs: Job[]; failures: Job[];
  live: Live | null; stale_days: number; now: Ms;
}
export interface FileRow {
  id: number; source: number; path: string; bucket: Bucket; issue: Issue | null; checked: Ms | null; tested: Ms | null;
  size: number; origin: "source" | "copy_only"; unread: boolean;
}
export interface Choice {
  id: string; place_id: number; place: string; role: Role; drive_id: number; connected: boolean; path: string; hash: string | null;
  size: number; modified_ms: Ms; stored_first: Ms | null; stored_last: Ms | null; read_at: Ms | null; tested_at: Ms | null;
  relation: "current" | "older" | "unknown" | "damaged"; evidence: string; recommended: boolean;
}
export interface FileCopy {
  place: number; name: string; role: Role; drive: number; drive_known: boolean; volume: string; connected: boolean; path: string;
  state: string; verdict: Verdict | null; hash: string | null; size: number; modified: Ms; read_at: Ms | null; tested_at: Ms | null; note: string | null;
}
export interface FileDetail {
  id: number; source: number; path: string; bucket: Bucket; issue: Issue | null; checked: Ms | null; tested: Ms | null;
  origin: "source" | "copy_only"; first_seen: Ms;
  original: { state: string; hash: string | null; size: number; modified: Ms; read_at: Ms | null; note: string | null } | null;
  source_name: string; source_drive: number; source_drive_known: boolean; source_volume: string; source_connected: boolean;
  versions: { id: number; hash: string | null; size: number; modified: Ms; recorded: Ms; confirmed: Ms; reason: string; current: boolean }[];
  copies: FileCopy[]; choices: Choice[]; events: { ts: Ms; level: Level; message: string; detail: Record<string, unknown> | null }[];
}
export interface HistoryEvent {
  id: number; ts: Ms; level: Level; kind: string; message: string; detail: Record<string, unknown> | null; file: number | null;
}
export interface Inspect {
  path: string; whole_volume: boolean; volume: string; kind: string; free: number; total: number;
  drive: number | null; drive_name: string | null; drive_known: boolean; has_repository: boolean;
}
export interface Settings {
  quick_days: number; full_days: number; drill_days: number; backup_days: number; stale_days: number;
  speed: string; run_on_battery: boolean; drill_files: number; drill_mb: number;
}
export interface RestorePreview {
  choice: Choice; target: string; folder: string; renamed: boolean; free: number | null; warnings: string[]; blocked: boolean;
}
export interface RestoreAllPreview {
  verified: number; unverified: number; older: number; without: number; bytes: number; free: number | null; fits: boolean; offline: string[];
}
