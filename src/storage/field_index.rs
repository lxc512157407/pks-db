/// Field Index for PKS-DB v0.5.
///
/// Per-field inverted index built at seal time for Sealed Regions.
/// Maps field_value → set of record indices (as bitmap).
///
/// For indexed fields (EntityDef.fields[].indexed = true):
///   At seal time, scan all records in the Region and build:
///     field_name → { value → Bitmap of matching record indices }
///
/// Query usage:
///   DSQP filter: { "status": "active" } AND { "category": "electronics" }
///   → bitmap("status", "active") AND bitmap("category", "electronics")
///   → resulting bitmap → read only those records
///
/// Memory cost: typically 2-3 fields × N unique values × 8KB max bitmap = manageable.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ========================================================================
// Lightweight Bitmap (no external dependency)
// ========================================================================

/// A compact bitmap for up to 65536 records (Region capacity).
/// Uses Vec<u64> = 1024 × 8 bytes = 8 KB max per bitmap.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bitmap {
    bits: Vec<u64>,
}

impl Bitmap {
    pub fn new() -> Self {
        Self { bits: Vec::new() }
    }

    /// Set bit at position `pos`.
    pub fn set(&mut self, pos: u32) {
        let word = pos as usize / 64;
        let bit = pos as usize % 64;
        while self.bits.len() <= word {
            self.bits.push(0);
        }
        self.bits[word] |= 1u64 << bit;
    }

    /// Check if bit at position `pos` is set.
    pub fn get(&self, pos: u32) -> bool {
        let word = pos as usize / 64;
        let bit = pos as usize % 64;
        self.bits.get(word).map_or(false, |w| w & (1u64 << bit) != 0)
    }

    /// Count of set bits.
    pub fn count(&self) -> u32 {
        self.bits.iter().map(|w| w.count_ones()).sum()
    }

    /// Bitwise AND (intersection).
    pub fn and(&self, other: &Bitmap) -> Bitmap {
        let len = self.bits.len().min(other.bits.len());
        let bits: Vec<u64> = (0..len)
            .map(|i| self.bits.get(i).unwrap_or(&0) & other.bits.get(i).unwrap_or(&0))
            .collect();
        Bitmap { bits }
    }

    /// Bitwise OR (union).
    pub fn or(&self, other: &Bitmap) -> Bitmap {
        let len = self.bits.len().max(other.bits.len());
        let bits: Vec<u64> = (0..len)
            .map(|i| self.bits.get(i).unwrap_or(&0) | other.bits.get(i).unwrap_or(&0))
            .collect();
        Bitmap { bits }
    }

    /// Bitwise NOT (complement within `max_bits` range).
    pub fn not(&self, max_bits: u32) -> Bitmap {
        let max_words = ((max_bits as usize) + 63) / 64;
        let leftover_bits = max_bits % 64;
        let bits: Vec<u64> = (0..max_words)
            .map(|i| {
                let word = !self.bits.get(i).unwrap_or(&0);
                // Mask off bits beyond max_bits in the last word
                if i == max_words - 1 && leftover_bits > 0 {
                    word & ((1u64 << leftover_bits) - 1)
                } else {
                    word
                }
            })
            .collect();
        Bitmap { bits }
    }

    /// Check if empty (no bits set).
    pub fn is_empty(&self) -> bool {
        self.bits.iter().all(|w| *w == 0)
    }

    /// Iterate over set bit positions.
    pub fn iter_set(&self) -> impl Iterator<Item = u32> + '_ {
        self.bits.iter().enumerate().flat_map(|(word_idx, &word)| {
            let base = word_idx as u32 * 64;
            (0..64).filter_map(move |bit| {
                if word & (1u64 << bit) != 0 {
                    Some(base + bit)
                } else {
                    None
                }
            })
        })
    }

    /// Number of allocated u64 words.
    pub fn word_count(&self) -> usize {
        self.bits.len()
    }
}

// ========================================================================
// Field Index (per sealed Region)
// ========================================================================

/// Inverted index for indexed fields within a single sealed Region.
///
/// Structure:
///   field_name → { value → Bitmap(record_indices) }
///
/// Example:
///   "status" → { "active" → [0,1,1,0,...], "inactive" → [0,0,0,1,...] }
///   "category" → { "electronics" → [1,0,0,1,...], "books" → [0,1,0,0,...] }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldIndex {
    /// Region ID this index belongs to.
    pub region_id: u32,
    /// field_name → value → Bitmap
    index: HashMap<String, HashMap<String, Bitmap>>,
}

impl FieldIndex {
    pub fn new(region_id: u32) -> Self {
        Self {
            region_id,
            index: HashMap::new(),
        }
    }

    /// Add a record's field value to the index.
    /// `record_idx` is the position of the record within the Region (0-based).
    pub fn add_record(&mut self, field_name: &str, value: &str, record_idx: u32) {
        self.index
            .entry(field_name.to_string())
            .or_default()
            .entry(value.to_string())
            .or_insert_with(Bitmap::new)
            .set(record_idx);
    }

    /// Query: get the bitmap for a field = value condition.
    /// Returns None if the field or value is not indexed.
    pub fn get_eq(&self, field_name: &str, value: &str) -> Option<&Bitmap> {
        self.index.get(field_name)?.get(value)
    }

    /// Query: get the bitmap for field != value (NOT of eq bitmap).
    /// `max_records` is the total record count in the Region.
    pub fn get_ne(&self, field_name: &str, value: &str, max_records: u32) -> Bitmap {
        match self.get_eq(field_name, value) {
            Some(bm) => bm.not(max_records),
            None => {
                // Value not found means no records match eq → all records match ne
                let mut all = Bitmap::new();
                for i in 0..max_records {
                    all.set(i);
                }
                all
            }
        }
    }

    /// Get all indexed field names.
    pub fn indexed_fields(&self) -> Vec<&str> {
        self.index.keys().map(|s| s.as_str()).collect()
    }

    /// Get all values for a field.
    pub fn values_for_field(&self, field_name: &str) -> Vec<&str> {
        self.index
            .get(field_name)
            .map(|m| m.keys().map(|s| s.as_str()).collect())
            .unwrap_or_default()
    }

    /// Estimate memory usage in bytes.
    pub fn memory_usage(&self) -> usize {
        let mut total = 0;
        for (_, values) in &self.index {
            for (_, bitmap) in values {
                total += bitmap.word_count() * 8;
            }
        }
        total
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bitmap_basic() {
        let mut bm = Bitmap::new();
        assert!(bm.is_empty());
        bm.set(0);
        bm.set(5);
        bm.set(100);
        assert!(bm.get(0));
        assert!(!bm.get(1));
        assert!(bm.get(5));
        assert!(bm.get(100));
        assert!(!bm.get(101));
        assert_eq!(bm.count(), 3);
    }

    #[test]
    fn test_bitmap_and() {
        let mut a = Bitmap::new();
        a.set(0);
        a.set(1);
        a.set(2);

        let mut b = Bitmap::new();
        b.set(1);
        b.set(2);
        b.set(3);

        let result = a.and(&b);
        assert!(!result.get(0));
        assert!(result.get(1));
        assert!(result.get(2));
        assert!(!result.get(3));
        assert_eq!(result.count(), 2);
    }

    #[test]
    fn test_bitmap_or() {
        let mut a = Bitmap::new();
        a.set(0);
        a.set(1);

        let mut b = Bitmap::new();
        b.set(1);
        b.set(2);

        let result = a.or(&b);
        assert!(result.get(0));
        assert!(result.get(1));
        assert!(result.get(2));
        assert_eq!(result.count(), 3);
    }

    #[test]
    fn test_bitmap_not() {
        let mut bm = Bitmap::new();
        bm.set(1);
        bm.set(3);

        let result = bm.not(8);
        assert!(result.get(0));
        assert!(!result.get(1));
        assert!(result.get(2));
        assert!(!result.get(3));
        assert_eq!(result.count(), 6);
    }

    #[test]
    fn test_bitmap_iter_set() {
        let mut bm = Bitmap::new();
        bm.set(0);
        bm.set(64); // crosses word boundary
        bm.set(65);

        let positions: Vec<u32> = bm.iter_set().collect();
        assert_eq!(positions, vec![0, 64, 65]);
    }

    #[test]
    fn test_field_index_basic() {
        let mut idx = FieldIndex::new(0);
        // Record 0: status=active, category=electronics
        idx.add_record("status", "active", 0);
        idx.add_record("category", "electronics", 0);
        // Record 1: status=inactive, category=books
        idx.add_record("status", "inactive", 1);
        idx.add_record("category", "books", 1);
        // Record 2: status=active, category=books
        idx.add_record("status", "active", 2);
        idx.add_record("category", "books", 2);

        // status=active → records [0, 2]
        let active = idx.get_eq("status", "active").unwrap();
        assert!(active.get(0));
        assert!(!active.get(1));
        assert!(active.get(2));

        // category=books → records [1, 2]
        let books = idx.get_eq("category", "books").unwrap();
        assert!(!books.get(0));
        assert!(books.get(1));
        assert!(books.get(2));

        // AND: status=active AND category=books → record [2]
        let result = active.and(books);
        assert!(!result.get(0));
        assert!(!result.get(1));
        assert!(result.get(2));
    }

    #[test]
    fn test_field_index_ne() {
        let mut idx = FieldIndex::new(0);
        idx.add_record("status", "active", 0);
        idx.add_record("status", "inactive", 1);
        idx.add_record("status", "active", 2);

        let ne_active = idx.get_ne("status", "active", 3);
        assert!(!ne_active.get(0)); // active
        assert!(ne_active.get(1));  // inactive
        assert!(!ne_active.get(2)); // active
    }

    #[test]
    fn test_field_index_memory() {
        let mut idx = FieldIndex::new(0);
        for i in 0..100 {
            idx.add_record("status", if i % 2 == 0 { "active" } else { "inactive" }, i);
        }
        // 2 values × ceil(100/64) = 2 × 2 = 4 words × 8 bytes = 32 bytes
        assert!(idx.memory_usage() <= 64);
    }
}
