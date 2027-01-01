// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A file like the one a ready-made network comes in.
#![allow(clippy::unwrap_used, clippy::cast_precision_loss)]

/// The weights of torchvision's ResNet-18, by its names and in its shapes,
/// as a safetensors file of waves.
pub fn resnet18() -> Vec<u8> {
    let mut all: Vec<(String, Vec<usize>)> = Vec::new();
    let norm = |all: &mut Vec<(String, Vec<usize>)>, name: &str, n: usize| {
        for what in ["weight", "bias", "running_mean", "running_var"] {
            all.push((format!("{name}.{what}"), vec![n]));
        }
        all.push((format!("{name}.num_batches_tracked"), vec![]));
    };
    all.push(("conv1.weight".into(), vec![64, 3, 7, 7]));
    norm(&mut all, "bn1", 64);
    let mut from = 64;
    for stage in 0..4 {
        let to = 64 << stage;
        for block in 0..2 {
            let of = format!("layer{}.{block}", stage + 1);
            all.push((format!("{of}.conv1.weight"), vec![to, from, 3, 3]));
            norm(&mut all, &format!("{of}.bn1"), to);
            all.push((format!("{of}.conv2.weight"), vec![to, to, 3, 3]));
            norm(&mut all, &format!("{of}.bn2"), to);
            if from != to {
                all.push((format!("{of}.downsample.0.weight"), vec![to, from, 1, 1]));
                norm(&mut all, &format!("{of}.downsample.1"), to);
            }
            from = to;
        }
    }
    all.push(("fc.weight".into(), vec![1000, 512]));
    all.push(("fc.bias".into(), vec![1000]));

    let (mut head, mut data) = (serde_json::Map::new(), Vec::new());
    for (k, (name, dims)) in all.iter().enumerate() {
        let from = data.len();
        let dtype = if dims.is_empty() {
            data.extend(7_i64.to_le_bytes());
            "I64"
        } else {
            let n: usize = dims.iter().product();
            let wave = |i| (0.7 * i as f32 + k as f32).sin() * 0.1 + 0.2;
            data.extend((0..n).flat_map(|i| f32::to_le_bytes(wave(i))));
            "F32"
        };
        let what =
            serde_json::json!({"dtype": dtype, "shape": dims, "data_offsets": [from, data.len()]});
        head.insert(name.clone(), what);
    }
    let head = serde_json::to_vec(&head).unwrap();
    let mut file = (head.len() as u64).to_le_bytes().to_vec();
    file.extend(head);
    file.extend(data);
    file
}
