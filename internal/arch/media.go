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

package arch

// What the models of package mimir's audio/whisper and vision/clip read
// and answer. Both are whole-model files, converted on upload from a ZIP
// of a Hugging Face folder or made by mim-import, and run on the console
// itself, loaded on first use, like language models.
const (
	// Recording is speech to write down: a WAV or MP3 file.
	Recording Input = "recording"
	// PhotosAndWords are photos and words to match against each other.
	PhotosAndWords Input = "photos_words"

	// Transcript is the words said in a recording, with when each part
	// was said.
	Transcript Output = "transcript"
	// Matches say how well each photo fits each text.
	Matches Output = "matches"
)

// Names of the architectures below.
const (
	SpeechToText = "speech-to-text"
	PhotoSearch  = "photo-search"
)

var mediaModels = []Architecture{
	{
		Name:        SpeechToText,
		Title:       "Speech to text",
		Description: "Writes down what people say in a recording, such as a call or a meeting. Teach one from scratch on a ZIP of WAV recordings, with a folder for each phrase named by the words said in it, such as \"turn left\": a few hundred recordings make it hear a handful of commands, but free speech needs hundreds of hours of recordings with their words to make a start, and thousands to write it down well. Or upload a ZIP of a Whisper model folder from Hugging Face, such as openai/whisper-small, which already hears about 100 languages.",
		Input:       Recording,
		Output:      Transcript,
		File:        true,
		FromFolders: true,
	},
	{
		Name:        PhotoSearch,
		Title:       "Photo search by words",
		Description: "Finds the photos that fit a few words, such as \"a red dress\" or \"a cracked screen\", and sorts photos into labels you name. Teach one from scratch on a ZIP of photos with a folder for each thing they show, named in words, such as \"red dress\": a few hundred photos for each folder find those things again, but finding photos by any words you type takes millions of photos with their words. Or upload a ZIP of a CLIP model folder from Hugging Face, such as openai/clip-vit-base-patch32, which already knows a great many things.",
		Input:       PhotosAndWords,
		Output:      Matches,
		File:        true,
		FromFolders: true,
	},
}

func init() { builtin = append(builtin, mediaModels...) }

// OnConsole reports whether the architecture's models run on the console
// itself, loaded on first use, rather than on workers or in a browser:
// language models, speech to text, photo search and document search.
func (a Architecture) OnConsole() bool {
	switch a.Answers() {
	case Written, Transcript, Matches, Embeddings, Relevance:
		return true
	}
	return false
}
