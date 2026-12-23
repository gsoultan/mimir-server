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

package api

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/csv"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"mime"
	"net/http"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/cleanup"
	"github.com/gsoultan/mimir-server/internal/s3source"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/templates"
	"github.com/gsoultan/mimir-server/internal/training"
)

// RenewGrace is how long past due a newer file may come before the model
// says it's late: a file made on a Friday may come on Monday.
const RenewGrace = 2 * 24 * time.Hour

// MinRenewEvery is the shortest time between newer files a model can be
// set to expect.
const MinRenewEvery = 24 * time.Hour

// renewing holds one lock per model, so two files for the same model
// are taken one after the other and adding rows never loses any.
var renewing sync.Map // model id → *sync.Mutex

func renewLock(id string) *sync.Mutex {
	mu, _ := renewing.LoadOrStore(id, new(sync.Mutex))
	return mu.(*sync.Mutex)
}

// renewSource is what a model learned from, for giving it a newer file.
type renewSource struct {
	job  store.Job // the run that made the version answering now
	root store.Job // the first run of the model
	data store.Dataset
	arch arch.Architecture
}

// source names where a dataset's rows come from, for ListExampleFiles.
func source(d store.Dataset) string {
	switch {
	case d.Driver == s3source.Driver:
		return "storage"
	case d.FromQuery():
		return "database"
	}
	return "upload"
}

// renewable finds what model m learned from, or says in plain words why
// it can't be given a newer file.
func (s *Service) renewable(ctx context.Context, m store.Model) (renewSource, error) {
	no := func(format string, args ...any) (renewSource, error) {
		return renewSource{}, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf(format, args...))
	}
	a, ok := arch.Lookup(m.Architecture)
	switch {
	case m.JobID == "":
		return no("This model was uploaded as a file, not taught here, so it has no examples to renew. Teach a model from your file instead.")
	case !ok:
		return no("This model's type isn't available on this server.")
	case a.Answers() == arch.Written:
		return no("A language model keeps learning when you fine-tune it again. Use Fine-tune it on the model's page.")
	case m.Description == historyTaught:
		return no("This model was taught from a history. It learns again through its own page: teach it again there, or let it read its database every week.")
	case strings.HasPrefix(m.Description, forecastTaught), m.Description == fromOrdersTaught:
		return no("A sales forecast taught this model from its orders and visits. It learns again through the forecast: give the forecast newer orders, or let it read them from its database every week.")
	}
	j, err := s.store.GetJob(ctx, m.JobID)
	if errors.Is(err, store.ErrNotFound) {
		return no("The run that taught this model was deleted, so the examples it learned from are unknown. Teach a new model from the file instead.")
	}
	if err != nil {
		return renewSource{}, s.internal(ctx, err)
	}
	root := j
	if j.ParentID != "" {
		if p, err := s.store.GetJob(ctx, j.ParentID); err == nil {
			root = p
		}
	}
	// The examples are the newest file's, when the model has had one:
	// its pass may not have gone live, and the next file follows it.
	id := j.DatasetID
	if files, err := s.store.ExampleFiles(ctx, m.ID, 1); err == nil && len(files) > 0 {
		id = files[0].DatasetID
	}
	d, err := s.store.GetDataset(ctx, id)
	if errors.Is(err, store.ErrNotFound) && id != j.DatasetID {
		d, err = s.store.GetDataset(ctx, j.DatasetID)
	}
	// A model that reads a database or storage reads where its newest
	// pass did: the query or path may have changed since the version
	// answering now, and that pass may not have gone live.
	if err == nil && d.FromQuery() {
		if passes, perr := s.store.PassesOf(ctx, m.ID); perr == nil && len(passes) > 0 && passes[0].DatasetID != d.ID {
			if nd, nerr := s.store.GetDataset(ctx, passes[0].DatasetID); nerr == nil && nd.FromQuery() {
				d = nd
			}
		}
	}
	if errors.Is(err, store.ErrNotFound) {
		return no("The examples this model learned from were deleted. Teach a new model from the file instead.")
	}
	if err != nil {
		return renewSource{}, s.internal(ctx, err)
	}
	src := renewSource{job: j, root: root, data: d, arch: a}
	switch {
	case d.Driver == s3source.Driver:
		return src, connect.NewError(connect.CodeFailedPrecondition, errors.New("This model reads its examples from storage and fetches them again by itself. Change how often on its run page."))
	case d.FromQuery():
		return src, connect.NewError(connect.CodeFailedPrecondition, errors.New("This model reads its examples from a database and fetches new rows by itself. Change how often on its run page."))
	case d.Kind == store.DatasetMNIST:
		return no("This model learned from the built-in handwritten digits, which don't change.")
	case d.Kind == store.DatasetText:
		return no("A language model keeps learning when you fine-tune it again. Use Fine-tune it on the model's page.")
	}
	return src, nil
}

// kindWord names what a dataset kind's files hold, for messages.
func kindWord(k store.DatasetKind) string {
	switch k {
	case store.DatasetPhotos, store.DatasetPhotoTable, store.DatasetBoxes:
		return "photos"
	case store.DatasetSounds:
		return "sounds"
	}
	return "a table"
}

// fileLooks says what a file looks like from its first bytes: "zip",
// "pdf", "excel", "binary" or "text".
func fileLooks(b []byte) string {
	head := b[:min(len(b), 8192)]
	switch {
	case bytes.HasPrefix(b, []byte("PK\x03\x04")) || bytes.HasPrefix(b, []byte("PK\x05\x06")):
		return "zip"
	case bytes.HasPrefix(b, []byte("%PDF")):
		return "pdf"
	case bytes.HasPrefix(b, []byte{0xD0, 0xCF, 0x11, 0xE0}):
		return "excel"
	case bytes.IndexByte(head, 0) >= 0 || !utf8.Valid(head[:max(0, len(head)-4)]):
		return "binary"
	}
	return "text"
}

// checkFileKind refuses a file of the wrong kind for d, naming what it
// got.
func checkFileKind(d store.Dataset, b []byte) error {
	if len(b) == 0 {
		return invalid("The file is empty. Check that the export finished before you upload it.")
	}
	looks := fileLooks(b)
	if d.Kind.Archive() {
		if looks != "zip" {
			return invalid("This model learns from %s. Upload a ZIP of them, like the first time.", kindWord(d.Kind))
		}
		return nil
	}
	switch looks {
	case "zip":
		return invalid("This model learns from a table. Upload a .csv file. This one is a ZIP; an Excel .xlsx file is one too, so save it as CSV first.")
	case "excel":
		return invalid("This model learns from a table. Upload a .csv file. This one is an old Excel file; save it as CSV first.")
	case "pdf":
		return invalid("This model learns from a table. Upload a .csv file. This one is a PDF.")
	case "binary":
		return invalid("This model learns from a table. Upload a .csv file. This one isn't text.")
	}
	if len(b) > maxCSVBytes {
		return invalid("The file is bigger than 64 MB. Split it, or put it in storage and teach a model from there.")
	}
	return nil
}

// header reads a CSV's first row, trimmed as the table reader trims it.
func header(b []byte) ([]string, bool) {
	r := csv.NewReader(bytes.NewReader(b))
	r.TrimLeadingSpace = true
	r.FieldsPerRecord = -1
	h, err := r.Read()
	if err != nil {
		return nil, false
	}
	for i := range h {
		h[i] = strings.TrimSpace(strings.TrimPrefix(h[i], "\ufeff"))
	}
	if _, err := r.Read(); err != nil {
		return h, false // nothing after the header
	}
	return h, true
}

// renewed is a newer file checked against a model's examples.
type renewed struct {
	check *mimirv1.RenewCheck
	use   store.FileUse
	data  store.Dataset // the examples as they will be
	file  []byte        // what the examples' file will hold
	raw   []byte        // file before the examples' fixes; nil without any
	added int64
	sum   string
}

// checkRenewal checks file against what model m learned from and works
// out the examples after it, used as use asks; FileAsk picks for itself.
func (s *Service) checkRenewal(ctx context.Context, m store.Model, src renewSource, file []byte, use store.FileUse) (renewed, error) {
	d := src.data
	if err := checkFileKind(d, file); err != nil {
		return renewed{}, err
	}
	sum := sha256.Sum256(file)
	out := renewed{sum: hex.EncodeToString(sum[:])}
	// Compared and added to as they came, before any fixes.
	old, err := s.store.ReadRawDataset(d)
	if err != nil {
		s.log.WarnContext(ctx, "renew: the examples' file is missing", "dataset_id", d.ID, "error", err)
		old = nil
	}
	known := d.Columns
	if d.Kind == store.DatasetTable {
		file, known = training.Tidy(file, d)
	}
	if old != nil && bytes.Equal(old, file) {
		return renewed{}, sameFile()
	}
	c := &mimirv1.RenewCheck{PreviousRows: d.Rows, AnswerColumn: d.Target}
	if files, err := s.store.ExampleFiles(ctx, m.ID, 1); err == nil && len(files) > 0 {
		// After an Add the examples hold more than the file sent, so the
		// file itself is compared too.
		if files[0].SHA256 == out.sum {
			return renewed{}, sameFile()
		}
		c.PreviousFileName = files[0].FileName
	} else if src.root.DatasetID == d.ID {
		c.PreviousFileName = d.Name
	}
	out.check = c

	if d.Kind.Archive() {
		return s.checkArchive(d, file, use, out)
	}

	h, rows := header(file)
	if !slices.Contains(h, d.Target) {
		shown := h
		if len(shown) > 8 {
			shown = append(slices.Clone(shown[:8]), "…")
		}
		return renewed{}, invalid("The file has no %q column. That's the answer the model learns, so check the header row: it may have been renamed. Its columns are: %s.", d.Target, strings.Join(shown, ", "))
	}
	if !rows {
		return renewed{}, invalid("The file has no rows. Check that the export finished before you upload it.")
	}
	hints := training.Source{Columns: d.Columns}.Hints()
	t, err := training.ParseTable(bytes.NewReader(file), d.Target, hints, known...)
	if err != nil {
		return renewed{}, badTable(err)
	}
	change, err := training.CompareTables(old, file, d.Target)
	if err != nil {
		return renewed{}, badTable(err)
	}
	if change.Identical {
		return renewed{}, sameFile()
	}
	c.Rows, c.OverlapRows = int64(t.Rows), int64(change.Overlap)
	c.AddedColumns, c.RemovedColumns = change.Added, change.Removed
	c.Columns = int32(len(t.Columns))
	c.CanAdd = old != nil && change.SameColumns()
	c.Suggested = mimirv1.FileUse_FILE_USE_REPLACE
	if c.CanAdd && change.Overlap*2 < change.Rows {
		c.Suggested = mimirv1.FileUse_FILE_USE_ADD
	}
	if use == store.FileAsk {
		use = store.FileUse(c.Suggested)
	}
	out.use = use
	c.Use = mimirv1.FileUse(use)

	learn := file
	if use == store.FileAdd {
		if !c.CanAdd {
			return renewed{}, invalid("To add rows, the file needs the same columns as the examples. %s Choose Replace if the columns changed for good.", columnChange(change))
		}
		merged, added, dups, err := training.AddRows(old, file)
		if err != nil {
			return renewed{}, badTable(err)
		}
		if added == 0 {
			return renewed{}, connect.NewError(connect.CodeFailedPrecondition, errors.New("Every row in this file is already in the examples, so there's nothing new to learn."))
		}
		if len(merged) > maxCSVBytes {
			return renewed{}, invalid("Added together, the examples would be bigger than 64 MB. Choose Replace, with a file of the rows to keep.")
		}
		if t, err = training.ParseTable(bytes.NewReader(merged), d.Target, hints, known...); err != nil {
			if strings.Contains(err.Error(), "rows") {
				return renewed{}, invalid("Added together, the examples would have more than %d rows. Choose Replace, with a file of the rows to keep.", training.MaxRows)
			}
			return renewed{}, badTable(err)
		}
		learn, out.added, c.Duplicates = merged, int64(added), int64(dups)
	} else {
		out.added = int64(t.Rows) - int64(change.Overlap)
	}
	nd := d
	var raw []byte
	if len(d.Fixes) > 0 {
		// The newer rows are cleaned as the examples are.
		raw = learn
		learn, nd.Fixes = cleanup.Apply(raw, d.Fixes)
		if t, err = training.ParseTable(bytes.NewReader(learn), d.Target, hints, known...); err != nil {
			return renewed{}, badTable(err)
		}
	}
	t.Describe(&nd)
	c.LearnRows = nd.Rows
	c.FewerRows = use == store.FileReplace && nd.Rows*2 < d.Rows
	c.NewAnswers = newAnswers(d, nd)
	c.Relearns = !change.SameColumns() || len(c.NewAnswers) > 0
	c.DataCheck = templates.CheckTable(nil, t, nil, nil)
	out.data, out.file, out.raw = nd, learn, raw
	return out, nil
}

// checkArchive checks a newer ZIP of photos or sounds. Such a file has
// every example, so it always replaces them.
func (s *Service) checkArchive(d store.Dataset, file []byte, use store.FileUse, out renewed) (renewed, error) {
	if use == store.FileAdd {
		return renewed{}, invalid("Photos and sounds can only be replaced. Upload a ZIP with all of them, old and new.")
	}
	var nd store.Dataset
	var check *mimirv1.DataCheck
	var err error
	switch d.Kind {
	case store.DatasetPhotos:
		nd, check, err = describePhotos(file, nil)
	case store.DatasetPhotoTable:
		var known []schema.Column
		if slices.ContainsFunc(d.Columns, func(c schema.Column) bool { return c.Reads != "" }) {
			if file, known, err = tidyArchive(file, d.Columns); err != nil {
				return renewed{}, err
			}
		}
		nd, check, err = describePhotoTable(file, d.Target, nil, nil, known)
	case store.DatasetSounds:
		nd, check, err = describeSounds(file)
	case store.DatasetBoxes:
		nd, check, err = describeBoxes(file)
	default:
		return renewed{}, invalid("These examples can't be renewed.")
	}
	if err != nil {
		return renewed{}, err
	}
	keep := d
	keep.Rows, keep.Features, keep.Labels, keep.InputShape = nd.Rows, nd.Features, nd.Labels, nd.InputShape
	keep.Columns, keep.NumberTarget, keep.Skipped = nd.Columns, nd.NumberTarget, nd.Skipped
	c := out.check
	c.Rows, c.LearnRows = nd.Rows, nd.Rows
	c.Suggested, c.Use = mimirv1.FileUse_FILE_USE_REPLACE, mimirv1.FileUse_FILE_USE_REPLACE
	c.FewerRows = nd.Rows*2 < d.Rows
	c.NewAnswers = newAnswers(d, keep)
	c.Relearns = len(c.NewAnswers) > 0 || !slices.Equal(d.Features, nd.Features)
	c.DataCheck = check
	out.use, out.data, out.file, out.added = store.FileReplace, keep, file, nd.Rows
	return out, nil
}

func sameFile() error {
	return connect.NewError(connect.CodeFailedPrecondition, errors.New("This is the same file as last time, so there's nothing new to learn. Upload the newer file when it comes."))
}

// columnChange says in words which columns a file adds and lacks.
func columnChange(c training.TableChange) string {
	var parts []string
	if len(c.Added) > 0 {
		parts = append(parts, fmt.Sprintf("It has %s, which the examples don't.", strings.Join(c.Added, ", ")))
	}
	if len(c.Removed) > 0 {
		parts = append(parts, fmt.Sprintf("It lacks %s.", strings.Join(c.Removed, ", ")))
	}
	return strings.Join(parts, " ")
}

// newAnswers lists the answers nd has that d never had, for a model that
// picks one of a few answers.
func newAnswers(d, nd store.Dataset) []string {
	if d.NumberTarget || len(d.Labels) == 0 {
		return nil
	}
	var out []string
	for _, l := range nd.Labels {
		if !slices.Contains(d.Labels, l) {
			out = append(out, l)
		}
	}
	return out
}

// cleanFileName keeps a file's base name, at most 255 bytes, for the list
// of files.
func cleanFileName(name string, k store.DatasetKind) string {
	name = strings.TrimSpace(filepath.Base(strings.ReplaceAll(name, "\\", "/")))
	name = strings.Map(func(r rune) rune {
		if r < 0x20 || r == 0x7f {
			return -1
		}
		return r
	}, name)
	if name == "" || name == "." || name == "/" {
		name = "file.csv"
		if k.Archive() {
			name = "file.zip"
		}
	}
	for len(name) > 255 {
		_, size := utf8.DecodeLastRuneInString(name)
		name = name[:len(name)-size]
	}
	return name
}

func (s *Service) RenewExamples(ctx context.Context, req *connect.Request[mimirv1.RenewExamplesRequest]) (*connect.Response[mimirv1.RenewExamplesResponse], error) {
	res, err := s.renew(ctx, req.Msg)
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(res), nil
}

// renew is RenewExamples, for the RPC and for apps that send the file.
func (s *Service) renew(ctx context.Context, req *mimirv1.RenewExamplesRequest) (*mimirv1.RenewExamplesResponse, error) {
	p, _ := auth.From(ctx)
	m, err := s.get(ctx, req.GetModelId())
	if err != nil {
		return nil, err
	}
	use := store.FileUse(req.GetUse())
	if !use.Valid() {
		return nil, invalid("Choose to replace the examples or add to them.")
	}
	if use == store.FileAsk && !req.GetCheckOnly() {
		// Sent without saying: the model's setting, else replace, as a
		// file sent on a schedule usually has every row.
		use = m.Renew.Use
		if use == store.FileAsk {
			use = store.FileReplace
		}
	}
	if !req.GetCheckOnly() {
		mu := renewLock(m.ID)
		mu.Lock()
		defer mu.Unlock()
	}
	src, err := s.renewable(ctx, m)
	if err != nil {
		return nil, err
	}
	r, err := s.checkRenewal(ctx, m, src, req.GetFile(), use)
	if err != nil {
		return nil, err
	}
	out := &mimirv1.RenewExamplesResponse{Check: r.check}
	if req.GetCheckOnly() {
		return out, nil
	}
	if err := s.checkTrainingLimit(ctx, p); err != nil {
		if connect.CodeOf(err) == connect.CodeResourceExhausted {
			return nil, err
		}
		return nil, s.internal(ctx, err)
	}

	// The examples: the model's own, or its own copy when another model
	// or run learned from them too, so that one is untouched.
	d := r.data
	users, err := s.store.JobsUsingDataset(ctx, d.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	shared := d.MadeFrom != ""
	for _, u := range users {
		if u.ModelID != m.ID && u.BaseModelID != m.ID && u.ID != m.JobID && u.ID != src.root.ID {
			shared = true
		}
	}
	if shared {
		nd := d
		nd.ID, nd.Driver, nd.DSN, nd.Query, nd.MadeFrom, nd.TeamID, nd.ConnectionID = "", "", "", "", "", m.TeamID, ""
		nd.Name = copyName(m.Name)
		if d, err = s.store.CreateDataset(ctx, nd, r.file); err != nil {
			return nil, s.internal(ctx, err)
		}
		out.OwnCopy = true
		if r.raw != nil {
			if err := s.store.KeepRawDataset(d, r.raw); err != nil {
				return nil, s.internal(ctx, err)
			}
		}
	} else {
		if r.raw != nil {
			if err := s.store.KeepRawDataset(d, r.raw); err != nil {
				return nil, s.internal(ctx, err)
			}
		}
		if d, err = s.store.RenewDataset(ctx, d, r.file); err != nil {
			return nil, s.internal(ctx, err)
		}
	}

	// Only the newest file waits: a pass still waiting for an earlier
	// one gives way. One that has started carries on, and this follows.
	passes, err := s.store.PassesOf(ctx, m.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	for _, j := range passes {
		switch j.Status {
		case store.JobQueued:
			ok, err := s.store.CancelQueued(ctx, j.ID, "A newer file came before this pass started, so the pass for that file learns instead.")
			if err != nil {
				return nil, s.internal(ctx, err)
			}
			if ok {
				out.ReplacedWaiting = true
			} else {
				out.AfterRunning = true
			}
		case store.JobRunning:
			out.AfterRunning = true
		}
	}

	name := cleanFileName(req.GetFileName(), d.Kind)
	how := "replaced the examples"
	if r.use == store.FileAdd {
		how = "added to the examples"
	}
	parent := src.job.ParentID
	if parent == "" {
		parent = src.job.ID
	}
	j, err := s.store.CreateJob(ctx, store.Job{
		Name: m.Name, Description: src.job.Description, Architecture: m.Architecture, DatasetID: d.ID,
		Settings: src.job.Settings, CreatedBy: p.Actor(), TeamID: m.TeamID, RunOn: src.job.RunOn,
		ParentID: parent, BaseModelID: m.ID, TrainedRows: d.Rows, Fresh: req.GetFresh(),
		Note: fmt.Sprintf("Learned from %s (%s).", name, how),
	})
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	f, err := s.store.AddExampleFile(ctx, store.ExampleFile{
		ModelID: m.ID, DatasetID: d.ID, JobID: j.ID, FileName: name, SHA256: r.sum, Use: r.use,
		Rows: d.Rows, AddedRows: max(r.added, 0), Duplicates: r.check.GetDuplicates(), CreatedBy: p.Actor(),
	})
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "model.renew", m.Name, fmt.Sprintf("%s, %s, %d rows", name, how, d.Rows))
	s.emitIn(ctx, m.TeamID, "training.queued", jobEvent(j, d.Name))
	if s.KickTraining != nil {
		s.KickTraining()
	}
	out.Job = jobProto(j, d.Name)
	out.Job.File = fileProto(f, store.Version{}, m)
	return out, nil
}

// copyName names a model's own copy of shared examples.
func copyName(model string) string {
	name := model + " examples"
	for len(name) > 100 {
		_, size := utf8.DecodeLastRuneInString(model)
		model = model[:len(model)-size]
		name = model + " examples"
	}
	return name
}

func fileProto(f store.ExampleFile, v store.Version, m store.Model) *mimirv1.ExampleFile {
	out := &mimirv1.ExampleFile{
		Id: f.ID, FileName: f.FileName, Use: mimirv1.FileUse(f.Use), Rows: f.Rows, AddedRows: f.AddedRows,
		Duplicates: f.Duplicates, CreatedBy: f.CreatedBy, CreateTime: timestamppb.New(f.Created), JobId: f.JobID,
	}
	if v.ID != "" {
		out.VersionNumber, out.Live, out.Accuracy = int32(v.Number), v.ID == m.VersionID, v.Accuracy
	}
	return out
}

func (s *Service) ListExampleFiles(ctx context.Context, req *connect.Request[mimirv1.ListExampleFilesRequest]) (*connect.Response[mimirv1.ListExampleFilesResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	res := &mimirv1.ListExampleFilesResponse{Renewable: true}
	src, err := s.renewable(ctx, m)
	if err != nil {
		if connect.CodeOf(err) != connect.CodeFailedPrecondition {
			return nil, err
		}
		res.Renewable, res.Reason = false, err.(*connect.Error).Message()
	}
	if src.data.ID != "" {
		res.Source, res.Kind = source(src.data), mimirv1.DatasetKind(src.data.Kind)
		if p, _ := auth.From(ctx); src.data.FromQuery() && p.Can(auth.DatabaseQuery) && p.Can(auth.ModelsWrite) {
			res.Query, res.ConnectionId, res.AnswerColumn = src.data.Query, src.data.ConnectionID, src.data.Target
		}
	}
	if src.root.ID == "" {
		return connect.NewResponse(res), nil
	}
	files, err := s.store.ExampleFiles(ctx, m.ID, 50)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	versions, err := s.store.ListVersions(ctx, m.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	byJob := map[string]store.Version{}
	for _, v := range versions {
		byJob[v.JobID] = v
	}
	for _, f := range files {
		fp := fileProto(f, byJob[f.JobID], m)
		if j, err := s.store.GetJob(ctx, f.JobID); err == nil {
			fp.JobStatus, fp.Note = mimirv1.JobStatus(j.Status), j.Note
		}
		res.Files = append(res.Files, fp)
	}
	// The first file is the first run's examples.
	root := src.root
	first := &mimirv1.ExampleFile{
		FileName: "", Rows: root.TrainedRows, CreatedBy: root.CreatedBy, CreateTime: timestamppb.New(root.Created),
		JobId: root.ID, JobStatus: mimirv1.JobStatus(root.Status),
	}
	if d, err := s.store.GetDataset(ctx, root.DatasetID); err == nil {
		first.FileName = d.Name
		if first.Rows == 0 && len(files) == 0 {
			first.Rows = d.Rows
		}
	}
	if v, ok := byJob[root.ID]; ok {
		first.VersionNumber, first.Live, first.Accuracy = int32(v.Number), v.ID == m.VersionID, v.Accuracy
	}
	res.Files = append(res.Files, first)
	res.Renewal = renewalProto(m, lastFileTime(root, files), time.Now())
	return connect.NewResponse(res), nil
}

// lastFileTime is when a model last got a file: the newest renewed one,
// or its first run's.
func lastFileTime(root store.Job, files []store.ExampleFile) time.Time {
	if len(files) > 0 {
		return files[0].Created
	}
	return root.Created
}

// renewDue returns when model m's next file is due, given when it got
// its last, and whether it is late at now; zero when none is expected.
func renewDue(m store.Model, last, now time.Time) (due time.Time, late bool) {
	if m.Renew.Every <= 0 || last.IsZero() {
		return time.Time{}, false
	}
	due = last.Add(m.Renew.Every)
	return due, now.After(due.Add(min(RenewGrace, m.Renew.Every/2)))
}

func renewalProto(m store.Model, last, now time.Time) *mimirv1.Renewal {
	out := &mimirv1.Renewal{EverySeconds: int64(m.Renew.Every / time.Second), Use: mimirv1.FileUse(m.Renew.Use)}
	if !last.IsZero() {
		out.LastFileTime = timestamppb.New(last)
	}
	if due, late := renewDue(m, last, now); !due.IsZero() {
		out.DueTime, out.Late = timestamppb.New(due), late
	}
	return out
}

func (s *Service) SetRenewal(ctx context.Context, req *connect.Request[mimirv1.SetRenewalRequest]) (*connect.Response[mimirv1.SetRenewalResponse], error) {
	p, _ := auth.From(ctx)
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	every := time.Duration(req.Msg.GetEverySeconds()) * time.Second
	use := store.FileUse(req.Msg.GetUse())
	switch {
	case req.Msg.GetEverySeconds() < 0 || (every > 0 && every < MinRenewEvery) || every > store.MaxRenewEvery:
		return nil, invalid("Expect a newer file at most once a day, and at least once a year.")
	case !use.Valid():
		return nil, invalid("Choose to ask each time, replace the examples or add to them.")
	}
	if _, err := s.renewable(ctx, m); err != nil {
		return nil, err
	}
	if m, err = s.store.SetRenewal(ctx, m.ID, every, use); err != nil {
		if errors.Is(err, store.ErrNotFound) {
			return nil, notFound(m.ID)
		}
		return nil, s.internal(ctx, err)
	}
	detail := "no set time"
	if every > 0 {
		detail = fmt.Sprintf("every %s", every)
	}
	s.audit(ctx, p.Actor(), "model.renewal", m.Name, detail+", "+use.String())
	return connect.NewResponse(&mimirv1.SetRenewalResponse{Model: toProto(m)}), nil
}

// RunFileReminders looks every so often for models whose newer file is
// late and tells their team's webhooks once per late file
// (model.file_due). The model's page says so too, from ListExampleFiles.
func (s *Service) RunFileReminders(ctx context.Context, every time.Duration) {
	t := time.NewTicker(every)
	defer t.Stop()
	for {
		s.RemindFiles(ctx, time.Now())
		select {
		case <-ctx.Done():
			return
		case <-t.C:
		}
	}
}

// RemindFiles reports the late files as at now, as RunFileReminders does
// every so often.
func (s *Service) RemindFiles(ctx context.Context, now time.Time) {
	ms, err := s.store.RenewingModels(ctx)
	if err != nil {
		s.log.ErrorContext(ctx, "file reminders", "error", err)
		return
	}
	for _, m := range ms {
		if ctx.Err() != nil {
			return
		}
		if m.JobID == "" {
			continue
		}
		j, err := s.store.GetJob(ctx, m.JobID)
		if err != nil {
			continue
		}
		root := j
		if j.ParentID != "" {
			if p, err := s.store.GetJob(ctx, j.ParentID); err == nil {
				root = p
			}
		}
		files, err := s.store.ExampleFiles(ctx, m.ID, 1)
		if err != nil {
			continue
		}
		due, late := renewDue(m, lastFileTime(root, files), now)
		if !late {
			continue
		}
		claimed, err := s.store.ClaimRenewWarning(ctx, m.ID, due)
		if err != nil {
			s.log.ErrorContext(ctx, "file reminders: claim", "model_id", m.ID, "error", err)
			continue
		}
		if claimed {
			s.emitIn(ctx, m.TeamID, "model.file_due", map[string]any{
				"model_id": m.ID, "name": m.Name, "due": due.UTC().Format(time.RFC3339),
				"every_seconds": int64(m.Renew.Every / time.Second),
			})
		}
	}
}

// ExamplesPath is where an app sends a newer file of a model's examples,
// for exports that run on a schedule: POST it as multipart form data
// (the file in "file", and "use" replace or add) or as the body itself
// (?use=add&name=customers.csv). It answers as RenewExamples does, in
// JSON, or with the same plain message the console shows.
const ExamplesPath = "/api/models/{id}/examples"

// ExamplesHandler serves ExamplesPath. It needs what RenewExamples
// needs: a signed-in person or an API key that may teach models.
func (s *Service) ExamplesHandler(limit int64) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := auth.Check(r.Context(), s.store, s.MustEnroll, mimirv1connect.DatasetServiceRenewExamplesProcedure, r.Header, r.RemoteAddr)
		if err != nil {
			uploadError(w, err)
			return
		}
		over := connect.NewError(connect.CodeResourceExhausted, fmt.Errorf("This file is larger than the %s this server takes.", megabytes(limit)))
		if r.ContentLength > limit {
			uploadError(w, over)
			return
		}
		r.Body = http.MaxBytesReader(w, r.Body, limit)
		req := &mimirv1.RenewExamplesRequest{ModelId: r.PathValue("id")}
		get := r.URL.Query().Get
		var file []byte
		if mt, _, _ := mime.ParseMediaType(r.Header.Get("Content-Type")); mt == "multipart/form-data" {
			mr, err := r.MultipartReader()
			if err != nil {
				uploadError(w, invalid("The form couldn't be read: %v", err))
				return
			}
			form := map[string]string{}
			for {
				part, err := mr.NextPart()
				if errors.Is(err, io.EOF) {
					break
				}
				if err != nil {
					uploadError(w, readError(err, over))
					return
				}
				b, err := io.ReadAll(part)
				if err != nil {
					uploadError(w, readError(err, over))
					return
				}
				if part.FormName() == "file" {
					file, req.FileName = b, part.FileName()
				} else {
					form[part.FormName()] = strings.TrimSpace(string(b))
				}
			}
			get = func(k string) string {
				if v, ok := form[k]; ok {
					return v
				}
				return r.URL.Query().Get(k)
			}
			if file == nil {
				uploadError(w, invalid("Send the file in the form's \"file\" field."))
				return
			}
		} else if file, err = io.ReadAll(r.Body); err != nil {
			uploadError(w, readError(err, over))
			return
		}
		req.File = file
		if n := get("name"); n != "" {
			req.FileName = n
		}
		switch strings.ToLower(get("use")) {
		case "":
		case "replace":
			req.Use = mimirv1.FileUse_FILE_USE_REPLACE
		case "add":
			req.Use = mimirv1.FileUse_FILE_USE_ADD
		default:
			uploadError(w, invalid("use is replace or add."))
			return
		}
		req.CheckOnly = get("check") == "true" || get("check") == "1"
		res, err := s.renew(ctx, req)
		if err != nil {
			uploadError(w, err)
			return
		}
		b, err := protojson.Marshal(res)
		if err != nil {
			uploadError(w, s.internal(ctx, err))
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.Write(b)
	})
}

// readError says a request body stopped short or ran over limit.
func readError(err, over error) error {
	var tooBig *http.MaxBytesError
	if errors.As(err, &tooBig) {
		return over
	}
	return invalid("The upload stopped before the whole file arrived. Try again.")
}
