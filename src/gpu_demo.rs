//! Opt-in GPU telemetry for exercising layouts without GPU hardware.

use serde_json::{json, Value};

pub fn sample_gpus(count: usize, sample_time: f64) -> Vec<Value> {
    let totals_gib: [u64; 4] = [8, 16, 24, 32];
    let mut rows = Vec::with_capacity(count);
    for index in 0..count {
        let utilization = ((50.0 + 45.0 * (sample_time / 7.0 + index as f64 * 1.7).sin()) * 10.0)
            .round()
            / 10.0;
        let total = totals_gib[index % 4] * 1024_u64.pow(3);
        let fraction = 0.5 + 0.4 * (sample_time / 13.0 + index as f64 * 0.9).sin();
        let memory_used = (total as f64 * fraction) as u64;
        let frequency_mhz = (450.0 + 18.0 * utilization).round() as u64;
        let memory_frequency_mhz = (405.0 + 60.0 * utilization).round() as u64;
        let temperature = ((35.0 + utilization * 0.4) * 10.0).round() / 10.0;
        let power_watts = ((30.0 + utilization * 2.0) * 10.0).round() / 10.0;
        let fan_percent = ((15.0 + utilization * 0.6) * 10.0).round() / 10.0;
        rows.push(json!({
            "index": index,
            "name": format!("Simulated GPU {index}"),
            "uuid": format!("SIMULATED-GPU-{index}"),
            "simulated": true,
            "utilization": utilization,
            "memory_used": memory_used,
            "frequency_mhz": frequency_mhz,
            "memory_frequency_mhz": memory_frequency_mhz,
            "memory_total": total,
            "temperature": temperature,
            "power_watts": power_watts,
            "power_limit_watts": 250,
            "fan_percent": fan_percent,
            "processes": [],
            "processes_supported": false,
        }));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sample_gpus() {
        let gpus = sample_gpus(2, 10.0);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0]["name"], "Simulated GPU 0");
        assert_eq!(gpus[0]["simulated"], true);
        assert_eq!(gpus[1]["memory_total"], 16 * 1024_u64.pow(3));
    }
}
