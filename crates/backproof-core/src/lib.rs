//! Backproof core: everything except the window.
//!
//! Layers, lowest first. Each can be tested without the ones above it:
//! `paths`, `hash`, `control`, `drives` → `classify` (pure rules) → `scan`, `restic`, `managed`,
//! `drill`, `restore` → `status` → `engine` (queue, schedule) → `api` (JSON surface).
pub mod api;
pub mod classify;
pub mod control;
pub mod db;
pub mod drill;
pub mod drives;
pub mod engine;
pub mod error;
pub mod hash;
pub mod managed;
pub mod paths;
pub mod place;
pub mod power;
pub mod report;
pub mod restic;
pub mod restore;
pub mod scan;
pub mod secrets;
pub mod selftest;
pub mod status;
pub mod util;
