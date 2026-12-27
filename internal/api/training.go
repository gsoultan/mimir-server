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
	"cmp"
	"context"
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"net/url"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/cluster"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/profile"
	"github.com/gsoultan/mimir-server/internal/s3source"
	"github.com/gsoultan/mimir-server/internal/sample"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/templates"
	"github.com/gsoultan/mimir-server/internal/tidy"
	"github.com/gsoultan/mimir-server/internal/training"
)

var (
	_ mimirv1connect.DatasetServiceHandler  = (*Service)(nil)
	_ mimirv1connect.TrainingServiceHandler = (*Service)(nil)
)

// maxCSVBytes bounds an uploaded table.
const maxCSVBytes = training.MaxTableBytes

// Datasets

func (s *Service) ListDatasets(ctx context.Context, _ *connect.Request[mimirv1.ListDatasetsRequest]) (*connect.Response[mimirv1.ListDatasetsResponse], error) {
	p, _ := auth.From(ctx)
	ds, err := s.store.ListDatasets(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	usage, err := s.store.DatasetUses(ctx, p.Team(), "")
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	// A version shows as the dataset it is a version of, and what reads it
	// as reading that dataset, while that dataset is there.
	lead := map[string]string{}
	have := make(map[string]bool, len(ds))
	for _, d := range ds {
		have[d.ID] = true
	}
	versions := map[string]int32{}
	for _, d := range ds {
		if d.VersionOf != "" && have[d.VersionOf] {
			lead[d.ID] = d.VersionOf
			versions[d.VersionOf]++
		}
	}
	res := &mimirv1.ListDatasetsResponse{Uses: datasetUsesProto(leadUses(usage.Uses, lead))}
	for _, d := range ds {
		if lead[d.ID] != "" {
			continue
		}
		dp := datasetProto(d)
		dp.Versions = versions[d.ID]
		dp.Origin = d.Origin(usage)
		// The examples an order forecast taught its models with are its
		// own, not lists people brought: say so, so pickers can leave
		// them out.
		if dp.Origin == store.OriginForecast {
			dp.MadeFor = "forecast"
		}
		res.Datasets = append(res.Datasets, dp)
	}
	return connect.NewResponse(res), nil
}

// leadUses moves the uses of each version in lead (version id to the
// dataset it is a version of) onto that dataset, once each.
func leadUses(us []store.DatasetUse, lead map[string]string) []store.DatasetUse {
	out := make([]store.DatasetUse, 0, len(us))
	seen := map[[3]string]int{}
	for _, u := range us {
		if l := lead[u.DatasetID]; l != "" {
			u.DatasetID = l
		}
		k := [3]string{u.DatasetID, u.Kind, u.ID}
		if i, ok := seen[k]; ok {
			out[i].Busy = out[i].Busy || u.Busy
			continue
		}
		seen[k] = len(out)
		out = append(out, u)
	}
	return out
}

func datasetUsesProto(us []store.DatasetUse) []*mimirv1.DatasetUse {
	out := make([]*mimirv1.DatasetUse, 0, len(us))
	for _, u := range us {
		out = append(out, &mimirv1.DatasetUse{DatasetId: u.DatasetID, Kind: u.Kind, Id: u.ID, Name: u.Name, Busy: u.Busy})
	}
	return out
}

// maxPreviewText bounds the start of a text dataset ListDatasetRows shows.
const maxPreviewText = 20000

func (s *Service) ListDatasetRows(ctx context.Context, req *connect.Request[mimirv1.ListDatasetRowsRequest]) (*connect.Response[mimirv1.ListDatasetRowsResponse], error) {
	d, err := s.getDataset(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	offset, limit := max(req.Msg.GetOffset(), 0), req.Msg.GetLimit()
	if limit <= 0 {
		limit = 50
	}
	limit = min(limit, 200)
	res := &mimirv1.ListDatasetRowsResponse{}
	switch d.Kind {
	case store.DatasetTable, store.DatasetPhotoTable, store.DatasetText:
	default:
		return connect.NewResponse(res), nil // photos and sounds have no rows to show
	}
	b, err := s.store.ReadDataset(d.ID)
	if errors.Is(err, store.ErrNotFound) {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("The rows of %s are missing from the server.", d.Name))
	}
	if err == nil && d.Kind == store.DatasetPhotoTable {
		var arc *training.Archive
		if arc, err = training.OpenArchive(b); err == nil {
			_, b, err = arc.Table()
		}
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if d.Kind == store.DatasetText {
		cut := len(b) > maxPreviewText
		if cut {
			b = b[:maxPreviewText]
			for len(b) > 0 && !utf8.Valid(b) {
				b = b[:len(b)-1]
			}
		}
		res.Text, res.TextCut = string(b), cut
		return connect.NewResponse(res), nil
	}
	var header []string
	var rows [][]string
	var total int
	if m := req.Msg.GetMatch(); m.GetFinding() != "" {
		if header, rows, total, err = matchedRows(b, m, int(offset), int(limit)); err != nil {
			return nil, err
		}
	} else {
		header, rows, total = training.Page(b, int(offset), int(limit))
	}
	res.Columns, res.Total = header, int64(total)
	for _, r := range rows {
		res.Rows = append(res.Rows, &mimirv1.Row{Values: r})
	}
	return connect.NewResponse(res), nil
}

// ProfileDataset describes what is in a table dataset. Photos, sounds and
// text have no table to profile, so their profile is empty.
func (s *Service) ProfileDataset(ctx context.Context, req *connect.Request[mimirv1.ProfileDatasetRequest]) (*connect.Response[mimirv1.ProfileDatasetResponse], error) {
	d, err := s.getDataset(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	res := &mimirv1.ProfileDatasetResponse{}
	if d.Kind != store.DatasetTable && d.Kind != store.DatasetPhotoTable {
		return connect.NewResponse(res), nil
	}
	b, err := s.store.ReadDataset(d.ID)
	if errors.Is(err, store.ErrNotFound) {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("The rows of %s are missing from the server.", d.Name))
	}
	if err == nil && d.Kind == store.DatasetPhotoTable {
		var arc *training.Archive
		if arc, err = training.OpenArchive(b); err == nil {
			_, b, err = arc.Table()
		}
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if res.Profile, err = profile.Of(b, profile.Options{Answer: d.Target}); err != nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("The rows of %s couldn't be read: %v", d.Name, err))
	}
	return connect.NewResponse(res), nil
}

// ProfileData describes a table that isn't saved yet: an uploaded CSV or
// the rows of a database query. Nothing is kept.
func (s *Service) ProfileData(ctx context.Context, req *connect.Request[mimirv1.ProfileDataRequest]) (*connect.Response[mimirv1.ProfileDataResponse], error) {
	msg := req.Msg
	b := msg.GetCsv()
	var report *mimirv1.SampleReport
	// The size limit is for uploads, which arrive whole in one request. A
	// query's rows are bounded by fetch, as when they're saved as a dataset.
	if len(b) > maxCSVBytes {
		return nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
	}
	if q := strings.TrimSpace(msg.GetQuery()); q != "" {
		p, _ := auth.From(ctx)
		if !p.Can(auth.DatabaseQuery) {
			return nil, connect.NewError(connect.CodePermissionDenied, errors.New("Only admins can connect a database."))
		}
		conn, _, err := s.useConnection(ctx, msg.GetConnection())
		if err != nil {
			return nil, err
		}
		if conn == nil || conn.GetDriver() == "" {
			return nil, invalid("Pick the database to read from.")
		}
		answer := strings.TrimSpace(msg.GetAnswer())
		r, rep, err := s.fetchSample(ctx, conn, q, sample.Plan{Answer: answer, Decide: profileDecide(answer)})
		if err != nil {
			return nil, err
		}
		if b, err = tableCSV(r.Columns, r.Rows); err != nil {
			return nil, s.internal(ctx, err)
		}
		report = sampleProto(rep)
	}
	if len(b) == 0 {
		return nil, invalid("Give a table to look at: a CSV file or a query.")
	}
	t := tidy.Read(b, tidy.Options{Query: report != nil})
	pr, err := profile.Of(t.CSV, profile.Options{Answer: strings.TrimSpace(msg.GetAnswer()), Read: t.Columns})
	if err != nil {
		return nil, invalid("The rows couldn't be read: %v", err)
	}
	pr.Sample = report
	return connect.NewResponse(&mimirv1.ProfileDataResponse{Profile: pr}), nil
}

// tidyCSV puts an uploaded table in plain form.
func tidyCSV(b []byte) []byte {
	if len(b) == 0 {
		return b
	}
	return tidy.Read(b, tidy.Options{}).CSV
}

// tidyArchive puts the table of an uploaded ZIP in plain form.
func tidyArchive(b []byte, known []schema.Column) ([]byte, []schema.Column, error) {
	if len(b) == 0 {
		return b, nil, nil // describePhotoTable says so
	}
	out, cols, err := training.TidyArchive(b, known)
	return out, cols, badTable(err)
}

// tableCSV writes columns and rows as CSV, the shape profile reads.
func tableCSV(columns []string, rows [][]string) ([]byte, error) {
	var buf bytes.Buffer
	w := csv.NewWriter(&buf)
	if err := w.Write(columns); err != nil {
		return nil, err
	}
	if err := w.WriteAll(rows); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

func (s *Service) GetDataset(ctx context.Context, req *connect.Request[mimirv1.GetDatasetRequest]) (*connect.Response[mimirv1.GetDatasetResponse], error) {
	d, err := s.getDataset(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	p, _ := auth.From(ctx)
	usage, err := s.store.DatasetUses(ctx, p.Team(), d.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.GetDatasetResponse{Dataset: datasetProto(d), Uses: datasetUsesProto(usage.Uses)}
	res.Dataset.Origin = d.Origin(usage)
	versions, err := s.store.DatasetVersions(ctx, d.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	for _, v := range versions {
		vu, err := s.store.DatasetUses(ctx, p.Team(), v.ID)
		if err != nil {
			return nil, s.internal(ctx, err)
		}
		res.Versions = append(res.Versions, datasetProto(v))
		res.VersionUses = append(res.VersionUses, datasetUsesProto(vu.Uses)...)
	}
	res.Dataset.Versions = int32(len(versions))
	if d.FromHistory() && d.VersionOf == "" {
		if err := s.historyOfDataset(ctx, res, d); err != nil {
			return nil, s.internal(ctx, err)
		}
		// The model it teaches is the one its newest run made, if the
		// forecast doesn't name it yet.
		if i := slices.IndexFunc(res.VersionUses, func(u *mimirv1.DatasetUse) bool { return u.GetKind() == "model" }); i >= 0 && res.HistoryModelId == "" {
			res.HistoryModelId, res.HistoryModelName = res.VersionUses[i].GetId(), res.VersionUses[i].GetName()
		}
	} else if res.Dataset.Origin == store.OriginForecast {
		if err := s.madeFromQueries(ctx, res, usage.Uses); err != nil {
			return nil, s.internal(ctx, err)
		}
	}
	if d.Kind == store.DatasetTable || d.Kind == store.DatasetPhotoTable {
		b, err := s.store.ReadDataset(d.ID)
		if err == nil && d.Kind == store.DatasetPhotoTable {
			var arc *training.Archive
			if arc, err = training.OpenArchive(b); err == nil {
				_, b, err = arc.Table()
			}
		}
		if err == nil {
			for _, row := range training.Sample(b, 5) {
				res.Sample = append(res.Sample, &mimirv1.Row{Values: row})
			}
		}
	}
	return connect.NewResponse(res), nil
}

func (s *Service) CreateDataset(ctx context.Context, req *connect.Request[mimirv1.CreateDatasetRequest]) (*connect.Response[mimirv1.CreateDatasetResponse], error) {
	p, _ := auth.From(ctx)
	name, err := cleanName("dataset", req.Msg.GetName())
	if err != nil {
		return nil, err
	}
	tpl, err := s.template(ctx, req.Msg.GetTemplateId())
	if err != nil {
		return nil, err
	}
	kind := store.DatasetKind(req.Msg.GetKind())
	var file []byte
	var sampled *store.DatasetSample // how a query's rows were picked, when they were
	query := strings.TrimSpace(req.Msg.GetQuery())
	conn, connID, err := s.useConnection(ctx, req.Msg.GetConnection())
	if err != nil {
		return nil, err
	}
	bucket, bucketID, err := s.useBucket(ctx, req.Msg.GetBucket())
	if err != nil {
		return nil, err
	}
	var stored *s3source.Client
	path := strings.TrimSpace(req.Msg.GetPath())
	switch {
	case req.Msg.GetExample():
		if tpl == nil {
			return nil, invalid("Pick a template to use its example data.")
		}
		if _, _, file, err = templates.Example(*tpl); err != nil {
			return nil, s.internal(ctx, err)
		}
		kind = kindOf(*tpl)
	case conn != nil || query != "":
		if !p.Can(auth.DatabaseQuery) {
			return nil, connect.NewError(connect.CodePermissionDenied, errors.New("Only admins can connect a database."))
		}
		if kind != store.DatasetTable {
			return nil, invalid("A query gives a table; choose the table kind.")
		}
		r, rep, err := s.fetchSample(ctx, conn, query, sample.Plan{Answer: strings.TrimSpace(req.Msg.GetTarget())})
		if err != nil {
			return nil, err
		}
		file, sampled = r.CSV(), training.SampleOf(rep)
	case bucket != nil:
		if !p.Can(auth.DatabaseQuery) {
			return nil, connect.NewError(connect.CodePermissionDenied, errors.New("Only admins can connect storage."))
		}
		if tpl != nil && kind == store.DatasetKind(0) {
			kind = kindOf(*tpl)
		}
		if stored, err = openBucket(bucket); err != nil {
			return nil, err
		}
		if file, err = s.readBucket(ctx, stored, path, kind); err != nil {
			return nil, err
		}
	case kind == store.DatasetTable:
		file = req.Msg.GetCsv()
	case kind.Archive():
		file = req.Msg.GetArchive()
	case kind == store.DatasetText:
		file = req.Msg.GetText()
	}

	var d store.Dataset
	var check *mimirv1.DataCheck
	switch kind {
	case store.DatasetTable:
		if len(file) == 0 {
			return nil, invalid("The file is empty. Upload a CSV with a header row.")
		}
		if len(file) > maxCSVBytes {
			return nil, invalid("That file is too big. Tables up to 64 MB work here.")
		}
		t := tidy.Read(file, tidy.Options{Query: query != ""})
		file = t.CSV
		d, check, err = describeTable(file, strings.TrimSpace(req.Msg.GetTarget()), tpl, nil, t.Known())
		if query != "" {
			d.Driver, d.DSN, d.Query, d.ConnectionID = conn.GetDriver(), conn.GetDsn(), query, connID
			d.Sample = sampled
		}
		if stored != nil {
			// Kept so the tables can be fetched again. Photos are read once.
			d.Driver, d.DSN, d.Query, d.ConnectionID = s3source.Driver, stored.Conn().JSON(), path, bucketID
		}
	case store.DatasetPhotos:
		d, check, err = describePhotos(file, tpl)
	case store.DatasetPhotoTable:
		var known []schema.Column
		if file, known, err = tidyArchive(file, nil); err == nil {
			d, check, err = describePhotoTable(file, strings.TrimSpace(req.Msg.GetTarget()), tpl, nil, known)
		}
	case store.DatasetText:
		d, err = describeText(file)
	case store.DatasetSounds:
		d, check, err = describeSounds(file)
	case store.DatasetBoxes:
		d, check, err = describeBoxes(file)
	case store.DatasetMNIST:
		file = nil
		d = store.Dataset{Kind: store.DatasetMNIST, Rows: 60000, InputShape: []int{1, 28, 28},
			Labels: []string{"0", "1", "2", "3", "4", "5", "6", "7", "8", "9"}}
	default:
		return nil, invalid("Choose a table (CSV), photos or sounds (ZIP), writing for a language model (text or JSON Lines) or the built-in handwritten digits.")
	}
	if err != nil {
		return nil, err
	}
	d.Name, d.TeamID = name, p.Team()
	d, err = s.store.CreateDataset(ctx, d, file)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "dataset.create", d.Name, fmt.Sprintf("%d rows", d.Rows))
	return connect.NewResponse(&mimirv1.CreateDatasetResponse{Dataset: datasetProto(d), Check: check}), nil
}

// fetch runs a query for a dataset, refusing the server's own files.
func (s *Service) fetch(ctx context.Context, conn *mimirv1.Connection, query string) (dbsource.Result, error) {
	return s.fetchUpTo(ctx, conn, query, training.MaxRows)
}

// fetchUpTo is fetch with a bound on the rows other than training's.
func (s *Service) fetchUpTo(ctx context.Context, conn *mimirv1.Connection, query string, limit int) (dbsource.Result, error) {
	driver, dsn := conn.GetDriver(), strings.TrimSpace(conn.GetDsn())
	if err := s.checkSource(driver, dsn); err != nil {
		return dbsource.Result{}, err
	}
	r, err := dbsource.Fetch(ctx, driver, dsn, query, limit, s.store.RefuseOwnDatabase)
	if errors.Is(err, dbsource.ErrBadQuery) {
		return dbsource.Result{}, invalid("%s", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
	}
	if err != nil {
		return dbsource.Result{}, s.internal(ctx, err)
	}
	return r, nil
}

// sqlitePath returns the file a SQLite connection opens. dbsource always
// opens it as a URI, and SQLite decodes a URI's path, so "dat%61/x.db" is
// "data/x.db": the path is checked as SQLite will read it. A URI naming a
// host other than localhost is refused.
func sqlitePath(dsn string) (string, bool) {
	path := strings.TrimPrefix(dsn, "file:")
	path, _, _ = strings.Cut(path, "#")
	path, _, _ = strings.Cut(path, "?")
	if rest, ok := strings.CutPrefix(path, "//"); ok {
		host, p, found := strings.Cut(rest, "/")
		if !found || (host != "" && host != "localhost") {
			return "", false
		}
		path = "/" + p
	}
	path, err := url.PathUnescape(path)
	if err != nil || path == "" || strings.ContainsRune(path, 0) {
		return "", false
	}
	return path, true
}

// openBucket checks a storage connection.
func openBucket(b *mimirv1.Bucket) (*s3source.Client, error) {
	cl, err := s3source.New(s3source.Conn{
		Provider: b.GetProvider(), Endpoint: b.GetEndpoint(), Region: b.GetRegion(), AccountID: b.GetAccountId(),
		Bucket: b.GetBucket(), AccessKeyID: b.GetAccessKeyId(), SecretAccessKey: b.GetSecretAccessKey(),
	})
	if err != nil {
		return nil, badBucket(err)
	}
	return cl, nil
}

// readBucket downloads what a path names, as the file an upload of kind
// would be.
func (s *Service) readBucket(ctx context.Context, cl *s3source.Client, path string, kind store.DatasetKind) ([]byte, error) {
	var b []byte
	var err error
	switch {
	case kind == store.DatasetTable:
		b, err = cl.Table(ctx, path, maxCSVBytes)
	case kind.Archive():
		b, err = cl.Archive(ctx, path, training.MaxArchiveBytes)
	default:
		return nil, invalid("Choose a table (CSV), photos or sounds to read from storage.")
	}
	if err != nil {
		return nil, s.mapBucket(ctx, err)
	}
	return b, nil
}

// countRows counts a CSV's rows after the header.
func countRows(b []byte) int {
	r := csv.NewReader(bytes.NewReader(b))
	r.FieldsPerRecord, r.LazyQuotes, r.ReuseRecord = -1, true, true
	n := -1
	for {
		if _, err := r.Read(); err != nil {
			if err == io.EOF {
				return max(n, 0)
			}
			continue
		}
		n++
	}
}

// badBucket turns a s3source.ErrBad into a message for people.
func badBucket(err error) error {
	if !errors.Is(err, s3source.ErrBad) {
		return err
	}
	msg := strings.Replace(err.Error(), "s3source: bad request: ", "", 1)
	return invalid("%s.", strings.ToUpper(msg[:1])+msg[1:])
}

func (s *Service) TestBucket(ctx context.Context, req *connect.Request[mimirv1.TestBucketRequest]) (*connect.Response[mimirv1.TestBucketResponse], error) {
	b, _, err := s.useBucket(ctx, req.Msg.GetBucket())
	if err != nil {
		return nil, err
	}
	cl, err := openBucket(b)
	if err != nil {
		return nil, err
	}
	kind := store.DatasetKind(req.Msg.GetKind())
	if kind == store.DatasetKind(0) {
		kind = store.DatasetTable
	}
	f, err := cl.Find(ctx, req.Msg.GetPath())
	if err != nil {
		return nil, s.mapBucket(ctx, err)
	}
	res := &mimirv1.TestBucketResponse{Files: int64(len(f.Objects)), SizeBytes: f.Size()}
	for _, o := range f.Objects[:min(10, len(f.Objects))] {
		res.Names = append(res.Names, f.Name(o))
	}
	if kind == store.DatasetTable {
		b, err := s.readBucket(ctx, cl, req.Msg.GetPath(), kind)
		if err != nil {
			return nil, err
		}
		b = tidy.Read(b, tidy.Options{}).CSV
		rows := training.Sample(b, 5)
		if len(rows) == 0 || len(rows[0]) < 2 {
			return nil, invalid("The first row should name at least two columns, separated by commas.")
		}
		res.Columns = rows[0]
		for _, r := range rows[1:] {
			res.Sample = append(res.Sample, &mimirv1.Row{Values: r})
		}
		res.Rows = int64(countRows(b))
	}
	return connect.NewResponse(res), nil
}

func (s *Service) mapBucket(ctx context.Context, err error) error {
	if errors.Is(err, s3source.ErrBad) {
		return badBucket(err)
	}
	return s.internal(ctx, err)
}

func (s *Service) TestQuery(ctx context.Context, req *connect.Request[mimirv1.TestQueryRequest]) (*connect.Response[mimirv1.TestQueryResponse], error) {
	conn, _, err := s.useConnection(ctx, req.Msg.GetConnection())
	if err != nil {
		return nil, err
	}
	r, err := s.fetch(ctx, conn, strings.TrimSpace(req.Msg.GetQuery()))
	if err != nil {
		return nil, err
	}
	res := &mimirv1.TestQueryResponse{Columns: r.Columns, Rows: int64(len(r.Rows))}
	for _, row := range r.Rows[:min(5, len(r.Rows))] {
		res.Sample = append(res.Sample, &mimirv1.Row{Values: row})
	}
	return connect.NewResponse(res), nil
}

func (s *Service) RefreshDataset(ctx context.Context, req *connect.Request[mimirv1.RefreshDatasetRequest]) (*connect.Response[mimirv1.RefreshDatasetResponse], error) {
	p, _ := auth.From(ctx)
	d, err := s.getDataset(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	switch {
	case d.VersionOf != "":
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("These are the rows a training run learned from, kept as they were. Refresh the dataset they are a version of instead."))
	case d.FromHistory():
		if d, err = s.refreshHistoryDataset(ctx, d); err != nil {
			return nil, err
		}
	case !d.FromQuery():
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("These examples were uploaded, so there's nothing to fetch again."))
	default:
		if d, err = training.Refresh(ctx, s.store, d); err != nil {
			return nil, s.refreshError(ctx, err)
		}
	}
	s.audit(ctx, p.Actor(), "dataset.refresh", d.Name, fmt.Sprintf("%d rows", d.Rows))
	return connect.NewResponse(&mimirv1.RefreshDatasetResponse{Dataset: datasetProto(d)}), nil
}

// refreshError says why fetching a dataset's rows again failed: a query
// or files that gave no usable rows in words, anything else as internal.
func (s *Service) refreshError(ctx context.Context, err error) error {
	switch {
	case errors.Is(err, dbsource.ErrBadQuery) || errors.Is(err, training.ErrBadTable):
		return connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("The query didn't give usable rows: %v", err))
	case errors.Is(err, s3source.ErrBad):
		return connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("The files in storage didn't give usable rows: %v", strings.Replace(err.Error(), "s3source: bad request: ", "", 1)))
	}
	return s.internal(ctx, err)
}

func (s *Service) DeleteDataset(ctx context.Context, req *connect.Request[mimirv1.DeleteDatasetRequest]) (*connect.Response[mimirv1.DeleteDatasetResponse], error) {
	d, err := s.getDataset(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if err := s.deleteDataset(ctx, d, req.Msg.GetDeleteRuns()); err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.DeleteDatasetResponse{}), nil
}

// maxDeleteDatasets caps how many datasets one DeleteDatasets call takes.
const maxDeleteDatasets = 500

// DeleteDatasets deletes each dataset on its own, so one that can't go yet
// doesn't keep the others, and says which stayed and why.
func (s *Service) DeleteDatasets(ctx context.Context, req *connect.Request[mimirv1.DeleteDatasetsRequest]) (*connect.Response[mimirv1.DeleteDatasetsResponse], error) {
	ids := req.Msg.GetIds()
	if len(ids) == 0 {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("Pick at least one dataset to delete."))
	}
	if len(ids) > maxDeleteDatasets {
		return nil, connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("Delete at most %d datasets at once.", maxDeleteDatasets))
	}
	res := &mimirv1.DeleteDatasetsResponse{}
	seen := make(map[string]bool, len(ids))
	for _, id := range ids {
		if seen[id] {
			continue
		}
		seen[id] = true
		if err := ctx.Err(); err != nil {
			return nil, connect.NewError(connect.CodeCanceled, err)
		}
		d, err := s.getDataset(ctx, id)
		if err == nil {
			err = s.deleteDataset(ctx, d, req.Msg.GetDeleteRuns())
		}
		if err == nil {
			res.DeletedIds = append(res.DeletedIds, d.ID)
			continue
		}
		// Report every failure, a server one too, so the datasets already
		// deleted in this call are still listed as deleted.
		reason := err.Error()
		if ce := new(connect.Error); errors.As(err, &ce) {
			reason = ce.Message()
		}
		res.Failed = append(res.Failed, &mimirv1.DatasetDeleteFailure{Id: id, Name: d.Name, Reason: reason})
	}
	return connect.NewResponse(res), nil
}

// deleteDataset deletes d, and its training runs when deleteRuns is set,
// and records it in the audit log.
func (s *Service) deleteDataset(ctx context.Context, d store.Dataset, deleteRuns bool) error {
	p, _ := auth.From(ctx)
	// Its versions go first, with their runs when those go too: what
	// reads them shows as reading the dataset itself.
	versions, err := s.store.DatasetVersions(ctx, d.ID)
	if err != nil {
		return s.internal(ctx, err)
	}
	runs := 0
	for _, v := range versions {
		n, err := s.deleteRows(ctx, v.ID, deleteRuns)
		if connect.CodeOf(err) == connect.CodeNotFound {
			continue // gone since the list was read
		}
		if err != nil {
			return err
		}
		runs += n
	}
	n, err := s.deleteRows(ctx, d.ID, deleteRuns)
	if err != nil {
		return err
	}
	runs += n
	detail := ""
	if runs > 0 {
		detail = fmt.Sprintf("with %d training runs", runs)
	}
	s.audit(ctx, p.Actor(), "dataset.delete", d.Name, detail)
	return nil
}

// deleteRows deletes one dataset, and the runs that learned from it when
// deleteRuns is set, and says how many runs went.
func (s *Service) deleteRows(ctx context.Context, id string, deleteRuns bool) (int, error) {
	runs := 0
	var err error
	if deleteRuns {
		runs, err = s.store.DeleteDatasetAndRuns(ctx, id)
		if errors.Is(err, store.ErrDatasetInUse) {
			return 0, connect.NewError(connect.CodeFailedPrecondition, errors.New("A training run is still learning from these examples, or an order forecast's latest teaching needs them. Try again once it is done."))
		}
	} else {
		err = s.store.DeleteDataset(ctx, id)
		if errors.Is(err, store.ErrDatasetInUse) {
			return 0, connect.NewError(connect.CodeFailedPrecondition, errors.New("Training runs still use these examples. Delete those runs first."))
		}
	}
	if errors.Is(err, store.ErrNotFound) {
		return 0, connect.NewError(connect.CodeNotFound, errors.New("No such dataset."))
	}
	if err != nil {
		return 0, s.internal(ctx, err)
	}
	return runs, nil
}

// Jobs

func (s *Service) ListJobs(ctx context.Context, _ *connect.Request[mimirv1.ListJobsRequest]) (*connect.Response[mimirv1.ListJobsResponse], error) {
	p, _ := auth.From(ctx)
	js, err := s.store.ListJobs(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	names, err := s.datasetNames(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.ListJobsResponse{}
	for _, j := range js {
		res.Jobs = append(res.Jobs, jobProto(j, names[j.DatasetID]))
	}
	return connect.NewResponse(res), nil
}

func (s *Service) GetJob(ctx context.Context, req *connect.Request[mimirv1.GetJobRequest]) (*connect.Response[mimirv1.GetJobResponse], error) {
	j, err := s.getJob(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	jp := s.jobWithDataset(ctx, j)
	jp.Report = reportProto(j.Report)
	if f, ok, err := s.store.ExampleFileOf(ctx, j.BaseModelID, j.ID); err == nil && ok {
		jp.File = fileProto(f, store.Version{}, store.Model{})
	}
	return connect.NewResponse(&mimirv1.GetJobResponse{Job: jp}), nil
}

func (s *Service) CreateJob(ctx context.Context, req *connect.Request[mimirv1.CreateJobRequest]) (*connect.Response[mimirv1.CreateJobResponse], error) {
	p, _ := auth.From(ctx)
	name, desc, err := cleanText("run", req.Msg.GetName(), req.Msg.GetDescription())
	if err != nil {
		return nil, err
	}
	d, err := s.getDataset(ctx, req.Msg.GetDatasetId())
	if err != nil {
		return nil, err
	}
	a, ok := arch.Lookup(req.Msg.GetArchitecture())
	if !ok || !a.Trainable() {
		return nil, invalid("Unknown model type %q. Pick one from the list.", req.Msg.GetArchitecture())
	}
	if !contains(training.Architectures(d), a.Name) {
		return nil, invalid("%s can't learn from %s. Pick a model type that fits these examples.", a.Title, d.Name)
	}
	from, err := s.fineTuneFrom(ctx, a, req.Msg.GetBaseModelId())
	if err != nil {
		return nil, err
	}
	st := req.Msg.GetSettings()
	set := store.Settings{Epochs: int(st.GetEpochs()), BatchSize: int(st.GetBatchSize()), LearningRate: st.GetLearningRate(), HoldOut: st.GetHoldOut(), Balance: st.GetBalance(), LearnAll: st.GetLearnAll()}
	if set.Balance && !canBalance(d, a) {
		return nil, invalid("Making up rows of rarer answers works for a table whose model picks one answer from a few.")
	}
	if ls := st.GetLayers(); len(ls) > 0 {
		if !a.Designable {
			return nil, invalid("%s models can't be designed step by step. Pick a table model, or leave the shape as it is.", a.Title)
		}
		design := make([]arch.Layer, len(ls))
		for i, l := range ls {
			design[i] = arch.Layer{Kind: l.GetKind(), Units: int(l.GetUnits()), Rate: l.GetRate()}
		}
		if err := arch.CheckLayers(design); err != nil {
			return nil, invalid("That design can't be built: %s.", strings.TrimPrefix(err.Error(), arch.ErrBadLayers.Error()+": "))
		}
		set.Layers = arch.FormatLayers(design)
	}
	if g := int(st.GetGroups()); g != 0 {
		switch {
		case !a.Groups:
			return nil, invalid("Only a grouping model can be told how many groups to make.")
		case g < 2 || g > 8:
			return nil, invalid("A grouping makes 2 to 8 groups.")
		case d.Rows > 0 && int64(g) >= d.Rows:
			return nil, invalid("%d groups need at least %d rows, and %s has %d.", g, g+1, d.Name, d.Rows)
		}
		set.Groups = g
	}
	if w := int(st.GetWorkers()); w != 0 {
		switch {
		case w < 1 || w > MaxGroupWorkers:
			return nil, invalid("A run can be split between 1 and %d workers.", MaxGroupWorkers)
		case w > 1 && !training.Splittable(a):
			return nil, invalid("%s models learn on one worker; they can't be split between several.", a.Title)
		}
		set.Workers = w
	}
	if set.DaysOff, err = daysOffOf(a, st); err != nil {
		return nil, err
	}
	if rs := st.GetRules(); len(rs) > 0 {
		if set.Rules, err = rulesOf(a, d, rs); err != nil {
			return nil, err
		}
	}
	if also := st.GetAlso(); len(also) > 0 {
		if set.Also, err = alsoOf(a, d, also); err != nil {
			return nil, err
		}
	}
	def := training.SettingsFor(d)
	if set.Epochs == 0 {
		set.Epochs = def.Epochs
	}
	if set.BatchSize == 0 {
		set.BatchSize = def.BatchSize
	}
	if set.LearningRate == 0 {
		set.LearningRate = def.LearningRate
	}
	if st == nil || st.HoldOut == 0 {
		set.HoldOut = def.HoldOut
	}
	if a.Learner != nil {
		set.Epochs = 1 // it learns in one go
	}
	switch {
	case set.Epochs < 1 || set.Epochs > 1000:
		return nil, invalid("Passes over the examples must be between 1 and 1000.")
	case set.BatchSize < 1 || set.BatchSize > 4096:
		return nil, invalid("Batch size must be between 1 and 4096.")
	case set.LearningRate <= 0 || set.LearningRate > 1:
		return nil, invalid("Learning rate must be above 0 and at most 1.")
	case set.HoldOut < 0 || set.HoldOut > 0.5:
		return nil, invalid("Keep between 0%% and 50%% of the examples aside for scoring.")
	}
	if err := s.checkTrainingLimit(ctx, p); err != nil {
		if connect.CodeOf(err) == connect.CodeResourceExhausted {
			return nil, err
		}
		return nil, s.internal(ctx, err)
	}
	repeat, minRows := req.Msg.GetRepeatSeconds(), req.Msg.GetMinNewRows()
	if err := checkRepeat(repeat, minRows); err != nil {
		return nil, err
	}
	if repeat == 0 {
		minRows = 0
	}
	if from != "" && repeat > 0 {
		return nil, invalid("A fine-tune runs once; it doesn't keep learning on a schedule.")
	}
	if repeat > 0 && !d.FromQuery() {
		return nil, uploadSchedule()
	}
	runOn := req.Msg.GetWorkerId()
	if runOn != "" {
		if _, err := s.worker(ctx, runOn); err != nil {
			return nil, err
		}
	}
	start := req.Msg.GetStartFromModelId()
	if start != "" {
		m, err := s.get(ctx, start)
		if err != nil {
			return nil, err
		}
		if m.Architecture != a.Name {
			return nil, invalid("%s can only start from another %s model.", a.Title, a.Title)
		}
	}
	if found := s.badData(ctx, d); len(found) > 0 {
		return nil, stoppedByData(d, found)
	}
	if d.FromHistory() && d.VersionOf == "" {
		// The run learns from the rows as they are now, kept as a version,
		// so the dataset can be built again without changing them.
		if d, err = s.store.NewDatasetVersion(ctx, d); err != nil {
			return nil, s.internal(ctx, err)
		}
	}
	j, err := s.store.CreateJob(ctx, store.Job{Name: name, Description: desc, Architecture: a.Name, DatasetID: d.ID, Settings: set, CreatedBy: p.Actor(), RepeatSeconds: repeat, TeamID: p.Team(), RunOn: runOn, MinNewRows: minRows, TrainedRows: d.Rows, BaseModelID: from, StartFrom: start})
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "training.create", j.Name, fmt.Sprintf("%s on %s, %d epochs", a.Title, d.Name, set.Epochs))
	s.emit(ctx, "training.queued", jobEvent(j, d.Name))
	if s.KickTraining != nil {
		s.KickTraining()
	}
	return connect.NewResponse(&mimirv1.CreateJobResponse{Job: jobProto(j, d.Name)}), nil
}

// fineTuneFrom returns the id of the language model a run of architecture
// a fine-tunes, checking the caller may use it: base, which a language
// model's run needs and any other's must leave empty.
func (s *Service) fineTuneFrom(ctx context.Context, a arch.Architecture, base string) (string, error) {
	if a.Answers() != arch.Written {
		if base != "" {
			return "", invalid("Only a language model is fine-tuned from another model.")
		}
		return "", nil
	}
	if base == "" {
		// No model to start from: the run teaches one from scratch.
		return "", nil
	}
	m, err := s.get(ctx, base)
	if err != nil {
		return "", err
	}
	if !isLanguage(m) {
		return "", invalid("%s isn't a language model, so it can't be fine-tuned on writing.", m.Name)
	}
	return m.ID, nil
}

// describeText checks the writing a language model is fine-tuned on and
// describes it.
func describeText(b []byte) (store.Dataset, error) {
	if len(b) == 0 {
		return store.Dataset{}, invalid("The file is empty. Upload plain text, or JSON Lines of chats or prompts and completions.")
	}
	w, err := training.ParseText(b)
	if err != nil {
		return store.Dataset{}, badTable(err)
	}
	d := store.Dataset{Kind: store.DatasetText}
	w.Describe(&d)
	return d, nil
}

// uploadSchedule refuses a keep-learning schedule on uploaded examples,
// which change only when someone gives a newer file.
func uploadSchedule() error {
	return invalid("A file you upload only changes when you upload a newer one, so it can't keep learning on a schedule. Upload newer files from the model's page instead.")
}

// MaxMinNewRows bounds how many new rows a keep-learning pass may wait for.
const MaxMinNewRows = 1_000_000_000

// checkRepeat bounds a keep-learning interval: off, or between an hour
// and 90 days. A job that waits for new rows may look every 15 minutes,
// since most looks only count rows and start nothing.
func checkRepeat(seconds, minNewRows int64) error {
	if minNewRows < 0 || minNewRows > MaxMinNewRows {
		return invalid("New rows to wait for must be between 0 and %d.", MaxMinNewRows)
	}
	least, word := int64(3600), "every hour"
	if minNewRows > 0 {
		least, word = 900, "every 15 minutes"
	}
	if seconds != 0 && (seconds < least || seconds > 90*24*3600) {
		return invalid("Keep learning %s at most often, and at least every 90 days.", word)
	}
	return nil
}

func (s *Service) SetRepeat(ctx context.Context, req *connect.Request[mimirv1.SetRepeatRequest]) (*connect.Response[mimirv1.SetRepeatResponse], error) {
	p, _ := auth.From(ctx)
	j, err := s.getJob(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	seconds, minRows := req.Msg.GetRepeatSeconds(), req.Msg.GetMinNewRows()
	if err := checkRepeat(seconds, minRows); err != nil {
		return nil, err
	}
	if seconds > 0 {
		if d, err := s.store.GetDataset(ctx, j.DatasetID); err == nil && !d.FromQuery() {
			return nil, uploadSchedule()
		}
	}
	if seconds == 0 {
		minRows = 0
	}
	if minRows > 0 && j.TrainedRows == 0 {
		// A run from before rows were counted: count from what its
		// examples hold now, rather than starting a pass at once.
		if d, err := s.store.GetDataset(ctx, j.DatasetID); err == nil {
			if err := s.store.SetTrainedRows(ctx, j.ID, d.Rows); err != nil {
				return nil, s.internal(ctx, err)
			}
		}
	}
	if err := s.store.SetRepeat(ctx, j.ID, seconds, minRows); err != nil {
		return nil, s.internal(ctx, err)
	}
	detail := "stopped"
	if seconds > 0 {
		detail = fmt.Sprintf("every %s", time.Duration(seconds)*time.Second)
		if minRows > 0 {
			detail += fmt.Sprintf(" once %d new rows are in", minRows)
		}
	}
	s.audit(ctx, p.Actor(), "training.repeat", j.Name, detail)
	if j, err = s.store.GetJob(ctx, j.ID); err != nil {
		return nil, s.internal(ctx, err)
	}
	names, _ := s.datasetNames(ctx, p.Team())
	return connect.NewResponse(&mimirv1.SetRepeatResponse{Job: jobProto(j, names[j.DatasetID])}), nil
}

func (s *Service) CancelJob(ctx context.Context, req *connect.Request[mimirv1.CancelJobRequest]) (*connect.Response[mimirv1.CancelJobResponse], error) {
	p, _ := auth.From(ctx)
	j, err := s.getJob(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	switch j.Status {
	case store.JobQueued:
		if err := s.store.SetJobStatus(ctx, j.ID, store.JobCancelled, "", ""); err != nil {
			return nil, s.internal(ctx, err)
		}
	case store.JobRunning:
		if s.CancelTraining == nil || !s.CancelTraining(j.ID) {
			// Not running in this process (it was interrupted); mark it.
			if err := s.store.SetJobStatus(ctx, j.ID, store.JobCancelled, "", ""); err != nil {
				return nil, s.internal(ctx, err)
			}
		}
	default:
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("This run is already over."))
	}
	s.audit(ctx, p.Actor(), "training.cancel", j.Name, "")
	j, _ = s.store.GetJob(ctx, j.ID)
	return connect.NewResponse(&mimirv1.CancelJobResponse{Job: s.jobWithDataset(ctx, j)}), nil
}

func (s *Service) ResumeJob(ctx context.Context, req *connect.Request[mimirv1.ResumeJobRequest]) (*connect.Response[mimirv1.ResumeJobResponse], error) {
	p, _ := auth.From(ctx)
	j, err := s.getJob(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	ok, err := s.store.RequeueJob(ctx, j.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if !ok {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("Only a stopped or failed run can be resumed."))
	}
	s.audit(ctx, p.Actor(), "training.resume", j.Name, "")
	if s.KickTraining != nil {
		s.KickTraining()
	}
	j, _ = s.store.GetJob(ctx, j.ID)
	return connect.NewResponse(&mimirv1.ResumeJobResponse{Job: s.jobWithDataset(ctx, j)}), nil
}

func (s *Service) DeleteJob(ctx context.Context, req *connect.Request[mimirv1.DeleteJobRequest]) (*connect.Response[mimirv1.DeleteJobResponse], error) {
	p, _ := auth.From(ctx)
	j, err := s.getJob(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if j.Status == store.JobRunning {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("Stop the run before deleting it."))
	}
	if err := s.store.DeleteJob(ctx, j.ID); err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "training.delete", j.Name, "")
	return connect.NewResponse(&mimirv1.DeleteJobResponse{}), nil
}

// TrainingDone is what the runner calls when a job ends: webhooks, alerts
// and the audit log.
func (s *Service) TrainingDone(ctx context.Context, j store.Job) {
	name := ""
	if d, err := s.store.GetDataset(ctx, j.DatasetID); err == nil {
		name = d.Name
	}
	switch j.Status {
	case store.JobSucceeded:
		s.auditIn(ctx, j.TeamID, "server", "training.succeeded", j.Name, fmt.Sprintf("%.1f%% right", accuracy(j)*100))
		s.emitIn(ctx, j.TeamID, "training.finished", jobEvent(j, name))
		if m, err := s.store.Get(ctx, j.ModelID); err == nil {
			s.emitIn(ctx, j.TeamID, "model.created", modelEvent(m, auth.Principal{}))
		}
		s.WarmModel(j.ModelID) // so the first prediction is as quick as the rest
		s.ScoreOnBenchmarks(ctx, j)
		s.Notifier.Notify(ctx, "Training finished: "+j.Name, fmt.Sprintf("%s learned from %s and gets %.1f%% of held-out examples right. It's ready to try.", j.Name, name, accuracy(j)*100))
	case store.JobFailed:
		s.auditIn(ctx, j.TeamID, "server", "training.failed", j.Name, j.Error)
		s.emitIn(ctx, j.TeamID, "training.failed", jobEvent(j, name))
		s.Notifier.Notify(ctx, "Training failed: "+j.Name, j.Error)
	}
}

// helpers

// rulesOf checks a new run's up-or-down rules for a model of a learning
// from d, and writes them as arch.FormatRules does.
func rulesOf(a arch.Architecture, d store.Dataset, rs []*mimirv1.ColumnRule) (string, error) {
	if !a.Rules {
		return "", invalid("%s can't be told which way its answer goes. Pick boosted trees, or leave every column free.", a.Title)
	}
	if a.Answers() == arch.Class && len(d.Labels) != 2 {
		return "", invalid("Which way the answer goes only applies to a number or a yes-or-no answer, and %s has %d possible answers.", d.Name, len(d.Labels))
	}
	rules := map[string]int{}
	for _, r := range rs {
		dir, err := arch.ParseDirection(r.GetDirection())
		if err != nil {
			return "", invalid("The way for %s is up or down.", r.GetColumn())
		}
		if _, dup := rules[r.GetColumn()]; dup {
			return "", invalid("%s has two rules. Keep one.", r.GetColumn())
		}
		rules[r.GetColumn()] = dir
	}
	var cols []schema.Column
	if len(d.Columns) > 0 {
		cols = d.Columns
	}
	if err := arch.CheckRules(rules, cols); err != nil {
		return "", invalid("That rule can't be kept: %s.", strings.TrimPrefix(err.Error(), arch.ErrBadRules.Error()+": "))
	}
	return arch.FormatRules(rules), nil
}

// alsoOf checks the more number columns a new run is to answer, for a
// model of a learning from d, and writes them as arch.FormatAlso does.
func alsoOf(a arch.Architecture, d store.Dataset, also []string) (string, error) {
	if !a.Also {
		return "", invalid("%s answers one column. Pick Several numbers at once to answer more numbers, or Pull details out of text for more details.", a.Title)
	}
	if len(also) > arch.MaxAlso {
		return "", invalid("A model can answer at most %d more columns at once.", arch.MaxAlso)
	}
	seen := map[string]bool{}
	for _, name := range also {
		switch {
		case name == d.Target:
			return "", invalid("%s is already the answer. Pick other columns to answer beside it.", name)
		case seen[name]:
			return "", invalid("%s is picked twice.", name)
		}
		seen[name] = true
		i := slices.IndexFunc(d.Columns, func(c schema.Column) bool { return c.Name == name })
		if i < 0 {
			return "", invalid("%s has no column called %s.", d.Name, name)
		}
		if d.Columns[i].Kind != schema.Number && a.Answers() != arch.Details {
			return "", invalid("%s isn't a number column, and only numbers can be answered beside the answer.", name)
		}
	}
	return arch.FormatAlso(also), nil
}

// madeFromQueries adds to res the database queries of the order forecast
// or model from a history that saved the dataset, if it reads any.
func (s *Service) madeFromQueries(ctx context.Context, res *mimirv1.GetDatasetResponse, uses []store.DatasetUse) error {
	i := slices.IndexFunc(uses, func(u store.DatasetUse) bool { return u.Kind == "visit_forecast" })
	if i < 0 {
		return nil
	}
	fc, err := s.store.GetVisitForecast(ctx, uses[i].ID)
	if errors.Is(err, store.ErrNotFound) {
		return nil
	}
	if err != nil {
		return err
	}
	s.sourceQueries(ctx, res, fc)
	return nil
}

// historyOfDataset fills in the model from a history whose examples d
// holds, and the queries it reads them with.
func (s *Service) historyOfDataset(ctx context.Context, res *mimirv1.GetDatasetResponse, d store.Dataset) error {
	fc, err := s.store.GetVisitForecast(ctx, d.ForecastID)
	if errors.Is(err, store.ErrNotFound) {
		return nil
	}
	if err != nil {
		return err
	}
	if p, _ := auth.From(ctx); fc.TeamID != p.Team() {
		return nil
	}
	if id := cmp.Or(fc.ChanceModelID, fc.AmountModelID); id != "" {
		if m, err := s.store.Get(ctx, id); err == nil {
			res.HistoryModelId, res.HistoryModelName = m.ID, m.Name
		}
	}
	s.sourceQueries(ctx, res, fc)
	return nil
}

// sourceQueries lists the database queries fc reads, as it reads them
// now; none when it reads uploaded files.
func (s *Service) sourceQueries(ctx context.Context, res *mimirv1.GetDatasetResponse, fc store.VisitForecast) {
	if p, _ := auth.From(ctx); fc.TeamID != p.Team() || fc.Driver == "" {
		return
	}
	add := func(what, name, q string) {
		if q = strings.TrimSpace(q); q != "" {
			res.MadeFromQueries = append(res.MadeFromQueries, &mimirv1.SourceQuery{What: what, Name: name, Query: q})
		}
	}
	if fc.FromHistory() {
		spec := specOf(fc)
		for _, l := range spec.Logs {
			add("history", strings.ReplaceAll(l.Name, "_", " "), l.Query)
		}
		if spec.Details != nil {
			add("details", "", spec.Details.Query)
		}
	} else {
		add("orders", "", fc.OrdersQuery)
		add("visits", "", fc.VisitsQuery)
		add("promos", "", fc.PromosQuery)
		add("days_off", "", fc.DaysOffQuery)
	}
	if len(res.MadeFromQueries) > 0 {
		res.MadeFromDriver = fc.Driver
	}
}

func (s *Service) getDataset(ctx context.Context, id string) (store.Dataset, error) {
	if !store.ValidID(id) {
		return store.Dataset{}, connect.NewError(connect.CodeNotFound, errors.New("No such dataset."))
	}
	d, err := s.store.GetDataset(ctx, id)
	if errors.Is(err, store.ErrNotFound) {
		return store.Dataset{}, connect.NewError(connect.CodeNotFound, errors.New("No such dataset."))
	}
	if err != nil {
		return store.Dataset{}, s.internal(ctx, err)
	}
	if p, _ := auth.From(ctx); d.TeamID != p.Team() {
		return store.Dataset{}, connect.NewError(connect.CodeNotFound, errors.New("No such dataset."))
	}
	return d, nil
}

func (s *Service) getJob(ctx context.Context, id string) (store.Job, error) {
	if !store.ValidID(id) {
		return store.Job{}, connect.NewError(connect.CodeNotFound, errors.New("No such training run."))
	}
	j, err := s.store.GetJob(ctx, id)
	if errors.Is(err, store.ErrNotFound) {
		return store.Job{}, connect.NewError(connect.CodeNotFound, errors.New("No such training run."))
	}
	if err != nil {
		return store.Job{}, s.internal(ctx, err)
	}
	if p, _ := auth.From(ctx); j.TeamID != p.Team() {
		return store.Job{}, connect.NewError(connect.CodeNotFound, errors.New("No such training run."))
	}
	return j, nil
}

func (s *Service) datasetNames(ctx context.Context, team string) (map[string]string, error) {
	ds, err := s.store.ListDatasets(ctx, team)
	if err != nil {
		return nil, err
	}
	names := map[string]string{}
	for _, d := range ds {
		names[d.ID] = d.Name
	}
	return names, nil
}

func (s *Service) jobWithDataset(ctx context.Context, j store.Job) *mimirv1.Job {
	name := ""
	if d, err := s.store.GetDataset(ctx, j.DatasetID); err == nil {
		name = d.Name
	}
	return jobProto(j, name)
}

func contains(xs []string, x string) bool {
	for _, y := range xs {
		if y == x {
			return true
		}
	}
	return false
}

func accuracy(j store.Job) float64 {
	if n := len(j.History); n > 0 {
		return j.History[n-1].Accuracy
	}
	return 0
}

func datasetProto(d store.Dataset) *mimirv1.Dataset {
	out := &mimirv1.Dataset{
		Id: d.ID, Name: d.Name, Kind: mimirv1.DatasetKind(d.Kind), Rows: d.Rows, Features: d.Features, Labels: d.Labels,
		InputShape: int64s(d.InputShape), Target: d.Target, SizeBytes: d.SizeBytes, CreateTime: timestamppb.New(d.Created),
		Architectures: training.Architectures(d),
		Driver:        d.Driver, Query: d.Query, // never the connection string
		Columns: columnsProto(d.Columns), NumberTarget: d.NumberTarget, Skipped: d.Skipped, MadeFrom: d.MadeFrom,
		VersionOf: d.VersionOf, Fixes: fixesProto(d.Fixes),
	}
	if d.Driver == s3source.Driver {
		// The path is in storage, not a query; the keys stay here.
		out.Query = ""
		c, _ := s3source.Parse(d.DSN)
		out.Storage = &mimirv1.StorageSource{Provider: c.Provider, Endpoint: c.Endpoint, Bucket: c.Bucket, Path: d.Query}
	}
	if !d.Refreshed.IsZero() {
		out.RefreshTime = timestamppb.New(d.Refreshed)
	}
	if sm := d.Sample; sm != nil {
		out.Sample = &mimirv1.SampleReport{Method: sm.Method, Seen: sm.Seen, Kept: sm.Kept, Groups: sm.Groups, GroupsKept: sm.GroupsKept,
			Who: sm.Who, Answer: sm.Answer, From: sm.From, Capped: sm.Capped}
	}
	return out
}

func jobProto(j store.Job, datasetName string) *mimirv1.Job {
	out := &mimirv1.Job{
		Id: j.ID, Name: j.Name, Description: j.Description, Architecture: j.Architecture, DatasetId: j.DatasetID, DatasetName: datasetName,
		Settings: &mimirv1.TrainingSettings{Epochs: int32(j.Settings.Epochs), BatchSize: int32(j.Settings.BatchSize), LearningRate: j.Settings.LearningRate, HoldOut: j.Settings.HoldOut, Layers: cluster.LayersToProto(j.Settings.Layers), Balance: j.Settings.Balance, LearnAll: j.Settings.LearnAll, Rules: cluster.RulesToProto(j.Settings.Rules), Groups: int32(j.Settings.Groups), Workers: int32(j.Settings.Workers), Also: arch.ParseAlso(j.Settings.Also), DaysOff: cluster.DaysOffToProto(j.Settings.DaysOff)},
		Status:   mimirv1.JobStatus(j.Status), Error: j.Error, Epoch: int32(j.Epoch), ModelId: j.ModelID, Worker: j.Worker, CreatedBy: j.CreatedBy,
		RepeatSeconds: j.RepeatSeconds, ParentId: j.ParentID, ForecastId: j.ForecastID, BaseModelId: j.BaseModelID, Note: j.Note, RunOn: j.RunOn,
		MinNewRows: j.MinNewRows, TrainedRows: j.TrainedRows, CheckNote: j.CheckNote, StartFromModelId: j.StartFrom,
		CreateTime: timestamppb.New(j.Created), Accuracy: accuracy(j), StepsPerEpoch: int32(j.StepsPerEpoch), Step: int32(j.Step),
	}
	if !j.Started.IsZero() {
		out.StartTime = timestamppb.New(j.Started)
	}
	if !j.Ended.IsZero() {
		out.EndTime = timestamppb.New(j.Ended)
	}
	if !j.NextRun.IsZero() && j.RepeatSeconds > 0 {
		out.NextRunTime = timestamppb.New(j.NextRun)
	}
	if !j.CheckTime.IsZero() {
		out.CheckTime = timestamppb.New(j.CheckTime)
	}
	for _, e := range j.History {
		out.History = append(out.History, &mimirv1.EpochResult{Epoch: int32(e.Epoch), Loss: e.Loss, Accuracy: e.Accuracy, ValLoss: e.ValLoss, DurationMillis: e.Millis, TypicalError: e.MAE})
	}
	return out
}

func jobEvent(j store.Job, datasetName string) map[string]any {
	return map[string]any{
		"id": j.ID, "name": j.Name, "architecture": j.Architecture, "dataset": datasetName, "status": j.Status.String(),
		"epoch": j.Epoch, "epochs": j.Settings.Epochs, "accuracy": accuracy(j), "model_id": j.ModelID, "error": j.Error,
	}
}

// canBalance reports whether a run of a on d can make up rows of its
// rarer answers: a table whose model picks one of a few answers, from the
// rows as numbers.
func canBalance(d store.Dataset, a arch.Architecture) bool {
	cells := a.Learner != nil && (a.Learner.Cells != nil || a.Learner.Boxes != nil)
	return d.Kind == store.DatasetTable && a.Target == arch.AnswerTarget && a.Answers() == arch.Class && !a.NumberTarget && len(d.Labels) >= 2 && !cells
}

// TableDatasets returns the caller's team's datasets that are tables, for
// tools that read their rows; nil if the caller may not read datasets.
func (s *Service) TableDatasets(ctx context.Context) ([]store.Dataset, error) {
	p, _ := auth.From(ctx)
	if !p.Can(auth.Required[mimirv1connect.DatasetServiceGetDatasetProcedure]) {
		return nil, nil
	}
	ds, err := s.store.ListDatasets(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	out := ds[:0]
	for _, d := range ds {
		if d.Kind == store.DatasetTable || d.Kind == store.DatasetPhotoTable {
			out = append(out, d)
		}
	}
	return out, nil
}

// DatasetTable returns the rows of a table dataset of the caller's team,
// as CSV with a header row.
func (s *Service) DatasetTable(ctx context.Context, id string) (store.Dataset, []byte, error) {
	p, _ := auth.From(ctx)
	if !p.Can(auth.Required[mimirv1connect.DatasetServiceGetDatasetProcedure]) {
		return store.Dataset{}, nil, connect.NewError(connect.CodePermissionDenied, errors.New("Only editors can read datasets."))
	}
	d, err := s.getDataset(ctx, id)
	if err != nil {
		return store.Dataset{}, nil, err
	}
	if d.Kind != store.DatasetTable && d.Kind != store.DatasetPhotoTable {
		return store.Dataset{}, nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("%s isn't a table.", d.Name))
	}
	b, err := s.store.ReadDataset(d.ID)
	if err == nil && d.Kind == store.DatasetPhotoTable {
		var arc *training.Archive
		if arc, err = training.OpenArchive(b); err == nil {
			_, b, err = arc.Table()
		}
	}
	if err != nil {
		return store.Dataset{}, nil, s.internal(ctx, err)
	}
	return d, b, nil
}
