//! Error correction: extra packets from which the client rebuilds lost ones.
//!
//! This is a Reed-Solomon erasure code over GF(256) with the polynomial 0x11D. What matters is
//! that both sides use the same matrix. The client decodes video with the Cauchy matrix of the
//! MIT library nanors, and sound with one fixed 4+2 matrix.

use anyhow::{Result, bail};

/// Data and parity packets of one block together.
pub const MAX_BLOCK: usize = 255;

const INVERSE: [u8; 256] = inverses();

const fn times(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = (a << 1) ^ if a & 0x80 != 0 { 0x1D } else { 0 };
        b >>= 1;
    }
    product
}

const fn inverses() -> [u8; 256] {
    let mut table = [0; 256];
    let mut a = 1;
    while a < 256 {
        // a^254 is the inverse, because a^255 = 1.
        let (mut power, mut n) = (1, 0);
        while n < 254 {
            power = times(power, a as u8);
            n += 1;
        }
        table[a] = power;
        a += 1;
    }
    table
}

/// `sum += factor * part`, byte by byte. The bits of `factor` are handled one at a time over
/// a whole chunk, which the compiler turns into vector instructions.
fn add_scaled(sum: &mut [u8], part: &[u8], factor: u8) {
    const CHUNK: usize = 64;
    let ((sums, sums_left), (parts, parts_left)) = (sum.as_chunks_mut::<CHUNK>(), part.as_chunks::<CHUNK>());
    for (sum, part) in sums.iter_mut().zip(parts) {
        let mut power = *part;
        for bit in 0..8 {
            let wanted = 0u8.wrapping_sub((factor >> bit) & 1);
            for (sum, power) in sum.iter_mut().zip(&mut power) {
                *sum ^= *power & wanted;
                *power = (*power << 1) ^ (0x1D & 0u8.wrapping_sub(*power >> 7));
            }
        }
    }
    for (sum, part) in sums_left.iter_mut().zip(parts_left) {
        *sum ^= times(*part, factor);
    }
}

/// A matrix with one row per parity packet and one column per data packet.
pub struct Matrix {
    data: usize,
    rows: Vec<Vec<u8>>,
}

impl Matrix {
    /// The matrix the client uses for video.
    pub fn video(data: usize, parity: usize) -> Result<Self> {
        if data == 0 || data + parity > MAX_BLOCK {
            bail!("no error correction for {data} data and {parity} parity packets");
        }
        #[cfg(feature = "lab")]
        if crate::lab::knob("old_matrix", 0) != 0 {
            return Self::other_libraries_matrix(data, parity);
        }
        let row = |j| (0..data).map(|i| INVERSE[(parity + i) ^ j]).collect();
        Ok(Self { data, rows: (0..parity).map(row).collect() })
    }

    /// The matrix the client uses for sound: four data packets, two parity packets.
    pub fn sound() -> Self {
        #[cfg(feature = "lab")]
        if crate::lab::knob("old_matrix", 0) != 0 {
            return Self::other_libraries_matrix(4, 2).expect("4+2 is valid");
        }
        Self { data: 4, rows: vec![vec![0x77, 0x40, 0x38, 0x0E], vec![0xC7, 0xA7, 0x0D, 0x6C]] }
    }

    /// The matrix of the crate `reed-solomon-erasure`, which this library's origin used. The
    /// client can't decode it: the end-to-end test uses it to show that the fault is detected.
    #[cfg(feature = "lab")]
    fn other_libraries_matrix(data: usize, parity: usize) -> Result<Self> {
        let coder = reed_solomon_erasure::galois_8::ReedSolomon::new(data, parity)?;
        let mut rows = vec![vec![0; data]; parity];
        for column in 0..data {
            let unit: Vec<[u8; 1]> = (0..data).map(|i| [u8::from(i == column)]).collect();
            let mut out = vec![[0u8; 1]; parity];
            coder.encode_sep(&unit, &mut out)?;
            for (row, value) in rows.iter_mut().zip(out) {
                row[column] = value[0];
            }
        }
        Ok(Self { data, rows })
    }

    /// Computes parity packet `row` of `data`. Shorter packets count as filled up with zeros.
    pub fn parity<'a>(&self, row: usize, data: impl IntoIterator<Item = &'a [u8]>, out: &mut [u8]) {
        out.fill(0);
        let mut used = 0;
        for (part, factor) in data.into_iter().zip(&self.rows[row]) {
            let length = part.len().min(out.len());
            add_scaled(&mut out[..length], &part[..length], *factor);
            used += 1;
        }
        debug_assert_eq!(used, self.data);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Rebuilds missing data packets by solving the linear equations, as a client would.
    pub fn rebuild(matrix: &Matrix, packets: &mut [Option<Vec<u8>>]) -> bool {
        let data = matrix.data;
        let missing: Vec<usize> = (0..data).filter(|i| packets[*i].is_none()).collect();
        let rows: Vec<usize> =
            (0..matrix.rows.len()).filter(|j| packets[data + j].is_some()).take(missing.len()).collect();
        if rows.len() < missing.len() {
            return false;
        }
        let mut left: Vec<Vec<u8>> =
            rows.iter().map(|j| missing.iter().map(|i| matrix.rows[*j][*i]).collect()).collect();
        let mut right: Vec<Vec<u8>> = rows.iter().map(|j| packets[data + j].clone().unwrap()).collect();
        for (right, j) in right.iter_mut().zip(&rows) {
            for (part, factor) in packets[..data].iter().zip(&matrix.rows[*j]) {
                if let Some(part) = part {
                    add_scaled(right, part, *factor);
                }
            }
        }
        for step in 0..missing.len() {
            let pivot = (step..missing.len()).find(|r| left[*r][step] != 0).unwrap();
            left.swap(step, pivot);
            right.swap(step, pivot);
            let factor = INVERSE[left[step][step] as usize];
            left[step].iter_mut().for_each(|v| *v = times(*v, factor));
            right[step].iter_mut().for_each(|v| *v = times(*v, factor));
            for other in 0..missing.len() {
                let factor = left[other][step];
                if other != step && factor != 0 {
                    let (l, r) = (left[step].clone(), right[step].clone());
                    add_scaled(&mut left[other], &l, factor);
                    add_scaled(&mut right[other], &r, factor);
                }
            }
        }
        for (i, value) in missing.into_iter().zip(right) {
            packets[i] = Some(value);
        }
        true
    }

    fn sample(count: usize, length: usize) -> Vec<Vec<u8>> {
        (0..count).map(|i| (0..length).map(|n| (i * 31 + n * 7 + n / 13) as u8).collect()).collect()
    }

    fn encode(matrix: &Matrix, data: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let length = data[0].len();
        (0..matrix.rows.len())
            .map(|row| {
                let mut out = vec![0; length];
                matrix.parity(row, data.iter().map(Vec::as_slice), &mut out);
                out
            })
            .collect()
    }

    #[test]
    fn field_rules_hold() {
        for a in 1..=255u8 {
            assert_eq!(times(a, INVERSE[a as usize]), 1);
        }
        assert_eq!(times(0x80, 2), 0x1D);
    }

    #[test]
    fn fast_and_plain_multiplication_agree() {
        let part: Vec<u8> = (0..200).map(|n| (n * 37) as u8).collect();
        for factor in 0..=255 {
            let mut sum = vec![0x5A; 200];
            add_scaled(&mut sum, &part, factor);
            assert!(sum.iter().zip(&part).all(|(s, p)| *s == 0x5A ^ times(*p, factor)));
        }
    }

    #[test]
    fn video_matrix_is_the_cauchy_matrix() {
        let matrix = Matrix::video(3, 2).unwrap();
        for (j, row) in matrix.rows.iter().enumerate() {
            for (i, value) in row.iter().enumerate() {
                assert_eq!(times(*value, ((2 + i) ^ j) as u8), 1);
            }
        }
    }

    #[test]
    fn lost_packets_come_back() {
        for (count, extra) in [(1, 1), (4, 2), (10, 2), (33, 7), (100, 20), (212, 43)] {
            let matrix = Matrix::video(count, extra).unwrap();
            let data = sample(count, 97);
            let mut packets: Vec<_> = data.iter().cloned().chain(encode(&matrix, &data)).map(Some).collect();
            for n in 0..extra {
                packets[(n * 5 + 1) % (count + extra)] = None;
            }
            assert!(rebuild(&matrix, &mut packets));
            assert!(packets.iter().zip(&data).all(|(p, d)| p.as_ref() == Some(d)));
        }
    }

    #[test]
    fn every_pair_of_lost_sound_packets_comes_back() {
        let matrix = Matrix::sound();
        let data = sample(4, 80);
        let all: Vec<_> = data.iter().cloned().chain(encode(&matrix, &data)).map(Some).collect();
        for a in 0..6 {
            for b in 0..a {
                let mut packets = all.clone();
                (packets[a], packets[b]) = (None, None);
                assert!(rebuild(&matrix, &mut packets));
                assert!(packets.iter().zip(&data).all(|(p, d)| p.as_ref() == Some(d)));
            }
        }
    }

    #[test]
    fn impossible_blocks_are_errors() {
        assert!(Matrix::video(0, 1).is_err());
        assert!(Matrix::video(250, 6).is_err());
        assert!(Matrix::video(usize::MAX - 5, 1).is_err());
    }
}
