// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Decode the subset of SCIP used by the extraction adapter.
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, Eq)]
pub struct Document {
    pub path: String,
    pub hash: String,
    pub occurrences: Vec<Occurrence>,
    pub symbols: Vec<Symbol>,
}

#[derive(Debug, PartialEq, Eq, Default)]
pub struct Occurrence {
    pub line: Option<u32>,
    pub symbol: String,
    pub roles: u32,
}

#[derive(Debug, PartialEq, Eq, Default)]
pub struct Symbol {
    pub symbol: String,
    pub relationships: Vec<Relationship>,
}

#[derive(Debug, PartialEq, Eq, Default)]
pub struct Relationship {
    pub symbol: String,
    pub implementation: bool,
}

// Charge requested vector capacity, copied strings and hex digests across the
// whole batch. Even a stream of empty nested messages consumes this budget.
const OUTPUT_LIMIT: usize = 256 * 1024 * 1024;
struct Budget(usize);

impl Budget {
    fn charge(&mut self, bytes: usize) -> Result<(), String> {
        self.0 = self
            .0
            .checked_sub(bytes)
            .ok_or("SCIP output limit exceeded")?;
        Ok(())
    }

    fn push<T>(&mut self, items: &mut Vec<T>, item: T) -> Result<(), String> {
        if items.len() == items.capacity() {
            let extra = items.len().max(1);
            self.charge(extra.saturating_mul(std::mem::size_of::<T>()))?;
            items.try_reserve_exact(extra).map_err(|e| e.to_string())?;
        }
        items.push(item);
        Ok(())
    }

    fn string(&mut self, field: Field<'_>) -> Result<String, String> {
        let bytes = field.bytes()?;
        self.charge(bytes.len())?;
        let text = std::str::from_utf8(bytes).map_err(|_| "invalid SCIP UTF-8")?;
        let mut result = String::new();
        result
            .try_reserve_exact(bytes.len())
            .map_err(|e| e.to_string())?;
        result.push_str(text);
        Ok(result)
    }
}

enum Field<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

impl<'a> Field<'a> {
    fn bytes(self) -> Result<&'a [u8], String> {
        match self {
            Self::Bytes(bytes) => Ok(bytes),
            _ => Err("expected length-delimited SCIP field".into()),
        }
    }

    fn number(self) -> Result<u64, String> {
        match self {
            Self::Varint(n) => Ok(n),
            _ => Err("expected SCIP varint".into()),
        }
    }

    fn uint(self) -> Result<u32, String> {
        u32::try_from(self.number()?).map_err(|_| "SCIP integer overflow".into())
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        if len > self.0.len() {
            return Err("truncated SCIP field".into());
        }
        let (value, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(value)
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.take(1)?[0];
            if shift == 63 && byte > 1 {
                break;
            }
            value |= u64::from(byte & 127) << shift;
            if byte < 128 {
                return Ok(value);
            }
        }
        Err("SCIP varint overflow".into())
    }

    fn next(&mut self) -> Result<Option<(u32, Field<'a>)>, String> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let tag = u32::try_from(self.varint()?).map_err(|_| "oversized SCIP tag")?;
        if tag >> 3 == 0 {
            return Err("invalid SCIP field zero".into());
        }
        let field = match tag & 7 {
            0 => Field::Varint(self.varint()?),
            1 | 5 => {
                self.take(if tag & 7 == 1 { 8 } else { 4 })?;
                Field::Fixed
            }
            2 => {
                let len = usize::try_from(self.varint()?).map_err(|_| "oversized SCIP length")?;
                Field::Bytes(self.take(len)?)
            }
            _ => return Err("unsupported SCIP wire type".into()),
        };
        Ok(Some((tag >> 3, field)))
    }
}

pub fn decode(bytes: &[u8]) -> Result<Vec<Document>, String> {
    let mut docs = Vec::new();
    append_index(bytes, &mut Budget(OUTPUT_LIMIT), &mut docs)?;
    Ok(docs)
}

/// Decode independent indexes in input order, leaving duplicates for the binder.
pub fn decode_many<'a>(
    inputs: impl IntoIterator<Item = &'a [u8]>,
) -> Result<Vec<Document>, String> {
    let mut budget = Budget(OUTPUT_LIMIT);
    let mut docs = Vec::new();
    for bytes in inputs {
        let before = docs.len();
        append_index(bytes, &mut budget, &mut docs)?;
        if docs.len() == before {
            return Err("SCIP artifact contains no documents".into());
        }
    }
    if docs.is_empty() {
        return Err("no SCIP artifacts supplied".into());
    }
    Ok(docs)
}

fn append_index(bytes: &[u8], budget: &mut Budget, docs: &mut Vec<Document>) -> Result<(), String> {
    let mut index = Reader(bytes);
    while let Some((id, field)) = index.next()? {
        if id == 2 {
            let doc = document(field.bytes()?, budget)?;
            budget.push(docs, doc)?;
        }
    }
    Ok(())
}

fn document(bytes: &[u8], budget: &mut Budget) -> Result<Document, String> {
    budget.charge(64)?;
    let mut doc = Document {
        path: String::new(),
        hash: format!("{:x}", Sha256::digest(bytes)),
        occurrences: Vec::new(),
        symbols: Vec::new(),
    };
    let mut reader = Reader(bytes);
    while let Some((id, field)) = reader.next()? {
        match id {
            1 => doc.path = budget.string(field)?,
            2 => {
                let item = occurrence(Reader(field.bytes()?), budget)?;
                budget.push(&mut doc.occurrences, item)?;
            }
            3 => {
                let item = symbol(Reader(field.bytes()?), budget)?;
                budget.push(&mut doc.symbols, item)?;
            }
            _ => {}
        }
    }
    Ok(doc)
}

fn occurrence(mut reader: Reader<'_>, budget: &mut Budget) -> Result<Occurrence, String> {
    let mut item = Occurrence::default();
    while let Some((id, field)) = reader.next()? {
        match id {
            // Legacy repeated coordinates may be packed or unpacked. Consume
            // every coordinate but only retain the first one.
            1 => match field {
                Field::Bytes(bytes) => {
                    let mut packed = Reader(bytes);
                    while !packed.0.is_empty() {
                        item.line
                            .get_or_insert(Field::Varint(packed.varint()?).uint()?);
                    }
                }
                _ => {
                    item.line.get_or_insert(field.uint()?);
                }
            },
            2 => item.symbol = budget.string(field)?,
            3 => item.roles = field.uint()?,
            8 | 9 => {
                let mut range = Reader(field.bytes()?);
                let mut line = 0;
                while let Some((key, value)) = range.next()? {
                    if key == 1 {
                        line = value.uint()?;
                    }
                }
                item.line = Some(line);
            }
            _ => {}
        }
    }
    Ok(item)
}

fn symbol(mut reader: Reader<'_>, budget: &mut Budget) -> Result<Symbol, String> {
    let mut item = Symbol::default();
    while let Some((id, field)) = reader.next()? {
        match id {
            1 => item.symbol = budget.string(field)?,
            4 => {
                let mut nested = Reader(field.bytes()?);
                let mut relation = Relationship::default();
                while let Some((key, value)) = nested.next()? {
                    match key {
                        1 => relation.symbol = budget.string(value)?,
                        3 => relation.implementation = value.number()? != 0,
                        _ => {}
                    }
                }
                budget.push(&mut item.relationships, relation)?;
            }
            _ => {}
        }
    }
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_split_wire_even_after_a_complete_document() {
        let bytes = &[18, 0, 18, 2, 18, 0];
        assert_eq!(decode(bytes).unwrap().len(), 2);
        assert!(decode_many([&bytes[..4], &bytes[4..]]).is_err());
    }

    #[test]
    fn rejects_empty_batches_and_documentless_artifacts() {
        let valid: &[u8] = &[18, 0];
        assert!(decode_many([]).is_err());
        assert!(decode_many([&[], valid]).is_err());
        assert!(decode_many([valid, &[10, 0]]).is_err());
    }

    #[test]
    fn preserves_document_order_and_duplicates_across_artifacts() {
        let first: &[u8] = b"\x12\x03\x0a\x01b\x12\x03\x0a\x01a";
        let second: &[u8] = b"\x12\x03\x0a\x01a\x12\x03\x0a\x01c";
        let docs = decode_many([first, second]).unwrap();
        let paths: Vec<_> = docs.iter().map(|doc| doc.path.as_str()).collect();
        assert_eq!(paths, ["b", "a", "a", "c"]);
        assert_eq!(docs[1], docs[2]);
    }

    #[test]
    fn successive_indexes_charge_the_same_budget() {
        let mut budget = Budget(64 + std::mem::size_of::<Document>());
        let mut docs = Vec::new();
        append_index(&[18, 0], &mut budget, &mut docs).unwrap();
        assert!(append_index(&[18, 0], &mut budget, &mut docs).is_err());
    }

    #[test]
    fn hashes_raw_documents_and_preserves_order() {
        let raw = b"\x22\x02xx\x0a\x01p\x12\x07\x42\x00\x12\x01s\x18\x03\x1a\x0a\x0a\x01s\x22\x05\x0a\x01t\x18\x02";
        let mut index = vec![10, 0, 18, raw.len() as u8];
        index.extend(raw);
        index.extend([18, 0]);
        let docs = decode(&index).unwrap();
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0].hash, format!("{:x}", Sha256::digest(raw)));
        assert_eq!(docs[0].path, "p");
        assert_eq!(docs[0].occurrences[0].line, Some(0));
        assert_eq!(docs[0].occurrences[0].symbol, "s");
        assert_eq!(docs[0].occurrences[0].roles, 3);
        assert_eq!(docs[0].symbols[0].symbol, "s");
        let relation = &docs[0].symbols[0].relationships[0];
        assert_eq!(relation.symbol, "t");
        assert!(relation.implementation);
        assert_eq!(docs[1].hash, format!("{:x}", Sha256::digest([])));
    }

    #[test]
    fn current_ranges_override_legacy_coordinates_in_either_order() {
        let line = |bytes: &[u8]| occurrence(Reader(bytes), &mut Budget(100)).unwrap().line;
        assert_eq!(line(&[10, 0]), None);
        assert_eq!(line(&[10, 4, 172, 2, 3, 5]), Some(300));
        assert_eq!(line(&[8, 4, 8, 9]), Some(4));
        assert_eq!(line(&[8, 4, 74, 2, 8, 7, 8, 9]), Some(7));
        assert_eq!(line(&[66, 0, 10, 1, 7]), Some(0));
    }

    #[test]
    fn rejects_bad_wire_and_truncation_inside_submessages() {
        for bytes in [
            &[0][..],
            &[11],
            &[13, 1],
            &[9, 1],
            &[16, 0],
            &[18, 128],
            &[18, 2, 10, 1, 18, 0],
            &[18, 3, 10, 1, 255],
            &[18, 6, 18, 4, 10, 2, 1, 128],
            &[255; 10],
        ] {
            assert!(decode(bytes).is_err(), "{bytes:?}");
        }
    }

    #[test]
    fn empty_records_and_strings_share_a_budget() {
        let raw = &[10, 1, b'p', 18, 0];
        let needed = 65 + std::mem::size_of::<Occurrence>();
        assert!(document(raw, &mut Budget(needed - 1)).is_err());
        assert!(document(raw, &mut Budget(needed)).is_ok());
    }
}
