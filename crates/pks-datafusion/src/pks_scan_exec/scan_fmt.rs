use super::*;
impl fmt::Debug for PksScanExec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PksScanExec")
            .field("partitions", &self.partition_count())
            .finish()
    }
}

impl DisplayAs for PksScanExec {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PksScanExec: partitions={}", self.partition_count())
    }
}

