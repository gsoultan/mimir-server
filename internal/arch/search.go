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

// What the models of package mimir's text/embed read and answer: models
// made for searching documents. Like speech to text and photo search, they
// are whole-model files, converted on upload from a ZIP of a Hugging Face
// folder or made by mim-import, and run on the console itself.
const (
	// Passages are texts to search, and the question searched with.
	Passages Input = "passages"

	// Embeddings are a list of numbers for each text, whose dot product
	// with another's says how alike their meanings are.
	Embeddings Output = "embeddings"
	// Relevance is how likely each passage answers the question, from 0
	// to 1.
	Relevance Output = "relevance"
)

// Names of the architectures below.
const (
	TextEmbedding = "text-embedding"
	Reranker      = "reranker"
)

var searchModels = []Architecture{
	{
		Name:        TextEmbedding,
		Title:       "Document search",
		Description: "Turns passages and questions into numbers that say what they mean, so a collection of documents finds the passages that answer a question even when they use other words. Faster and better at finding than a language model. Teach one from scratch on a table of your own: a column of passages, like answers or articles, and beside it a column of the questions each answers, or the passages alone. A few hundred examples make a start; a few thousand make it good. Or upload a ZIP of an embedding model folder from Hugging Face, such as BAAI/bge-small-en-v1.5, or intfloat/multilingual-e5-small for Indonesian and other languages.",
		Input:       Passages,
		Output:      Embeddings,
		File:        true,
		Teach:       teachSearch(false),
	},
	{
		Name:        Reranker,
		Title:       "Search re-ranker",
		Description: "Reads a question together with each passage a search found and puts the ones that really answer it first, so a collection's answers rest on the right passages and it can say when the documents don't hold the answer. Teach one from scratch on a table of your own: a column of passages and beside it a column of the questions each answers. A few hundred examples make a start; a few thousand make it good. Or upload a ZIP of a cross-encoder folder from Hugging Face, such as cross-encoder/ms-marco-MiniLM-L6-v2, or BAAI/bge-reranker-v2-m3 for Indonesian and other languages.",
		Input:       Passages,
		Output:      Relevance,
		File:        true,
		Teach:       teachSearch(true),
	},
}

func init() { builtin = append(builtin, searchModels...) }
