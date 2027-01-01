import { expect, test } from "bun:test";

import { create } from "@bufbuild/protobuf";

import { ArchitectureSchema } from "../api/gen/mimir/v1/model_pb";
import { DatasetKind } from "../api/gen/mimir/v1/training_pb";
import { usual } from "./algorithms";

const kinds = (...names: string[]) => names.map((name) => create(ArchitectureSchema, { name, startsFrom: name === "photo-pretrained" ? { name: "ResNet-18" } : undefined }));

test("few photos start from a ready-made network", () => {
  const photos = kinds("photo-cnn", "photo-pretrained", "photo-resnet");
  const of = (rows: number, kind = DatasetKind.PHOTOS) => usual({ kind, rows: BigInt(rows), labels: ["cat", "dog"] }, photos);
  expect(of(40)).toBe("photo-pretrained");
  expect(of(599)).toBe("photo-pretrained");
  expect(of(600)).toBe("photo-cnn");
  expect(of(40, DatasetKind.MNIST)).toBe("photo-cnn");
  expect(usual({ kind: DatasetKind.PHOTOS, rows: 40n, labels: ["cat", "dog"] }, kinds("photo-cnn"))).toBe("photo-cnn");
});

test("tables try several kinds first", () => {
  const table = { kind: DatasetKind.TABLE, rows: 40n, labels: ["no", "yes"] };
  expect(usual(table, kinds("table-boost", "table-auto"))).toBe("table-auto");
  expect(usual(table, kinds("table-boost"))).toBe("table-boost");
  expect(usual(undefined, [])).toBe("");
});
