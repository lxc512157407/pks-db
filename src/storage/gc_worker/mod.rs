/// Background GC Worker for PKS-DB.
///
/// Periodically checks sealed Regions' dead ratios and triggers compaction
/// when the ratio exceeds the configured threshold.
///
/// Design:
/// - Only runs on Server/Standard profiles (Embedded skips background GC to save CPU)
/// - Uses parking_lot::Condvar for interruptible sleep (can be woken on shutdown)
/// - Per-namespace check: iterates all tables, checks each sealed Region
/// - Emits tracing events for observability
///
/// Thread safety: shares RegionManagers via Arc, no mutable state of its own.
mod worker;
mod noop;

pub use worker::GcWorker;
pub use noop::NoopGcWorker;

#[cfg(test)]
mod tests_basic;

#[cfg(test)]
mod tests_multi_table;

#[cfg(test)]
mod tests_data_integrity;
