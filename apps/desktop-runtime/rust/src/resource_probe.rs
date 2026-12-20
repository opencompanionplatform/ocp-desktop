//! Read-only resource sampling outside the Godot owner thread.
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use sysinfo::{ProcessesToUpdate, System};

const INTERVAL: Duration = Duration::from_secs(4);
const MAX_AGE: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub(crate) struct ResourceSample {
    pub system_cpu_percent: f64,
    pub system_memory_percent: f64,
    pub ocp_memory_bytes: u64,
    pub runtime_memory_bytes: u64,
    pub desktop_shell_memory_bytes: u64,
    pub kernel_memory_bytes: u64,
    pub native_host_memory_bytes: u64,
    pub ai_memory_bytes: u64,
    pub sampled_at_ms: i64,
    pub scan_ms: f64,
    completed: Instant,
}

#[derive(Default)]
pub(crate) struct ResourceProbe {
    system: Option<System>,
    in_flight: Option<JoinHandle<(System, ResourceSample)>>,
    latest: Option<ResourceSample>,
    last_started: Option<Instant>,
}

impl ResourceProbe {
    pub fn poll(&mut self) -> Option<ResourceSample> {
        // Never join an active worker on a frame or queue unbounded work.
        if self.in_flight.as_ref().is_some_and(|job| job.is_finished()) {
            if let Some(job) = self.in_flight.take() {
                if let Ok((system, sample)) = job.join() {
                    self.system = Some(system);
                    self.latest = Some(sample);
                } else {
                    self.latest = None;
                }
            }
        }
        if self.in_flight.is_none()
            && self
                .last_started
                .is_none_or(|last| last.elapsed() >= INTERVAL)
        {
            let system = self.system.take();
            self.last_started = Some(Instant::now());
            self.in_flight = thread::Builder::new()
                .name("ocp-resource-probe".into())
                .spawn(move || {
                    let mut system = system.unwrap_or_default();
                    let sample = collect(&mut system);
                    (system, sample)
                })
                .ok();
        }
        self.latest
            .as_ref()
            .filter(|s| s.completed.elapsed() <= MAX_AGE)
            .cloned()
    }

    pub fn stop(&mut self) {
        if let Some(job) = self.in_flight.take() {
            let _ = job.join();
        }
        self.latest = None;
        self.system = None;
        self.last_started = None;
    }
}

impl Drop for ResourceProbe {
    fn drop(&mut self) {
        self.stop();
    }
}

fn collect(system: &mut System) -> ResourceSample {
    let started = Instant::now();
    system.refresh_cpu_usage();
    system.refresh_memory();
    system.refresh_processes(ProcessesToUpdate::All, true);

    let total_memory = system.total_memory();
    let used_memory = system.used_memory();
    let system_memory_percent = if total_memory == 0 {
        0.0
    } else {
        (used_memory as f64 / total_memory as f64) * 100.0
    };

    let current_pid = std::process::id();
    let mut runtime_memory_bytes = 0_u64;
    let mut desktop_shell_memory_bytes = 0_u64;
    let mut kernel_memory_bytes = 0_u64;
    let mut native_host_memory_bytes = 0_u64;
    let mut ai_memory_bytes = 0_u64;

    for (pid, process) in system.processes() {
        let memory_bytes = process.memory();
        let name = process.name().to_string_lossy().to_ascii_lowercase();
        let command = process
            .cmd()
            .iter()
            .map(|part| part.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();

        if pid.as_u32() == current_pid {
            runtime_memory_bytes = runtime_memory_bytes.saturating_add(memory_bytes);
            continue;
        }
        if name == "ocp.exe"
            || name == "ocp-desktop-dev.exe"
            || (name == "electron.exe"
                && (command.contains("apps\\desktop-shell")
                    || command.contains("apps/desktop-shell")
                    || command.contains("dist-electron")))
        {
            desktop_shell_memory_bytes = desktop_shell_memory_bytes.saturating_add(memory_bytes);
            continue;
        }
        if name == "ocp-kernel.exe" {
            kernel_memory_bytes = kernel_memory_bytes.saturating_add(memory_bytes);
            continue;
        }
        if name == "ocp-native-companion-window.exe"
            || name == "ocp-native-companion-window-spike.exe"
        {
            native_host_memory_bytes = native_host_memory_bytes.saturating_add(memory_bytes);
            continue;
        }
        if name.starts_with("ollama") {
            ai_memory_bytes = ai_memory_bytes.saturating_add(memory_bytes);
        }
    }

    let ocp_memory_bytes = runtime_memory_bytes
        .saturating_add(desktop_shell_memory_bytes)
        .saturating_add(kernel_memory_bytes)
        .saturating_add(native_host_memory_bytes);

    ResourceSample {
        system_cpu_percent: f64::from(system.global_cpu_usage()),
        system_memory_percent,
        ocp_memory_bytes,
        runtime_memory_bytes,
        desktop_shell_memory_bytes,
        kernel_memory_bytes,
        native_host_memory_bytes,
        ai_memory_bytes,
        sampled_at_ms: chrono::Utc::now().timestamp_millis(),
        scan_ms: started.elapsed().as_secs_f64() * 1000.0,
        completed: Instant::now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_worker_and_stale_snapshot() {
        let mut probe = ResourceProbe::default();
        assert!(probe.poll().is_none());
        assert!(probe.in_flight.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        let sample = loop {
            if let Some(sample) = probe.poll() {
                break sample;
            }
            assert!(Instant::now() < deadline, "resource worker did not finish");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(sample.sampled_at_ms > 0);
        assert!(sample.scan_ms >= 0.0);
        assert!(sample.system_cpu_percent.is_finite());
        assert!(sample.system_memory_percent.is_finite());
        assert!(sample.ocp_memory_bytes >= sample.runtime_memory_bytes);
        probe.latest.as_mut().unwrap().completed =
            Instant::now() - MAX_AGE - Duration::from_secs(1);
        assert!(probe.poll().is_none());
        probe.stop();
        assert!(probe.in_flight.is_none());
        assert!(probe.latest.is_none());
    }
}
