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

// Package runtime loads stored models into mimir and runs them.
package runtime

import (
	"cmp"
	"container/list"
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"math"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	mimfile "github.com/gsoultan/mimir-model"
	"github.com/gsoultan/mimir-model/interp"
	"github.com/gsoultan/mimir-model/ref"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/memguard"
	"github.com/gsoultan/mimir-server/internal/safe"
	"github.com/gsoultan/mimir/io/mim"
	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tensor"
)

// ErrBadInput reports an input that does not fit the model.
var ErrBadInput = errors.New("runtime: input does not fit the model")

// ErrBadWeights reports a weights file that does not fit its architecture.
var ErrBadWeights = errors.New("runtime: weights do not fit the architecture")

// Guess is one label and its probability.
type Guess struct {
	Label       string
	Probability float32
}

// Result is a model's answer for one input.
type Result struct {
	Output      []float32 // raw output, one value per label
	Probability []float32 // softmax of Output
}

// Top returns the k most likely labels, most likely first.
func (r Result) Top(labels []string, k int) []Guess {
	gs := make([]Guess, len(r.Probability))
	for i, p := range r.Probability {
		label := fmt.Sprint(i)
		if i < len(labels) {
			label = labels[i]
		}
		gs[i] = Guess{Label: label, Probability: p}
	}
	slices.SortStableFunc(gs, func(a, b Guess) int { return cmp.Compare(b.Probability, a.Probability) })
	return gs[:min(k, len(gs))]
}

// Cutoff has a yes/no model say Label whenever it gives it a chance of at
// least Percent in 100, instead of whichever of its two answers is the
// likelier. Its zero value, or a Percent outside 1 to 99, is off.
type Cutoff struct {
	Label   string
	Percent int
}

// On reports whether c has a model answer by it.
func (c Cutoff) On() bool { return c.Label != "" && c.Percent >= 1 && c.Percent <= 99 }

// Fits reports whether c applies to a model answering one of labels: it
// is on, the model has exactly two answers, and Label is one of them.
func (c Cutoff) Fits(labels []string) bool {
	return c.On() && len(labels) == 2 && slices.Contains(labels, c.Label)
}

// Says reports whether a chance p of the cut-off's label reaches it. It
// counts p in whole steps of 1% the way a run's report does
// (store.CurveSteps), so a model answers as the report's cut-off picture
// showed it would.
func (c Cutoff) Says(p float32) bool {
	return min(int(float64(p)*100), 99) >= c.Percent
}

// TopWith is Top for a model answering by cut-off c: when c fits labels,
// the first guess is c's label if its chance reaches c, and the other one
// if not. Every guess keeps its own chance; with c off it is Top.
func (r Result) TopWith(labels []string, k int, c Cutoff) []Guess {
	if !c.Fits(labels) || len(r.Probability) != 2 {
		return r.Top(labels, k)
	}
	gs := r.Top(labels, 2)
	if say := c.Says(r.Probability[slices.Index(labels, c.Label)]); say != (gs[0].Label == c.Label) {
		gs[0], gs[1] = gs[1], gs[0]
	}
	return gs[:min(k, len(gs))]
}

// Build loads weights, a Mimir Model file of the parameters as mim.Save
// writes them, into a new module of architecture a shaped by spec, ready
// for inference. It fails with ErrBadWeights when the file does not match.
func Build(a arch.Architecture, spec arch.Spec, weights []byte) (nn.Module, error) {
	f, err := mim.Parse(weights)
	if err != nil {
		return nil, fmt.Errorf("%w: not a Mimir Model file: %v", ErrBadWeights, err)
	}
	defer f.Close()
	if a.Designable {
		// A designed model carries its layers in the file.
		md, err := f.Metadata()
		if err != nil {
			return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
		}
		s, _ := md[arch.LayersKey].(string)
		if spec.Layers, err = arch.ParseLayers(s); err != nil {
			return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
		}
	}
	var m nn.Module
	if a.Learner != nil {
		// A learned model's file says how it is shaped.
		md, err := f.Metadata()
		if err != nil {
			return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
		}
		s, ok := md[arch.ShapeKey].(string)
		if !ok && a.Rival != nil {
			// The network did better than what the Learner made.
			return Build(*a.Rival, spec, weights)
		}
		if m, err = a.Learner.Build(s); err != nil {
			return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
		}
	} else {
		m = a.New(spec)
	}
	if err := f.Load(m); err != nil {
		return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
	}
	nn.Eval(m)
	return m, nil
}

// LabelsKey is the metadata key of a Mimir Model file that holds the
// labels of its outputs, as strings, one per output value.
const LabelsKey = "mimir.labels"

// File is a loaded Mimir Model (.mim) file, which runs as a model of one
// input.
//
// On the CPU it runs on mimir-model's interpreter, whose kernels and
// low cost per op suit the small networks imported from ONNX; on a GPU,
// or for a file the interpreter cannot run, it runs on mimir.
type File struct {
	m     *mim.Model
	input mim.ValueInfo
	shape []int // the input's declared shape
	// batch is the most inputs one run takes: the bound of a free
	// leading dimension, 0 for no bound, or 1 when the leading dimension
	// is fixed.
	batch int
	prog  *interp.Program // nil when the interpreter cannot run the file
	// budget is the device's memory budget prog was loaded under and
	// bounds what its runs allocate; a run under another budget goes to
	// mimir, which bounds itself.
	budget int64
	// noInterp is set once the interpreter has failed a run for want of
	// an op, after which mimir runs the file.
	noInterp atomic.Bool
	// Spec is what the file reads and answers: the shape of its input,
	// without a leading batch dimension of 1, and the labels its metadata
	// holds under LabelsKey, if any.
	Spec arch.Spec
}

// OpenFile loads a Mimir Model file. It fails with ErrBadWeights for a
// file that mimir cannot run, or that is not a model of one float input
// of a fixed shape with at least one output.
func OpenFile(b []byte) (*File, error) {
	m, err := mim.Parse(b)
	if err != nil {
		return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
	}
	f, err := newFile(m)
	if err != nil {
		m.Close()
		return nil, err
	}
	f.budget = tensor.MemoryBudget(tensor.DefaultDevice())
	f.prog = interpreter(b, f, f.budget)
	return f, nil
}

// interpreter loads b on mimir-model's interpreter for f, bounding what
// a run allocates to budget bytes (0 for the interpreter's own default),
// or returns nil when it should not run there: a float32 input and first
// output are all it takes.
func interpreter(b []byte, f *File, budget int64) *interp.Program {
	if f.input.Type != mimfile.F32 || f.m.Outputs()[0].Type != mimfile.F32 {
		return nil
	}
	mf, err := mimfile.Parse(b)
	if err != nil {
		return nil
	}
	p, err := interp.Load(mf)
	if err != nil {
		return nil
	}
	p.FastPaths = true
	p.MaxBytes = budget
	return p
}

func newFile(m *mim.Model) (*File, error) {
	ins, outs := m.Inputs(), m.Outputs()
	if len(ins) != 1 || len(outs) == 0 {
		return nil, fmt.Errorf("%w: the model has %d inputs and %d outputs, want one input and an output", ErrBadWeights, len(ins), len(outs))
	}
	in := ins[0]
	if !in.DType().IsFloat() {
		return nil, fmt.Errorf("%w: input %s does not read numbers", ErrBadWeights, in)
	}
	shape := make([]int, len(in.Shape))
	batch := 1
	for i, d := range in.Shape {
		switch {
		case d.Size >= 0:
			shape[i] = d.Size
		case i == 0 && len(in.Shape) > 1:
			// A free batch size, as most ONNX models declare: one
			// question, or a batch of them.
			shape[i] = 1
			batch = max(d.Bound, 0)
		default:
			return nil, fmt.Errorf("%w: input %s has a dimension of variable size", ErrBadWeights, in)
		}
	}
	md, err := m.Metadata()
	if err != nil {
		return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
	}
	labels, _ := md[LabelsKey].([]string)
	spec := arch.Spec{InputShape: shape, Labels: labels}
	if len(shape) > 1 && shape[0] == 1 {
		spec.InputShape = shape[1:]
	}
	return &File{m: m, input: in, shape: shape, batch: batch, Spec: spec}, nil
}

// onInterpreter reports whether the file's runs go to the interpreter.
func (f *File) onInterpreter() bool {
	dev := tensor.DefaultDevice()
	return f.prog != nil && !f.noInterp.Load() && dev.Name() == "cpu" && tensor.MemoryBudget(dev) == f.budget
}

// Engine names what runs the file: "interpreter" or "mimir".
func (f *File) Engine() string {
	if f.onInterpreter() {
		return "interpreter"
	}
	return "mimir"
}

// Run computes the file's first output for n inputs laid end to end in x,
// each of Spec.InputShape, and returns each input's. Unless the file's
// batch dimension is free, n must be 1.
func (f *File) Run(ctx context.Context, x []float32, n int) ([][]float32, error) {
	if n != 1 && (f.batch == 1 || f.batch > 0 && n > f.batch) {
		return nil, fmt.Errorf("%w: the file takes %d inputs at once, not %d", ErrBadInput, f.batch, n)
	}
	shape := slices.Clone(f.shape)
	if n != 1 {
		shape[0] = n
	}
	if f.onInterpreter() {
		out, err := f.runInterpreter(ctx, x, shape)
		if err == nil || ctx.Err() != nil || errors.Is(err, ErrBadInput) || errors.Is(err, tensor.ErrMemoryBudget) {
			return split(out, n), err
		}
		// An op the interpreter does not have: mimir runs this file from
		// now on.
		f.noInterp.Store(true)
	}
	out, err := f.forward(ctx, tensor.FromSlice(x, shape...)).Reshape(-1).Data[float32](ctx)
	if err != nil {
		return nil, err
	}
	return split(out, n), nil
}

func (f *File) runInterpreter(ctx context.Context, x []float32, shape []int) ([]float32, error) {
	in := &ref.Tensor{DType: mimfile.F32, Shape: shape, Data: make([]byte, 4*len(x))}
	for i, v := range x {
		binary.LittleEndian.PutUint32(in.Data[4*i:], math.Float32bits(v))
	}
	outs, err := f.prog.NewSession().RunContext(ctx, map[string]*ref.Tensor{f.input.Name: in})
	if errors.Is(err, interp.ErrBudget) {
		return nil, fmt.Errorf("%w: %v", tensor.ErrMemoryBudget, err)
	}
	if err != nil {
		return nil, err
	}
	t := outs[f.m.Outputs()[0].Name]
	if t == nil || t.DType != mimfile.F32 {
		return nil, fmt.Errorf("runtime: the interpreter gave no float32 output")
	}
	out := make([]float32, len(t.Data)/4)
	for i := range out {
		out[i] = math.Float32frombits(binary.LittleEndian.Uint32(t.Data[4*i:]))
	}
	return out, nil
}

// split cuts out into n rows of equal length; nil when it does not divide.
func split(out []float32, n int) [][]float32 {
	if n < 1 || len(out)%n != 0 {
		return nil
	}
	rows := make([][]float32, n)
	w := len(out) / n
	for i := range rows {
		rows[i] = out[i*w : (i+1)*w : (i+1)*w]
	}
	return rows
}

// Forward runs the file on x, reshaped to its input's shape, and returns
// its first output. Each call runs in a session of its own, so questions
// to one model are answered at once rather than one after another, and
// none sees the variables another left.
func (f *File) Forward(ctx context.Context, x *tensor.Tensor) *tensor.Tensor {
	return f.forward(ctx, x.Reshape(f.shape...))
}

// forward runs the file on mimir with x as its input.
func (f *File) forward(ctx context.Context, x *tensor.Tensor) *tensor.Tensor {
	out, err := f.m.NewSession().Run(ctx, map[string]*tensor.Tensor{f.input.Name: x.Cast(f.input.DType())})
	if err != nil {
		return tensor.Failed(err)
	}
	return out[f.m.Outputs()[0].Name]
}

// Close releases the file.
func (f *File) Close() error { return f.m.Close() }

// SetComputeBudget bounds the memory computations on the default device
// may hold, predictions and training alike, to bytes: work that would go
// past it is refused with tensor.ErrMemoryBudget before it allocates,
// rather than running the process out of memory, and training splits its
// batches to fit (see training.Fit). 0 removes the bound. Set it at start,
// before models are loaded: a Mimir Model file loaded under one budget
// runs on the interpreter only while that budget stands.
func SetComputeBudget(bytes int64) {
	tensor.SetMemoryBudget(tensor.DefaultDevice(), max(bytes, 0))
}

// ThrottleCompute keeps the compute budget at normal (see
// SetComputeBudget) while memory is OK or high, and cuts it to a quarter
// while it is critical, so a training run keeps going in smaller pieces
// rather than being stopped: each step that no longer fits is split into
// chunks that add up to the same step. A nil guard or a normal of 0
// leaves the budget as it is.
func ThrottleCompute(g *memguard.Guard, normal int64) {
	if g == nil || normal <= 0 {
		return
	}
	SetComputeBudget(normal)
	g.Watch(func(l memguard.Level) { SetComputeBudget(ComputeBudgetAt(l, normal)) })
}

// minThrottled is the least a critical level cuts the compute budget to.
const minThrottled = 64 << 20

// ComputeBudgetAt is the compute budget at memory level l, for a normal
// budget of normal bytes.
func ComputeBudgetAt(l memguard.Level, normal int64) int64 {
	if l != memguard.Critical {
		return normal
	}
	return min(normal, max(normal/4, minThrottled))
}

// Cache keeps loaded models in memory by model id. It is safe for
// concurrent use; mimir tensors are immutable, so one module serves many
// requests at once. Each entry remembers the version of the weights it
// loaded, so a model retrained in place is loaded again on its next use.
//
// The cache holds at most its limit in bytes, counting each model by the
// size of the file it was loaded from, and drops the least recently used
// models to stay under it. The model loaded last always stays, even when
// it alone is over the limit.
type Cache struct {
	mu     sync.Mutex
	loaded map[string]*entry
	// pending holds a newer version of a model while it loads, so the
	// loaded one keeps answering until the switch; by model id.
	pending map[string]*entry
	lru     list.List // loaded entries, most recently used first
	used    int64     // bytes of the entries in lru
	limit   int64     // 0 means no limit

	batching atomic.Pointer[Batching]
	observer atomic.Pointer[Observer]
	gate     atomic.Pointer[func() error]

	// badHelpers remembers helper models that write with other tokens
	// than the model they were offered to.
	badHelpers sync.Map
}

// SetGate makes gate asked before each model is loaded: a load it returns
// an error for fails with that error, and the next request asks again.
// Models already loaded keep answering. A server uses it to refuse
// loading more models while memory is short.
func (c *Cache) SetGate(gate func() error) { c.gate.Store(&gate) }

// Shed drops the least recently used models until the cache holds at most
// keep bytes, keeping the one used last, and returns how many bytes went.
// The limit stays as it was, so the cache fills again as memory allows.
func (c *Cache) Shed(keep int64) int64 {
	c.mu.Lock()
	defer c.mu.Unlock()
	before := c.used
	for c.used > max(keep, 0) && c.lru.Len() > 1 {
		old := c.lru.Back().Value.(*entry)
		c.unlist(old)
		if c.loaded[old.id] == old {
			delete(c.loaded, old.id)
		}
	}
	return before - c.used
}

// SetBatching changes how predictions are batched (see Batching), for
// models loaded and loading alike.
func (c *Cache) SetBatching(b Batching) { c.batching.Store(&b) }

func (c *Cache) batchingNow() Batching {
	if b := c.batching.Load(); b != nil {
		return *b
	}
	if b := defaultBatching.Load(); b != nil {
		return *b
	}
	return DefaultBatching
}

// SetObserver makes o the observer of the cache's batches and loads.
func (c *Cache) SetObserver(o Observer) { c.observer.Store(&o) }

func (c *Cache) observerNow() Observer {
	if o := c.observer.Load(); o != nil {
		return *o
	}
	return nil
}

type entry struct {
	id    string
	ver   string // the weights' version, such as their SHA-256
	once  sync.Once
	batch *batcher       // runs the model's predictions
	lm    *LanguageModel // for a language model, instead of batch
	// speech and photos are a speech-to-text or photo search model,
	// instead of batch.
	speech *Speech
	photos *Photos
	kind   string // "language", "speech", "photos", "text", "file" or "built", for metrics
	err    error
	size   int64 // bytes of the file it was loaded from

	// text is an embedding model or a re-ranker, instead of batch.
	text *TextEncoder

	// weights are the files the model was loaded from and closer the
	// model itself, closed together once the entry has gone from the
	// cache and nothing runs it any more (see release).
	weights []Weights
	closer  io.Closer
	// The rest is guarded by Cache.mu.
	elem  *list.Element // its place in lru, once loaded
	users int           // requests and batches running the model now
	gone  bool          // dropped from the cache, or never installed; closed once users is 0
}

// Weights are a model's weights file in memory: its bytes and, for a file
// mapped into memory, the way to unmap it. The cache closes them once the
// model has gone from it and nothing runs it any more, so the mapping
// lives exactly as long as the model does.
type Weights interface {
	Bytes() []byte
	Close() error
}

// A Loader reads a model's weights when the cache first needs them.
type Loader func() (Weights, error)

// InMemory makes a Loader of plain bytes, which Close leaves to the
// collector: a model received over the network, or a test's.
func InMemory(load func() ([]byte, error)) Loader {
	return func() (Weights, error) {
		b, err := load()
		if err != nil {
			return nil, err
		}
		return bytesWeights(b), nil
	}
}

type bytesWeights []byte

func (b bytesWeights) Bytes() []byte { return b }
func (bytesWeights) Close() error    { return nil }

// load builds the model of architecture a from weights, a weights file
// or, for a File architecture, a Mimir Model file.
func (e *entry) load(c *Cache, a arch.Architecture, spec arch.Spec, weights []byte) {
	if a.Answers() == arch.Written {
		e.kind = "language"
		e.lm, e.err = OpenLanguageModel(weights)
		return
	}
	if a.File {
		e.kind = "file"
		f, err := OpenFile(weights)
		if err != nil {
			e.err = err
			return
		}
		if !slices.Equal(f.Spec.InputShape, spec.InputShape) {
			f.Close()
			e.err = fmt.Errorf("%w: the file reads shape %v, the model %v", ErrBadWeights, f.Spec.InputShape, spec.InputShape)
			return
		}
		e.closer = f
		e.batch = newBatcher(f.Run, f.Engine(), f.batch, c.batchingNow, c.observerNow, c.holder(e))
		return
	}
	e.kind = "built"
	mod, err := Build(a, spec, weights)
	if err != nil {
		e.err = err
		return
	}
	run := newReplayer(mod, spec.InputShape).run
	if t := newTreeRunner(mod); t != nil {
		run = t.run
	}
	e.batch = newBatcher(run, "mimir", 0, c.batchingNow, c.observerNow, c.holder(e))
}

// holder returns what a batcher calls to keep e's model while a runner
// runs batches of it: the runner may still be running a question whose
// asker has gone, so the asker's hold is not enough.
func (c *Cache) holder(e *entry) func() func() {
	return func() func() {
		c.mu.Lock()
		e.users++
		c.mu.Unlock()
		return func() { c.release(e) }
	}
}

// release lets go of a hold on e, closing its model and weights once it
// has gone from the cache and no one else holds it.
func (c *Cache) release(e *entry) {
	c.mu.Lock()
	defer c.mu.Unlock()
	e.users--
	if e.gone && e.users == 0 {
		c.closeLocked(e)
	}
}

// drop marks e gone from the cache, closing it now when nothing holds it
// or once the last holder lets go. c.mu must be held.
func (c *Cache) drop(e *entry) {
	e.gone = true
	if e.users == 0 {
		c.closeLocked(e)
	}
}

// closeLocked closes e's model, then the files it was loaded from, once.
// c.mu must be held. A model built from bytes has nothing to close.
func (c *Cache) closeLocked(e *entry) {
	if e.closer != nil {
		e.closer.Close()
		e.closer = nil
	}
	for _, w := range e.weights {
		w.Close()
	}
	e.weights = nil
}

// NewCache returns an empty cache that holds at most limit bytes of
// models; 0 means no limit.
func NewCache(limit int64) *Cache {
	return &Cache{loaded: map[string]*entry{}, pending: map[string]*entry{}, limit: max(limit, 0)}
}

// SetLimit changes how many bytes of models the cache holds, dropping the
// least recently used ones now if it holds more; 0 means no limit.
func (c *Cache) SetLimit(limit int64) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.limit = max(limit, 0)
	c.trim(nil)
}

// Used returns the bytes of models the cache holds and how many models.
func (c *Cache) Used() (bytes int64, models int) {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.used, c.lru.Len()
}

// Predict runs input, shaped like spec's InputShape, through version ver
// of the model with id, loading it with load on first use.
func (c *Cache) Predict(ctx context.Context, id, ver string, a arch.Architecture, spec arch.Spec, load Loader, input []float32) (Result, error) {
	want := 1
	for _, d := range spec.InputShape {
		want *= d
	}
	if len(input) != want {
		return Result{}, fmt.Errorf("%w: got %d values, want %d (shape %v)", ErrBadInput, len(input), want, spec.InputShape)
	}
	e, err := c.ready(id, ver, a, spec, load)
	if err != nil {
		return Result{}, err
	}
	defer c.release(e)
	if e.batch == nil {
		return Result{}, fmt.Errorf("%w: a language model writes text; send it a prompt", ErrBadInput)
	}
	out, err := e.batch.ask(ctx, input)
	if err != nil {
		return Result{}, fmt.Errorf("runtime: run model %s: %w", id, err)
	}
	return Result{Output: out, Probability: softmax(out)}, nil
}

// softmax returns the softmax of v, computed in float64.
func softmax(v []float32) []float32 {
	m := math.Inf(-1)
	for _, x := range v {
		m = math.Max(m, float64(x))
	}
	e := make([]float64, len(v))
	var s float64
	for i, x := range v {
		e[i] = math.Exp(float64(x) - m)
		s += e[i]
	}
	p := make([]float32, len(v))
	for i := range p {
		p[i] = float32(e[i] / s)
	}
	return p
}

// Load loads version ver of the model with id ahead of its first
// prediction, so the caller can let the weights go.
func (c *Cache) Load(id, ver string, a arch.Architecture, spec arch.Spec, load Loader) error {
	e, err := c.ready(id, ver, a, spec, load)
	if err != nil {
		return err
	}
	c.release(e)
	return nil
}

// LanguageFiles reads the files of a language model, for the cache to
// load it on first use.
type LanguageFiles struct {
	// Model reads the model's file; a fine-tune's is its base model's.
	Model Loader
	// Adapter, for a fine-tune, reads its LoRA adapter file; nil for a
	// model of its own.
	Adapter Loader
	// BaseSHA256 is the hex SHA-256 of a fine-tune's base model file.
	BaseSHA256 string
}

// Generate continues prompt with version ver of the language model with
// id, loading it from files on first use.
func (c *Cache) Generate(ctx context.Context, id, ver string, files LanguageFiles, prompt string, s Sampling) (Generation, error) {
	e, lm, err := c.language(id, ver, files)
	if err != nil {
		return Generation{}, err
	}
	defer c.release(e)
	defer c.withHelper(lm, &s)()
	return lm.Generate(ctx, prompt, s)
}

// Helper is a small language model for a bigger one to answer faster
// with: it guesses the next few tokens, which the bigger one checks at
// once (see Sampling.Helper).
type Helper struct {
	ID, Version string
	Files       LanguageFiles
	// Guesses is how many tokens it guesses ahead; 0 means 4.
	Guesses int
}

// withHelper loads the helper s.HelperModel names and sets s.Helper to
// it, if it writes with the same tokens as lm, and returns a function
// that lets it go. A helper that can't help is skipped, and remembered
// as such: the answer is only slower.
func (c *Cache) withHelper(lm *LanguageModel, s *Sampling) func() {
	h := s.HelperModel
	if h == nil || s.Helper != nil {
		return func() {}
	}
	key := h.ID + "@" + h.Version + " for " + lm.vocabKey()
	if _, bad := c.badHelpers.Load(key); bad {
		return func() {}
	}
	e, hl, err := c.language(h.ID, h.Version, h.Files)
	if err != nil {
		return func() {}
	}
	if hl.vocabKey() != lm.vocabKey() || hl == lm {
		c.badHelpers.Store(key, true)
		c.release(e)
		return func() {}
	}
	s.Helper, s.Guesses = hl, h.Guesses
	if s.Guesses <= 0 {
		s.Guesses = 4
	}
	return func() { c.release(e) }
}

// Chat writes the next turn of a chat with version ver of the language
// model with id, loading it from files on first use.
func (c *Cache) Chat(ctx context.Context, id, ver string, files LanguageFiles, msgs []Message, s Sampling) (Generation, error) {
	e, lm, err := c.language(id, ver, files)
	if err != nil {
		return Generation{}, err
	}
	defer c.release(e)
	defer c.withHelper(lm, &s)()
	return lm.Chat(ctx, msgs, s)
}

// Embed returns embeddings of texts from version ver of the language model
// with id, loading it from files on first use (see LanguageModel.Embed).
func (c *Cache) Embed(ctx context.Context, id, ver string, files LanguageFiles, texts []string) ([][]float32, int, error) {
	e, lm, err := c.language(id, ver, files)
	if err != nil {
		return nil, 0, err
	}
	defer c.release(e)
	return lm.Embed(ctx, texts)
}

// language returns version ver of the language model with id, held for
// the caller, loading it from files on first use. The caller releases the
// entry once done with the model.
func (c *Cache) language(id, ver string, files LanguageFiles) (*entry, *LanguageModel, error) {
	e, err := c.get(id, ver, files.Model, func(e *entry, w []byte) {
		start := time.Now()
		e.kind = "language"
		if files.Adapter == nil {
			e.lm, e.err = OpenLanguageModel(w)
		} else {
			var a Weights
			if a, e.err = files.Adapter(); e.err == nil {
				e.weights = append(e.weights, a)
				e.lm, e.err = OpenFineTune(w, a.Bytes(), files.BaseSHA256)
			}
		}
		if e.err == nil {
			e.closer = e.lm
		}
		if o := c.observerNow(); o != nil {
			o.ObserveLoad(e.kind, time.Since(start), e.err != nil)
		}
	})
	if err != nil {
		return nil, nil, err
	}
	if e.lm == nil {
		c.release(e)
		return nil, nil, fmt.Errorf("%w: only a language model writes text", ErrBadInput)
	}
	return e, e.lm, nil
}

// ready returns the entry of version ver of the model with id, held for
// the caller, loading it with load on first use.
func (c *Cache) ready(id, ver string, a arch.Architecture, spec arch.Spec, load Loader) (*entry, error) {
	return c.get(id, ver, load, func(e *entry, w []byte) {
		start := time.Now()
		e.load(c, a, spec, w)
		if o := c.observerNow(); o != nil {
			o.ObserveLoad(e.kind, time.Since(start), e.err != nil)
		}
	})
}

// get returns the entry of version ver of the model with id, building it
// from the bytes load returns on first use, and marks it most recently
// used. The entry is held for the caller, who releases it once done with
// the model: an entry the cache has let go of meanwhile serves that
// request and closes then.
func (c *Cache) get(id, ver string, load Loader, build func(e *entry, w []byte)) (*entry, error) {
	e := c.entry(id, ver)
	e.once.Do(func() {
		if g := c.gate.Load(); g != nil {
			if e.err = (*g)(); e.err != nil {
				return
			}
		}
		var w Weights
		if w, e.err = load(); e.err == nil {
			e.weights = append(e.weights, w)
			// A file that makes the loader panic fails its own requests,
			// not the server.
			if err := safe.Run(nil, "loading model "+id, func() { build(e, w.Bytes()) }); err != nil {
				e.err, e.batch, e.lm, e.speech, e.photos, e.text = err, nil, nil, nil, nil, nil
			}
			e.size = int64(len(w.Bytes()))
		}
	})
	c.mu.Lock()
	defer c.mu.Unlock()
	if e.err != nil {
		c.forgetLocked(id, e) // let the next request try again
		c.closeLocked(e)      // whatever it opened before failing
		return nil, e.err
	}
	c.installLocked(e)
	c.touchLocked(e)
	if c.loaded[e.id] != e {
		// Overtaken by another version or dropped while it loaded: it
		// serves this request and goes.
		e.gone = true
	}
	e.users++
	return e, nil
}

// entry returns the entry for version ver of the model with id: the
// loaded one when it is that version, else the one loading that version,
// started here if need be. The loaded version stays in place and keeps
// answering until the new one has loaded (see install).
func (c *Cache) entry(id, ver string) *entry {
	c.mu.Lock()
	defer c.mu.Unlock()
	if e, ok := c.loaded[id]; ok && e.ver == ver {
		return e
	}
	if e, ok := c.pending[id]; ok && e.ver == ver {
		return e
	}
	e := &entry{id: id, ver: ver}
	c.pending[id] = e
	return e
}

// installLocked makes a loaded entry the one that answers for its model,
// letting the version before it go. An entry another version overtook
// while it loaded serves its request and goes. c.mu must be held.
func (c *Cache) installLocked(e *entry) {
	if c.pending[e.id] != e {
		return
	}
	delete(c.pending, e.id)
	if old, ok := c.loaded[e.id]; ok && old != e {
		c.unlist(old)
	}
	c.loaded[e.id] = e
}

// touchLocked marks a loaded entry most recently used, counting its bytes
// the first time, and drops others to keep under the limit. An entry that
// was replaced or forgotten while it loaded serves its request and goes.
// c.mu must be held.
func (c *Cache) touchLocked(e *entry) {
	if c.loaded[e.id] != e {
		return
	}
	if e.elem != nil {
		c.lru.MoveToFront(e.elem)
		return
	}
	e.elem = c.lru.PushFront(e)
	c.used += e.size
	c.trim(e)
}

// trim drops the least recently used entries, but never keep, until the
// cache is under its limit. c.mu must be held.
func (c *Cache) trim(keep *entry) {
	for c.limit > 0 && c.used > c.limit {
		back := c.lru.Back()
		if back == nil {
			return
		}
		old := back.Value.(*entry)
		if old == keep {
			return // keep is all that is left
		}
		c.unlist(old)
		if c.loaded[old.id] == old {
			delete(c.loaded, old.id)
		}
	}
}

// unlist takes e out of the LRU list and its bytes off the total, and
// lets it go: it closes once nothing runs it. c.mu must be held.
func (c *Cache) unlist(e *entry) {
	if e.elem != nil {
		c.lru.Remove(e.elem)
		e.elem = nil
		c.used -= e.size
	}
	c.drop(e)
}

// forgetLocked drops e if it is still the entry, loaded or loading, for
// id. c.mu must be held.
func (c *Cache) forgetLocked(id string, e *entry) {
	if c.loaded[id] == e {
		delete(c.loaded, id)
		c.unlist(e)
	}
	if c.pending[id] == e {
		delete(c.pending, id)
		c.drop(e)
	}
}

// Forget drops a model from memory, for example after it is deleted. A
// request running it finishes first; its weights go once the last has.
func (c *Cache) Forget(id string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if e, ok := c.loaded[id]; ok {
		delete(c.loaded, id)
		c.unlist(e)
	}
	// A loading entry is being written by its loader, so it is not
	// touched here: no longer pending, it serves the requests waiting on
	// it and closes once the last has let go (see get).
	delete(c.pending, id)
}

// OpenDetails reads the extractor of a model that pulls details out of
// text from its weights, a Mimir Model file: the model is all in the
// file's shape, and a question is answered by its Pull.
func OpenDetails(weights []byte) (*arch.DetailsShape, error) {
	f, err := mim.Parse(weights)
	if err != nil {
		return nil, fmt.Errorf("%w: not a Mimir Model file: %v", ErrBadWeights, err)
	}
	defer f.Close()
	md, err := f.Metadata()
	if err != nil {
		return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
	}
	s, _ := md[arch.ShapeKey].(string)
	d, err := arch.ParseDetails(s)
	if err != nil {
		return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
	}
	return d, nil
}
