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
	"bufio"
	"bytes"
	"encoding/csv"
	"encoding/json"
	"errors"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"io"
	"os"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"github.com/gsoultan/gpdf/doc"
	gpdfstyle "github.com/gsoultan/gpdf/doc/style"
	"github.com/xuri/excelize/v2"

	"github.com/gsoultan/mimir-server/internal/store"
)

// A run keeps its result as a CSV file, and, when the solution names an
// id column, a file of where each id's rows are in it, so an app can ask
// for one id without reading the rest. Results download as CSV, JSON,
// Excel or a PDF report.

// csvFile writes a CSV file through a buffer, counting the bytes.
type csvFile struct {
	f  *os.File
	bw *bufio.Writer
	cw *csv.Writer
	n  *countingWriter
}

type countingWriter struct {
	w io.Writer
	n int64
}

func (c *countingWriter) Write(p []byte) (int, error) {
	n, err := c.w.Write(p)
	c.n += int64(n)
	return n, err
}

func newCSVFile(path string) (*csvFile, error) {
	f, err := os.Create(path)
	if err != nil {
		return nil, err
	}
	bw := bufio.NewWriterSize(f, 1<<16)
	n := &countingWriter{w: bw}
	return &csvFile{f: f, bw: bw, cw: csv.NewWriter(n), n: n}, nil
}

func (c *csvFile) write(row []string) { c.cw.Write(row) }

// at is how many bytes are written so far.
func (c *csvFile) at() int64 {
	c.cw.Flush()
	return c.n.n
}

// finish writes what is left and returns the file's size.
func (c *csvFile) finish() (int64, error) {
	c.cw.Flush()
	if err := c.cw.Error(); err != nil {
		return 0, err
	}
	if err := c.bw.Flush(); err != nil {
		return 0, err
	}
	return c.n.n, c.f.Sync()
}

func (c *csvFile) close() { c.f.Close() }

// keyAt is where one of an id's rows starts in a result file.
type keyAt struct {
	key string
	at  int64
}

// writeResult writes a run's shaped result and, when it has an id
// column, where each id's rows are, both still .part.
func (s *Service) writeResult(run store.SolutionRun, out shaped) (store.SolutionResults, error) {
	f, err := newCSVFile(s.store.RunResultPath(run) + ".part")
	if err != nil {
		return store.SolutionResults{}, err
	}
	defer f.close()
	f.write(out.header)
	var keys []keyAt
	var results int64
	for {
		row, err := out.rows()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return store.SolutionResults{}, err
		}
		if out.key >= 0 {
			keys = append(keys, keyAt{key: cell(row, out.key), at: f.at()})
		}
		f.write(row)
		results++
	}
	size, err := f.finish()
	if err != nil {
		return store.SolutionResults{}, err
	}
	res := store.SolutionResults{Columns: out.header, Results: results, Bytes: size}
	if out.notes != nil {
		if res.Notes, err = json.Marshal(out.notes); err != nil {
			return store.SolutionResults{}, err
		}
	}
	if out.key >= 0 {
		slices.SortStableFunc(keys, func(a, b keyAt) int { return strings.Compare(a.key, b.key) })
		var b bytes.Buffer
		for i, k := range keys {
			if i == 0 || k.key != keys[i-1].key {
				res.Keys++
			}
			b.WriteString(strconv.FormatInt(k.at, 10))
			b.WriteByte('\t')
			b.WriteString(strconv.Quote(k.key))
			b.WriteByte('\n')
		}
		if err := os.WriteFile(s.store.RunKeysPath(run)+".part", b.Bytes(), 0o600); err != nil {
			return store.SolutionResults{}, err
		}
	}
	return res, nil
}

// keyIndexes keeps a few runs' id files read, newest use last.
type keyIndexes struct {
	mu   sync.Mutex
	kept map[string][]keyAt
	used []string
}

// keys returns where each id is in run's result.
func (s *Service) keys(run store.SolutionRun) ([]keyAt, error) {
	k := &s.keyIndex
	k.mu.Lock()
	defer k.mu.Unlock()
	if ks, ok := k.kept[run.ID]; ok {
		return ks, nil
	}
	b, err := os.ReadFile(s.store.RunKeysPath(run))
	if err != nil {
		return nil, err
	}
	var ks []keyAt
	for line := range strings.SplitSeq(string(b), "\n") {
		at, q, ok := strings.Cut(line, "\t")
		if !ok {
			continue
		}
		n, err1 := strconv.ParseInt(at, 10, 64)
		key, err2 := strconv.Unquote(q)
		if err1 != nil || err2 != nil {
			continue
		}
		ks = append(ks, keyAt{key: key, at: n})
	}
	if k.kept == nil {
		k.kept = map[string][]keyAt{}
	}
	if len(k.used) >= 8 {
		delete(k.kept, k.used[0])
		k.used = k.used[1:]
	}
	k.kept[run.ID] = ks
	k.used = append(k.used, run.ID)
	return ks, nil
}

// scanKeys reads where each id is in column col of run's result, for a
// result made with no id column picked. It keeps what it read with the
// runs' id files.
func (s *Service) scanKeys(run store.SolutionRun, col int) ([]keyAt, error) {
	k := &s.keyIndex
	name := run.ID + "\x00" + strconv.Itoa(col)
	k.mu.Lock()
	defer k.mu.Unlock()
	if ks, ok := k.kept[name]; ok {
		return ks, nil
	}
	f, err := os.Open(s.store.RunResultPath(run))
	if err != nil {
		return nil, err
	}
	defer f.Close()
	cr := csv.NewReader(bufio.NewReader(f))
	cr.FieldsPerRecord, cr.LazyQuotes, cr.ReuseRecord = -1, true, true
	var ks []keyAt
	for first := true; ; first = false {
		at := cr.InputOffset()
		row, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			if _, ok := errors.AsType[*csv.ParseError](err); ok {
				continue
			}
			return nil, err
		}
		if first {
			continue // the header
		}
		if key := cell(row, col); key != "" {
			ks = append(ks, keyAt{key: key, at: at})
		}
	}
	slices.SortStableFunc(ks, func(a, b keyAt) int { return strings.Compare(a.key, b.key) })
	if k.kept == nil {
		k.kept = map[string][]keyAt{}
	}
	if len(k.used) >= 8 {
		delete(k.kept, k.used[0])
		k.used = k.used[1:]
	}
	k.kept[name] = ks
	k.used = append(k.used, name)
	return ks, nil
}

// idColumns are the columns of a result with no id file that an id can
// be looked up in, most likely first: the one picked, then each column
// that names ids (customer_id, machine id, id).
func idColumns(columns []string, picked string) []int {
	var out []int
	for i, c := range columns {
		if picked != "" && strings.EqualFold(c, picked) {
			out = append([]int{i}, out...)
			continue
		}
		l := strings.ToLower(strings.TrimSpace(c))
		if l == "id" || strings.HasSuffix(l, "_id") || strings.HasSuffix(l, " id") || strings.HasSuffix(l, "-id") {
			out = append(out, i)
		}
	}
	return out
}

// lookup returns the result rows of run for key. A result with no id
// file is looked up in its id columns, the first that holds key.
func (s *Service) lookup(run store.SolutionRun, key, picked string) ([][]string, error) {
	ks, err := s.keys(run)
	if errors.Is(err, os.ErrNotExist) {
		cols := idColumns(run.Columns, picked)
		if len(cols) == 0 {
			return nil, err
		}
		for _, c := range cols {
			if ks, err = s.scanKeys(run, c); err != nil {
				return nil, err
			}
			if rows, err := s.rowsAt(run, ks, key); err != nil || len(rows) > 0 {
				return rows, err
			}
		}
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	return s.rowsAt(run, ks, key)
}

// rowsAt reads the rows of run's result that ks says are key's.
func (s *Service) rowsAt(run store.SolutionRun, ks []keyAt, key string) ([][]string, error) {
	i := sort.Search(len(ks), func(i int) bool { return ks[i].key >= key })
	if i == len(ks) || ks[i].key != key {
		return nil, nil
	}
	f, err := os.Open(s.store.RunResultPath(run))
	if err != nil {
		return nil, err
	}
	defer f.Close()
	var out [][]string
	for ; i < len(ks) && ks[i].key == key && len(out) < 1000; i++ {
		if _, err := f.Seek(ks[i].at, io.SeekStart); err != nil {
			return nil, err
		}
		cr := csv.NewReader(bufio.NewReader(f))
		cr.FieldsPerRecord, cr.LazyQuotes = -1, true
		row, err := cr.Read()
		if err != nil {
			return nil, err
		}
		out = append(out, row)
	}
	return out, nil
}

// isWorkbook reports whether b looks like an Excel workbook (a ZIP).
func isWorkbook(b []byte) bool { return bytes.HasPrefix(b, []byte("PK\x03\x04")) }

// workbookCSV reads an Excel workbook's first sheet as CSV.
func workbookCSV(b []byte) ([]byte, error) {
	f, err := excelize.OpenReader(bytes.NewReader(b))
	if err != nil {
		return nil, errors.New("it isn't an Excel workbook")
	}
	defer f.Close()
	sheets := f.GetSheetList()
	if len(sheets) == 0 {
		return nil, errors.New("it has no sheets")
	}
	rows, err := f.Rows(sheets[0])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out bytes.Buffer
	cw := csv.NewWriter(&out)
	width := -1
	for rows.Next() {
		row, err := rows.Columns()
		if err != nil {
			return nil, err
		}
		if width < 0 {
			if len(row) == 0 {
				continue // blank rows above the header
			}
			width = len(row)
		}
		for len(row) < width {
			row = append(row, "")
		}
		cw.Write(row)
		if out.Len() > maxCSVBytes {
			return nil, fmt.Errorf("it's bigger than %d MB as a table", maxCSVBytes>>20)
		}
	}
	cw.Flush()
	if width < 0 {
		return nil, errors.New("its first sheet is empty")
	}
	return out.Bytes(), cw.Error()
}

// plainNumber matches a cell that is a number to an app: no leading
// zeros, which an id like 007 keeps as text.
var plainNumber = regexp.MustCompile(`^-?(0|[1-9][0-9]*)(\.[0-9]+)?$`)

// jsonValue is a cell as JSON: a number when it is one, else text.
func jsonValue(v string) any {
	if plainNumber.MatchString(v) && len(v) < 16 {
		return json.Number(v)
	}
	return v
}

// resultFormats are the formats a result downloads in.
var resultFormats = map[string]string{
	"csv":  "text/csv; charset=utf-8",
	"json": "application/json",
	"xlsx": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
	"pdf":  "application/pdf",
}

// maxExcelRows is how many rows a sheet holds, after its header.
const maxExcelRows = 1_048_575

// maxReportRows is how many rows a PDF report lists.
const maxReportRows = 1000

// openCSV opens a result file, returning its header and rows.
func openCSV(path string) (*os.File, []string, rowSource, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, nil, nil, err
	}
	cr := csv.NewReader(bufio.NewReaderSize(f, 1<<16))
	cr.FieldsPerRecord, cr.LazyQuotes = -1, true
	header, err := cr.Read()
	if err != nil {
		f.Close()
		return nil, nil, nil, err
	}
	return f, header, csvRows(cr), nil
}

// writeJSON writes rows as a JSON array of objects, by column name.
func writeJSON(w io.Writer, header []string, next rowSource) error {
	bw := bufio.NewWriterSize(w, 1<<16)
	bw.WriteByte('[')
	enc := json.NewEncoder(bw)
	first := true
	for {
		row, err := next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return err
		}
		if !first {
			bw.WriteByte(',')
		}
		first = false
		bw.WriteString("\n")
		obj := make(orderedRow, 0, len(header))
		for i, h := range header {
			obj = append(obj, [2]any{h, jsonValue(cell(row, i))})
		}
		if err := enc.Encode(obj); err != nil {
			return err
		}
	}
	bw.WriteString("]\n")
	return bw.Flush()
}

// orderedRow is a JSON object that keeps its columns' order.
type orderedRow [][2]any

func (o orderedRow) MarshalJSON() ([]byte, error) {
	var b bytes.Buffer
	b.WriteByte('{')
	for i, kv := range o {
		if i > 0 {
			b.WriteByte(',')
		}
		k, _ := json.Marshal(kv[0])
		v, err := json.Marshal(kv[1])
		if err != nil {
			return nil, err
		}
		b.Write(k)
		b.WriteByte(':')
		b.Write(v)
	}
	b.WriteByte('}')
	return b.Bytes(), nil
}

// writeExcel writes rows as an Excel workbook with one sheet.
func writeExcel(w io.Writer, sheet string, header []string, next rowSource) error {
	f := excelize.NewFile()
	defer f.Close()
	sheet = excelSheetName(sheet)
	if err := f.SetSheetName("Sheet1", sheet); err != nil {
		return err
	}
	sw, err := f.NewStreamWriter(sheet)
	if err != nil {
		return err
	}
	bold, err := f.NewStyle(&excelize.Style{
		Font: &excelize.Font{Bold: true, Color: "FFFFFF"},
		Fill: excelize.Fill{Type: "pattern", Pattern: 1, Color: []string{"2F6FDE"}},
	})
	if err != nil {
		return err
	}
	widths := make([]int, len(header))
	cells := make([]any, len(header))
	for i, h := range header {
		cells[i] = excelize.Cell{StyleID: bold, Value: h}
		widths[i] = max(10, len([]rune(h))+2)
	}
	if err := sw.SetPanes(&excelize.Panes{Freeze: true, YSplit: 1, TopLeftCell: "A2", ActivePane: "bottomLeft"}); err != nil {
		return err
	}
	// Column widths must come before the rows.
	for i, wd := range widths {
		if err := sw.SetColWidth(i+1, i+1, float64(min(wd, 40))); err != nil {
			return err
		}
	}
	if err := sw.SetRow("A1", cells); err != nil {
		return err
	}
	n := 1
	for {
		row, err := next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return err
		}
		if n > maxExcelRows {
			return fmt.Errorf("the result has more rows than Excel holds (%d); download it as CSV", maxExcelRows)
		}
		n++
		vals := make([]any, len(header))
		for i := range header {
			v := cell(row, i)
			if plainNumber.MatchString(v) && len(v) < 16 {
				if x, err := strconv.ParseFloat(v, 64); err == nil {
					vals[i] = x
					continue
				}
			}
			vals[i] = v
		}
		ref, _ := excelize.CoordinatesToCellName(1, n)
		if err := sw.SetRow(ref, vals); err != nil {
			return err
		}
	}
	if err := sw.Flush(); err != nil {
		return err
	}
	if n > 1 {
		last, _ := excelize.CoordinatesToCellName(len(header), n)
		if err := f.AutoFilter(sheet, "A1:"+last, nil); err != nil {
			return err
		}
	}
	return f.Write(w)
}

// excelSheetName makes a name Excel takes for a sheet.
func excelSheetName(name string) string {
	name = strings.Map(func(r rune) rune {
		if strings.ContainsRune(`[]:*?/\`, r) {
			return ' '
		}
		return r
	}, name)
	name = strings.TrimSpace(name)
	if r := []rune(name); len(r) > 31 {
		name = string(r[:31])
	}
	if name == "" {
		return "Result"
	}
	return name
}

// report describes a result for a PDF.
type report struct {
	title, about, shape string
	run                 store.SolutionRun
	header              []string
	// bar is the column whose numbers get a bar, or -1.
	bar int
}

// pdf colours.
var (
	pdfInk   = gpdfstyle.Color{R: 0.13, G: 0.15, B: 0.2}
	pdfMuted = gpdfstyle.Color{R: 0.42, G: 0.45, B: 0.5}
	pdfHead  = gpdfstyle.Color{R: 0.91, G: 0.94, B: 0.99}
	pdfAlt   = gpdfstyle.Color{R: 0.97, G: 0.97, B: 0.98}
)

// pdfText keeps text the standard PDF fonts can show.
func pdfText(s string) string {
	return strings.Map(func(r rune) rune {
		switch {
		case r == '×':
			return 'x'
		case r == '÷':
			return '/'
		case r == '–' || r == '—':
			return '-'
		case r == '’' || r == '‘':
			return '\''
		case r == '“' || r == '”':
			return '"'
		case r < 32:
			return ' '
		case r > 255:
			return '?'
		}
		return r
	}, s)
}

// barPNG is a bar filled share of the way, as a PNG.
func barPNG(share float64) []byte {
	const w, h = 120, 10
	img := image.NewNRGBA(image.Rect(0, 0, w, h))
	fill := int(share * w)
	for x := range w {
		for y := range h {
			c := color.NRGBA{R: 232, G: 236, B: 244, A: 255}
			if x < fill {
				c = color.NRGBA{R: 47, G: 111, B: 222, A: 255}
			}
			img.SetNRGBA(x, y, c)
		}
	}
	var b bytes.Buffer
	png.Encode(&b, img)
	return b.Bytes()
}

// writeReport writes rows as a PDF report: what the solution is, how the
// run went, and the result as a table, with bars for its main numbers.
func writeReport(w io.Writer, rp report, next rowSource) error {
	cols := len(rp.header)
	show := make([]int, 0, 8)
	if rp.bar >= 0 {
		show = append(show, 0)
		if rp.bar != 0 {
			show = append(show, rp.bar)
		}
	}
	for i := range cols {
		if len(show) >= 8 {
			break
		}
		if !slices.Contains(show, i) && rp.header[i] != colProblem {
			show = append(show, i)
		}
	}
	slices.Sort(show)
	landscape := len(show) > 4
	width, height := 595.0, 842.0
	if landscape {
		width, height = height, width
	}
	b := doc.New().Title(pdfText(rp.title)).PageSize(width, height)
	b.AddPage()
	f := b.Flow(doc.FlowOptions{Margin: 40})
	f.Color(pdfInk).Heading(pdfText(rp.title), 2)
	f.Size(10).Color(pdfMuted)
	if rp.about != "" {
		f.Paragraph(pdfText(rp.about))
	}
	when := rp.run.Ended
	if when.IsZero() {
		when = time.Now()
	}
	f.Paragraph(pdfText(fmt.Sprintf("%s. %d rows read, %d in the result. Made %s.",
		strings.ToUpper(rp.shape[:1])+rp.shape[1:], rp.run.Rows, rp.run.Results, when.UTC().Format("2 Jan 2006 15:04 UTC"))))
	if rp.run.Failed > 0 {
		f.Paragraph(pdfText(fmt.Sprintf("%d rows had a question that couldn't be answered.", rp.run.Failed)))
	}
	f.Space(6)
	var rows [][]string
	top := 0.0
	for len(rows) < maxReportRows {
		row, err := next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return err
		}
		rows = append(rows, row)
		if rp.bar >= 0 {
			if v, ok := number(cell(row, rp.bar)); ok && v > top {
				top = v
			}
		}
	}
	n := len(show)
	if rp.bar >= 0 && top > 0 {
		n++
	}
	f.Size(8).Color(pdfInk)
	t := f.Table(n).WithHeaderFillColor(pdfHead).WithAlternateRowColor(pdfAlt).AllowPageBreak()
	head := make([]doc.TableCellSpec, 0, n)
	for _, i := range show {
		head = append(head, doc.TableCellSpec{Text: pdfText(rp.header[i]), IsHeader: true, Scope: "Col"})
	}
	if n > len(show) {
		head = append(head, doc.TableCellSpec{Text: "", IsHeader: true, Scope: "Col"})
	}
	t.HeaderSpec(head...)
	for _, row := range rows {
		cells := make([]doc.TableCellSpec, 0, n)
		for _, i := range show {
			cells = append(cells, doc.TableCellSpec{Text: pdfText(cell(row, i))})
		}
		if n > len(show) {
			share := 0.0
			if v, ok := number(cell(row, rp.bar)); ok && v > 0 {
				share = v / top
			}
			cells = append(cells, doc.TableCellSpec{Image: &doc.TableCellImageSpec{Raw: barPNG(share), WidthPt: 90, HeightPt: 7}})
		}
		t.RowSpec(cells...)
	}
	f = t.Done()
	if rp.run.Results > int64(len(rows)) {
		f.Space(6).Size(9).Color(pdfMuted).Paragraph(pdfText(fmt.Sprintf("The first %d of %d rows. Download the result as CSV or Excel for all of them.", len(rows), rp.run.Results)))
	}
	if len(rows) == 0 {
		f.Size(10).Color(pdfMuted).Paragraph("The result has no rows.")
	}
	return f.End().BuildTo(w)
}

// serveResult writes one of a run's files in a format: its result, or,
// when all, every row with all its answers.
func (s *Service) serveResult(w io.Writer, set func(contentType, name string), sol store.Solution, run store.SolutionRun, all bool, format string) error {
	path := s.store.RunResultPath(run)
	name := downloadName(sol.Name)
	if all {
		path, name = s.store.RunAllPath(run), name+"-all-answers"
	}
	file, header, next, err := openCSV(path)
	if err != nil {
		return connect.NewError(connect.CodeNotFound, errors.New("These results were removed; run it again."))
	}
	defer file.Close()
	set(resultFormats[format], name+"."+format)
	switch format {
	case "json":
		return writeJSON(w, header, next)
	case "xlsx":
		return writeExcel(w, sol.Name, header, next)
	case "pdf":
		rp := report{title: sol.Name, about: sol.About, run: run, header: header, bar: -1}
		r := sol.Steps.Result
		rp.shape = shapeNames[cmpOr(r.Shape, store.ShapeTable)]
		if !all {
			switch r.Shape {
			case store.ShapeSummary:
				rp.bar = 1
			case store.ShapeRanked:
				rp.bar = slices.IndexFunc(header, func(h string) bool { return strings.EqualFold(h, r.By) })
			}
		}
		if all {
			rp.shape = "every row with all its answers"
		}
		return writeReport(w, rp, next)
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return err
	}
	_, err = io.Copy(w, file)
	return err
}
