//! Local Argon2id timing measurement for MA-IMP-03B evidence.
//!
//! This is a measurement tool, not an acceptance test. It uses a synthetic
//! password, the approved production policy, and prints per-operation
//! durations. Results are specific to the machine that ran them and are not a
//! production performance guarantee.
//!
//! Run with:
//!
//! ```text
//! cargo run --release --locked -p ma-accounts --example password_timing
//! ```

use std::time::Instant;

use ma_accounts::PasswordPolicy;

fn main() {
    let policy = PasswordPolicy::approved();
    let password = "synthetic measurement passphrase";
    let samples = 5usize;

    let mut hash_micros = Vec::with_capacity(samples);
    let mut verify_micros = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        let phc = policy.hash(password).expect("hash synthetic password");
        hash_micros.push(start.elapsed().as_micros());
        let start = Instant::now();
        let verification = policy
            .verify(password, &phc)
            .expect("verify synthetic password");
        verify_micros.push(start.elapsed().as_micros());
        assert!(verification.verified());
    }

    println!("os: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    println!(
        "logical_cpus: {:?}",
        std::thread::available_parallelism().map(|value| value.get())
    );
    println!(
        "argon2id: m={} KiB t={} p={} salt=16 output=32 version=19",
        policy.memory_kib(),
        policy.iterations(),
        policy.parallelism()
    );
    println!("samples: {samples}");
    for (index, (hash, verify)) in hash_micros.iter().zip(&verify_micros).enumerate() {
        println!("sample {index}: hash={hash}us verify={verify}us");
    }
    println!(
        "mean: hash={}us verify={}us",
        hash_micros.iter().sum::<u128>() / samples as u128,
        verify_micros.iter().sum::<u128>() / samples as u128
    );
    println!(
        "range: hash={}..{}us verify={}..{}us",
        hash_micros.iter().min().unwrap_or(&0),
        hash_micros.iter().max().unwrap_or(&0),
        verify_micros.iter().min().unwrap_or(&0),
        verify_micros.iter().max().unwrap_or(&0),
    );
    println!("note: local measurement only; not a production performance guarantee");
}
