//! Anonymous fixed-width rows prevent identifiers or provider state crossing
//! the library boundary on every dashboard refresh.
use super::rank::Rank;

const ROW: usize = 32;

fn order(input: &[u8], output: &mut [u8]) -> Option<u32> {
    if !input.len().is_multiple_of(ROW) || input.len() / ROW * 4 != output.len() {
        return None;
    }
    let mut rows = Vec::with_capacity(input.len() / ROW);
    for (index, row) in input.as_chunks::<ROW>().0.iter().enumerate() {
        let number = |i: usize| {
            let value = f64::from_le_bytes(row[i..i + 8].try_into().ok()?);
            value
                .is_finite()
                .then_some(if value == 0.0 { 0.0 } else { value })
        };
        let cooling = match number(0)? {
            0.0 => false,
            1.0 => true,
            _ => return None,
        };
        rows.push((
            Rank(cooling, number(8)?, number(16)?, number(24)?),
            index as u32,
        ));
    }
    rows.sort_by(|a, b| a.0.compare(b.0));
    for ((_, index), chunk) in rows.iter().zip(output.as_chunks_mut::<4>().0.iter_mut()) {
        chunk.copy_from_slice(&index.to_le_bytes());
    }
    Some(rows.len() as u32)
}

/// # Safety
/// Caller keeps the readable input and disjoint writable output alive for
/// this call. No pointer is retained. The return value counts positions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_model_order_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> u32 {
    if input.is_null()
        || out.is_null()
        || len == 0
        || len > i32::MAX as u64
        || !len.is_multiple_of(32)
        || capacity != len / 8
    {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: checked lengths and non-overlapping caller-owned buffers.
        let (source, target) = unsafe {
            (
                std::slice::from_raw_parts(input, len as usize),
                std::slice::from_raw_parts_mut(out, capacity as usize),
            )
        };
        order(source, target).unwrap_or(0)
    })
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_with_priority_cooldown_score_and_latency() {
        let values: [[f64; 4]; 6] = [
            [1., 0., 99., 1.],
            [0., 2., 99., 1.],
            [0., 1., 60., 9.],
            [0., 1., 70., 3.],
            [0., 1., 70., 2.],
            [0., 1., 70., 2.],
        ];
        let mut bytes: Vec<u8> = values
            .into_iter()
            .flatten()
            .flat_map(f64::to_le_bytes)
            .collect();
        let mut out = [0; 24];
        assert_eq!(order(&bytes, &mut out), Some(6));
        let positions = out
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| u32::from_le_bytes(*p))
            .collect::<Vec<_>>();
        assert_eq!(positions, [4, 5, 3, 2, 1, 0]);
        assert_eq!(order(&bytes, &mut out[..8]), None);
        bytes[..8].copy_from_slice(&f64::NAN.to_le_bytes());
        assert_eq!(order(&bytes, &mut out), None);
    }
}
