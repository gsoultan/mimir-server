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

// Package arch lists the model architectures the server can build.
//
// A mimir model is Go code, and a weights file alone cannot be run. Each
// Architecture pairs a name with a constructor, so stored weights can be
// loaded into a freshly built module, and a fresh module can be trained.
package arch

import (
	"context"
	"slices"
	"strings"
	"sync/atomic"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// Input says what kind of example an architecture reads.
type Input string

const (
	Image Input = "image" // a picture, shape [channels, height, width]
	Table Input = "table" // one row of numbers, shape [features]
	// PhotoTable is a photo and a row of numbers side by side, flattened
	// into one shape [schema.PhotoPixels + features].
	PhotoTable Input = "photo_table"
	// Scene is a whole photo to find things in, stretched to shape [3,
	// schema.SceneSize, schema.SceneSize].
	Scene Input = "scene"
	// Sound is a second of sound, shape [schema.SoundSamples]: samples
	// from -1 to 1 at schema.SoundRate a second.
	Sound Input = "sound"
	// Tensor is raw numbers in the shape a Mimir Model file declares.
	Tensor Input = "tensor"
	// Prompt is text for a language model to continue.
	Prompt Input = "text"
)

// Output is what an architecture answers.
type Output string

const (
	Class  Output = "class"  // which label fits, with a probability each
	Number Output = "number" // one number, like a price or a count
	// Written is text a language model writes, one token at a time.
	Written Output = "text"
	// Ranked lists the labels that fit best, most likely first: the
	// items a recommender suggests, say. It is answered like Class.
	Ranked Output = "ranked"
	// Several are named numbers, one per label: the chance of each of
	// several answers, or the low, likely and high ends of a range. The
	// first is the main one.
	Several Output = "numbers"
	// Boxes are the things found in a photo, each a label, a score and
	// where it is (see FoundIn).
	Boxes Output = "boxes"
)

// Spec is what a model reads and answers. Fixed architectures carry their
// own; a tabular one takes the spec from the dataset it learns from.
type Spec struct {
	// InputShape is the shape of one example, without the batch dimension.
	InputShape []int
	// Labels names each output, in order.
	Labels []string
	// Mean and Std, when set, are the per-feature statistics a tabular
	// model standardizes its input with. They are baked into the model as
	// buffers, so they only matter when building a fresh module to train.
	Mean, Std []float32
	// TargetMean and TargetStd scale the answer of a number model, so it
	// learns as evenly for prices in millions as for counts in tens.
	TargetMean, TargetStd float32
	// Layers, when set, is the hidden part of a Designable architecture
	// as someone designed it, in place of its usual shape.
	Layers []Layer
}

// Standardize is a module that rescales each input feature to roughly zero
// mean and unit variance, so a model taught from raw spreadsheet columns
// (grams next to centimetres) learns evenly. Its statistics are buffers:
// saved with the model, never trained.
type Standardize struct {
	Mean *tensor.Param // [1, in]
	Std  *tensor.Param // [1, in]
}

// NewStandardize returns a Standardize for in features with the given
// statistics, or an identity when they are missing.
func NewStandardize(in int, mean, std []float32) *Standardize {
	if len(mean) != in || len(std) != in {
		mean = make([]float32, in)
		std = make([]float32, in)
		for i := range std {
			std[i] = 1
		}
	}
	return &Standardize{
		Mean: tensor.NewBuffer(tensor.FromSlice(slices.Clone(mean), 1, in)),
		Std:  tensor.NewBuffer(tensor.FromSlice(slices.Clone(std), 1, in)),
	}
}

// Forward returns (x - mean) / std.
func (s *Standardize) Forward(x *tensor.Tensor) *tensor.Tensor {
	return x.Sub(s.Mean.Value()).Div(s.Std.Value())
}

// Unscale is the last layer of a number model: it turns the network's
// output, about zero on average, back into the answer's own units.
type Unscale struct {
	Mean *tensor.Param // [1, 1]
	Std  *tensor.Param // [1, 1]
}

// NewUnscale returns an Unscale for an answer with the given statistics.
func NewUnscale(mean, std float32) *Unscale {
	if std == 0 {
		std = 1
	}
	return &Unscale{
		Mean: tensor.NewBuffer(tensor.FromSlice([]float32{mean}, 1, 1)),
		Std:  tensor.NewBuffer(tensor.FromSlice([]float32{std}, 1, 1)),
	}
}

// Forward returns x * std + mean.
func (u *Unscale) Forward(x *tensor.Tensor) *tensor.Tensor {
	return x.Mul(u.Std.Value()).Add(u.Mean.Value())
}

// Floor is the last layer of a network for an amount that is never below
// 0: an answer below it becomes 0. While the network learns it lets
// answers through, so one below 0 is still pulled up.
type Floor struct{ training atomic.Bool }

// NewFloor returns a Floor, set to learn.
func NewFloor() *Floor {
	f := &Floor{}
	f.training.Store(true)
	return f
}

// SetTraining switches between learning and answering.
func (f *Floor) SetTraining(on bool) { f.training.Store(on) }

// Forward returns x, with no value below 0 when answering.
func (f *Floor) Forward(x *tensor.Tensor) *tensor.Tensor {
	if f.training.Load() {
		return x
	}
	return x.ReLU()
}

// PhotoNet reads a photo and a row of numbers together: a small picture
// network and a small table network each sum up their part, and a last
// layer weighs both.
type PhotoNet struct {
	Photo *nn.Sequential
	Table *nn.Sequential
	Head  *nn.Sequential
	F     int // numbers in the table part
}

// Forward splits x, shape [batch, schema.PhotoPixels + F], into its photo
// and table parts and reads both.
func (p *PhotoNet) Forward(x *tensor.Tensor) *tensor.Tensor {
	n := x.Shape()[0]
	const px, side = schema.PhotoPixels, schema.PhotoSize
	photo := x.Shrink([][2]int{{0, n}, {0, px}}).Reshape(n, 3, side, side)
	parts := []*tensor.Tensor{p.Photo.Forward(photo)}
	if p.F > 0 {
		parts = append(parts, p.Table.Forward(x.Shrink([][2]int{{0, n}, {px, px + p.F}})))
	}
	return p.Head.Forward(tensor.Cat(1, parts...))
}

// photoLayers is the picture network shared by the photo architectures:
// three rounds of looking for patterns and halving the size, from
// schema.PhotoSize down to a sixth of it.
func photoLayers() []nn.Module {
	const side = schema.PhotoSize / 8
	return []nn.Module{
		nn.Func(func(x *tensor.Tensor) *tensor.Tensor {
			return x.Sub(tensor.Scalar[float32](0.5)).Mul(tensor.Scalar[float32](4))
		}),
		nn.NewConv2d(3, 16, 3, nn.Padding(1)), nn.ReLU(), nn.MaxPool2d(2),
		nn.NewConv2d(16, 32, 3, nn.Padding(1)), nn.ReLU(), nn.MaxPool2d(2),
		nn.NewConv2d(32, 64, 3, nn.Padding(1)), nn.ReLU(), nn.MaxPool2d(2),
		nn.Flatten(),
		nn.NewLinear(64*side*side, 128), nn.ReLU(),
	}
}

func size(shape []int) int {
	n := 1
	for _, d := range shape {
		n *= d
	}
	return n
}

// tableNet is the network for a row of numbers: out is how many numbers
// it answers.
func tableNet(s Spec, out int) []nn.Module {
	in := size(s.InputShape)
	if len(s.Layers) > 0 {
		hidden, last := layerNet(in, s.Layers)
		return append(append([]nn.Module{NewStandardize(in, s.Mean, s.Std)}, hidden...), nn.NewLinear(last, out))
	}
	hidden := max(16, min(256, 4*in))
	return []nn.Module{
		NewStandardize(in, s.Mean, s.Std),
		nn.NewLinear(in, hidden), nn.ReLU(),
		nn.NewLinear(hidden, hidden), nn.ReLU(),
		nn.NewLinear(hidden, out),
	}
}

// Architecture is a model shape the server knows how to build.
type Architecture struct {
	Name        string
	Title       string
	Description string
	Input       Input
	// Output is what the model answers; empty means Class.
	Output Output
	// Text marks a table architecture made for rows with free text.
	Text bool
	// AnyText marks a table architecture made for rows with or without
	// free text.
	AnyText bool
	// Designable says its hidden layers can be designed (Spec.Layers).
	Designable bool
	// Rival, with a Learner, is a network taught on the same rows: the
	// one of the two that does better on the rows kept aside is kept.
	// It is not registered on its own.
	Rival *Architecture
	// Rules says its answer can be kept going one way as a number column
	// rises (Inputs.Rules).
	Rules bool
	// Also says it can learn more number columns beside the answer, all
	// at once (Cells.Also).
	Also bool
	// Groups says it sorts rows into groups and can be told how many
	// (Cells.Groups).
	Groups bool
	// DaysOff says it forecasts over time and can learn around days
	// nobody works (Cells.DaysOff).
	DaysOff bool
	// Spec is the fixed shape and labels, or zero when they come from the
	// dataset.
	Spec Spec
	// New builds the module with freshly initialized weights for spec.
	// It is nil for a File architecture and a Learner's.
	New func(spec Spec) nn.Module
	// Learner, when set, fits the model to the whole table at once in
	// place of training New's network.
	Learner *Learner
	// Target is what the dataset's answer column is to the model.
	Target Target
	// Teach, when set on a File architecture, builds a model of it from
	// scratch from a table's own text, in place of a file someone
	// uploads: it returns the whole Mimir Model file.
	Teach func(ctx context.Context, c Cells, progress func(done, total int)) (Taught, error)
	// FromFolders marks a File architecture that package training can
	// build from scratch from a ZIP of photos or recordings sorted into
	// one folder for each thing they show or say, in place of a file
	// someone uploads.
	FromFolders bool
	// File marks the architecture of Mimir Model (.mim) files, which hold
	// their model's graph as well as its weights and so run as they are.
	// Their shape and labels come from the file.
	File bool
	// Custom marks an architecture someone wrote in their own code and
	// described to the server. Only workers that run it can answer or
	// teach its models; Items is how many a Ranked answer lists.
	Custom bool
	Items  int
	// NumberTarget says the answer column holds numbers, for a model
	// that doesn't answer with one number.
	NumberTarget bool
	// Unanswered says it learns from rows with no answer too, so it is
	// offered only for a table where some rows have none.
	Unanswered bool
	// Outcome says its answer column is how each row turned out, yes or
	// no or a number, rather than what it answers.
	Outcome bool
	// Scale says its answers come in an order, like 1 to 5 stars, so it
	// is offered only when they do.
	Scale bool
	// Order says it puts the rows of a list in order, so it is offered
	// only when a column says which list each row was in.
	Order bool
}

// Answers returns what the architecture answers.
func (a Architecture) Answers() Output {
	if a.Output == "" {
		return Class
	}
	return a.Output
}

// Fixed reports whether the architecture's shape and labels are built in.
func (a Architecture) Fixed() bool { return len(a.Spec.InputShape) > 0 }

// Trainable reports whether the server can teach models of this shape: a
// language model learns by fine-tuning, a file with Teach or FromFolders
// from scratch, the other files not at all.
func (a Architecture) Trainable() bool {
	return !a.File || a.Answers() == Written || a.Teach != nil || a.FromFolders
}

// Taught is what a Teach made.
type Taught struct {
	// File is the whole Mimir Model file.
	File []byte
	// Accuracy is its score, from 0 to 1, on the examples kept aside, and
	// Held how many those were; both 0 when there were too few to keep any.
	Accuracy float64
	Held     int
	// Examples is how many examples it learned from.
	Examples int
}

// LanguageModel is the name of the architecture of language models, which
// come as whole Mimir Model files.
const LanguageModel = "language-model"

var digits = []string{"0", "1", "2", "3", "4", "5", "6", "7", "8", "9"}

var builtin = []Architecture{
	{
		Name:        "mnist-mlp",
		Title:       "Handwritten digits (small)",
		Description: "Reads a 28×28 picture of one handwritten number. Small and fast.",
		Input:       Image,
		Spec:        Spec{InputShape: []int{1, 28, 28}, Labels: digits},
		New: func(Spec) nn.Module {
			return nn.NewSequential(
				nn.Flatten(),
				nn.NewLinear(28*28, 256), nn.ReLU(),
				nn.NewLinear(256, 10),
			)
		},
	},
	{
		Name:        "mnist-cnn",
		Title:       "Handwritten digits (accurate)",
		Description: "Reads a 28×28 picture of one handwritten number. Slower, more accurate.",
		Input:       Image,
		Spec:        Spec{InputShape: []int{1, 28, 28}, Labels: digits},
		New: func(Spec) nn.Module {
			return nn.NewSequential(
				nn.NewConv2d(1, 16, 3, nn.Padding(1)), nn.ReLU(), nn.MaxPool2d(2),
				nn.NewConv2d(16, 32, 3, nn.Padding(1)), nn.ReLU(), nn.MaxPool2d(2),
				nn.Flatten(),
				nn.NewLinear(32*7*7, 10),
			)
		},
	},
	{
		Name:        "table-mlp",
		Title:       "Table of numbers",
		Description: "Reads one row of numbers, like a spreadsheet line, and picks a category. Learns from a CSV you upload.",
		Input:       Table,
		Designable:  true,
		New: func(s Spec) nn.Module {
			return nn.NewSequential(tableNet(s, len(s.Labels))...)
		},
	},
	{
		Name:        "text-mlp",
		Title:       "Text and table",
		Description: "Reads a row with free text, like a message or a review, next to numbers and categories, and picks a category.",
		Input:       Table,
		Designable:  true,
		Text:        true,
		New: func(s Spec) nn.Module {
			return nn.NewSequential(tableNet(s, len(s.Labels))...)
		},
	},
	{
		Name:        "number-mlp",
		Title:       "Number predictor",
		Description: "Reads one row of a table and answers with a number, like a price, a count or a number of days.",
		Input:       Table,
		Designable:  true,
		Output:      Number,
		New: func(s Spec) nn.Module {
			return nn.NewSequential(append(tableNet(s, 1), NewUnscale(s.TargetMean, s.TargetStd))...)
		},
	},
	{
		Name:        "photo-cnn",
		Title:       "Picture classifier",
		Description: "Looks at a photo and picks a category. Learns from photos sorted into one folder per answer.",
		Input:       Image,
		New: func(s Spec) nn.Module {
			return nn.NewSequential(append(photoLayers(), nn.NewLinear(128, len(s.Labels)))...)
		},
	},
	{
		Name:        "photo-table",
		Title:       "Photo and table classifier",
		Description: "Looks at a photo and reads the details next to it, like a price or a note, and picks a category.",
		Input:       PhotoTable,
		New: func(s Spec) nn.Module {
			f := size(s.InputShape) - schema.PhotoPixels
			hidden := max(16, min(128, 4*f))
			p := &PhotoNet{Photo: nn.NewSequential(photoLayers()...), F: f}
			width := 128
			if f > 0 {
				p.Table = nn.NewSequential(NewStandardize(f, s.Mean, s.Std), nn.NewLinear(f, hidden), nn.ReLU())
				width += hidden
			}
			p.Head = nn.NewSequential(nn.NewLinear(width, 64), nn.ReLU(), nn.NewLinear(64, len(s.Labels)))
			return p
		},
	},
	{
		Name:        "mim",
		Title:       "Mimir Model file",
		Description: "Any model saved as a .mim file by mimir's mim.Export, or an ONNX model, which becomes a .mim file when you upload it. The file holds the whole model, so it runs as it is.",
		Input:       Tensor,
		File:        true,
	},
	{
		Name:        LanguageModel,
		Title:       "Language model",
		Description: "Give it the start of a text and it carries on writing. Upload a GGUF file of a Llama, TinyLlama, Mistral, SmolLM, Qwen 2 or 3, Gemma 2 or 3, or Phi 3 or 4 model; it becomes a .mim file when you upload it. Fine-tune one on your own writing or chats to make it answer your way.",
		Input:       Prompt,
		Output:      Written,
		File:        true,
	},
}

func init() { builtin = append(builtin, learned...) }

// All returns every architecture, sorted by name.
func All() []Architecture {
	out := slices.Clone(builtin)
	slices.SortFunc(out, func(a, b Architecture) int { return strings.Compare(a.Name, b.Name) })
	return out
}

// custom is the architectures described to the server, as SetCustom
// last set them.
var custom atomic.Pointer[[]Architecture]

// SetCustom replaces the described architectures. Names a built-in one
// already has are ignored.
func SetCustom(as []Architecture) {
	out := make([]Architecture, 0, len(as))
	for _, a := range as {
		if !slices.ContainsFunc(builtin, func(b Architecture) bool { return b.Name == a.Name }) {
			a.Custom = true
			out = append(out, a)
		}
	}
	slices.SortFunc(out, func(a, b Architecture) int { return strings.Compare(a.Name, b.Name) })
	custom.Store(&out)
}

// Customs returns the described architectures, sorted by name.
func Customs() []Architecture {
	if c := custom.Load(); c != nil {
		return slices.Clone(*c)
	}
	return nil
}

// Every returns the built-in architectures, then the described ones.
func Every() []Architecture { return append(All(), Customs()...) }

// Lookup returns the architecture called name, built in or described.
func Lookup(name string) (Architecture, bool) {
	if i := slices.IndexFunc(builtin, func(a Architecture) bool { return a.Name == name }); i >= 0 {
		return builtin[i], true
	}
	if c := custom.Load(); c != nil {
		if i := slices.IndexFunc(*c, func(a Architecture) bool { return a.Name == name }); i >= 0 {
			return (*c)[i], true
		}
	}
	return Architecture{}, false
}

// Resolve returns the spec a model of architecture a uses: the fixed one,
// or the stored one for a dataset-shaped model.
func Resolve(a Architecture, stored Spec) Spec {
	if a.Fixed() {
		return a.Spec
	}
	return stored
}
