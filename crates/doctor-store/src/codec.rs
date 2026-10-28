//! Compact, loss-bounded encoding for the two variable-length parts of a
//! sample: per-core CPU percentages and the disk array.
//!
//! The v1 schema stored the whole sample as JSON, which repeated the CPU brand
//! and every volume label on every row. The v2 schema keeps static volume facts
//! in `volume`, CPU brand in `setting`, and stores only the changing values here.
//! No diagnostic field is dropped:
//!
//! * per-core percentages are fixed-point hundredths of a percent (`u16`);
//! * disk capacity/free/used bytes are exact varints;
//! * volume identity, labels, filesystem and kind are joined from `volume`.
//!
//! The encoding is versioned so a future field can be added without guessing
//! whether an old blob is readable.

use std::collections::HashMap;
use std::fmt;

use doctor_core::DiskMetrics;

const DISK_BLOB_VERSION: u8 = 1;
/// A sample with more volumes than this cannot be encoded in one u16 count.
pub const MAX_DISKS_PER_SAMPLE: usize = u16::MAX as usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecError(pub String);

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for CodecError {}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VolumeMeta {
    pub label: String,
    pub mount_point: String,
    pub file_system: String,
    pub kind: String,
    pub removable: bool,
}

/// Fixed-point `0.01 %` values. `f32` CPU readings are already derived from OS
/// counters and do not carry meaning below this resolution; the original value
/// is rounded once, never repeatedly.
pub fn encode_per_core(values: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 2);
    for value in values {
        let pct = if value.is_finite() {
            value.clamp(0.0, 100.0)
        } else {
            0.0
        };
        out.extend_from_slice(&((pct * 100.0).round() as u16).to_le_bytes());
    }
    out
}

pub fn decode_per_core(blob: &[u8]) -> Result<Vec<f32>, CodecError> {
    if !blob.len().is_multiple_of(2) {
        return Err(CodecError(format!(
            "per-core blob has odd length: {}",
            blob.len()
        )));
    }
    Ok(blob
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| f32::from(u16::from_le_bytes(*chunk)) / 100.0)
        .collect())
}

/// Encode one disk array. `volume_ids` must be aligned with `disks`; the caller
/// resolves the static metadata in the `volume` table first.
pub fn encode_disks(disks: &[DiskMetrics], volume_ids: &[i64]) -> Result<Vec<u8>, CodecError> {
    if disks.len() != volume_ids.len() {
        return Err(CodecError(format!(
            "disk/volume id mismatch: {} disks, {} ids",
            disks.len(),
            volume_ids.len()
        )));
    }
    if disks.len() > MAX_DISKS_PER_SAMPLE {
        return Err(CodecError(format!(
            "too many volumes in one sample: {}",
            disks.len()
        )));
    }
    let mut out = Vec::with_capacity(3 + disks.len() * 20);
    out.push(DISK_BLOB_VERSION);
    out.extend_from_slice(&(disks.len() as u16).to_le_bytes());
    for (disk, id) in disks.iter().zip(volume_ids) {
        if *id <= 0 {
            return Err(CodecError(format!("volume id must be positive, got {id}")));
        }
        write_varint(&mut out, *id as u64);
        write_varint(&mut out, disk.total_bytes);
        write_varint(&mut out, disk.free_bytes);
        write_varint(&mut out, disk.used_bytes);
    }
    Ok(out)
}

pub fn decode_disks(
    blob: &[u8],
    volumes: &HashMap<i64, VolumeMeta>,
) -> Result<Vec<DiskMetrics>, CodecError> {
    if blob.len() < 3 {
        return Err(CodecError("disk blob is truncated".into()));
    }
    if blob[0] != DISK_BLOB_VERSION {
        return Err(CodecError(format!(
            "unsupported disk blob version {}",
            blob[0]
        )));
    }
    let count = u16::from_le_bytes([blob[1], blob[2]]) as usize;
    let mut position = 3usize;
    let mut disks = Vec::with_capacity(count);
    for _ in 0..count {
        let id = read_varint(blob, &mut position)?;
        let total_bytes = read_varint(blob, &mut position)?;
        let free_bytes = read_varint(blob, &mut position)?;
        let used_bytes = read_varint(blob, &mut position)?;
        let id = i64::try_from(id)
            .map_err(|_| CodecError(format!("volume id {id} does not fit in i64")))?;
        let meta = volumes
            .get(&id)
            .ok_or_else(|| CodecError(format!("disk blob references missing volume {id}")))?;
        disks.push(DiskMetrics {
            label: meta.label.clone(),
            mount_point: meta.mount_point.clone(),
            file_system: meta.file_system.clone(),
            kind: meta.kind.clone(),
            removable: meta.removable,
            total_bytes,
            free_bytes,
            used_bytes,
        });
    }
    if position != blob.len() {
        return Err(CodecError(format!(
            "disk blob has {} trailing bytes",
            blob.len() - position
        )));
    }
    Ok(disks)
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn read_varint(input: &[u8], position: &mut usize) -> Result<u64, CodecError> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *input
            .get(*position)
            .ok_or_else(|| CodecError("truncated varint".into()))?;
        *position += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift >= 64 {
            return Err(CodecError("varint overflows u64".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(total: u64, free: u64) -> DiskMetrics {
        DiskMetrics {
            label: "System".into(),
            mount_point: "C:".into(),
            file_system: "NTFS".into(),
            kind: "SSD".into(),
            removable: false,
            total_bytes: total,
            free_bytes: free,
            used_bytes: total - free,
        }
    }

    #[test]
    fn per_core_round_trips_at_hundredth_percent() {
        let values = vec![0.0, 12.345, 99.999, 100.0, f32::NAN, -2.0];
        let decoded = decode_per_core(&encode_per_core(&values)).expect("decode");
        assert_eq!(decoded, vec![0.0, 12.35, 100.0, 100.0, 0.0, 0.0]);
    }

    #[test]
    fn odd_per_core_blob_is_rejected() {
        assert!(decode_per_core(&[1, 2, 3]).is_err());
    }

    #[test]
    fn disks_round_trip_with_static_metadata() {
        let disks = vec![disk(500_000_000_000, 123_456_789), disk(0, 0)];
        let blob = encode_disks(&disks, &[7, 9]).expect("encode");
        let mut volumes = HashMap::new();
        for (id, source) in [7i64, 9].into_iter().zip(&disks) {
            volumes.insert(
                id,
                VolumeMeta {
                    label: source.label.clone(),
                    mount_point: source.mount_point.clone(),
                    file_system: source.file_system.clone(),
                    kind: source.kind.clone(),
                    removable: source.removable,
                },
            );
        }
        assert_eq!(decode_disks(&blob, &volumes).expect("decode"), disks);
    }

    #[test]
    fn unknown_volume_and_trailing_bytes_are_errors() {
        let blob = encode_disks(&[disk(1, 0)], &[1]).expect("encode");
        assert!(decode_disks(&blob, &HashMap::new()).is_err());
        let mut trailing = blob.clone();
        trailing.push(0);
        assert!(decode_disks(&trailing, &HashMap::new()).is_err());
    }
}
