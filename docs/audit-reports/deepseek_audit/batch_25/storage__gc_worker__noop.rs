/// No-op GC worker for profiles that don't need background GC.
/// Used as a placeholder to simplify caller code.
pub struct NoopGcWorker;

impl NoopGcWorker {
    pub fn start() -> Self {
        Self
    }

    pub fn shutdown(&self) {}
}
