// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The ready-made networks some kinds of model start from, fetched to the
//! data folder the first time a run wants one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mimir_arch::starting::Starting;
use mimir_cluster::Stop;

use super::fetch::{self, Wanted};

/// How long one file may take from one place: a slow line needs minutes for
/// 47 MB.
const TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// The folder of `data` they are kept in.
pub fn folder(data: &Path) -> PathBuf {
    data.join("starting")
}

/// The file of `known` if it is in `folder`, whole. Someone may have put it
/// there by hand.
pub fn file(folder: &Path, known: &Starting) -> Option<Vec<u8>> {
    let file = std::fs::read(folder.join(known.file)).ok()?;
    (fetch::sum(&file) == known.sum).then_some(file)
}

/// Fetches `known` into `folder` unless it is there, until `stop`, and says
/// where its file is. It waits on this thread, which must not be a core's.
pub fn fetch(folder: &Path, known: &Starting, stop: &Stop) -> Result<PathBuf, String> {
    let path = folder.join(known.file);
    if file(folder, known).is_some() {
        return Ok(path);
    }
    let from: Vec<String> = known.mirrors.iter().map(|&url| url.to_owned()).collect();
    let by_hand = from.first().cloned().unwrap_or_default();
    let file = Wanted {
        name: known.file,
        sum: known.sum,
        from,
        within: TIMEOUT,
    };
    fetch::fetch(&file, folder, stop).map_err(|e| {
        format!(
            "couldn't download {}, the ready-made network this needs. If this machine can't reach the internet, download {by_hand} elsewhere and save it here as {}. ({e})",
            known.name,
            std::path::absolute(&path).unwrap_or(path.clone()).display(),
        )
    })?;
    Ok(path)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn one_put_there_by_hand_is_taken_if_it_is_the_right_one() {
        let data = std::env::temp_dir().join(format!("mimir-start-{}", uuid::Uuid::now_v7()));
        let folder = folder(&data);
        let sum = fetch::sum(b"a network");
        let known = Starting {
            file: "net.safetensors",
            sum: Box::leak(sum.into_boxed_str()),
            // Nobody listens there.
            mirrors: &["http://127.0.0.1:9/net"],
            ..mimir_arch::starting::ALL[0]
        };
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("net.safetensors");
        let stop = Stop::new();
        for wrong in [None, Some(b"half a net")] {
            if let Some(file) = wrong {
                std::fs::write(&path, file).unwrap();
            }
            let why = fetch(&folder, &known, &stop).unwrap_err();
            let says = format!("save it here as {}", path.display());
            assert!(
                why.starts_with("couldn't download ResNet-18") && why.contains(&says),
                "{why}"
            );
        }
        std::fs::write(&path, b"a network").unwrap();
        assert_eq!(fetch(&folder, &known, &stop).unwrap(), path);
        std::fs::remove_dir_all(data).unwrap();
    }
}
