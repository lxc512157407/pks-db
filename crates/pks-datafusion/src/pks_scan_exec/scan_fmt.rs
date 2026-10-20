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
        write!(f, "PksScanExec: partitions={}", self.partition_count())?;
        // C-2（2026-10-21）：EXPLAIN 暴露 JSONB/数组 包含谓词的倒排/ZoneMap 索引选择。
        if !self.inverted_index_selections.is_empty() {
            write!(f, ", inverted_index_selections=[")?;
            for (i, s) in self.inverted_index_selections.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                write!(
                    f,
                    "{} {}={}",
                    s.column,
                    s.kind.label(),
                    s.probe
                )?;
            }
            write!(f, "]")?;
        }
        Ok(())
    }
}

