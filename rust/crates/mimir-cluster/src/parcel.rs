// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is sent to a worker.
//!
//! Most of it is small, and is written out for the wire when it goes. A run
//! and a model bring files of up to a gigabyte, though, which would then be
//! in memory twice: once in the message, and once as what is written. Such a
//! message is written out when it is made, with its files straight from where
//! they lie (a model's is mapped, so it takes no memory there), and the
//! connection takes what was written as it is, once what it was given before
//! has left. So what is in memory for a worker is one copy, of
//! [`MAX_TASK_BYTES`](crate::MAX_TASK_BYTES) at most.

use std::cell::Cell;
use std::fmt;

use kinetio_http::protobuf::{json, put_key, put_varint, DecodeError, Message, Reader, WireType};
use mimir_api::mimir::v1 as pb;
use mimir_os::cpus;
use pb::link_response::Body as Order;

use crate::error::Error;

/// From this size on a file is counted against the server's memory before it
/// is written out, and a core has another thread write it.
pub(crate) const LARGE: usize = 1 << 20;

/// How much gRPC puts in front of a message.
const HEAD: usize = 5;

/// About how many bytes a task takes that says little.
const LITTLE: usize = 64;

/// A message to a worker. It is sent once.
#[derive(Default)]
pub struct Parcel {
    order: pb::LinkResponse,
    /// What takes the place of `order` when it was written out already.
    packed: Option<Packed>,
}

/// A message as it goes over the wire.
struct Packed {
    /// The task it is for.
    task_id: String,
    /// How many bytes it takes, whether they were taken away or not.
    size: usize,
    /// Room for what gRPC puts in front, and the message after it. Whoever
    /// sends it takes it away, so that nothing is copied.
    bytes: Cell<Vec<u8>>,
}

/// The kinds of message that bring files, by their field in a
/// `LinkResponse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Predict = 2,
    Train = 3,
    Load = 6,
    Mean = 7,
}

/// A field of a task that may be large, by its number there.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Field<'a> {
    Bytes(u32, &'a [u8]),
    Floats(u32, &'a [f32]),
}

impl Field<'_> {
    fn number(&self) -> u32 {
        match self {
            Field::Bytes(number, _) | Field::Floats(number, _) => *number,
        }
    }

    /// How many bytes it holds.
    pub fn len(&self) -> usize {
        match self {
            Field::Bytes(_, bytes) => bytes.len(),
            Field::Floats(_, values) => values.len().saturating_mul(size_of::<f32>()),
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Field::Bytes(_, bytes) => out.extend_from_slice(bytes),
            Field::Floats(_, values) => {
                for value in *values {
                    out.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
}

/// What goes in front of a field of `len` bytes.
fn front(number: u32, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    put_key(&mut out, number, WireType::Len);
    put_varint(&mut out, len as u64);
    out
}

impl Parcel {
    /// Writes out a task and its files, which `task` itself doesn't hold.
    /// It takes as long as copying them.
    pub(crate) fn pack(
        kind: Kind,
        task_id: &str,
        task: &impl Message,
        files: &[Field<'_>],
    ) -> Result<Parcel, Error> {
        let task = task.encode_to_vec();
        let files = files.iter().filter(|file| file.len() > 0);
        let files: Vec<(Vec<u8>, &Field<'_>)> = files
            .map(|file| (front(file.number(), file.len()), file))
            .collect();
        let len = files.iter().fold(task.len(), |n, (front, file)| {
            n.saturating_add(front.len()).saturating_add(file.len())
        });
        let front = front(kind as u32, len);
        let whole = len.saturating_add(front.len()).saturating_add(HEAD);
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(whole)
            .map_err(|_| Error::NoRoom(whole as u64))?;
        bytes.extend_from_slice(&[0; HEAD]);
        bytes.extend_from_slice(&front);
        bytes.extend_from_slice(&task);
        for (front, file) in files {
            bytes.extend_from_slice(&front);
            file.write(&mut bytes);
        }
        Ok(Parcel {
            order: pb::LinkResponse::default(),
            packed: Some(Packed {
                task_id: task_id.to_owned(),
                size: bytes.len(),
                bytes: Cell::new(bytes),
            }),
        })
    }

    /// Whether there is nothing in it.
    pub(crate) fn is_empty(&self) -> bool {
        self.packed.is_none() && self.order.body.is_none()
    }

    /// The task without which it is of no use to the worker, for one that
    /// starts it or that it waits for.
    pub(crate) fn task(&self) -> Option<&str> {
        if let Some(packed) = &self.packed {
            return Some(&packed.task_id);
        }
        match self.order.body.as_ref()? {
            Order::Predict(t) => Some(&t.task_id),
            Order::Train(t) => Some(&t.task_id),
            Order::Load(t) => Some(&t.task_id),
            Order::Read(t) => Some(&t.task_id),
            _ => None,
        }
    }

    /// About how many bytes it takes. Of what isn't packed, only the numbers
    /// a model is asked about may be many.
    pub(crate) fn size(&self) -> usize {
        if let Some(packed) = &self.packed {
            return packed.size;
        }
        let numbers = match &self.order.body {
            Some(Order::Predict(t)) => t.input.as_ref().map_or(0, |input| input.values.len()),
            _ => 0,
        };
        LITTLE.saturating_add(numbers.saturating_mul(size_of::<f32>()))
    }

    /// Frees one that isn't sent after all, on another thread: giving back a
    /// gigabyte takes a while.
    pub(crate) fn let_go(self) {
        if self.packed.is_some() {
            drop(cpus::aside(move || drop(self)));
        }
    }
}

impl From<Order> for Parcel {
    fn from(order: Order) -> Parcel {
        Parcel {
            order: pb::LinkResponse { body: Some(order) },
            packed: None,
        }
    }
}

impl fmt::Debug for Parcel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parcel")
            .field("task", &self.task())
            .field("packed", &self.packed.is_some())
            .finish_non_exhaustive()
    }
}

/// Written as a [`pb::LinkResponse`] is, and read as one.
impl Message for Parcel {
    fn encode(&self, out: &mut Vec<u8>) {
        let Some(packed) = &self.packed else {
            self.order.encode(out);
            return;
        };
        let mut bytes = packed.bytes.take();
        match bytes.get_mut(..HEAD) {
            // All there is so far is what gRPC put in front.
            Some(head) if out.len() == HEAD => {
                head.copy_from_slice(out);
                *out = bytes;
            }
            _ => {
                out.extend_from_slice(bytes.get(HEAD..).unwrap_or_default());
                packed.bytes.set(bytes);
            }
        }
    }

    fn merge_field(
        &mut self,
        tag: u32,
        wire: WireType,
        reader: &mut Reader<'_>,
    ) -> Result<(), DecodeError> {
        self.order.merge_field(tag, wire, reader)
    }

    const TYPE_NAME: &'static str = <pb::LinkResponse as Message>::TYPE_NAME;
    const HAS_JSON: bool = true;

    /// No worker asks for JSON. One that did would be sent the same, if at
    /// the price of a few more copies.
    fn encode_json(&self, out: &mut Vec<u8>) {
        if self.packed.is_none() {
            self.order.encode_json(out);
        } else if let Ok(order) = pb::LinkResponse::decode(&self.encode_to_vec()) {
            order.encode_json(out);
        }
    }

    fn merge_json(&mut self, parser: &mut json::Parser<'_>) -> Result<(), json::Error> {
        self.order.merge_json(parser)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A message as the generated code has it, and packed with its files.
    fn both() -> Vec<(Order, Parcel)> {
        let (csv, base, archive) = (vec![1; 300], vec![2; 200_000], vec![3; 7]);
        let (text, adapter) = (b"once upon a time".to_vec(), vec![5; 129]);
        let task = pb::TrainTask {
            task_id: "3-4".to_owned(),
            job_id: "j".to_owned(),
            architecture: "a".to_owned(),
            settings: Some(pb::TrainingSettings {
                epochs: 3,
                ..pb::TrainingSettings::default()
            }),
            history: vec![pb::EpochResult::default(), pb::EpochResult::default()],
            columns: vec![pb::Column::default()],
            group_rank: 1,
            group_size: 2,
            trace: [("t".to_owned(), "1".to_owned())].into(),
            confirms: true,
            ..pb::TrainTask::default()
        };
        let files = [
            Field::Bytes(6, &csv),
            Field::Bytes(9, &base),
            Field::Bytes(12, &archive),
            Field::Bytes(16, &text),
            Field::Bytes(17, &adapter),
        ];
        let train = Parcel::pack(Kind::Train, "3-4", &task, &files);
        let whole = pb::TrainTask {
            csv: csv.clone(),
            base_weights: base.clone(),
            archive: archive.clone(),
            text: text.clone(),
            base_adapter: adapter.clone(),
            ..task
        };

        let load = pb::LoadTask {
            task_id: "5-6".to_owned(),
            model_id: "m".to_owned(),
            version: "v".to_owned(),
            ..pb::LoadTask::default()
        };
        let loading = Parcel::pack(Kind::Load, "5-6", &load, &[Field::Bytes(5, &base)]);
        let load = pb::LoadTask {
            weights: base.clone(),
            ..load
        };

        let ask = pb::PredictTask {
            task_id: "7-8".to_owned(),
            input: Some(pb::Tensor {
                shape: vec![2],
                values: vec![1.0, 2.0],
            }),
            ..pb::PredictTask::default()
        };
        let asking = Parcel::pack(Kind::Predict, "7-8", &ask, &[Field::Bytes(5, &base)]);
        let ask = pb::PredictTask {
            weights: base.clone(),
            ..ask
        };

        let mean = pb::GroupMean {
            task_id: "9-10".to_owned(),
            round: 5,
            values: Vec::new(),
        };
        let values: Vec<f32> = (0..999u16).map(|n| f32::from(n) / 7.0 - 3.0).collect();
        let sharing = Parcel::pack(Kind::Mean, "9-10", &mean, &[Field::Floats(3, &values)]);
        let mean = pb::GroupMean { values, ..mean };

        let none = pb::TrainTask::default();
        let nothing = Parcel::pack(Kind::Train, "", &none, &[Field::Bytes(6, &[])]);
        vec![
            (Order::Train(whole), train.unwrap()),
            (Order::Load(load), loading.unwrap()),
            (Order::Predict(ask), asking.unwrap()),
            (Order::GroupMean(mean), sharing.unwrap()),
            (Order::Train(none), nothing.unwrap()),
        ]
    }

    #[test]
    fn what_is_packed_is_the_message() {
        for (order, packed) in both() {
            let message = pb::LinkResponse { body: Some(order) };
            let bytes = packed.encode_to_vec();
            assert_eq!(pb::LinkResponse::decode(&bytes).unwrap(), message);
            assert_eq!(bytes.len(), message.encode_to_vec().len());
            assert_eq!(packed.encode_json_to_vec(), message.encode_json_to_vec());
            // Sent the usual way, it is the same.
            let open = Parcel::from(message.body.clone().unwrap());
            assert_eq!(open.encode_to_vec(), message.encode_to_vec());
            assert_eq!(open.encode_json_to_vec(), message.encode_json_to_vec());
        }
    }

    #[test]
    fn what_is_packed_is_handed_over() {
        for (order, packed) in both() {
            let bytes = packed.packed.as_ref().map(|p| &p.bytes).unwrap();
            let whole = bytes.take();
            let (at, room, len) = (whole.as_ptr(), whole.capacity(), whole.len());
            assert_eq!(room, len, "it takes what it needs and no more");
            bytes.set(whole);

            let mut out = vec![9; HEAD];
            packed.encode(&mut out);
            assert_eq!((out.as_ptr(), out.len()), (at, len), "copied");
            let (head, message) = out.split_at(HEAD);
            assert_eq!(head, [9; HEAD]);
            let sent = pb::LinkResponse::decode(message).unwrap();
            assert_eq!(sent.body, Some(order));
            // Only the first to send it does.
            assert!(packed.encode_to_vec().is_empty());
        }
    }

    #[test]
    fn a_parcel_says_how_large_it_is() {
        for (order, packed) in both() {
            let whole = packed.packed.as_ref().map(|p| p.bytes.take().len());
            assert_eq!(Some(packed.size()), whole);
            let asks = matches!(order, Order::Predict(_));
            let numbers = if asks { 2 * 4 } else { 0 };
            assert_eq!(Parcel::from(order).size(), LITTLE + numbers);
        }
    }

    #[test]
    fn a_parcel_says_which_task_it_is_for() {
        let tasks: Vec<Option<String>> = both()
            .iter()
            .map(|(_, packed)| packed.task().map(str::to_owned))
            .collect();
        let expected = ["3-4", "5-6", "7-8", "9-10", ""].map(|id| Some(id.to_owned()));
        assert_eq!(tasks, expected);
        for (order, _) in both() {
            assert!(!Parcel::from(order).is_empty());
        }
        let cancel = Parcel::from(Order::Cancel(pb::CancelTask::default()));
        assert!(cancel.task().is_none() && !cancel.is_empty());
        assert!(Parcel::default().is_empty());
    }
}
