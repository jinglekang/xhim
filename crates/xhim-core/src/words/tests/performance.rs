use super::*;
use crate::{Candidate, frequency::Weight};
use std::{
    hint::black_box,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
    Threading::GetCurrentProcess,
};

fn private_bytes() -> usize {
    let mut info = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as _,
        ..Default::default()
    };
    unsafe {
        assert_ne!(
            GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut info).cast(), info.cb),
            0
        );
    }
    info.PrivateUsage
}

fn code(mut n: usize) -> String {
    (0..6)
        .map(|_| {
            let c = (b'a' + (n % 26) as u8) as char;
            n /= 26;
            c
        })
        .collect()
}

fn seed(root: &Path, size: usize) -> Result<Vec<Candidate>> {
    drop(Personal::open(root)?);
    let rows = (0..64)
        .map(|i| Candidate {
            text: format!("测试{}", char::from_u32(0x4e00 + i).unwrap()),
            parts: Vec::new(),
            syllables: Vec::new(),
            kind: "exact",
            cost: i as f64 * 0.01,
        })
        .collect::<Vec<_>>();
    let mut db = Connection::open(root.join("user.db"))?;
    let tx = db.transaction()?;
    let time = now();
    {
        let mut insert = tx.prepare("INSERT INTO frequency VALUES(?,?,?,?,?,?)")?;
        for i in 0..size {
            // Include one repeatedly selected full match in each pool.
            let count = if i % rows.len() == 3 {
                10
            } else {
                (i % 4 + 1) as i64
            };
            insert.execute(rusqlite::params![
                code(i / 64),
                rows[i % 64].text,
                count,
                count,
                time,
                (i + 1) as i64
            ])?;
        }
    }
    tx.commit()?;
    Ok(rows)
}

fn p95(mut times: Vec<Duration>) -> Duration {
    times.sort_unstable();
    times[(times.len() * 95).div_ceil(100) - 1]
}

// A small smoke test runs in CI. The full sweep runs alone in an optimized
// process so that memory and timings aren't polluted by other model tests.
#[test]
fn frequency_budget() -> Result<()> {
    // The inline layout is stable enough to check in CI. Process memory also
    // includes spare hash buckets, SQLite and the allocator, so measure it separately.
    let key_bytes = size_of::<Pair>();
    let entry_bytes = size_of::<(Pair, Weight)>();
    println!("frequency index: key={key_bytes} B, entry={entry_bytes} B");
    assert!(key_bytes <= 16, "frequency key grew to {key_bytes} bytes");
    assert!(
        entry_bytes <= 32,
        "frequency entry grew to {entry_bytes} bytes"
    );
    let full = std::env::var_os("XHIM_FREQUENCY_BENCH").is_some();
    let engine = model();
    for size in [1_000, 10_000, 100_000, 1_000_000] {
        let dir = tempdir()?;
        let rows = seed(dir.path(), size)?;
        let bytes = fs::metadata(dir.path().join("user.db"))?.len();
        let initial = private_bytes();
        let t = Instant::now();
        let personal = Personal::open(dir.path())?;
        let load = t.elapsed();
        let memory = private_bytes().saturating_sub(initial);
        let capacity = {
            let counts = personal.index.scores.counts.read().unwrap();
            assert_eq!(counts.entries.len(), size);
            counts.entries.capacity()
        };
        assert_eq!(personal.index.scores.version(), 1);
        let mut samples = [Duration::ZERO; 2];
        for (slot, width) in samples.iter_mut().zip([20, 64]) {
            let mut times = Vec::new();
            for i in 0..if full { 20_000 } else { 100 } {
                let raw = code((i * 7919) % (size / 64));
                let mut candidates = rows[..width].to_owned();
                let t = Instant::now();
                personal
                    .index
                    .scores
                    .adjust(&engine, black_box(&raw), "", &mut candidates);
                candidates.sort_by(|a, b| a.cost.total_cmp(&b.cost));
                times.push(t.elapsed());
                assert_eq!(candidates[0].text, rows[3].text);
            }
            *slot = p95(times);
        }
        // Exercise the same hits in the middle of a sentence, with both
        // neighbours unchanged and no direct entry for the whole composition.
        let mut joined = Vec::new();
        for i in 0..if full { 20_000 } else { 100 } {
            let raw = format!("tajbtm{}lema", code((i * 7919) % (size / 64)));
            let mut candidates = rows[..20].to_owned();
            for row in &mut candidates {
                row.text = format!("他今天{}了吗", row.text);
            }
            let t = Instant::now();
            personal
                .index
                .scores
                .adjust(&engine, black_box(&raw), "", &mut candidates);
            candidates.sort_by(|a, b| a.cost.total_cmp(&b.cost));
            joined.push(t.elapsed());
            assert_eq!(candidates[0].text, format!("他今天{}了吗", rows[3].text));
        }
        let joined = p95(joined);
        let mut front = Vec::new();
        let mut disk = Vec::new();
        for i in 0..if full { 200 } else { 5 } {
            let raw = code((i * 7919) % (size / 64));
            let t = Instant::now();
            personal.record(&raw, "测试一");
            front.push(t.elapsed());
            personal.refresh()?;
            disk.push(t.elapsed());
            assert_eq!(
                personal.index.scores.counts.read().unwrap().pending_total,
                0
            );
        }
        println!(
            "{size}: db={:.2} MiB, private=+{:.2} MiB, open={load:?}, p95 20={:?} 64={:?} joined={joined:?} queue={:?} durable={:?} capacity={capacity}",
            bytes as f64 / 1048576.,
            memory as f64 / 1048576.,
            samples[0],
            samples[1],
            p95(front),
            p95(disk)
        );
        if !full {
            break;
        }
        assert!(joined < Duration::from_micros(100));
        assert!(samples.into_iter().all(|t| t < Duration::from_micros(100)));
    }
    Ok(())
}
