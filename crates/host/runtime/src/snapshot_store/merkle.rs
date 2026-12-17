//! Sparse-aware parallel 4 MiB Merkle SHA-256 measurement for multi-GiB artifacts.

use super::{FADVISE_DONTNEED_WINDOW_BYTES, FileStamp, fadvise_dontneed, invalid, os_error};
use crate::RuntimeError;
use rustix::{fs::SeekFrom, io::Errno};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io,
    os::unix::fs::FileExt,
    sync::{
        LazyLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
};

/// Fixed leaf chunk size for `Merkle4M` (`4 MiB`).
pub const CHUNK_BYTES: usize = 4 * 1024 * 1024;
const CHUNK_BYTES_U64: u64 = 4 * 1024 * 1024;
const MERKLE_DOMAIN_PREFIX: &[u8] = b"sandproof-merkle-4m-v1\0";
const MAX_MERKLE_THREADS: usize = 8;

/// Precomputed SHA-256 of an all-zero `4 MiB` chunk.
pub static ZERO_CHUNK_4MIB_SHA256: LazyLock<[u8; 32]> =
    LazyLock::new(|| zero_chunk_sha256(CHUNK_BYTES));

/// Content measurement scheme for snapshot artifacts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DigestScheme {
    /// Legacy sequential whole-file SHA-256 (`"sha256"`).
    #[default]
    LinearSha256,
    /// Sparse-aware parallel `4 MiB` Merkle SHA-256 (`"merkle-4m-v1"`).
    Merkle4M,
}

impl DigestScheme {
    /// Canonical identifier string for this digest scheme.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinearSha256 => "sha256",
            Self::Merkle4M => "merkle-4m-v1",
        }
    }
}

fn zero_chunk_sha256(mut remaining: usize) -> [u8; 32] {
    static ZEROS: [u8; 65_536] = [0_u8; 65_536];
    let mut digest = Sha256::new();
    while remaining > 0 {
        let count = remaining.min(ZEROS.len());
        digest.update(&ZEROS[..count]);
        remaining -= count;
    }
    digest.finalize().into()
}

/// Enumerate allocated `[start, end)` data extents via `SEEK_DATA`/`SEEK_HOLE`.
/// Falls back to a single `[(0, file_len)]` extent if the filesystem does not
/// support sparse seeking.
pub(crate) fn enumerate_data_extents(
    file: &File,
    file_len: u64,
) -> Result<Vec<(u64, u64)>, RuntimeError> {
    if file_len == 0 {
        return Ok(Vec::new());
    }
    let mut extents: Vec<(u64, u64)> = Vec::new();
    let mut pos = 0_u64;
    while pos < file_len {
        let data_start = match rustix::fs::seek(file, SeekFrom::Data(pos)) {
            Ok(offset) => offset,
            Err(Errno::NXIO) => break,
            Err(Errno::INVAL | Errno::OPNOTSUPP) => {
                return Ok(vec![(0, file_len)]);
            }
            Err(err) => return Err(os_error(err)),
        };
        if data_start >= file_len {
            break;
        }
        let data_end = match rustix::fs::seek(file, SeekFrom::Hole(data_start)) {
            Ok(hole_start) => hole_start.min(file_len),
            Err(Errno::NXIO) => file_len,
            Err(Errno::INVAL | Errno::OPNOTSUPP) => {
                return Ok(vec![(0, file_len)]);
            }
            Err(err) => return Err(os_error(err)),
        };
        if data_end > data_start {
            if let Some(last) = extents.last_mut()
                && last.1 >= data_start
            {
                last.1 = last.1.max(data_end);
            } else {
                extents.push((data_start, data_end));
            }
            pos = data_end;
        } else {
            pos = data_start.saturating_add(1);
        }
    }
    Ok(extents)
}

#[derive(Clone, Copy)]
struct ChunkWork {
    index: usize,
    offset: u64,
    len: usize,
}

/// Pure 4 MiB chunk span calculation: returns `Some((offset, len))` iff
/// `index * CHUNK_BYTES_U64 < file_len` without `u64` overflow, with `0 < len <= CHUNK_BYTES_U64`
/// and `offset + len <= file_len`.
#[allow(clippy::question_mark)]
pub(crate) fn merkle_chunk_span(file_len: u64, index: u64) -> Option<(u64, u64)> {
    let Some(offset) = index.checked_mul(CHUNK_BYTES_U64) else {
        return None;
    };
    if offset >= file_len {
        return None;
    }
    let remaining = file_len - offset;
    let len = if remaining < CHUNK_BYTES_U64 {
        remaining
    } else {
        CHUNK_BYTES_U64
    };
    Some((offset, len))
}

fn build_work_chunks(
    extents: &[(u64, u64)],
    file_len: u64,
) -> Result<(Vec<ChunkWork>, u64), RuntimeError> {
    let mut work = Vec::new();
    let mut work_bytes = 0_u64;
    let mut next_chunk = 0_usize;
    for &(start, end) in extents {
        if start >= end {
            continue;
        }
        let first = usize::try_from(start / CHUNK_BYTES_U64)
            .map_err(|_| invalid("merkle chunk index overflow"))?;
        let last = usize::try_from((end - 1) / CHUNK_BYTES_U64)
            .map_err(|_| invalid("merkle chunk index overflow"))?;
        let begin = first.max(next_chunk);
        for index in begin..=last {
            let idx_u64 =
                u64::try_from(index).map_err(|_| invalid("merkle chunk offset overflow"))?;
            let (offset, len_u64) = merkle_chunk_span(file_len, idx_u64)
                .ok_or_else(|| invalid("merkle chunk offset overflow"))?;
            let len =
                usize::try_from(len_u64).map_err(|_| invalid("merkle chunk length overflow"))?;
            work.push(ChunkWork { index, offset, len });
            work_bytes +=
                u64::try_from(len).map_err(|_| invalid("merkle chunk byte count overflow"))?;
        }
        next_chunk = next_chunk.max(last + 1);
    }
    Ok((work, work_bytes))
}

fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !buf.is_empty() {
        match file.read_at(buf, offset) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF during merkle read",
                ));
            }
            Ok(read) => {
                buf = &mut buf[read..];
                offset += u64::try_from(read).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "merkle offset overflow")
                })?;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn allocate_chunk_buffer(max_len: usize) -> Result<Vec<u8>, RuntimeError> {
    let mut buffer = Vec::new();
    if max_len > 0 {
        buffer.try_reserve_exact(max_len).map_err(|_| {
            RuntimeError::Io(io::Error::other("snapshot merkle buffer allocation failed"))
        })?;
        buffer.resize(max_len, 0_u8);
    }
    Ok(buffer)
}

#[allow(clippy::too_many_arguments)]
fn hash_worker_loop(
    file: &File,
    file_len: u64,
    work: &[ChunkWork],
    max_len: usize,
    next_idx: &AtomicUsize,
    abort_outer: Option<&AtomicBool>,
    abort_local: &AtomicBool,
    completed_bytes: &AtomicU64,
    progress_tx: Option<&mpsc::Sender<u64>>,
) -> Result<Vec<(usize, [u8; 32])>, RuntimeError> {
    let mut buffer = allocate_chunk_buffer(max_len)?;
    let mut results = Vec::new();
    let drop_cache = file_len >= FADVISE_DONTNEED_WINDOW_BYTES;
    loop {
        if abort_outer.is_some_and(|flag| flag.load(Ordering::Relaxed))
            || abort_local.load(Ordering::Relaxed)
        {
            return Err(invalid("snapshot measurement aborted by sibling failure"));
        }
        let slot = next_idx.fetch_add(1, Ordering::Relaxed);
        let Some(&item) = work.get(slot) else {
            break;
        };
        read_exact_at(file, &mut buffer[..item.len], item.offset)?;
        let digest: [u8; 32] = Sha256::digest(&buffer[..item.len]).into();
        if drop_cache {
            let end = item.offset.saturating_add(
                u64::try_from(item.len).map_err(|_| invalid("merkle chunk length overflow"))?,
            );
            fadvise_dontneed(file, item.offset, end);
        }
        results.push((item.index, digest));
        if let Some(tx) = progress_tx {
            let item_bytes =
                u64::try_from(item.len).map_err(|_| invalid("merkle chunk byte count overflow"))?;
            let total = completed_bytes.fetch_add(item_bytes, Ordering::Relaxed) + item_bytes;
            let _ = tx.send(total);
        }
    }
    Ok(results)
}

type WorkerBatch = Result<Vec<(usize, [u8; 32])>, RuntimeError>;

#[allow(clippy::too_many_arguments)]
fn run_single_thread_chunks(
    file: &File,
    file_len: u64,
    work: &[ChunkWork],
    max_len: usize,
    hole_bytes: u64,
    chunk_digests: &mut [[u8; 32]],
    abort: Option<&AtomicBool>,
    mut on_progress: Option<&mut dyn FnMut(u64) -> Result<(), RuntimeError>>,
) -> Result<(), RuntimeError> {
    let mut buffer = allocate_chunk_buffer(max_len)?;
    let drop_cache = file_len >= FADVISE_DONTNEED_WINDOW_BYTES;
    let mut reported = hole_bytes;
    for &item in work {
        if abort.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(invalid("snapshot measurement aborted by sibling failure"));
        }
        read_exact_at(file, &mut buffer[..item.len], item.offset)?;
        chunk_digests[item.index] = Sha256::digest(&buffer[..item.len]).into();
        let item_bytes =
            u64::try_from(item.len).map_err(|_| invalid("merkle chunk byte count overflow"))?;
        if drop_cache {
            fadvise_dontneed(file, item.offset, item.offset.saturating_add(item_bytes));
        }
        reported = reported.saturating_add(item_bytes);
        if let Some(cb) = on_progress.as_deref_mut() {
            cb(reported)?;
        }
    }
    if file_len > 0
        && reported < file_len
        && let Some(cb) = on_progress
    {
        cb(file_len)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_parallel_with_progress(
    file: &File,
    file_len: u64,
    work: &[ChunkWork],
    max_len: usize,
    threads: usize,
    next_idx: &AtomicUsize,
    abort: Option<&AtomicBool>,
    abort_local: &AtomicBool,
    completed_bytes: &AtomicU64,
    chunk_digests: &mut [[u8; 32]],
    cb: &mut dyn FnMut(u64) -> Result<(), RuntimeError>,
) -> Result<(), RuntimeError> {
    let mut max_reported = 0_u64;
    let (tx, rx) = mpsc::channel::<u64>();
    let worker_results: Vec<WorkerBatch> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let tx = tx.clone();
                scope.spawn(move || {
                    let res = hash_worker_loop(
                        file,
                        file_len,
                        work,
                        max_len,
                        next_idx,
                        abort,
                        abort_local,
                        completed_bytes,
                        Some(&tx),
                    );
                    if res.is_err() {
                        abort_local.store(true, Ordering::Relaxed);
                    }
                    res
                })
            })
            .collect();
        drop(tx);
        for bytes in rx {
            max_reported = max_reported.max(bytes);
            if let Err(err) = cb(max_reported) {
                abort_local.store(true, Ordering::Relaxed);
                return vec![Err(err)];
            }
        }
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err(invalid("snapshot merkle worker panicked")))
            })
            .collect()
    });
    for worker in worker_results {
        for (index, digest) in worker? {
            chunk_digests[index] = digest;
        }
    }
    if file_len > 0 && max_reported < file_len {
        cb(file_len)?;
    }
    Ok(())
}

fn run_parallel_chunks(
    file: &File,
    file_len: u64,
    work: &[ChunkWork],
    work_bytes: u64,
    chunk_digests: &mut [[u8; 32]],
    abort: Option<&AtomicBool>,
    on_progress: Option<&mut dyn FnMut(u64) -> Result<(), RuntimeError>>,
) -> Result<(), RuntimeError> {
    if work.is_empty() {
        if file_len > 0
            && let Some(cb) = on_progress
        {
            cb(file_len)?;
        }
        return Ok(());
    }
    let max_len = work.iter().map(|item| item.len).max().unwrap_or(0);
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(MAX_MERKLE_THREADS)
        .min(work.len());
    let hole_bytes = file_len.saturating_sub(work_bytes);
    if threads <= 1 {
        return run_single_thread_chunks(
            file,
            file_len,
            work,
            max_len,
            hole_bytes,
            chunk_digests,
            abort,
            on_progress,
        );
    }

    let next_idx = AtomicUsize::new(0);
    let completed_bytes = AtomicU64::new(hole_bytes);
    let abort_local = AtomicBool::new(false);

    if let Some(cb) = on_progress {
        return run_parallel_with_progress(
            file,
            file_len,
            work,
            max_len,
            threads,
            &next_idx,
            abort,
            &abort_local,
            &completed_bytes,
            chunk_digests,
            cb,
        );
    }

    let worker_results: Vec<WorkerBatch> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let res = hash_worker_loop(
                        file,
                        file_len,
                        work,
                        max_len,
                        &next_idx,
                        abort,
                        &abort_local,
                        &completed_bytes,
                        None,
                    );
                    if res.is_err() {
                        abort_local.store(true, Ordering::Relaxed);
                    }
                    res
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err(invalid("snapshot merkle worker panicked")))
            })
            .collect()
    });
    for worker in worker_results {
        for (index, digest) in worker? {
            chunk_digests[index] = digest;
        }
    }
    Ok(())
}

/// Compute the sparse-aware parallel `4 MiB` Merkle SHA-256 root digest of `file`.
///
/// Root formula:
/// `SHA-256("sandproof-merkle-4m-v1\0" || file_len_le_u64 || chunk_0_sha256 || ... || chunk_n_sha256)`.
///
/// # Errors
/// Returns `RuntimeError` if seeking, reading, allocation, or sibling abort fails.
pub fn hash_file_merkle_4m(
    file: &File,
    file_len: u64,
    abort: Option<&AtomicBool>,
    on_progress: Option<&mut dyn FnMut(u64) -> Result<(), RuntimeError>>,
) -> Result<[u8; 32], RuntimeError> {
    if abort.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(invalid("snapshot measurement aborted by sibling failure"));
    }
    let num_chunks = usize::try_from(file_len.div_ceil(CHUNK_BYTES_U64))
        .map_err(|_| invalid("merkle chunk count overflow"))?;
    let mut chunk_digests = Vec::new();
    if num_chunks > 0 {
        chunk_digests.try_reserve_exact(num_chunks).map_err(|_| {
            RuntimeError::Io(io::Error::other(
                "snapshot merkle digest table allocation failed",
            ))
        })?;
        chunk_digests.resize(num_chunks, *ZERO_CHUNK_4MIB_SHA256);
        let tail_len = usize::try_from(file_len % CHUNK_BYTES_U64)
            .map_err(|_| invalid("merkle tail length overflow"))?;
        if tail_len != 0 {
            chunk_digests[num_chunks - 1] = zero_chunk_sha256(tail_len);
        }
    }

    let extents = enumerate_data_extents(file, file_len)?;
    let (work, work_bytes) = build_work_chunks(&extents, file_len)?;
    let _ = rustix::fs::fadvise(file, 0, None, rustix::fs::Advice::Sequential);
    run_parallel_chunks(
        file,
        file_len,
        &work,
        work_bytes,
        &mut chunk_digests,
        abort,
        on_progress,
    )?;

    let mut root = Sha256::new();
    root.update(MERKLE_DOMAIN_PREFIX);
    root.update(file_len.to_le_bytes());
    for digest in &chunk_digests {
        root.update(digest);
    }
    Ok(root.finalize().into())
}

pub(crate) fn hash_file_merkle_stamped(
    file: &File,
    expected_stamp: &FileStamp,
    before_message: &'static str,
    during_message: &'static str,
    abort: Option<&AtomicBool>,
    on_progress: Option<&mut dyn FnMut(u64) -> Result<(), RuntimeError>>,
) -> Result<[u8; 32], RuntimeError> {
    let mut extra = [0_u8; 1];
    let extra_before = file.read_at(&mut extra, expected_stamp.length)?;
    if !crate::snapshot_policy::accepts_stamped_measurement(
        *expected_stamp == FileStamp::from_metadata(&file.metadata()?),
        extra_before,
    ) {
        return Err(invalid(before_message));
    }
    let digest = hash_file_merkle_4m(file, expected_stamp.length, abort, on_progress)?;
    let extra_after = file.read_at(&mut extra, expected_stamp.length)?;
    if !crate::snapshot_policy::accepts_stamped_measurement(
        *expected_stamp == FileStamp::from_metadata(&file.metadata()?),
        extra_after,
    ) {
        return Err(invalid(during_message));
    }
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, Write};
    use std::os::unix::fs::MetadataExt;
    use std::time::Instant;

    fn reference_merkle_from_bytes(bytes: &[u8]) -> [u8; 32] {
        let mut root = Sha256::new();
        root.update(MERKLE_DOMAIN_PREFIX);
        root.update(
            u64::try_from(bytes.len())
                .expect("slice len fits u64")
                .to_le_bytes(),
        );
        for chunk in bytes.chunks(CHUNK_BYTES) {
            let chunk_digest: [u8; 32] = Sha256::digest(chunk).into();
            root.update(chunk_digest);
        }
        root.finalize().into()
    }

    #[test]
    fn merkle_matches_reference_across_empty_partial_hole_and_dense_files() {
        let dir = tempfile::tempdir().unwrap();

        let empty_path = dir.path().join("empty.bin");
        let empty = File::options()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&empty_path)
            .unwrap();
        assert_eq!(
            hash_file_merkle_4m(&empty, 0, None, None).unwrap(),
            reference_merkle_from_bytes(&[])
        );

        let one_path = dir.path().join("one.bin");
        std::fs::write(&one_path, [0xAB]).unwrap();
        let one = File::open(&one_path).unwrap();
        assert_eq!(
            hash_file_merkle_4m(&one, 1, None, None).unwrap(),
            reference_merkle_from_bytes(&[0xAB])
        );

        let all_zero_len = 16 * 1024 * 1024;
        let zero_path = dir.path().join("zero-16m.bin");
        let zero_file = File::options()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&zero_path)
            .unwrap();
        zero_file.set_len(all_zero_len).unwrap();
        let expected_zero =
            reference_merkle_from_bytes(&vec![0_u8; usize::try_from(all_zero_len).unwrap()]);
        assert_eq!(
            hash_file_merkle_4m(&zero_file, all_zero_len, None, None).unwrap(),
            expected_zero
        );

        let mut raw = vec![0_u8; 17 * 1024 * 1024 + 123];
        raw[0..4096].fill(0x11);
        raw[8 * 1024 * 1024 - 512..8 * 1024 * 1024 + 512].fill(0x22);
        let sparse_path = dir.path().join("sparse-17m.bin");
        let mut sparse = File::options()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&sparse_path)
            .unwrap();
        sparse.set_len(u64::try_from(raw.len()).unwrap()).unwrap();
        sparse.write_all(&raw[0..4096]).unwrap();
        sparse
            .seek(std::io::SeekFrom::Start(8 * 1024 * 1024 - 512))
            .unwrap();
        sparse
            .write_all(&raw[8 * 1024 * 1024 - 512..8 * 1024 * 1024 + 512])
            .unwrap();
        sparse.sync_all().unwrap();
        assert_eq!(
            hash_file_merkle_4m(&sparse, u64::try_from(raw.len()).unwrap(), None, None).unwrap(),
            reference_merkle_from_bytes(&raw)
        );
    }

    #[test]
    fn merkle_detects_single_byte_tampering_in_hole_and_in_data_extent() {
        let dir = tempfile::tempdir().unwrap();
        let len = 32_u64 * 1024 * 1024 + 777;
        let path = dir.path().join("tamper.bin");
        let mut file = File::options()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.set_len(len).unwrap();
        file.seek(std::io::SeekFrom::Start(4 * 1024 * 1024 + 100))
            .unwrap();
        file.write_all(&[0x5A; 8192]).unwrap();
        file.sync_all().unwrap();

        let baseline = hash_file_merkle_4m(&file, len, None, None).unwrap();

        file.seek(std::io::SeekFrom::Start(4 * 1024 * 1024 + 150))
            .unwrap();
        file.write_all(&[0x5B]).unwrap();
        let tampered_data = hash_file_merkle_4m(&file, len, None, None).unwrap();
        assert_ne!(tampered_data, baseline);

        file.seek(std::io::SeekFrom::Start(4 * 1024 * 1024 + 150))
            .unwrap();
        file.write_all(&[0x5A]).unwrap();
        assert_eq!(
            hash_file_merkle_4m(&file, len, None, None).unwrap(),
            baseline
        );

        file.seek(std::io::SeekFrom::Start(20 * 1024 * 1024 + 13))
            .unwrap();
        file.write_all(&[0x01]).unwrap();
        let tampered_hole = hash_file_merkle_4m(&file, len, None, None).unwrap();
        assert_ne!(tampered_hole, baseline);
    }

    #[test]
    fn benchmark_10gib_sparse_367mib_allocated_merkle_under_500ms_and_detects_tampering() {
        const TEN_GIB: u64 = 10 * 1024 * 1024 * 1024;
        const ALLOCATED_MIB: usize = 367;
        const EXTENTS: usize = 10;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("disk-10gib-sparse.img");
        let mut file = File::options()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.set_len(TEN_GIB).unwrap();

        let block = vec![0x3C_u8; 1024 * 1024];
        let mut remaining_mib = ALLOCATED_MIB;
        for extent_idx in 0..EXTENTS {
            let mib = if extent_idx + 1 == EXTENTS {
                remaining_mib
            } else {
                ALLOCATED_MIB / EXTENTS
            };
            remaining_mib -= mib;
            let offset = u64::try_from(extent_idx).unwrap() * 1024 * 1024 * 1024;
            file.seek(std::io::SeekFrom::Start(offset)).unwrap();
            for _ in 0..mib {
                file.write_all(&block).unwrap();
            }
        }
        file.sync_all().unwrap();

        let meta = file.metadata().unwrap();
        assert_eq!(meta.len(), TEN_GIB);
        let allocated_bytes = meta.blocks() * 512;
        assert!(
            (350 * 1024 * 1024..=420 * 1024 * 1024).contains(&allocated_bytes),
            "expected ~367 MiB allocated, got {allocated_bytes} bytes"
        );

        let start = Instant::now();
        let root = hash_file_merkle_4m(&file, TEN_GIB, None, None).unwrap();
        let elapsed = start.elapsed();
        let allocated_mib = allocated_bytes / (1024 * 1024);
        eprintln!(
            "merkle_4m_10gib_367mib_ms={:.2} allocated_mib={allocated_mib}",
            elapsed.as_secs_f64() * 1000.0,
        );
        let max_ms = if cfg!(debug_assertions) { 5000 } else { 500 };
        assert!(
            elapsed.as_millis() < max_ms,
            "expected 10 GiB sparse (367 MiB allocated) Merkle hash < {max_ms}ms, got {elapsed:?}"
        );

        file.seek(std::io::SeekFrom::Start(
            5 * 1024 * 1024 * 1024 + 500 * 1024 * 1024,
        ))
        .unwrap();
        file.write_all(&[0x7F]).unwrap();
        assert_ne!(
            hash_file_merkle_4m(&file, TEN_GIB, None, None).unwrap(),
            root
        );

        file.seek(std::io::SeekFrom::Start(
            5 * 1024 * 1024 * 1024 + 500 * 1024 * 1024,
        ))
        .unwrap();
        file.write_all(&[0x00]).unwrap();
        assert_eq!(
            hash_file_merkle_4m(&file, TEN_GIB, None, None).unwrap(),
            root
        );

        file.seek(std::io::SeekFrom::Start(1234)).unwrap();
        file.write_all(&[0x3D]).unwrap();
        assert_ne!(
            hash_file_merkle_4m(&file, TEN_GIB, None, None).unwrap(),
            root
        );
    }

    #[test]
    fn hash_file_merkle_stamped_rejects_trailing_bytes_via_real_pread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stamped.bin");
        std::fs::write(&path, b"abcdef").unwrap();
        let mut file = File::options().read(true).write(true).open(&path).unwrap();
        let mut stamp = FileStamp::from_metadata(&file.metadata().unwrap());
        assert!(hash_file_merkle_stamped(&file, &stamp, "before", "during", None, None).is_ok());
        // If expected_stamp.length is shorter than actual readable bytes, 1-byte pread detects it.
        stamp.length = 5;
        assert!(hash_file_merkle_stamped(&file, &stamp, "before", "during", None, None).is_err());
        // Also when file grows past original stamp length.
        let exact_stamp = FileStamp::from_metadata(&file.metadata().unwrap());
        file.seek(std::io::SeekFrom::End(0)).unwrap();
        file.write_all(b"g").unwrap();
        assert!(
            hash_file_merkle_stamped(&file, &exact_stamp, "before", "during", None, None).is_err()
        );
    }
}
