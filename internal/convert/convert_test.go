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

package convert_test

import (
	"archive/zip"
	"bytes"
	"context"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"errors"
	"io"
	"maps"
	"math"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	mimfile "github.com/gsoultan/mimir-model"

	"github.com/gsoultan/mimir-server/internal/convert"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir/tensor"
)

func read(t *testing.T, name string) []byte {
	t.Helper()
	b, err := os.ReadFile("testdata/" + name)
	if err != nil {
		t.Fatal(err)
	}
	return b
}

func floats(t *testing.T, s string) []float32 {
	t.Helper()
	b, err := base64.StdEncoding.DecodeString(s)
	if err != nil {
		t.Fatal(err)
	}
	out := make([]float32, len(b)/4)
	for i := range out {
		out[i] = math.Float32frombits(binary.LittleEndian.Uint32(b[4*i:]))
	}
	return out
}

// TestONNX converts a small CNN and checks it answers what onnxruntime
// answered for the same input.
func TestONNX(t *testing.T) {
	ctx := context.Background()
	b, f, err := convert.ToMim(read(t, "tiny-cnn.onnx"))
	if err != nil || f != convert.ONNX || convert.Detect(b) != convert.Mim {
		t.Fatalf("convert: %v, %s", err, f)
	}
	again, f, err := convert.ToMim(b)
	if err != nil || f != convert.Mim || &again[0] != &b[0] {
		t.Fatalf("a .mim file is kept as it is: %v, %s", err, f)
	}
	if runtime.IsLanguageModel(b) {
		t.Fatal("a CNN taken for a language model")
	}
	file, err := runtime.OpenFile(b)
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	if got := file.Spec.InputShape; len(got) != 3 || got[0] != 3 || got[1] != 16 || got[2] != 16 {
		t.Fatalf("input shape %v", got)
	}
	var want struct {
		Tolerance float64
		Runs      []struct {
			Inputs, Outputs map[string]struct {
				Shape []int
				Data  string
			}
		}
	}
	if err := json.Unmarshal(read(t, "tiny-cnn.json"), &want); err != nil {
		t.Fatal(err)
	}
	checked := 0
	for _, run := range want.Runs {
		x := run.Inputs["x"]
		if x.Shape[0] != 1 {
			continue // one question at a time here
		}
		got, err := file.Forward(ctx, tensor.FromSlice(floats(t, x.Data), x.Shape...)).Reshape(-1).Data[float32](ctx)
		if err != nil {
			t.Fatal(err)
		}
		exp := floats(t, run.Outputs["probs"].Data)
		if len(got) != len(exp) {
			t.Fatalf("%d outputs, want %d", len(got), len(exp))
		}
		for i := range exp {
			if math.Abs(float64(got[i]-exp[i])) > 1e-4 {
				t.Fatalf("output %v, want %v", got, exp)
			}
		}
		checked++
	}
	if checked == 0 {
		t.Fatal("no run of one input to check")
	}

	// Run answers every run, a batch of questions included, on the
	// interpreter.
	if file.Engine() != "interpreter" {
		t.Fatalf("the file runs on %s", file.Engine())
	}
	for _, run := range want.Runs {
		x := run.Inputs["x"]
		rows, err := file.Run(ctx, floats(t, x.Data), x.Shape[0])
		if err != nil {
			t.Fatal(err)
		}
		exp := floats(t, run.Outputs["probs"].Data)
		var got []float32
		for _, r := range rows {
			got = append(got, r...)
		}
		if len(rows) != x.Shape[0] || len(got) != len(exp) {
			t.Fatalf("%d rows of %d outputs, want %d rows of %d", len(rows), len(got), x.Shape[0], len(exp))
		}
		for i := range exp {
			if math.Abs(float64(got[i]-exp[i])) > 1e-4 {
				t.Fatalf("batch of %d: output %v, want %v", x.Shape[0], got, exp)
			}
		}
	}
}

// TestGGUF converts a tiny Llama and has it write.
func TestGGUF(t *testing.T) {
	ctx := context.Background()
	b, f, err := convert.ToMim(read(t, "tiny-llama.gguf"))
	if err != nil || f != convert.GGUF {
		t.Fatalf("convert: %v, %s", err, f)
	}
	if !runtime.IsLanguageModel(b) {
		t.Fatal("not taken for a language model")
	}
	lm, err := runtime.OpenLanguageModel(b)
	if err != nil {
		t.Fatal(err)
	}
	defer lm.Close()
	if lm.Context() != 64 { // the tiny model's own, under convert.Context
		t.Errorf("context %d", lm.Context())
	}
	g, err := lm.Generate(ctx, "Once upon a time", runtime.Sampling{MaxTokens: 8})
	if err != nil {
		t.Fatal(err)
	}
	if g.PromptTokens == 0 || g.GeneratedTokens == 0 || g.GeneratedTokens > 8 || (g.Text == "" && !g.Finished) {
		t.Fatalf("generation %+v", g)
	}
	if lm.Batched() != (convert.LanguageSlots() > 1) || (lm.Batched() && lm.Slots() != convert.LanguageSlots()) {
		t.Errorf("%d slots, batched %v", lm.Slots(), lm.Batched())
	}
	// The second time, the model has read all of the prompt but its last
	// token already, and writes the same.
	same, err := lm.Generate(ctx, "Once upon a time", runtime.Sampling{MaxTokens: 8})
	if err != nil || same.CachedTokens != g.PromptTokens-1 {
		t.Fatalf("the prompt wasn't cached: %+v (%v)", same, err)
	}
	same.CachedTokens = g.CachedTokens
	if same != g {
		t.Fatalf("greedy generation isn't repeatable: %+v, %+v (%v)", g, same, err)
	}
	if _, err := lm.Generate(ctx, "Once upon a time", runtime.Sampling{MaxTokens: 8, Temperature: 0.8, Seed: 3}); err != nil {
		t.Fatal(err)
	}
	if _, err := lm.Generate(ctx, "", runtime.Sampling{MaxTokens: 8}); !errors.Is(err, runtime.ErrBadInput) {
		t.Errorf("empty prompt: %v", err)
	}
	if _, err := lm.Generate(ctx, strings.Repeat("a b c d ", 100), runtime.Sampling{MaxTokens: 8}); !errors.Is(err, runtime.ErrBadInput) {
		t.Errorf("long prompt: %v", err)
	}
	t.Logf("%q", g.Text)
}

// TestGGUFFamilies converts the tiny model of each architecture besides
// llama that mimir-model tests its importer with, and has it write.
func TestGGUFFamilies(t *testing.T) {
	out, err := exec.Command("go", "list", "-m", "-f", "{{.Dir}}", "github.com/gsoultan/mimir-model").Output()
	if err != nil {
		t.Skipf("can't find mimir-model's files: %v", err)
	}
	dir := filepath.Join(strings.TrimSpace(string(out)), "testdata")
	for _, arch := range []string{"qwen3", "gemma2", "gemma3", "phi3"} {
		t.Run(arch, func(t *testing.T) {
			src, err := os.ReadFile(filepath.Join(dir, arch, "tiny-q4km.gguf"))
			if err != nil {
				t.Fatal(err)
			}
			b, f, err := convert.ToMim(src)
			if err != nil || f != convert.GGUF {
				t.Fatalf("convert: %v, %s", err, f)
			}
			lm, err := runtime.OpenLanguageModel(b)
			if err != nil {
				t.Fatal(err)
			}
			defer lm.Close()
			g, err := lm.Generate(context.Background(), "Once upon a time", runtime.Sampling{MaxTokens: 4})
			if err != nil {
				t.Fatal(err)
			}
			if g.PromptTokens == 0 || g.GeneratedTokens == 0 && !g.Finished {
				t.Fatalf("generation %+v", g)
			}
		})
	}
}

func TestUnsupported(t *testing.T) {
	for name, tc := range map[string]struct {
		b    []byte
		want string
	}{
		"gguf without a llama": {read(t, "tiny.gguf"), "whole llama model"},
		"safetensors":          {append([]byte{2, 0, 0, 0, 0, 0, 0, 0}, "{}"...), "safetensors"},
		"junk":                 {[]byte("hello"), "isn't a .mim, ONNX or GGUF"},
		"broken onnx":          {[]byte{0x08, 0x07, 0x12, 0xff}, ""},
	} {
		_, _, err := convert.ToMim(tc.b)
		if !errors.Is(err, convert.ErrUnsupported) || !strings.Contains(err.Error(), tc.want) {
			t.Errorf("%s: %v", name, err)
		}
	}
}

// TestDamagedMim rejects a .mim file whose bytes no longer match the
// section hashes written with it.
func TestDamagedMim(t *testing.T) {
	b, _, err := convert.ToMim(read(t, "tiny-cnn.onnx"))
	if err != nil {
		t.Fatal(err)
	}
	f, err := mimfile.Parse(b)
	if err != nil {
		t.Fatal(err)
	}
	w := f.TensorAt(0)
	damaged := bytes.Clone(b)
	damaged[int(f.Preamble().DataOffset)+int(w.Offset)] ^= 0x40 // one bit of a weight
	_, _, err = convert.ToMim(damaged)
	if !errors.Is(err, convert.ErrUnsupported) || !strings.Contains(err.Error(), "damaged") {
		t.Fatalf("damaged file: %v, want ErrUnsupported saying it is damaged", err)
	}
}

// TestFile converts from a file on disk, as uploads do, and gets the same
// bytes as from memory.
func TestFile(t *testing.T) {
	for _, name := range []string{"tiny-cnn.onnx", "tiny-llama.gguf"} {
		want, _, err := convert.ToMim(read(t, name))
		if err != nil {
			t.Fatal(err)
		}
		var got bytes.Buffer
		f, err := convert.File("testdata/"+name, &got)
		if err != nil || f == convert.Mim || !bytes.Equal(got.Bytes(), want) {
			t.Fatalf("%s: %v, %s, %d bytes, want %d", name, err, f, got.Len(), len(want))
		}
		path := t.TempDir() + "/model.mim"
		os.WriteFile(path, want, 0o600)
		var none bytes.Buffer
		if f, err := convert.File(path, &none); err != nil || f != convert.Mim || none.Len() != 0 {
			t.Fatalf("a .mim file is only checked: %v, %s, %d bytes written", err, f, none.Len())
		}
	}
	if _, err := convert.File(t.TempDir()+"/missing", io.Discard); err == nil || errors.Is(err, convert.ErrUnsupported) {
		t.Fatalf("a missing file: %v", err)
	}
}

// TestHuggingFaceZip converts ZIPs of tiny Hugging Face folders: a
// Whisper stored in a subfolder, and a CLIP compressed at the top.
func TestHuggingFaceZip(t *testing.T) {
	for _, tc := range []struct{ name, arch string }{{"tiny-whisper.zip", "whisper"}, {"tiny-clip.zip", "clip"}} {
		var out bytes.Buffer
		f, err := convert.File("testdata/"+tc.name, &out)
		if err != nil || f != convert.Zip {
			t.Fatalf("%s: %v, %s", tc.name, err, f)
		}
		m, err := mimfile.Parse(out.Bytes())
		if err != nil {
			t.Fatal(err)
		}
		md, err := m.Metadata()
		if err != nil || md["general.architecture"] != tc.arch {
			t.Errorf("%s: architecture %v, %v", tc.name, md["general.architecture"], err)
		}
	}
}

func TestHuggingFaceZipRejects(t *testing.T) {
	zipOf := func(files map[string]string) []byte {
		var b bytes.Buffer
		z := zip.NewWriter(&b)
		for name, body := range files {
			w, _ := z.Create(name)
			w.Write([]byte(body))
		}
		z.Close()
		return b.Bytes()
	}
	for _, tc := range []struct {
		files map[string]string
		want  string
	}{
		{map[string]string{"model.safetensors": "x"}, "no config.json"},
		{map[string]string{"config.json": "{}", "tokenizer.json": "{}"}, "no .safetensors"},
		{map[string]string{"config.json": `{"model_type":"gpt2"}`, "model.safetensors": "\x08\x00\x00\x00\x00\x00\x00\x00{}      "}, "only Whisper, CLIP"},
	} {
		_, _, err := convert.ToMim(zipOf(tc.files))
		if !errors.Is(err, convert.ErrUnsupported) || !strings.Contains(err.Error(), tc.want) {
			t.Errorf("%v: %v, want %q", tc.files, err, tc.want)
		}
	}
	if _, _, err := convert.ToMim([]byte("PK\x03\x04 not really")); !errors.Is(err, convert.ErrUnsupported) {
		t.Errorf("a broken ZIP: %v", err)
	}
}

// qwen2Zip returns a ZIP of a tiny Qwen 2 Hugging Face folder with random
// bf16 weights: config.json, tokenizer.json (byte-level BPE over the 256
// byte tokens and two merges) and model.safetensors.
func qwen2Zip(t *testing.T) []byte {
	t.Helper()
	const (
		embed, heads, kvHeads, ffn = 64, 2, 1, 128
		vocab                      = 259
	)
	headDim := embed / heads
	shapes := map[string][]int{
		"model.embed_tokens.weight": {vocab, embed},
		"model.norm.weight":         {embed},
		"lm_head.weight":            {vocab, embed},
	}
	for l := 0; l < 2; l++ {
		p := "model.layers." + string(rune('0'+l)) + "."
		shapes[p+"input_layernorm.weight"] = []int{embed}
		shapes[p+"post_attention_layernorm.weight"] = []int{embed}
		shapes[p+"self_attn.q_proj.weight"] = []int{heads * headDim, embed}
		shapes[p+"self_attn.k_proj.weight"] = []int{kvHeads * headDim, embed}
		shapes[p+"self_attn.v_proj.weight"] = []int{kvHeads * headDim, embed}
		shapes[p+"self_attn.q_proj.bias"] = []int{heads * headDim}
		shapes[p+"self_attn.k_proj.bias"] = []int{kvHeads * headDim}
		shapes[p+"self_attn.v_proj.bias"] = []int{kvHeads * headDim}
		shapes[p+"self_attn.o_proj.weight"] = []int{embed, heads * headDim}
		shapes[p+"mlp.gate_proj.weight"] = []int{ffn, embed}
		shapes[p+"mlp.up_proj.weight"] = []int{ffn, embed}
		shapes[p+"mlp.down_proj.weight"] = []int{embed, ffn}
	}
	header := map[string]any{}
	var data []byte
	seed := uint32(1)
	for _, name := range sortedKeys(shapes) {
		shape := shapes[name]
		n := 1
		for _, d := range shape {
			n *= d
		}
		start := len(data)
		for i := 0; i < n; i++ {
			seed = seed*1664525 + 1013904223
			x := (float32(seed>>8)/float32(1<<24) - 0.5) * 0.2
			if strings.HasSuffix(name, "norm.weight") {
				x = 1
			}
			bits := math.Float32bits(x) >> 16
			data = append(data, byte(bits), byte(bits>>8))
		}
		header[name] = map[string]any{"dtype": "BF16", "shape": shape, "data_offsets": []int{start, len(data)}}
	}
	hj, _ := json.Marshal(header)
	for len(hj)%8 != 0 {
		hj = append(hj, ' ')
	}
	st := binary.LittleEndian.AppendUint64(nil, uint64(len(hj)))
	st = append(append(st, hj...), data...)

	// GPT-2's byte-to-character table: printable bytes map to themselves,
	// the others to code points from 256 up.
	toks := map[string]int{}
	next := 0
	for b := 0; b < 256; b++ {
		if b >= '!' && b <= '~' || b >= 0xA1 && b <= 0xAC || b >= 0xAE {
			toks[string(rune(b))] = b
		} else {
			toks[string(rune(256+next))] = b
			next++
		}
	}
	toks["he"], toks["ll"] = 257, 258
	tj, _ := json.Marshal(map[string]any{
		"model":         map[string]any{"type": "BPE", "vocab": toks, "merges": []string{"h e", "l l"}},
		"pre_tokenizer": map[string]any{"type": "ByteLevel"},
		"added_tokens":  []any{map[string]any{"id": 256, "content": "<|endoftext|>", "special": true}},
	})
	cfg, _ := json.Marshal(map[string]any{
		"architectures": []string{"Qwen2ForCausalLM"}, "model_type": "qwen2", "hidden_size": embed,
		"num_attention_heads": heads, "num_key_value_heads": kvHeads, "num_hidden_layers": 2,
		"intermediate_size": ffn, "max_position_embeddings": 256, "vocab_size": vocab,
		"rms_norm_eps": 1e-6, "rope_theta": 1e6, "eos_token_id": 256,
	})
	var b bytes.Buffer
	z := zip.NewWriter(&b)
	for name, body := range map[string][]byte{"qwen/config.json": cfg, "qwen/tokenizer.json": tj, "qwen/model.safetensors": st} {
		w, _ := z.Create(name)
		w.Write(body)
	}
	z.Close()
	return b.Bytes()
}

func sortedKeys(m map[string][]int) []string {
	return slices.Sorted(maps.Keys(m))
}

// TestHuggingFaceLanguageZip converts a ZIP of a Qwen 2 folder into a
// language model with its forward pass, which then writes text.
func TestHuggingFaceLanguageZip(t *testing.T) {
	out, f, err := convert.ToMim(qwen2Zip(t))
	if err != nil || f != convert.Zip {
		t.Fatalf("%v, %s", err, f)
	}
	if !runtime.IsLanguageModel(out) {
		t.Fatal("not a language model")
	}
	lm, err := runtime.OpenLanguageModel(out)
	if err != nil {
		t.Fatal(err)
	}
	defer lm.Close()
	g, err := lm.Generate(context.Background(), "hello", runtime.Sampling{MaxTokens: 4})
	if err != nil {
		t.Fatal(err)
	}
	if g.PromptTokens != 3 || g.GeneratedTokens == 0 {
		t.Errorf("generation %+v", g)
	}
}
