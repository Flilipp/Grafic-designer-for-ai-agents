//! Wykrywanie sprzętu przy każdym starcie. NVML ładowany dynamicznie (nvml.dll ze sterownika), bez CUDA Toolkit.
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub enum Backend {
    Cuda,
    Cpu,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub enum Profile {
    LowVram,
    Balanced,
    MaxPerformance,
    CpuFallback,
}

#[derive(Serialize, Clone, Debug)]
pub struct Hw {
    pub gpu_name: Option<String>,
    pub vram_mb: u64,
    pub compute_capability: Option<String>,
    pub cpu_threads: usize,
    pub ram_mb: u64,
    pub backend: Backend,
    pub profile: Profile,
}

impl Hw {
    pub fn detect() -> Hw {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let ram_mb = sys.total_memory() / 1024 / 1024;
        let cpu_threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);

        // Przy kilku kartach NVIDIA bierzemy tę z największym VRAM.
        let nv = nvml_wrapper::Nvml::init().ok().and_then(|n| {
            (0..n.device_count().ok()?)
                .filter_map(|i| {
                    let d = n.device_by_index(i).ok()?;
                    let cc = d.cuda_compute_capability().ok().map(|c| format!("{}.{}", c.major, c.minor));
                    Some((d.name().ok()?, d.memory_info().ok()?.total / 1024 / 1024, cc))
                })
                .max_by_key(|g| g.1)
        });

        match nv {
            Some((name, vram_mb, cc)) => Hw {
                gpu_name: Some(name),
                vram_mb,
                compute_capability: cc,
                cpu_threads,
                ram_mb,
                backend: Backend::Cuda,
                profile: profile_for_vram(vram_mb),
            },
            // Bez NVIDII: sd_exe weźmie sd-cpu, a gdy go brak, sd-vulkan (AMD/Intel).
            None => Hw {
                gpu_name: None,
                vram_mb: 0,
                compute_capability: None,
                cpu_threads,
                ram_mb,
                backend: Backend::Cpu,
                profile: Profile::CpuFallback,
            },
        }
    }

    /// Flagi sd.cpp zależne od profilu.
    pub fn profile_args(&self) -> Vec<String> {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
        match self.profile {
            Profile::LowVram => v(&["--vae-tiling", "--offload-to-cpu"]),
            Profile::Balanced => v(&["--vae-tiling"]),
            Profile::MaxPerformance => v(&[]),
            Profile::CpuFallback => v(&["--vae-tiling", "-t", &self.cpu_threads.to_string()]),
        }
    }

    /// Szuka sd.exe/sd-cli.exe w `bin/sd-<backend>/`, potem w pozostałych wariantach.
    pub fn sd_exe(&self, bin_dir: &Path) -> Option<PathBuf> {
        let order: &[&str] = match self.backend {
            Backend::Cuda => &["sd-cuda", "sd-vulkan", "sd-cpu"],
            Backend::Cpu => &["sd-cpu", "sd-vulkan"],
        };
        order.iter().flat_map(|d| ["sd-cli.exe", "sd.exe"].map(|e| bin_dir.join(d).join(e))).find(|p| p.is_file())
    }
}

fn profile_for_vram(vram_mb: u64) -> Profile {
    match vram_mb {
        0..=7000 => Profile::LowVram,
        7001..=14000 => Profile::Balanced,
        _ => Profile::MaxPerformance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profiles() {
        assert_eq!(profile_for_vram(4096), Profile::LowVram);
        assert_eq!(profile_for_vram(8192), Profile::Balanced);
        assert_eq!(profile_for_vram(12288), Profile::Balanced);
        assert_eq!(profile_for_vram(16303), Profile::MaxPerformance);
    }
}
