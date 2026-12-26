// SPDX-License-Identifier: MIT
//! Uses memory the way a demanding program does, and measures how long that
//! takes. Usage: memory.exe GB THREADS [HOLD_SECONDS [REPEAT]]
//!           or: memory.exe read FILE GB [REPEAT]   (makes the file if need be)
use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

const COMMIT_RESERVE: u32 = 0x3000;
const READ_WRITE: u32 = 4;
const RELEASE: u32 = 0x8000;
const PAGE: usize = 4096;
/// Threads touch this much, then take the next piece.
const PIECE: usize = 2 << 20;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protection: u32) -> *mut c_void;
    fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if let [mode, path, size, repeat @ ..] = &words[..]
        && mode == "read"
    {
        let size = size.parse::<usize>().unwrap_or(1) << 30;
        let repeat = repeat.first().and_then(|text| text.parse().ok()).unwrap_or(3);
        return match read_file(path, size, repeat) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                println!("FAIL {path}: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let numbers: Vec<f64> = std::env::args().skip(1).filter_map(|text| text.parse().ok()).collect();
    let [gigabytes, threads, ref rest @ ..] = numbers[..] else {
        println!("usage: memory.exe GB THREADS [HOLD_SECONDS [REPEAT]]");
        return ExitCode::FAILURE;
    };
    let hold = rest.first().copied().unwrap_or(0.0);
    let repeat = rest.get(1).copied().unwrap_or(1.0) as usize;
    for round in 1..=repeat {
        if let Err(message) = demand((gigabytes * f64::from(1 << 30)) as usize, threads as usize, hold) {
            println!("FAIL round {round}: {message}");
            return ExitCode::FAILURE;
        }
    }
    println!("PASS");
    ExitCode::SUCCESS
}

/// Read a file again and again, as a game does that loads the same level. What
/// Windows has kept in its cache comes much faster than from the disk.
fn read_file(path: &str, size: usize, repeat: u32) -> std::io::Result<()> {
    let mut piece = vec![0x5e; PIECE];
    if std::fs::metadata(path).map_or(0, |about| about.len()) < size as u64 {
        let mut file = File::create(path)?;
        for _ in 0..size / PIECE {
            file.write_all(&piece)?;
        }
        file.sync_all()?;
    }
    for round in 1..=repeat {
        let (begin, mut file, mut left) = (Instant::now(), File::open(path)?, size);
        while left > 0 {
            file.read_exact(&mut piece)?;
            left -= PIECE.min(left);
        }
        let seconds = begin.elapsed().as_secs_f64();
        println!("read {round}: {:.1} GB/s", size as f64 / seconds / 1e9);
    }
    Ok(())
}

/// Commit everything in one call, write to every page as fast as possible and
/// check it afterwards.
fn demand(size: usize, threads: usize, hold: f64) -> Result<(), String> {
    let begin = Instant::now();
    // SAFETY: a plain allocation.
    let memory = unsafe { VirtualAlloc(std::ptr::null_mut(), size, COMMIT_RESERVE, READ_WRITE) };
    if memory.is_null() {
        return Err(format!("commit: {}", std::io::Error::last_os_error()));
    }
    let committed = begin.elapsed();
    let start = memory as usize;
    let next = std::sync::atomic::AtomicUsize::new(0);
    // Each piece gets one thread. Returns the longest time that one piece took.
    let run = |check: bool| {
        next.store(0, std::sync::atomic::Ordering::Relaxed);
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(|| {
                        let (mut longest, mut wrong) = (Duration::ZERO, 0usize);
                        loop {
                            let at = next.fetch_add(PIECE, std::sync::atomic::Ordering::Relaxed);
                            if at >= size {
                                return (longest, wrong);
                            }
                            let begin = Instant::now();
                            for page in (at..size.min(at + PIECE)).step_by(PAGE) {
                                let word = (start + page) as *mut usize;
                                // SAFETY: inside the allocation, and no other thread has this piece.
                                unsafe {
                                    if check {
                                        wrong += usize::from(word.read_volatile() != page ^ start)
                                    } else {
                                        wrong += usize::from(word.add(1).read_volatile() != 0); // new memory is zero
                                        word.write_volatile(page ^ start);
                                        word.add(1).write_volatile(!page);
                                    }
                                }
                            }
                            longest = longest.max(begin.elapsed());
                        }
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("no panic"))
                .fold((Duration::ZERO, 0), |a, b| (a.0.max(b.0), a.1 + b.1))
        })
    };
    let begin = Instant::now();
    let (longest, dirty) = run(false);
    let touched = begin.elapsed();
    std::thread::sleep(Duration::from_secs_f64(hold));
    let (_, wrong) = run(true);
    let begin = Instant::now();
    // SAFETY: allocated above, and no thread uses it any more.
    unsafe { VirtualFree(memory, 0, RELEASE) };
    println!(
        "commit {:.1} ms, touch {:.0} ms ({:.1} GB/s), longest 2 MB {:.1} ms, free {:.0} ms, wrong pages {}",
        committed.as_secs_f64() * 1e3,
        touched.as_secs_f64() * 1e3,
        size as f64 / touched.as_secs_f64() / 1e9,
        longest.as_secs_f64() * 1e3,
        begin.elapsed().as_secs_f64() * 1e3,
        wrong + dirty
    );
    if wrong + dirty > 0 { Err("memory changed".into()) } else { Ok(()) }
}
