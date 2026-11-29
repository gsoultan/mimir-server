// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server, a server that trains, serves and manages mimir models,
// created and owned by Gembit Soultan Shirazi.
// It is free to use for personal and other noncommercial purposes, for
// nonprofits, and for companies with fewer than 100 people and under
// 1,000,000 USD in yearly revenue, under the PolyForm Noncommercial and
// PolyForm Small Business licenses. Any other use needs a commercial
// license from Gembit Soultan Shirazi. See the LICENSE and LICENSING.md files
// at the root of this repository.

package tables

import "github.com/gsoultan/storm/v2"

// ExampleFile is a newer version of the file a model learned from, which
// someone uploaded (or a system sent) so the same model keeps learning
// from it. The model's first file is its first run's dataset and has no
// row here.
type ExampleFile struct {
	Record
	Model Model
	// DatasetID is the dataset the file's rows went into: the model's own,
	// or a copy when another model or run shared it.
	DatasetID string
	// JobID is the pass that learns from it; "" until it is queued.
	JobID    string
	FileName string
	// SHA256 is the file's fingerprint, to spot the same file sent twice.
	SHA256 string
	Use    FileUse
	// Rows is how many rows the model learns from after this file;
	// AddedRows how many of them the file brought.
	Rows      int64
	AddedRows int64
	// Duplicates counts the file's rows already in the examples, left out
	// when adding.
	Duplicates int64
	CreatedBy  string
}

func (f *ExampleFile) Schema(t *storm.Table) {
	// A model's files, newest first; also the model key's index, for the
	// cascade.
	t.Col(&f.Model).OnDelete(storm.Cascade).NoIndex()
	t.Index(&f.Model, storm.Desc(&f.CreateTime), storm.Desc(&f.ID))
	t.Col(&f.DatasetID).NoIndex()
	t.Col(&f.JobID).Default("''")
	t.Col(&f.FileName).Default("''")
	t.Col(&f.CreatedBy).Default("''")
	t.Col(&f.Duplicates).Default("0")
	t.Check(storm.RawSQL(`length(file_name) <= 255`))
	t.Check(storm.RawSQL(`length(sha256) = 64`))
	t.Check(storm.RawSQL(between("use", FileReplace, FileAdd)))
	t.Check(storm.RawSQL(`rows >= 0 AND added_rows >= 0 AND duplicates >= 0`))
}
