// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Where a GPU can be rented, and which: internal/gpucloud/providers.go.

/// One machine a provider rents, as offered in the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gpu {
    /// What the provider calls it: a GPU type, an instance type or a
    /// machine type. For Modal, RunPod, Vast.ai and Google Cloud the id of
    /// a machine with several GPUs ends in ":" and the count.
    pub id: &'static str,
    /// Its name with its memory and about what an hour costs.
    pub label: &'static str,
    /// How many GPUs it has; a run uses them all at once.
    pub count: u32,
}

/// A place that rents GPUs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    /// The machines offered, cheapest first.
    pub gpus: &'static [Gpu],
    /// The first that suits most training.
    pub default_gpu: &'static str,
    /// Suggested where the provider asks for a region; a person may name
    /// another. None means the provider places the machine.
    pub regions: &'static [&'static str],
    pub default_region: &'static str,
    /// Where to look when a machine doesn't join.
    pub logs: &'static str,
    /// The provider stops the machine at its time limit itself; for the
    /// rest the launcher does.
    pub own_timeout: bool,
}

const fn gpu(id: &'static str, label: &'static str, count: u32) -> Gpu {
    Gpu { id, label, count }
}

/// The providers offered, in the order shown.
pub static PROVIDERS: [Provider; 6] = [
    Provider {
        id: "modal",
        name: "Modal",
        gpus: &[
            gpu("T4", "T4, 16 GB · about $0.59/h", 1),
            gpu("L4", "L4, 24 GB · about $0.80/h", 1),
            gpu("A10", "A10, 24 GB · about $1.10/h", 1),
            gpu("L40S", "L40S, 48 GB · about $1.95/h", 1),
            gpu("A100-40GB", "A100, 40 GB · about $2.10/h", 1),
            gpu("A100-80GB", "A100, 80 GB · about $2.50/h", 1),
            gpu("H100", "H100, 80 GB · about $3.95/h", 1),
            gpu("H200", "H200, 141 GB · about $4.54/h", 1),
            gpu("B200", "B200, 180 GB · about $6.25/h", 1),
            gpu("L4:4", "4 × L4, 24 GB each · about $3.20/h", 4),
            gpu("A100-80GB:4", "4 × A100, 80 GB each · about $10.00/h", 4),
            gpu("H100:4", "4 × H100, 80 GB each · about $15.80/h", 4),
            gpu("H100:8", "8 × H100, 80 GB each · about $31.60/h", 8),
        ],
        default_gpu: "L4",
        regions: &[],
        default_region: "",
        logs: "see its logs under Apps on modal.com",
        own_timeout: true,
    },
    Provider {
        id: "aws",
        name: "AWS EC2",
        gpus: &[
            gpu("g4dn.xlarge", "T4, 16 GB (g4dn.xlarge) · about $0.53/h", 1),
            gpu("g6.xlarge", "L4, 24 GB (g6.xlarge) · about $0.81/h", 1),
            gpu("g5.xlarge", "A10G, 24 GB (g5.xlarge) · about $1.01/h", 1),
            gpu("g6e.xlarge", "L40S, 48 GB (g6e.xlarge) · about $1.86/h", 1),
            gpu("g6.12xlarge", "4 × L4, 24 GB each (g6.12xlarge) · about $4.60/h", 4),
            gpu("g5.12xlarge", "4 × A10G, 24 GB each (g5.12xlarge) · about $5.67/h", 4),
            gpu("g6e.12xlarge", "4 × L40S, 48 GB each (g6e.12xlarge) · about $10.49/h", 4),
            gpu("p4d.24xlarge", "8 × A100, 40 GB each (p4d.24xlarge) · about $21.96/h", 8),
        ],
        default_gpu: "g6.xlarge",
        regions: &["us-east-1", "us-east-2", "us-west-2", "eu-west-1", "eu-central-1", "ap-northeast-1", "ap-southeast-1"],
        default_region: "us-east-1",
        logs: "see its system log in the EC2 console (Actions → Monitor and troubleshoot → Get system log)",
        own_timeout: false,
    },
    Provider {
        id: "gcp",
        name: "Google Cloud",
        gpus: &[
            gpu("nvidia-tesla-t4", "T4, 16 GB (n1-standard-4) · about $0.54/h", 1),
            gpu("nvidia-l4", "L4, 24 GB (g2-standard-4) · about $0.71/h", 1),
            gpu("nvidia-tesla-a100", "A100, 40 GB (a2-highgpu-1g) · about $3.67/h", 1),
            gpu("nvidia-a100-80gb", "A100, 80 GB (a2-ultragpu-1g) · about $5.07/h", 1),
            gpu("nvidia-l4:4", "4 × L4, 24 GB each (g2-standard-48) · about $4.00/h", 4),
            gpu("nvidia-a100-80gb:4", "4 × A100, 80 GB each (a2-ultragpu-4g) · about $20.30/h", 4),
            gpu("nvidia-tesla-a100:8", "8 × A100, 40 GB each (a2-highgpu-8g) · about $29.40/h", 8),
        ],
        default_gpu: "nvidia-l4",
        regions: &["us-central1-a", "us-central1-b", "us-east1-c", "us-east4-c", "us-west1-b", "us-west4-a", "europe-west4-a", "europe-west1-b", "asia-southeast1-b"],
        default_region: "us-central1-a",
        logs: "see its serial port output on the VM's page in the Compute Engine console",
        own_timeout: false,
    },
    Provider {
        id: "runpod",
        name: "RunPod",
        gpus: &[
            gpu("NVIDIA RTX A5000", "RTX A5000, 24 GB · about $0.27/h", 1),
            gpu("NVIDIA L4", "L4, 24 GB · about $0.43/h", 1),
            gpu("NVIDIA RTX A6000", "RTX A6000, 48 GB · about $0.49/h", 1),
            gpu("NVIDIA GeForce RTX 4090", "RTX 4090, 24 GB · about $0.69/h", 1),
            gpu("NVIDIA L40S", "L40S, 48 GB · about $0.86/h", 1),
            gpu("NVIDIA A100 80GB PCIe", "A100, 80 GB · about $1.64/h", 1),
            gpu("NVIDIA H100 80GB HBM3", "H100, 80 GB · about $2.69/h", 1),
            gpu("NVIDIA GeForce RTX 4090:4", "4 × RTX 4090, 24 GB each · about $2.76/h", 4),
            gpu("NVIDIA A100 80GB PCIe:4", "4 × A100, 80 GB each · about $6.56/h", 4),
            gpu("NVIDIA H100 80GB HBM3:8", "8 × H100, 80 GB each · about $21.52/h", 8),
        ],
        default_gpu: "NVIDIA L4",
        regions: &[],
        default_region: "",
        logs: "see the pod's logs on runpod.io",
        own_timeout: false,
    },
    Provider {
        id: "lambda",
        name: "Lambda Cloud",
        gpus: &[
            gpu("gpu_1x_a10", "A10, 24 GB · about $0.75/h", 1),
            gpu("gpu_1x_a6000", "RTX A6000, 48 GB · about $0.80/h", 1),
            gpu("gpu_1x_a100_sxm4", "A100, 40 GB · about $1.29/h", 1),
            gpu("gpu_1x_h100_pcie", "H100, 80 GB · about $2.49/h", 1),
            gpu("gpu_4x_a6000", "4 × RTX A6000, 48 GB each · about $3.20/h", 4),
            gpu("gpu_8x_a100_80gb_sxm4", "8 × A100, 80 GB each · about $14.32/h", 8),
            gpu("gpu_8x_h100_sxm5", "8 × H100, 80 GB each · about $23.92/h", 8),
        ],
        default_gpu: "gpu_1x_a10",
        regions: &["us-east-1", "us-west-1", "us-west-2", "us-west-3", "us-south-1", "us-midwest-1", "europe-central-1", "asia-northeast-1", "asia-south-1"],
        default_region: "us-east-1",
        logs: "its output is in /var/log/mimir-worker.log on the instance",
        own_timeout: false,
    },
    Provider {
        id: "vast",
        name: "Vast.ai",
        gpus: &[
            gpu("RTX 3090", "RTX 3090, 24 GB · often about $0.20/h", 1),
            gpu("RTX 4090", "RTX 4090, 24 GB · often about $0.35/h", 1),
            gpu("RTX A6000", "RTX A6000, 48 GB · often about $0.45/h", 1),
            gpu("L40S", "L40S, 48 GB · often about $0.70/h", 1),
            gpu("A100 SXM4", "A100, 80 GB · often about $1.00/h", 1),
            gpu("H100 SXM", "H100, 80 GB · often about $1.90/h", 1),
            gpu("RTX 4090:4", "4 × RTX 4090, 24 GB each · often about $1.40/h", 4),
            gpu("A100 SXM4:8", "8 × A100, 80 GB each · often about $8.00/h", 8),
            gpu("H100 SXM:8", "8 × H100, 80 GB each · often about $15.20/h", 8),
        ],
        default_gpu: "RTX 4090",
        regions: &[],
        default_region: "",
        logs: "see the instance's logs on vast.ai",
        own_timeout: false,
    },
];

/// The provider called `id`.
pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

impl Provider {
    /// The machine called `id`.
    pub fn gpu(&self, id: &str) -> Option<&'static Gpu> {
        self.gpus.iter().find(|g| g.id == id)
    }

    /// Every machine's id, for a person to pick from.
    pub(super) fn gpu_ids(&self) -> String {
        let ids: Vec<&str> = self.gpus.iter().map(|g| g.id).collect();
        ids.join(", ")
    }

    /// Whether the GPU is one Modal has under some name.
    pub(super) fn takes_modal_gpu(&self, id: &str) -> bool {
        // Modal also takes other names for some.
        const OTHERS: [&str; 3] = ["A10G", "A100", "H100!"];
        let name = gpu_name(id);
        let offered = self.gpus.iter().map(|g| g.id);
        offered.chain(OTHERS).any(|g| g.eq_ignore_ascii_case(name))
    }
}

/// The GPU of a machine id that ends in ":" and a count, such as "H100"
/// for "H100:8".
pub(super) fn gpu_name(id: &str) -> &str {
    id.split_once(':').map_or(id, |(name, _)| name)
}
