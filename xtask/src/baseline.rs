//! Baselines, where existing code stood when RULES.md was adopted
//! (2026-10-23). They may only move toward the rules, never the reverse. A
//! file that shrinks lowers its entry, and coverage that rises raises its
//! floor (RULES.md R-DEV-2, R-COV-2).

/// Files longer than `file_length::MAX_LINES` at adoption, with their length
/// then. It is empty, because every file is within the limit, and none may
/// be added.
pub const FILE_LENGTH_BASELINE: &[(&str, usize)] = &[];

/// Region coverage may not fall below this percentage.
pub const COVERAGE_FLOOR_REGIONS: f64 = 94.0;
/// Line coverage may not fall below this percentage.
pub const COVERAGE_FLOOR_LINES: f64 = 96.2;
