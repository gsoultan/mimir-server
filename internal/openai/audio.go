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

package openai

import (
	"errors"
	"fmt"
	"io"
	"net/http"
	"strings"

	"github.com/gsoultan/mimir-server/internal/api"
)

// maxRecordingBody bounds a request to write down a recording: the
// recording and the form around it.
const maxRecordingBody = api.MaxDocumentBytes + 1<<20

// Speech to text, as OpenAI's /v1/audio/transcriptions and
// /v1/audio/translations take it: a multipart form with the recording as
// file and the model's API name or id as model. Recordings are WAV or
// MP3; OpenAI's other formats (m4a, ogg, webm, flac) are turned down
// with a word on converting them. prompt and temperature are read and
// left unused: the model writes down what it hears.

func (h *handler) transcriptions(w http.ResponseWriter, r *http.Request) {
	h.listen(w, r, false)
}

func (h *handler) translations(w http.ResponseWriter, r *http.Request) {
	h.listen(w, r, true)
}

func (h *handler) listen(w http.ResponseWriter, r *http.Request, translate bool) {
	if err := r.ParseMultipartForm(32 << 20); err != nil {
		var tooBig *http.MaxBytesError
		if errors.As(err, &tooBig) {
			fail(w, http.StatusRequestEntityTooLarge, "invalid_request_error", fmt.Sprintf("The recording can be at most %d MB.", api.MaxDocumentBytes>>20))
			return
		}
		fail(w, http.StatusBadRequest, "invalid_request_error", "Send the recording as a multipart/form-data request, with the recording as file and the model as model.")
		return
	}
	defer r.MultipartForm.RemoveAll()
	format := strings.TrimSpace(r.FormValue("response_format"))
	switch format {
	case "", "json", "text", "verbose_json", "srt", "vtt":
	default:
		fail(w, http.StatusBadRequest, "invalid_request_error", fmt.Sprintf("response_format is json, text, verbose_json, srt or vtt, not %q.", format))
		return
	}
	f, fh, err := r.FormFile("file")
	if err != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", "Send the recording as file.")
		return
	}
	defer f.Close()
	rec, err := io.ReadAll(f)
	if err != nil {
		fail(w, http.StatusBadRequest, "invalid_request_error", "The recording couldn't be read.")
		return
	}
	model := strings.TrimSpace(r.FormValue("model"))
	if model == "" {
		fail(w, http.StatusBadRequest, "invalid_request_error", "Send the speech to text model's name as model.")
		return
	}
	m, err := h.svc.SpeechModel(r.Context(), model)
	if err != nil {
		h.fail(w, r, err)
		return
	}
	lang := r.FormValue("language")
	if translate {
		lang = "" // a translation is from the language heard
	}
	heard, err := h.svc.Listen(r.Context(), m, rec, lang, translate)
	if err != nil {
		if _, _, msg := describe(err); strings.Contains(msg, "isn't a WAV file") {
			fail(w, http.StatusBadRequest, "invalid_request_error", fmt.Sprintf("%s isn't a WAV or MP3 file. Convert it first, such as with: ffmpeg -i %q -ar 16000 -ac 1 recording.wav", fh.Filename, fh.Filename))
			return
		}
		h.fail(w, r, err)
		return
	}
	text := strings.TrimSpace(heard.Text())
	switch format {
	case "", "json":
		writeJSON(w, http.StatusOK, map[string]any{"text": text, "usage": map[string]any{"type": "duration", "seconds": int(heard.Seconds + 0.999)}})
	case "verbose_json":
		segments := make([]map[string]any, len(heard.Segments))
		for i, s := range heard.Segments {
			segments[i] = map[string]any{"id": i, "start": s.Start, "end": s.End, "text": s.Text}
		}
		task := "transcribe"
		if translate {
			task = "translate"
		}
		writeJSON(w, http.StatusOK, map[string]any{"task": task, "language": heard.Language, "duration": heard.Seconds, "text": text, "segments": segments})
	case "text":
		writeText(w, "text/plain; charset=utf-8", text+"\n")
	case "srt", "vtt":
		var b strings.Builder
		if format == "vtt" {
			b.WriteString("WEBVTT\n\n")
		}
		n := 0
		for _, s := range heard.Segments {
			t := strings.TrimSpace(s.Text)
			if t == "" {
				continue
			}
			n++
			if format == "srt" {
				fmt.Fprintf(&b, "%d\n%s --> %s\n%s\n\n", n, stamp(s.Start, ","), stamp(s.End, ","), t)
			} else {
				fmt.Fprintf(&b, "%s --> %s\n%s\n\n", stamp(s.Start, "."), stamp(s.End, "."), t)
			}
		}
		typ := "application/x-subrip; charset=utf-8"
		if format == "vtt" {
			typ = "text/vtt; charset=utf-8"
		}
		writeText(w, typ, b.String())
	}
}

// stamp writes seconds as hh:mm:ss followed by sep and milliseconds, as
// subtitles do.
func stamp(seconds float64, sep string) string {
	ms := int64(seconds*1000 + 0.5)
	return fmt.Sprintf("%02d:%02d:%02d%s%03d", ms/3600000, ms/60000%60, ms/1000%60, sep, ms%1000)
}

func writeText(w http.ResponseWriter, typ, s string) {
	w.Header().Set("Content-Type", typ)
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(http.StatusOK)
	io.WriteString(w, s)
}
