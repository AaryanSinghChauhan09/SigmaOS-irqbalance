//! Real `/proc/interrupts` and `/proc/irq/*/smp_affinity` access.

use std::io;

use crate::{default_affinity, Interrupt, InterruptState, IrqType};

/// One IRQ line from `/proc/interrupts`.
#[derive(Debug, Clone)]
pub struct IrqSample {
    /// IRQ number.
    pub irq: u32,
    /// Per-CPU interrupt counts, index = CPU number.
    pub counts: Vec<u64>,
    /// Device/handler name (last name column).
    pub name: String,
}

impl IrqSample {
    /// Total count across all CPUs.
    pub fn total(&self) -> u64 {
        self.counts.iter().sum()
    }
}

/// Parse `/proc/interrupts` text. Returns `(num_cpus, samples)`.
pub fn parse_proc_interrupts(text: &str) -> (usize, Vec<IrqSample>) {
    let mut num_cpus = 0usize;
    let mut samples = Vec::new();
    for line in text.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.is_empty() {
            continue;
        }
        if !toks[0].ends_with(':') {
            // Header line: count CPU columns.
            num_cpus = toks.iter().filter(|t| t.starts_with("CPU")).count();
            continue;
        }
        let Ok(irq) = toks[0].trim_end_matches(':').parse::<u32>() else {
            continue;
        };
        let nums: Vec<u64> = toks[1..]
            .iter()
            .take_while(|t| t.parse::<u64>().is_ok())
            .filter_map(|t| t.parse().ok())
            .collect();
        if num_cpus == 0 {
            num_cpus = nums.len();
        }
        let name = toks[1 + nums.len()..]
            .last()
            .copied()
            .unwrap_or("")
            .to_string();
        samples.push(IrqSample {
            irq,
            counts: nums,
            name,
        });
    }
    (num_cpus, samples)
}

/// Read and parse `/proc/interrupts`.
pub fn read_interrupts() -> io::Result<(usize, Vec<IrqSample>)> {
    let text = std::fs::read_to_string("/proc/interrupts")?;
    Ok(parse_proc_interrupts(&text))
}

/// Read a CPU affinity mask from `/proc/irq/<irq>/smp_affinity`
/// (hexadecimal bitmask). Missing files yield the default all-CPUs mask.
pub fn read_affinity(irq: u32, num_cpus: u32) -> u64 {
    match std::fs::read_to_string(format!("/proc/irq/{irq}/smp_affinity")) {
        Ok(text) => {
            u64::from_str_radix(text.trim(), 16).unwrap_or_else(|_| default_affinity(num_cpus))
        }
        Err(_) => default_affinity(num_cpus),
    }
}

/// Write a CPU affinity mask to `/proc/irq/<irq>/smp_affinity`.
pub fn write_affinity(irq: u32, mask: u64) -> io::Result<()> {
    std::fs::write(
        format!("/proc/irq/{irq}/smp_affinity"),
        format!("{mask:x}\n"),
    )
}

/// Classify an IRQ sample into an [`IrqType`].
pub fn irq_type(sample: &IrqSample) -> IrqType {
    let n = sample.name.to_lowercase();
    if n.contains("msi-x") || n.contains("msix") {
        IrqType::MsiX
    } else if n.contains("msi") || n.contains("pci-msi") {
        IrqType::Msi
    } else if n.contains("pic") {
        IrqType::Pic
    } else {
        IrqType::Isa
    }
}

/// Convert two interrupt samples (taken `dt_secs` apart) into an
/// [`InterruptState`] with per-second rates and real affinity masks.
pub fn state_from_samples(
    before: &[(u32, Vec<u64>, String)],
    after: &[(u32, Vec<u64>, String)],
    dt_secs: f64,
) -> InterruptState {
    let num_cpus = before.first().map(|(_, c, _)| c.len()).unwrap_or(0) as u32;
    let mut interrupts = Vec::new();
    for (irq, counts, name) in after {
        let prev = before
            .iter()
            .find(|(i, _, _)| i == irq)
            .map(|(_, c, _)| c.clone())
            .unwrap_or_else(|| vec![0; counts.len()]);
        let delta: u64 = counts
            .iter()
            .zip(prev.iter())
            .map(|(a, b)| a.saturating_sub(*b))
            .sum();
        let rate = if dt_secs > 0.0 {
            (delta as f64 / dt_secs) as u64
        } else {
            0
        };
        let sample = IrqSample {
            irq: *irq,
            counts: counts.clone(),
            name: name.clone(),
        };
        interrupts.push(Interrupt {
            irq: *irq,
            device: name.clone(),
            irq_type: irq_type(&sample),
            rate_per_sec: rate,
            affinity_mask: read_affinity(*irq, num_cpus),
            current_cpu: counts
                .iter()
                .enumerate()
                .max_by_key(|(_, c)| *c)
                .map(|(i, _)| i as u32),
            balance: crate::should_balance(name),
        });
    }
    InterruptState {
        interrupts,
        num_cpus,
    }
}
