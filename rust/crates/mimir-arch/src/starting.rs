// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Networks taught elsewhere on a great many examples, that a kind of model
//! starts from in place of from nothing: it then needs far fewer examples of
//! its own.
//!
//! They aren't part of mimir. Whoever teaches such a kind fetches the file
//! the first time, checks it by its SHA-256 and keeps it; its licence is its
//! makers' own, and the people who use it are shown that first. This crate
//! only reads the file.

use std::sync::Arc;

use mim::import::parse_safetensors;

use crate::error::{Error, Result};
use crate::module::{self, Module};
use crate::tensors::{Tensor, Tensors};
use crate::Spec;

/// The average and the spread of the red, green and blue of ImageNet's
/// photos, which its networks are given theirs by.
pub const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
pub const SPREAD: [f32; 3] = [0.229, 0.224, 0.225];

/// A network to start from, and where it comes from.
#[derive(Debug, PartialEq, Eq)]
pub struct Starting {
    /// The kinds of model that start from it.
    pub kinds: &'static [&'static str],
    /// Its file's name, where it is kept.
    pub file: &'static str,
    /// The SHA-256 of the file.
    pub sum: &'static str,
    /// How many bytes the file has.
    pub bytes: u64,
    /// Where it can be fetched from, in the order to try.
    pub mirrors: &'static [&'static str],
    /// What it is called, who made it, and its page.
    pub name: &'static str,
    pub made_by: &'static str,
    pub page: &'static str,
    /// The licence of the file, and where it can be read.
    pub license: &'static str,
    pub license_page: &'static str,
    /// What it learned from, and where the terms of that are.
    pub learned_from: &'static str,
    pub terms_page: &'static str,
}

/// The kind that tells photos apart with it, for which its weights were made.
pub const PHOTOS: &str = "photo-pretrained";

/// All of them.
pub const ALL: [Starting; 1] = [Starting {
    kinds: &[PHOTOS, "find-pretrained", "outline-pretrained"],
    file: "resnet18.tv_in1k.safetensors",
    sum: "694f673df6520a3158624e8a89af086f59923ee4cd7436fe5bc3bc71d295ad81",
    bytes: 46_807_446,
    // At one commit, so that the file stays the one the sum is of.
    mirrors: &["https://huggingface.co/timm/resnet18.tv_in1k/resolve/bbd144b3e5565108aad885f145491d11bc6ce807/model.safetensors"],
    name: "ResNet-18",
    made_by: "PyTorch (torchvision)",
    page: "https://huggingface.co/timm/resnet18.tv_in1k",
    license: "BSD 3-Clause",
    license_page: "https://github.com/pytorch/vision/blob/main/LICENSE",
    learned_from: "ImageNet",
    terms_page: "https://www.image-net.org/download",
}];

/// The network this kind starts from, if it starts from one.
pub fn of(kind: &str) -> Option<&'static Starting> {
    ALL.iter().find(|s| s.kinds.contains(&kind))
}

/// The weights in the file of a [`Starting`], under the names this crate's
/// networks keep them by. Those of its last layer, which answers what it was
/// taught and not what someone wants to know, are left out.
pub fn read(file: &[u8]) -> Result<Tensors> {
    let source = parse_safetensors(file).map_err(|e| Error::Weights(e.to_string()))?;
    let mut out = Tensors::new();
    for t in source.tensors {
        let Some(name) = ours(&t.name) else {
            continue;
        };
        let t = Tensor {
            dtype: t.dtype,
            dims: t.shape,
            data: t.data.into_owned(),
        };
        out.tensors.insert(name, t);
    }
    if out.tensors.is_empty() {
        return Err(Error::Weights("not the weights of a ResNet".into()));
    }
    Ok(out)
}

/// How many numbers [`eyes`] answers with.
pub const SEES: usize = 512;

/// The network in such a file as it came, answering with what it sees
/// in a question rather than with names: how much there is of each of the
/// [`SEES`] things it learned to look for. Two photos it sees about the same
/// in are of about the same.
pub fn eyes(file: &[u8]) -> Result<Arc<dyn Module>> {
    let arch = crate::lookup(PHOTOS)
        .ok_or_else(|| Error::Weights(format!("there is no kind called {PHOTOS}")))?;
    let mut weights = read(file)?;
    // A last layer that hands on what it is given.
    let same = (0..SEES * SEES).map(|i| if i % (SEES + 1) == 0 { 1.0 } else { 0.0 });
    weights.put_floats(
        "Net.Head.Linear.Weight",
        &[SEES, SEES],
        &same.collect::<Vec<f32>>(),
    );
    weights.put_floats("Net.Head.Linear.Bias", &[SEES], &[0.0; SEES]);
    let spec = Spec {
        labels: (0..SEES).map(|i| i.to_string()).collect(),
        ..Spec::default()
    };
    module::build(arch, &spec, &weights)
}

/// What torchvision calls a ResNet's weight, as [`Net`] calls it.
///
/// [`Net`]: crate::kinds::network::Net
fn ours(name: &str) -> Option<String> {
    let (layer, what) = name.rsplit_once('.')?;
    let norm = || {
        Some(match what {
            "weight" => "BN.Weight",
            "bias" => "BN.Bias",
            "running_mean" => "BN.RunningMean",
            "running_var" => "BN.RunningVar",
            _ => return None,
        })
    };
    let look = || (what == "weight").then_some("Conv.Weight");
    let stem = "Net.Stem.Layers.0";
    match layer {
        "conv1" => return Some(format!("{stem}.{}", look()?)),
        "bn1" => return Some(format!("{stem}.{}", norm()?)),
        _ => {}
    }
    let (stage, rest) = layer.strip_prefix("layer")?.split_once('.')?;
    let (block, part) = rest.split_once('.')?;
    let stage = stage.parse::<usize>().ok()?.checked_sub(1)?;
    let block: usize = block.parse().ok()?;
    let (part, kept) = match part {
        "conv1" => ("A", look()?),
        "bn1" => ("A", norm()?),
        "conv2" => ("B", look()?),
        "bn2" => ("B", norm()?),
        "downsample.0" => ("Down", look()?),
        "downsample.1" => ("Down", norm()?),
        _ => return None,
    };
    Some(format!("Net.Stages.{stage}.Layers.{block}.{part}.{kept}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn weights_go_by_our_names() {
        for (theirs, want) in [
            ("conv1.weight", "Net.Stem.Layers.0.Conv.Weight"),
            ("bn1.running_var", "Net.Stem.Layers.0.BN.RunningVar"),
            (
                "layer1.1.conv2.weight",
                "Net.Stages.0.Layers.1.B.Conv.Weight",
            ),
            ("layer4.0.bn1.bias", "Net.Stages.3.Layers.0.A.BN.Bias"),
            (
                "layer2.0.downsample.0.weight",
                "Net.Stages.1.Layers.0.Down.Conv.Weight",
            ),
            (
                "layer2.0.downsample.1.running_mean",
                "Net.Stages.1.Layers.0.Down.BN.RunningMean",
            ),
        ] {
            assert_eq!(ours(theirs).as_deref(), Some(want));
        }
        for none in [
            "fc.weight",
            "fc.bias",
            "bn1.num_batches_tracked",
            "layer0.0.conv1.weight",
            "layer1.0.conv3.weight",
            "weight",
        ] {
            assert_eq!(ours(none), None, "{none}");
        }
    }

    #[test]
    fn each_is_of_a_kind_and_told_apart() {
        for s in &ALL {
            for kind in s.kinds {
                assert!(crate::lookup(kind).is_some(), "{kind}");
                assert_eq!(of(kind), Some(s));
            }
            assert!(s.sum.len() == 64 && s.bytes > 0 && !s.mirrors.is_empty());
        }
        assert_eq!(of("photo-resnet"), None);
        assert!(read(b"nothing").is_err());
    }
}
