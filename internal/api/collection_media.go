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
	"errors"
	"fmt"
	"image"
	"image/jpeg"
	"math"
	"mime"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/docread"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Recordings and photos in collections. A recording added to a documents
// collection is written down by the collection's speech model, then cut
// into passages that know when they were said. A photo collection's
// embedding model is a photo search model: each photo is one passage,
// its embedding the photo's, found by the embedding of a few words.

const (
	// MaxThumbnails bounds one GetThumbnails request.
	MaxThumbnails = 100
	// thumbSide is the longer side of a photo's thumbnail.
	thumbSide = 320
	// MaxSortLabels bounds the labels photos are sorted into.
	MaxSortLabels = 64
)

// collectionSpeech returns the speech model with id for a collection's
// recordings, or no model for "".
func (s *Service) collectionSpeech(ctx context.Context, id string) (store.Model, error) {
	if id == "" {
		return store.Model{}, nil
	}
	m, err := s.get(ctx, id)
	if err != nil {
		return store.Model{}, err
	}
	if err := s.checkMedia(m, arch.Transcript); err != nil {
		return store.Model{}, err
	}
	return m, nil
}

// hear writes down recording rec with collection c's speech model, in the
// stretches it was said, or says in plain words why it couldn't.
func (s *Service) hear(ctx context.Context, c store.Collection, rec []byte) ([]docread.Said, string) {
	if c.SpeechModelID == "" {
		return nil, "The collection has no model that writes down recordings; choose one in its settings and add it again."
	}
	m, err := s.store.Get(ctx, c.SpeechModelID)
	if err != nil {
		return nil, "The model that writes down the collection's recordings is gone; choose another in its settings and add it again."
	}
	if err := s.checkMedia(m, arch.Transcript); err != nil {
		return nil, connectMessage(err)
	}
	h, err := s.Listen(ctx, m, rec, "", false)
	if err != nil {
		if ctx.Err() != nil {
			return nil, "stopped"
		}
		return nil, "It couldn't be written down: " + connectMessage(err)
	}
	out := make([]docread.Said, len(h.Segments))
	for i, p := range h.Segments {
		out[i] = docread.Said{Start: p.Start, End: p.End, Text: p.Text}
	}
	return out, ""
}

// readPhoto makes a photo's passage: its embedding, and its name as its
// text, so its words can be found too. It keeps a thumbnail to show it by.
func (s *Service) readPhoto(ctx context.Context, c store.Collection, m store.Model, d store.Document, data []byte) ([]store.Passage, string) {
	if err := s.checkMedia(m, arch.Matches); err != nil {
		return nil, connectMessage(err)
	}
	img, err := decodePhoto(data)
	if err != nil {
		return nil, fmt.Sprintf("It isn't a JPG, PNG or GIF photo of at most %d megapixels that the server can read.", 50)
	}
	have, err := s.store.CollectionPassages(ctx, c.ID)
	if err != nil {
		return nil, "Something went wrong on the server; add it again."
	}
	if have+1 > store.MaxPassages {
		return nil, fmt.Sprintf("The collection holds %d photos, the most it can; make another collection for more.", store.MaxPassages)
	}
	var vec [][]float32
	err = s.cache.PhotoModel(ctx, m.ID, m.WeightsVersion(), s.weightsOf(m), func(p *runtime.Photos) error {
		vec, err = p.EmbedImages(ctx, []image.Image{img})
		return err
	})
	if err != nil {
		if ctx.Err() != nil {
			return nil, "stopped"
		}
		return nil, "It couldn't be looked at: " + connectMessage(s.mediaError(ctx, err))
	}
	var thumb bytes.Buffer
	if err := jpeg.Encode(&thumb, shrinkTo(img, thumbSideFor(img)), &jpeg.Options{Quality: 80}); err == nil {
		if err := s.store.SaveThumbnail(d.CollectionID, d.ID, thumb.Bytes()); err != nil {
			s.log.WarnContext(ctx, "documents: thumbnail", "document_id", d.ID, "error", err)
		}
	}
	return []store.Passage{{Number: 1, Text: photoWords(d.Name), Vector: quantize(vec[0])}}, ""
}

// thumbSideFor is the shorter side that makes img's longer side
// thumbSide.
func thumbSideFor(img image.Image) int {
	r := img.Bounds()
	long, short := max(r.Dx(), r.Dy()), min(r.Dx(), r.Dy())
	return max(1, short*thumbSide/max(long, 1))
}

// photoWords are the words of a photo's file name, as its passage's text:
// "red-dress_2.jpg" is "red dress 2".
func photoWords(name string) string {
	name = strings.TrimSuffix(name, filepath.Ext(name))
	return cmp.Or(strings.Join(strings.FieldsFunc(name, func(r rune) bool { return r == '-' || r == '_' || r == '.' || r == ' ' }), " "), name)
}

// photoVectors returns the unit-length embeddings of a photo collection's
// photos in memory, in the order of ix.passages.
func photoVectors(ix *index) [][]float32 {
	out := make([][]float32, len(ix.passages))
	for i, p := range ix.passages {
		v := make([]float32, len(p.vec))
		if p.norm > 0 {
			for k, x := range p.vec {
				v[k] = float32(x) / p.norm
			}
		}
		out[i] = v
	}
	return out
}

// photoModel returns photo collection c's model, ready to ask.
func (s *Service) photoModel(ctx context.Context, c store.Collection) (store.Model, error) {
	m, err := s.mediaModel(ctx, c.EmbeddingModelID, arch.Matches)
	if connect.CodeOf(err) == connect.CodeNotFound {
		return store.Model{}, connect.NewError(connect.CodeFailedPrecondition, errors.New("The photo search model of "+c.Name+" is gone."))
	}
	return m, err
}

// searchPhotos returns up to n of photo collection c's photos that best
// fit query, best first, scored by similarity.
func (s *Service) searchPhotos(ctx context.Context, c store.Collection, query string, n int) ([]store.Passage, error) {
	if utf8.RuneCountInString(query) > maxMatchText {
		return nil, invalid("Describe the photo in at most %d characters; the model reads a short phrase.", maxMatchText)
	}
	m, err := s.photoModel(ctx, c)
	if err != nil {
		return nil, err
	}
	ix, err := s.loadIndex(ctx, c)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if len(ix.passages) == 0 {
		return nil, nil
	}
	var q [][]float32
	err = s.cache.PhotoModel(ctx, m.ID, m.WeightsVersion(), s.weightsOf(m), func(p *runtime.Photos) error {
		q, err = p.EmbedTexts(ctx, []string{query})
		return err
	})
	if err != nil {
		return nil, s.mediaError(ctx, err)
	}
	hits := make([]scored, 0, len(ix.passages))
	for i := range ix.passages {
		p := &ix.passages[i]
		if len(p.vec) != len(q[0]) || p.norm == 0 {
			continue
		}
		var dot float32
		for k, x := range p.vec {
			dot += float32(x) * q[0][k]
		}
		hits = append(hits, scored{p.ID, float64(dot / p.norm)})
	}
	hits = top(hits, n)
	byID := make(map[string]*indexed, len(ix.passages))
	for i := range ix.passages {
		byID[ix.passages[i].ID] = &ix.passages[i]
	}
	out := make([]store.Passage, 0, len(hits))
	for _, h := range hits {
		hit := byID[h.id].Passage
		hit.DocumentName, hit.Score = ix.docs[hit.DocumentID], math.Round(h.score*1e4)/1e4
		out = append(out, hit)
	}
	return out, nil
}

// SortPhotos gives each photo of a photo collection the label that fits
// it best.
func (s *Service) SortPhotos(ctx context.Context, req *connect.Request[mimirv1.SortPhotosRequest]) (*connect.Response[mimirv1.SortPhotosResponse], error) {
	msg := req.Msg
	c, err := s.getCollection(ctx, msg.GetCollectionId())
	if err != nil {
		return nil, err
	}
	if !c.Photos() {
		return nil, invalid("%s holds documents; only photos are sorted into labels.", c.Name)
	}
	labels := make([]string, 0, len(msg.GetLabels()))
	for _, l := range msg.GetLabels() {
		l = strings.TrimSpace(l)
		switch {
		case l == "":
			return nil, invalid("A label can't be empty.")
		case !utf8.ValidString(l):
			return nil, invalid("Labels must be valid text.")
		case utf8.RuneCountInString(l) > maxMatchText:
			return nil, invalid("A label can be at most %d characters; the model reads a short phrase.", maxMatchText)
		}
		labels = append(labels, l)
	}
	if len(labels) < 2 || len(labels) > MaxSortLabels {
		return nil, invalid("Give between 2 and %d labels to sort the photos into.", MaxSortLabels)
	}
	m, err := s.photoModel(ctx, c)
	if err != nil {
		return nil, err
	}
	ix, err := s.loadIndex(ctx, c)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	start := time.Now()
	var chances [][]float64
	err = s.cache.PhotoModel(ctx, m.ID, m.WeightsVersion(), s.weightsOf(m), func(p *runtime.Photos) error {
		chances, err = p.Sort(ctx, photoVectors(ix), labels)
		return err
	})
	if err != nil {
		return nil, s.mediaError(ctx, err)
	}
	out := &mimirv1.SortPhotosResponse{}
	for i, p := range ix.passages {
		best := 0
		for j, ch := range chances[i] {
			if ch > chances[i][best] {
				best = j
			}
		}
		out.Photos = append(out.Photos, &mimirv1.SortedPhoto{DocumentId: p.DocumentID, DocumentName: ix.docs[p.DocumentID], Label: int32(best), Chance: float32(chances[i][best])})
	}
	slices.SortFunc(out.Photos, func(a, b *mimirv1.SortedPhoto) int {
		return cmp.Or(strings.Compare(a.DocumentName, b.DocumentName), strings.Compare(a.DocumentId, b.DocumentId))
	})
	out.DurationMicros = time.Since(start).Microseconds()
	return connect.NewResponse(out), nil
}

// GetDocumentFile returns a document's file as it was added.
func (s *Service) GetDocumentFile(ctx context.Context, req *connect.Request[mimirv1.GetDocumentFileRequest]) (*connect.Response[mimirv1.GetDocumentFileResponse], error) {
	d, _, err := s.getDocument(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	data, err := os.ReadFile(s.store.DocumentPath(d.CollectionID, d.ID))
	if errors.Is(err, os.ErrNotExist) {
		return nil, connect.NewError(connect.CodeNotFound, errors.New("The document's file is gone."))
	} else if err != nil {
		return nil, s.internal(ctx, err)
	}
	return connect.NewResponse(&mimirv1.GetDocumentFileResponse{Name: d.Name, ContentType: contentType(d.Name), Data: data}), nil
}

// contentType is a file's media type by its name.
func contentType(name string) string {
	ext := strings.ToLower(filepath.Ext(name))
	switch ext {
	case ".mp3":
		return "audio/mpeg"
	case ".wav":
		return "audio/wav"
	case ".md", ".markdown":
		return "text/markdown; charset=utf-8"
	}
	if t := mime.TypeByExtension(ext); t != "" {
		return t
	}
	return "application/octet-stream"
}

// GetThumbnails returns the thumbnails of photos.
func (s *Service) GetThumbnails(ctx context.Context, req *connect.Request[mimirv1.GetThumbnailsRequest]) (*connect.Response[mimirv1.GetThumbnailsResponse], error) {
	ids := req.Msg.GetDocumentIds()
	if len(ids) > MaxThumbnails {
		return nil, invalid("Ask for at most %d thumbnails at once.", MaxThumbnails)
	}
	out := &mimirv1.GetThumbnailsResponse{}
	seen := map[string]bool{}
	for _, id := range ids {
		if seen[id] {
			continue
		}
		seen[id] = true
		d, _, err := s.getDocument(ctx, id)
		if connect.CodeOf(err) == connect.CodeNotFound {
			continue
		} else if err != nil {
			return nil, err
		}
		jpg, err := os.ReadFile(s.store.ThumbnailPath(d.CollectionID, d.ID))
		if err != nil {
			continue // not read yet, or not a photo
		}
		out.Thumbnails = append(out.Thumbnails, &mimirv1.Thumbnail{DocumentId: d.ID, Jpg: jpg})
	}
	return connect.NewResponse(out), nil
}

// clock writes seconds as m:ss, or h:mm:ss from an hour.
func clock(seconds float64) string {
	t := int(seconds)
	if t >= 3600 {
		return fmt.Sprintf("%d:%02d:%02d", t/3600, t/60%60, t%60)
	}
	return fmt.Sprintf("%d:%02d", t/60, t%60)
}
