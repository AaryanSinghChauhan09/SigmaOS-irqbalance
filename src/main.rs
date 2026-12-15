#![forbid(unsafe_code)]
//! SigmaOS-irqbalance — IRQ balancing CLI over real `/proc` data.
//!
//! Commands:
//!   list                     show IRQs, per-CPU counts, names, masks
//!   balance [--sample MS]    sample interrupts and print CPU assignments
//!   affinity <irq>           show current smp_affinity mask
//!   apply <irq> <mask|cpu>   write a new smp_affinity (needs root)

use std::process::ExitCode;
use std::time::{Duration, Instant};

use irqbalance::procfs::{self, IrqSample};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-irqbalance: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: sigmaos-irqbalance <command>\n\
         \n\
         commands:\n\
         \x20 list\n\
         \x20 balance [--sample MS]\n\
         \x20 affinity <irq>\n\
         \x20 apply <irq> <mask|cpu>";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

/// Print a line, ignoring broken-pipe errors (`| head` usage).
fn line(s: String) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{s}");
}

fn snapshot(samples: &[IrqSample]) -> Vec<(u32, Vec<u64>, String)> {
    samples
        .iter()
        .map(|s| (s.irq, s.counts.clone(), s.name.clone()))
        .collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        help();
    }
    let Some((cmd, rest)) = args.split_first() else {
        usage();
    };

    match cmd.as_str() {
        "list" => {
            let (cpus, samples) = match procfs::read_interrupts() {
                Ok(v) => v,
                Err(e) => return fail(format!("cannot read /proc/interrupts: {e}")),
            };
            line(format!("# {} CPUs, {} IRQs", cpus, samples.len()));
            for s in &samples {
                let counts: Vec<String> = s.counts.iter().map(u64::to_string).collect();
                line(format!(
                    "{:>4} {:>16} {:>40} {}",
                    s.irq,
                    s.total(),
                    s.name,
                    counts.join(" ")
                ));
            }
            ExitCode::SUCCESS
        }
        "balance" => {
            let mut sample_ms = 1000u64;
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                if a == "--sample" {
                    match it.next().and_then(|v| v.parse::<u64>().ok()) {
                        Some(v) if v > 0 => sample_ms = v,
                        _ => return fail("--sample requires a positive ms value"),
                    }
                }
            }
            let (cpus, before) = match procfs::read_interrupts() {
                Ok(v) => v,
                Err(e) => return fail(format!("cannot read /proc/interrupts: {e}")),
            };
            let t0 = Instant::now();
            std::thread::sleep(Duration::from_millis(sample_ms));
            let (_, after) = match procfs::read_interrupts() {
                Ok(v) => v,
                Err(e) => return fail(format!("cannot read /proc/interrupts: {e}")),
            };
            let dt = t0.elapsed().as_secs_f64();
            let state = procfs::state_from_samples(&snapshot(&before), &snapshot(&after), dt);
            line(format!(
                "# {} CPUs, {} IRQs sampled over {:.0} ms",
                cpus,
                state.interrupts.len(),
                sample_ms
            ));
            let assignments = state.balance();
            for (irq, cpu) in &assignments {
                let name = state
                    .interrupts
                    .iter()
                    .find(|i| i.irq == *irq)
                    .map(|i| i.device.as_str())
                    .unwrap_or("?");
                line(format!("irq {:>4} -> cpu {}  ({})", irq, cpu, name));
            }
            let loads = state.load_distribution(&assignments);
            line(format!("# load distribution: {:?}", loads));
            ExitCode::SUCCESS
        }
        "affinity" => {
            let Some(id) = rest.first() else { usage() };
            let irq: u32 = match id.parse() {
                Ok(v) => v,
                Err(_) => return fail(format!("invalid irq: {id}")),
            };
            let (cpus, _) = match procfs::read_interrupts() {
                Ok(v) => v,
                Err(e) => return fail(format!("cannot read /proc/interrupts: {e}")),
            };
            let mask = procfs::read_affinity(irq, cpus as u32);
            println!("irq {irq}: mask {mask:#x} ({mask:b})");
            ExitCode::SUCCESS
        }
        "apply" => {
            let (Some(id), Some(target)) = (rest.first(), rest.get(1)) else {
                usage()
            };
            let irq: u32 = match id.parse() {
                Ok(v) => v,
                Err(_) => return fail(format!("invalid irq: {id}")),
            };
            let mask = if let Ok(cpu) = target.parse::<u32>() {
                1u64 << cpu
            } else {
                match u64::from_str_radix(target.trim_start_matches("0x"), 16) {
                    Ok(v) => v,
                    Err(_) => return fail(format!("invalid mask/cpu: {target}")),
                }
            };
            match procfs::write_affinity(irq, mask) {
                Ok(()) => {
                    println!("irq {irq}: affinity set to {mask:#x}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("cannot set affinity for irq {irq}: {e}")),
            }
        }
        _ => usage(),
    }
}
