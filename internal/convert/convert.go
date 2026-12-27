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

// Package convert turns ONNX and GGUF model files into Mimir Model (.mim)
// files, so the server only ever stores and runs its own format.
//
// An ONNX model of the convolutional subset mim's importer knows (Conv,
// BatchNormalization, Gemm, MatMul, pooling, the common activations and
// shape operators, in float32, opsets 7 to 22) keeps its graph and runs as
// it is. A GGUF language model of an architecture in
// importer.LlamaArchitectures (Llama 1 to 3, TinyLlama, Mistral, SmolLM,
// Qwen 2, 2.5 and 3, Gemma 2 and 3, Phi 3 and 4) gets the forward pass mim
// builds for it, with its weights kept byte for byte in their
// quantization. A ZIP of a Hugging Face Transformers folder, its
// config.json, tokenizer.json and safetensors weights, gets the metadata
// mimir runs it by: Whisper (speech to text), CLIP (photo search by
// words), text encoders (BERT, XLM-RoBERTa, Nomic BERT), and the same
// language model families as GGUF, which also get their forward pass. Anything else fails with an error that says why.
package convert

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"slices"
	"strings"

	mim "github.com/gsoultan/mimir-model"
	"github.com/gsoultan/mimir-model/importer"

	"github.com/gsoultan/mimir-server/internal/mapfile"
	"github.com/gsoultan/mimir/tensor"
)

// Format is the kind of file an upload is.
type Format string

const (
	Mim         Format = "mim"
	ONNX        Format = "onnx"
	GGUF        Format = "gguf"
	Safetensors Format = "safetensors"
	// Zip is a ZIP of a Hugging Face model folder.
	Zip Format = "zip"
)

// Context is the longest conversation, in tokens, a converted language
// model holds. A model trained for less keeps its own length; one trained
// for more is cut to this, so its key-value cache stays a reasonable size
// (about 100 MB for a 1B model).
const Context = 4096

// Slots is how many conversations a converted language model's key-value
// cache holds at once on a GPU, each up to Context tokens long. The
// server then writes the answers of that many chats in one run per
// token, which a GPU does in about the time of one, so its cache is Slots
// times the size of one conversation's. On processors, where a run of
// several answers costs about as much as running them one after another,
// and the slots' bigger cache makes every token slower, a model has one
// slot and the server gives each chat a cache of its own instead (see
// LanguageSlots).
const Slots = 4

// LanguageSlots is the number of slots a language model converted here
// gets: Slots on a GPU, 1 on processors.
func LanguageSlots() int {
	if tensor.DefaultDevice().Name() == "cpu" {
		return 1
	}
	return Slots
}

// ErrUnsupported reports a file that is not a model this package converts.
// Its message says why, in words fit to show the person who uploaded it.
var ErrUnsupported = errors.New("convert: unsupported model")

func unsupported(format string, args ...any) error {
	return fmt.Errorf("%w: %s", ErrUnsupported, fmt.Sprintf(format, args...))
}

// Detect returns the format of a file from its leading bytes, or "" when
// it is none of them. ONNX has no magic number: a file is taken for one
// when it starts the way a serialized ModelProto does, with its
// ir_version field.
func Detect(b []byte) Format {
	switch {
	case len(b) >= 4 && (string(b[:4]) == mim.Magic || string(b[:4]) == mim.LegacyMagic):
		return Mim
	case importer.Detect(b) == "gguf":
		return GGUF
	case importer.Detect(b) == "safetensors":
		return Safetensors
	case len(b) >= 4 && string(b[:4]) == "PK\x03\x04":
		return Zip
	case len(b) > 1 && b[0] == 0x08: // field 1 (ir_version), varint
		return ONNX
	}
	return ""
}

// ToMim returns b as a Mimir Model file: as it is when it already is one,
// with its section hashes checked, converted when it is an ONNX or GGUF
// model. It also returns the format b
// was in. It fails with ErrUnsupported for any other file, and for a model
// whose operators, architecture or weights can't be carried over
// faithfully.
func ToMim(b []byte) ([]byte, Format, error) {
	var out bytes.Buffer
	f, err := write(b, &out)
	if err != nil {
		return nil, f, err
	}
	if f == Mim {
		return b, f, nil
	}
	return out.Bytes(), f, nil
}

// File converts the model file at path as ToMim does, without reading it
// into memory: it maps the file and writes the Mimir Model file to out,
// tensor by tensor, so a model of any size takes about the same memory.
// A file that already is a Mimir Model file is only checked, nothing is
// written, and the file at path is the model.
func File(path string, out io.Writer) (Format, error) {
	m, err := mapfile.Open(path)
	if err != nil {
		return "", fmt.Errorf("convert: %w", err)
	}
	defer m.Close()
	return write(m.Bytes(), out)
}

// write checks b, a Mimir Model file, or converts it and writes the result
// to out.
func write(b []byte, out io.Writer) (Format, error) {
	f := Detect(b)
	var src *importer.Source
	var err error
	switch f {
	case Mim:
		// A file damaged on its way here can still be well formed; its
		// section hashes, when it has them, tell.
		if mf, err := mim.Parse(b); err == nil {
			if err := mf.VerifyHashes(); err != nil {
				return f, unsupported("the file is damaged: its %s; upload it again", strings.TrimPrefix(err.Error(), "mim: hash-mismatch: ")+" doesn't match the checksum written with it")
			}
		}
		return f, nil
	case ONNX:
		if src, err = importer.ParseONNX(b); err != nil {
			return f, unsupported("%s", trim(err))
		}
	case GGUF:
		if src, err = gguf(b); err != nil {
			return f, err
		}
	case Safetensors:
		return f, unsupported("a safetensors file holds weights but not the model that uses them; ZIP the whole Hugging Face folder, with its config.json and tokenizer.json, and upload that")
	case Zip:
		var done func()
		if src, done, err = huggingFace(b); err != nil {
			return f, err
		}
		defer done()
	default:
		return f, unsupported("this isn't a .mim, ONNX or GGUF model file, or a ZIP of a Hugging Face model folder")
	}
	w := mim.NewWriter()
	if err := src.AddTo(w); err != nil {
		return f, unsupported("%s", trim(err))
	}
	if _, err := w.WriteTo(out); err != nil {
		return f, fmt.Errorf("convert: write %s as .mim: %w", f, err)
	}
	return f, nil
}

// gguf parses a GGUF file and builds the forward pass of its language
// model, which GGUF itself doesn't carry.
func gguf(b []byte) (*importer.Source, error) {
	src, err := importer.ParseGGUF(b)
	if err != nil {
		return nil, unsupported("%s", trim(err))
	}
	arch, _ := src.Metadata["general.architecture"].(string)
	if !slices.Contains(importer.LlamaArchitectures, arch) {
		if arch == "" {
			arch = "unnamed"
		}
		return nil, unsupported("GGUF models of the %q architecture can't be converted yet; llama (Llama, TinyLlama, Mistral, SmolLM), qwen2 and qwen3 (Qwen 2, 2.5 and 3), gemma2 and gemma3 (Gemma 2 and 3) and phi3 (Phi 3 and 4) can", arch)
	}
	if err := buildLanguage(src, arch); err != nil {
		return nil, err
	}
	return src, nil
}

// buildLanguage builds the forward pass of src, a language model of arch,
// one of importer.LlamaArchitectures, from GGUF or Hugging Face.
func buildLanguage(src *importer.Source, arch string) error {
	c, err := importer.LlamaConfigOf(src, 0)
	if err != nil {
		return unsupported("it doesn't describe a whole %s model: %s", arch, trim(err))
	}
	opts := importer.LlamaOptions{Context: min(c.MaxContext, Context), A8: true, Cache: mim.F16, Slots: LanguageSlots()}
	if _, err := importer.BuildLlama(src, opts); err != nil {
		return unsupported("%s", trim(err))
	}
	return nil
}

// trim drops the package prefixes the importer puts on its messages.
func trim(err error) string {
	s := err.Error()
	for _, p := range []string{"importer: ", "onnx: ", "gguf: "} {
		s = strings.TrimPrefix(s, p)
	}
	return s
}

// Language builds the forward pass of a language model taught from
// scratch: b is a Mimir Model file of its weights and metadata alone,
// named as a GGUF file names them, as mimir's llm.Teach writes it. It
// returns the whole Mimir Model file, which runs and fine-tunes as one
// converted from GGUF does.
func Language(b []byte) ([]byte, error) {
	f, err := mim.Parse(b)
	if err != nil {
		return nil, fmt.Errorf("convert: %w", err)
	}
	md, err := f.Metadata()
	if err != nil {
		return nil, fmt.Errorf("convert: %w", err)
	}
	src := &importer.Source{Format: "gguf", Metadata: md}
	for i := range f.NumTensors() {
		ti := f.TensorAt(i)
		src.Tensors = append(src.Tensors, importer.Tensor{Name: ti.Name, DType: ti.DType, Shape: ti.Shape, Data: f.TensorData(ti)})
	}
	arch, _ := md["general.architecture"].(string)
	if !slices.Contains(importer.LlamaArchitectures, arch) {
		return nil, unsupported("a language model of the %q architecture can't be built", arch)
	}
	if err := buildLanguage(src, arch); err != nil {
		return nil, err
	}
	w := mim.NewWriter()
	if err := src.AddTo(w); err != nil {
		return nil, unsupported("%s", trim(err))
	}
	var out bytes.Buffer
	if _, err := w.WriteTo(&out); err != nil {
		return nil, fmt.Errorf("convert: %w", err)
	}
	return out.Bytes(), nil
}
