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

package server_test

import (
	"bytes"
	"context"
	"encoding/json"
	"image/color"
	"io"
	"mime/multipart"
	"net/http"
	"os"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// TestRecordingsInCollections adds recordings to a documents collection,
// which its speech model writes down into passages that know when they
// were said.
func TestRecordingsInCollections(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)
	docs := mimirv1connect.NewDocumentServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(c.jar))
	runDocuments(t)
	lm := longLanguageModel(t, c, "Tiny Llama")
	whisper, err := c.models.CreateModel(ctx, connect.NewRequest(&mimirv1.CreateModelRequest{Name: "Whisper", Architecture: "mim", Weights: fixture(t, "tiny-whisper.zip")}))
	if err != nil {
		t.Fatal(err)
	}
	speech := whisper.Msg.GetModel()

	// A collection without a speech model turns recordings down, until
	// one is chosen.
	res, err := docs.CreateCollection(ctx, connect.NewRequest(&mimirv1.CreateCollectionRequest{Name: "Calls", EmbeddingModelId: lm.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	col := res.Msg.GetCollection()
	if col.GetKind() != "documents" || col.GetSpeechModelId() != "" {
		t.Fatalf("collection %v", col)
	}
	if _, err := docs.AddDocument(ctx, connect.NewRequest(&mimirv1.AddDocumentRequest{CollectionId: col.GetId(), Name: "call.wav", Data: tone(t, 3, 16000)})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "writes down recordings") {
		t.Fatalf("a recording without a speech model: %v", err)
	}
	if _, err := docs.UpdateCollection(ctx, connect.NewRequest(&mimirv1.UpdateCollectionRequest{Id: col.GetId(), Name: "Calls", SpeechModelId: &lm.Id})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("a language model as the speech model: %v", err)
	}
	up, err := docs.UpdateCollection(ctx, connect.NewRequest(&mimirv1.UpdateCollectionRequest{Id: col.GetId(), Name: "Calls", SpeechModelId: &speech.Id}))
	if err != nil {
		t.Fatal(err)
	}
	if got := up.Msg.GetCollection(); got.GetSpeechModelId() != speech.GetId() || got.GetSpeechModelName() != "Whisper" || got.GetLanguageModelId() != lm.GetId() {
		t.Fatalf("updated %v", got)
	}
	// Leaving speech_model_id out keeps it.
	if up, err := docs.UpdateCollection(ctx, connect.NewRequest(&mimirv1.UpdateCollectionRequest{Id: col.GetId(), Name: "Calls"})); err != nil || up.Msg.GetCollection().GetSpeechModelId() != speech.GetId() {
		t.Fatalf("kept: %v %v", err, up)
	}
	if _, err := docs.AddDocument(ctx, connect.NewRequest(&mimirv1.AddDocumentRequest{CollectionId: col.GetId(), Name: "photo.png", Data: photo(t, color.White, 8, 8)})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "photo collection") {
		t.Errorf("a photo in a documents collection: %v", err)
	}

	mp3, err := os.ReadFile("../runtime/testdata/tone.mp3")
	if err != nil {
		t.Fatal(err)
	}
	for _, f := range []struct {
		name    string
		data    []byte
		seconds float64
	}{{"call.wav", tone(t, 3, 44100), 3}, {"memo.mp3", mp3, 1.6}} {
		added, err := docs.AddDocument(ctx, connect.NewRequest(&mimirv1.AddDocumentRequest{CollectionId: col.GetId(), Name: f.name, Data: f.data}))
		if err != nil {
			t.Fatal(err)
		}
		if added.Msg.GetDocument().GetKind() != "audio" {
			t.Errorf("%s: kind %q", f.name, added.Msg.GetDocument().GetKind())
		}
		d := waitDocument(t, docs, added.Msg.GetDocument().GetId())
		// The tiny model writes down a tone as it likes, sometimes as
		// nothing at all.
		if d.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
			if !strings.Contains(d.GetError(), "Nothing is said") {
				t.Fatalf("%s: %v", f.name, d.GetError())
			}
			continue
		}
		got, err := docs.GetDocument(ctx, connect.NewRequest(&mimirv1.GetDocumentRequest{Id: d.GetId(), Passages: true}))
		if err != nil {
			t.Fatal(err)
		}
		ps := got.Msg.GetPassages()
		if int64(len(ps)) != d.GetPassages() || len(ps) == 0 {
			t.Fatalf("%s: %d passages of %d", f.name, len(ps), d.GetPassages())
		}
		for i, p := range ps {
			if p.GetNumber() != int32(i+1) || p.GetEndSeconds() <= 0 || p.GetEndSeconds() > f.seconds+0.01 || p.GetStartSeconds() > p.GetEndSeconds() || p.GetText() == "" {
				t.Errorf("%s: passage %v", f.name, p)
			}
		}
		file, err := docs.GetDocumentFile(ctx, connect.NewRequest(&mimirv1.GetDocumentFileRequest{Id: d.GetId()}))
		if err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(file.Msg.GetData(), f.data) || !strings.HasPrefix(file.Msg.GetContentType(), "audio/") {
			t.Errorf("%s: file of %d bytes, %q", f.name, len(file.Msg.GetData()), file.Msg.GetContentType())
		}
	}
}

// TestPhotoCollections finds photos by words and sorts them into labels.
func TestPhotoCollections(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)
	docs := mimirv1connect.NewDocumentServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(c.jar))
	runDocuments(t)
	lm := longLanguageModel(t, c, "Tiny Llama")
	clip, err := c.models.CreateModel(ctx, connect.NewRequest(&mimirv1.CreateModelRequest{Name: "CLIP", Architecture: "photo-search", Weights: fixture(t, "tiny-clip.zip")}))
	if err != nil {
		t.Fatal(err)
	}
	pm := clip.Msg.GetModel()

	for _, bad := range []*mimirv1.CreateCollectionRequest{
		{Name: "Photos", Kind: "photos", EmbeddingModelId: lm.GetId()},
		{Name: "Photos", Kind: "photos", EmbeddingModelId: pm.GetId(), LanguageModelId: lm.GetId()},
		{Name: "Photos", Kind: "videos", EmbeddingModelId: pm.GetId()},
		{Name: "Photos", EmbeddingModelId: pm.GetId()},
	} {
		if _, err := docs.CreateCollection(ctx, connect.NewRequest(bad)); code(err) != connect.CodeInvalidArgument {
			t.Errorf("CreateCollection(%v): %v", bad, err)
		}
	}
	res, err := docs.CreateCollection(ctx, connect.NewRequest(&mimirv1.CreateCollectionRequest{Name: "Shop photos", Kind: "photos", EmbeddingModelId: pm.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	col := res.Msg.GetCollection()
	if col.GetKind() != "photos" || col.GetEmbeddingModelName() != "CLIP" || col.GetLanguageModelId() != "" {
		t.Fatalf("collection %v", col)
	}
	if _, err := docs.AddDocument(ctx, connect.NewRequest(&mimirv1.AddDocumentRequest{CollectionId: col.GetId(), Name: "notes.txt", Data: []byte("hello")})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "isn't a photo") {
		t.Errorf("text in a photo collection: %v", err)
	}
	red := photo(t, color.RGBA{200, 30, 30, 255}, 640, 480)
	var ids []string
	for _, p := range []struct {
		name string
		data []byte
	}{{"red-dress.png", red}, {"blue_shirt.png", photo(t, color.RGBA{30, 30, 200, 255}, 40, 60)}, {"broken.png", []byte("not a photo")}} {
		added, err := docs.AddDocument(ctx, connect.NewRequest(&mimirv1.AddDocumentRequest{CollectionId: col.GetId(), Name: p.name, Data: p.data}))
		if err != nil {
			t.Fatal(err)
		}
		d := waitDocument(t, docs, added.Msg.GetDocument().GetId())
		if p.name == "broken.png" {
			if d.GetStatus() != mimirv1.JobStatus_JOB_STATUS_FAILED || !strings.Contains(d.GetError(), "isn't a JPG") {
				t.Errorf("broken photo: %v %q", d.GetStatus(), d.GetError())
			}
			continue
		}
		if d.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || d.GetPassages() != 1 || d.GetKind() != "photo" {
			t.Fatalf("%s: %v", p.name, d)
		}
		ids = append(ids, d.GetId())
	}

	found, err := docs.Search(ctx, connect.NewRequest(&mimirv1.SearchRequest{CollectionId: col.GetId(), Query: "a red dress", Limit: 60}))
	if err != nil {
		t.Fatal(err)
	}
	if ps := found.Msg.GetPassages(); len(ps) != 2 || ps[0].GetScore() < ps[1].GetScore() || ps[0].GetScore() > 1 || ps[1].GetScore() < -1 {
		t.Fatalf("found %v", ps)
	}
	if _, err := docs.Search(ctx, connect.NewRequest(&mimirv1.SearchRequest{CollectionId: col.GetId(), Query: "a", Limit: 61})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("61 photos: %v", err)
	}

	thumbs, err := docs.GetThumbnails(ctx, connect.NewRequest(&mimirv1.GetThumbnailsRequest{DocumentIds: append(ids, ids[0], "0190f1f2-0000-7000-8000-000000000000")}))
	if err != nil {
		t.Fatal(err)
	}
	if len(thumbs.Msg.GetThumbnails()) != 2 {
		t.Fatalf("%d thumbnails", len(thumbs.Msg.GetThumbnails()))
	}
	for _, th := range thumbs.Msg.GetThumbnails() {
		if !bytes.HasPrefix(th.GetJpg(), []byte{0xff, 0xd8}) || len(th.GetJpg()) > 64<<10 {
			t.Errorf("thumbnail of %d bytes", len(th.GetJpg()))
		}
	}
	file, err := docs.GetDocumentFile(ctx, connect.NewRequest(&mimirv1.GetDocumentFileRequest{Id: ids[0]}))
	if err != nil || !bytes.Equal(file.Msg.GetData(), red) || file.Msg.GetContentType() != "image/png" {
		t.Errorf("file: %v", err)
	}

	sorted, err := docs.SortPhotos(ctx, connect.NewRequest(&mimirv1.SortPhotosRequest{CollectionId: col.GetId(), Labels: []string{"a dress", " a shirt "}}))
	if err != nil {
		t.Fatal(err)
	}
	if ps := sorted.Msg.GetPhotos(); len(ps) != 2 || ps[0].GetDocumentName() != "blue_shirt.png" {
		t.Fatalf("sorted %v", ps)
	} else {
		for _, p := range ps {
			if p.GetLabel() < 0 || p.GetLabel() > 1 || p.GetChance() < 0.5 || p.GetChance() > 1 {
				t.Errorf("sorted %v", p)
			}
		}
	}
	for _, labels := range [][]string{{"one"}, {"a", ""}} {
		if _, err := docs.SortPhotos(ctx, connect.NewRequest(&mimirv1.SortPhotosRequest{CollectionId: col.GetId(), Labels: labels})); code(err) != connect.CodeInvalidArgument {
			t.Errorf("labels %q: %v", labels, err)
		}
	}

	// A photo collection is searched, not asked, and apps don't see it
	// as a model.
	stream, err := docs.Ask(ctx, connect.NewRequest(&mimirv1.AskRequest{CollectionId: col.GetId(), Messages: []*mimirv1.ChatMessage{{Role: "user", Content: "red?"}}}))
	if err == nil {
		for stream.Receive() {
		}
		err = stream.Err()
	}
	if code(err) != connect.CodeFailedPrecondition {
		t.Errorf("Ask: %v", err)
	}
	list, err := docs.ListCollections(ctx, connect.NewRequest(&mimirv1.ListCollectionsRequest{}))
	if err != nil || len(list.Msg.GetCollections()) != 1 || list.Msg.GetCollections()[0].GetDocuments() != 3 {
		t.Fatalf("list: %v %v", err, list)
	}

	// Deleting a photo takes its thumbnail.
	if _, err := docs.DeleteDocument(ctx, connect.NewRequest(&mimirv1.DeleteDocumentRequest{Id: ids[0]})); err != nil {
		t.Fatal(err)
	}
	if again, err := docs.Search(ctx, connect.NewRequest(&mimirv1.SearchRequest{CollectionId: col.GetId(), Query: "a red dress"})); err != nil || len(again.Msg.GetPassages()) != 1 {
		t.Errorf("after delete: %v %v", err, again)
	}
}

// TestOpenAITranscriptions writes down recordings through the
// OpenAI-compatible API.
func TestOpenAITranscriptions(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)
	res, err := c.models.CreateModel(ctx, connect.NewRequest(&mimirv1.CreateModelRequest{Name: "Whisper Tiny", Architecture: "mim", Weights: fixture(t, "tiny-whisper.zip")}))
	if err != nil {
		t.Fatal(err)
	}
	m := res.Msg.GetModel()
	key, err := c.keys.CreateApiKey(ctx, connect.NewRequest(&mimirv1.CreateApiKeyRequest{
		Name: "app", Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, ModelIds: []string{m.GetId()}},
	}))
	if err != nil {
		t.Fatal(err)
	}
	mp3, err := os.ReadFile("../runtime/testdata/tone.mp3")
	if err != nil {
		t.Fatal(err)
	}
	send := func(path string, fields map[string]string, name string, file []byte) (int, string, []byte) {
		t.Helper()
		var b bytes.Buffer
		w := multipart.NewWriter(&b)
		for k, v := range fields {
			w.WriteField(k, v)
		}
		if file != nil {
			fw, _ := w.CreateFormFile("file", name)
			fw.Write(file)
		}
		w.Close()
		req, _ := http.NewRequest("POST", srv.URL+path, &b)
		req.Header.Set("Authorization", "Bearer "+key.Msg.GetSecret())
		req.Header.Set("Content-Type", w.FormDataContentType())
		res, err := srv.Client().Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		body, _ := io.ReadAll(res.Body)
		return res.StatusCode, res.Header.Get("Content-Type"), body
	}

	status, _, body := send("/v1/audio/transcriptions", map[string]string{"model": "whisper-tiny"}, "call.wav", tone(t, 2, 16000))
	var v map[string]any
	if json.Unmarshal(body, &v); status != 200 || v["text"] == nil {
		t.Fatalf("json: %d %s", status, body)
	}
	status, _, body = send("/v1/audio/transcriptions", map[string]string{"model": m.GetId(), "response_format": "verbose_json", "language": "en"}, "memo.mp3", mp3)
	v = nil
	if json.Unmarshal(body, &v); status != 200 || v["task"] != "transcribe" || v["language"] != "en" || v["duration"].(float64) < 1.5 {
		t.Fatalf("verbose_json: %d %s", status, body)
	}
	status, typ, body := send("/v1/audio/translations", map[string]string{"model": "whisper-tiny", "response_format": "vtt"}, "call.wav", tone(t, 2, 16000))
	if status != 200 || typ != "text/vtt; charset=utf-8" || !strings.HasPrefix(string(body), "WEBVTT\n") {
		t.Fatalf("vtt: %d %q %s", status, typ, body)
	}
	status, typ, _ = send("/v1/audio/transcriptions", map[string]string{"model": "whisper-tiny", "response_format": "srt"}, "call.wav", tone(t, 2, 16000))
	if status != 200 || !strings.HasPrefix(typ, "application/x-subrip") {
		t.Fatalf("srt: %d %q", status, typ)
	}

	for _, tc := range []struct {
		fields map[string]string
		name   string
		file   []byte
		status int
		want   string
	}{
		{map[string]string{"model": "whisper-tiny"}, "", nil, 400, "Send the recording as file"},
		{map[string]string{}, "a.wav", tone(t, 0.5, 16000), 400, "model"},
		{map[string]string{"model": "nope"}, "a.wav", tone(t, 0.5, 16000), 404, "no speech to text model called nope"},
		{map[string]string{"model": "whisper-tiny"}, "voice.m4a", []byte("not audio"), 400, "ffmpeg"},
		{map[string]string{"model": "whisper-tiny", "response_format": "xml"}, "a.wav", tone(t, 0.5, 16000), 400, "response_format"},
	} {
		status, _, body := send("/v1/audio/transcriptions", tc.fields, tc.name, tc.file)
		if status != tc.status || !strings.Contains(string(body), tc.want) {
			t.Errorf("%v: %d %s, want %d %q", tc.fields, status, body, tc.status, tc.want)
		}
	}
}
