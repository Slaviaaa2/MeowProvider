//! Lightweight GPU telemetry via `nvidia-smi` (absent tool → no GPU cards shown).

use std::{process::Command, sync::Arc, time::Duration};

use crate::state::{GpuInfo, Shared};

pub fn parse(csv: &str) -> Vec<GpuInfo> {
    csv.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            if f.len() < 5 {
                return None;
            }
            Some(GpuInfo {
                name: f[0].to_string(),
                mem_used_mb: f[1].parse().ok()?,
                mem_total_mb: f[2].parse().ok()?,
                util_pct: f[3].parse::<f32>().map(|v| v.round() as u32).unwrap_or(0),
                temp_c: f[4].parse::<f32>().map(|v| v.round() as u32).unwrap_or(0),
            })
        })
        .collect()
}

fn query() -> Option<Vec<GpuInfo>> {
    let out = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.used,memory.total,utilization.gpu,temperature.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| parse(&String::from_utf8_lossy(&out.stdout)))
}

pub fn spawn_poller(shared: Arc<Shared>) {
    std::thread::Builder::new()
        .name("gpu-poll".into())
        .spawn(move || {
            loop {
                match query() {
                    Some(gpus) => {
                        *shared.gpus.lock() = gpus;
                        shared.bump();
                    }
                    // No NVIDIA tooling: stop polling.
                    None => return,
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_nvidia_smi_csv() {
        let g = super::parse("NVIDIA GeForce RTX 3060, 1234, 12288, 7, 46.75\n");
        assert_eq!(g[0].temp_c, 47);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].mem_total_mb, 12288);
        assert_eq!(g[0].util_pct, 7);
    }
}
